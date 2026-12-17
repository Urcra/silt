use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use semver::Version;
use serde::Deserialize;
use silt_acp::registry::{ANTIGRAVITY_AGENT, CLAUDE_AGENT, CODEX_AGENT, QUDIKS_AGENT};
use tokio::process::Command;
use tokio::sync::Mutex;

use crate::core::CoreError;
use crate::protocol::{AgentUpdateOffer, AgentUpdateStatus};

const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const AGY_MANIFESTS: &str = "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests";

pub(crate) type Updates = HashMap<&'static str, Arc<Updater>>;

pub(crate) fn updaters() -> Updates {
    [(QUDIKS_AGENT, "qudiks"), (CODEX_AGENT, "codex"), (ANTIGRAVITY_AGENT, "agy"), (CLAUDE_AGENT, "claude")]
        .into_iter()
        .map(|(agent, cli)| (agent, Arc::new(Updater { agent, cli, latest: Mutex::default(), installing: Arc::default() })))
        .collect()
}

pub(crate) struct Updater {
    agent: &'static str,
    cli: &'static str,
    latest: Mutex<Option<(Instant, Option<String>, Version)>>,
    installing: Arc<Mutex<()>>,
}

impl Updater {
    pub(crate) fn updating(&self) -> bool {
        self.installing.try_lock().is_err()
    }

    pub(crate) async fn check(self: Arc<Self>, data_dir: PathBuf) -> Result<AgentUpdateStatus, CoreError> {
        if self.updating() {
            return Ok(AgentUpdateStatus::Updating);
        }
        self.status(&data_dir, false).await
    }

    async fn status(&self, data_dir: &Path, refresh: bool) -> Result<AgentUpdateStatus, CoreError> {
        if !crate::network::allowed(data_dir).update_checks {
            return Ok(AgentUpdateStatus::Unsupported);
        }
        let Some(launcher) = self.launcher(data_dir) else {
            return Ok(AgentUpdateStatus::Unsupported);
        };
        let channel = if self.cli == "claude" {
            let dir =
                silt_agents::claude::config_dir().ok_or_else(|| CoreError::Invalid("Cannot locate Claude settings.".into()))?;
            Some(claude_channel(&dir.join("settings.json"))?)
        } else {
            None
        };
        let installed = self.version(&launcher, data_dir).await?;
        let mut cached = self.latest.lock().await;
        let latest = match &*cached {
            Some((at, source, latest)) if !refresh && *source == channel && at.elapsed() < CHECK_INTERVAL => latest.clone(),
            _ => {
                let latest = self.release(channel.as_deref()).await?;
                *cached = Some((Instant::now(), channel.clone(), latest.clone()));
                latest
            }
        };
        Ok(self.offer(launcher, installed, latest, channel))
    }

    pub(crate) fn install(
        self: Arc<Self>,
        data_dir: PathBuf,
        confirm: AgentUpdateOffer,
    ) -> Result<impl Future<Output = Result<String, CoreError>>, CoreError> {
        let guard = self
            .installing
            .clone()
            .try_lock_owned()
            .map_err(|_| CoreError::Invalid(format!("{} is already updating.", self.cli)))?;
        Ok(async move {
            let _guard = guard;
            // The upstream command always installs latest. Recheck both ends of the offer before running it.
            let status = self.status(&data_dir, true).await?;
            self.install_confirmed(status, confirm, &data_dir).await
        })
    }

    fn launcher(&self, data_dir: &Path) -> Option<PathBuf> {
        let agent = silt_acp::registry::all(data_dir).into_iter().find(|agent| agent.id == self.agent)?;
        if !agent.clis.iter().any(|cli| cli == self.cli) {
            return None;
        }
        let path = silt_os::linux_path(&std::env::var_os("PATH")?);
        let launcher = silt_os::find_program(self.cli, &path)?;
        match self.cli {
            "qudiks" => {
                if std::env::consts::OS != "linux"
                    || std::env::consts::ARCH != "x86_64"
                    || std::env::var_os("QUDIKS_BIN").is_some()
                {
                    return None;
                }
                let launcher = silt_os::canonicalize(&launcher).ok()?;
                (launcher.file_name()? == "qudiks" && launcher.with_file_name("qudiks-bin").is_file()).then_some(launcher)
            }
            "claude" if std::env::var_os("DISABLE_UPDATES").is_some() || !native_claude(&launcher) => None,
            "agy" if agy_platform().is_none() => None,
            // Native Claude and Codex installs replace a symlink. Verify through the same launcher, not its old target.
            _ => Some(launcher),
        }
    }

    fn offer(&self, launcher: PathBuf, installed: Version, latest: Version, channel: Option<String>) -> AgentUpdateStatus {
        if !latest.cmp_precedence(&installed).is_gt() {
            return AgentUpdateStatus::Current;
        }
        // Older launchers print Codex's placeholder, not the installed Qudiks release.
        let installed = (self.cli != "qudiks" || installed != Version::new(0, 0, 0)).then(|| installed.to_string());
        AgentUpdateStatus::Available {
            offer: AgentUpdateOffer { agent: self.agent.into(), launcher, installed, latest: latest.to_string(), channel },
        }
    }

    async fn install_confirmed(
        &self,
        status: AgentUpdateStatus,
        confirm: AgentUpdateOffer,
        data_dir: &Path,
    ) -> Result<String, CoreError> {
        let offer = match status {
            AgentUpdateStatus::Available { offer } if offer == confirm => offer,
            _ => return Err(CoreError::Invalid("The installation or release changed. Review the update again.".into())),
        };
        self.run(&offer.launcher, data_dir, "update", Duration::from_secs(300)).await?;
        let installed = self.version(&offer.launcher, data_dir).await?.to_string();
        if installed != offer.latest {
            return Err(CoreError::Invalid(format!(
                "Expected {} {}, but the launcher reports {installed}.",
                self.cli, offer.latest
            )));
        }
        Ok(installed)
    }

    async fn version(&self, launcher: &Path, data_dir: &Path) -> Result<Version, CoreError> {
        let output = self.run(launcher, data_dir, "--version", Duration::from_secs(5)).await?;
        self.parse_installed(&String::from_utf8_lossy(&output))
    }

    fn parse_installed(&self, text: &str) -> Result<Version, CoreError> {
        match (self.cli, text.split_whitespace().collect::<Vec<_>>().as_slice()) {
            ("qudiks", ["qudiks" | "codex-cli" | "qudiks-cli", value])
            | ("codex", ["codex-cli" | "codex", value])
            | ("agy", [value])
            | ("claude", [value, "(Claude", "Code)"]) => parse_version(value),
            _ => Err(CoreError::Invalid(format!("Could not read the installed {} version.", self.cli))),
        }
    }

    async fn run(&self, launcher: &Path, data_dir: &Path, arg: &str, limit: Duration) -> Result<Vec<u8>, CoreError> {
        let mut command = Command::new(launcher);
        command
            .arg(arg)
            .current_dir(data_dir)
            .env_clear()
            .envs(silt_acp::registry::agent_environment(self.agent, data_dir))
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        command.stdout(if arg == "--version" { Stdio::piped() } else { Stdio::null() });
        silt_os::own_group(&mut command);
        let child = command.spawn()?;
        let pid = child.id();
        let output = tokio::time::timeout(limit, child.wait_with_output()).await.map_err(|_| {
            if let Some(pid) = pid {
                silt_os::kill_tree(pid);
            }
            CoreError::Invalid(format!("`{} {arg}` timed out.", self.cli))
        })??;
        if !output.status.success() {
            return Err(CoreError::Invalid(format!(
                "`{} {arg}` failed ({}). Check the installation and retry.",
                self.cli, output.status
            )));
        }
        Ok(output.stdout)
    }

    async fn release(&self, channel: Option<&str>) -> Result<Version, CoreError> {
        let url = match self.cli {
            "qudiks" => "https://api.github.com/repos/Viterkim/qudiks/releases/latest".to_owned(),
            "codex" => "https://api.github.com/repos/openai/codex/releases/latest".to_owned(),
            "claude" => format!("https://downloads.claude.ai/claude-code-releases/{}", channel.expect("Claude channel")),
            "agy" => format!("{AGY_MANIFESTS}/{}.json", agy_platform().expect("supported platform")),
            _ => unreachable!("known CLI"),
        };
        let error = |error| CoreError::Invalid(format!("Could not check {} releases: {error}", self.cli));
        let response = reqwest::Client::new()
            .get(url)
            .header("User-Agent", "silt")
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(error)?;
        if self.cli == "claude" {
            return parse_version(response.text().await.map_err(error)?.trim());
        }
        self.release_version(&response.json().await.map_err(error)?)
    }

    fn release_version(&self, release: &serde_json::Value) -> Result<Version, CoreError> {
        if self.cli == "qudiks"
            && !release["assets"]
                .as_array()
                .is_some_and(|assets| assets.iter().any(|asset| asset["name"] == "qudiks-linux-x86_64.tar.gz"))
        {
            return Err(CoreError::Invalid("The latest Qudiks release has no Linux x86_64 download.".into()));
        }
        let field = if self.cli == "agy" { "version" } else { "tag_name" };
        let version =
            release[field].as_str().ok_or_else(|| CoreError::Invalid(format!("Missing {} release number.", self.cli)))?;
        parse_version(if self.cli == "codex" { version.strip_prefix("rust-v").unwrap_or(version) } else { version })
    }
}

fn parse_version(text: &str) -> Result<Version, CoreError> {
    Version::parse(text.strip_prefix('v').unwrap_or(text))
        .map_err(|_| CoreError::Invalid("Unrecognized CLI release number.".into()))
}

fn agy_platform() -> Option<String> {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        os @ ("linux" | "windows") => os,
        _ => return None,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        _ => return None,
    };
    let suffix = if silt_os::MUSL { "_musl" } else { "" };
    Some(format!("{os}_{arch}{suffix}"))
}

fn native_claude(launcher: &Path) -> bool {
    // Homebrew and npm own their copies. The native installer links into
    // claude/versions on Unix and places the executable in .local/bin on Windows.
    let Ok(target) = silt_os::canonicalize(launcher) else { return false };
    target.parent().is_some_and(|dir| dir.ends_with("claude/versions"))
        || (std::env::consts::OS == "windows" && target.ends_with(".local/bin/claude.exe"))
}

fn claude_channel(settings: &Path) -> Result<String, CoreError> {
    #[derive(Deserialize)]
    struct Settings {
        #[serde(rename = "autoUpdatesChannel")]
        channel: Option<String>,
    }
    let bytes = match std::fs::read(settings) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok("latest".into()),
        Err(error) => return Err(error.into()),
    };
    let settings: Settings = serde_json::from_slice(&bytes)
        .map_err(|_| CoreError::Invalid("Could not read the update channel in Claude’s settings.json.".into()))?;
    match settings.channel.as_deref() {
        Some("stable") => Ok("stable".into()),
        None | Some("latest") => Ok("latest".into()),
        _ => Err(CoreError::Invalid("Unknown Claude Code update channel.".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_only_newer_releases_and_marks_the_legacy_placeholder_unknown() {
        let updates = updaters();
        let status = |version: &str| {
            updates["qudiks-acp"].offer("qudiks".into(), parse_version(version).unwrap(), parse_version("v0.0.15").unwrap(), None)
        };
        assert_eq!(status("0.0.15+local"), AgentUpdateStatus::Current);
        assert_eq!(status("0.0.16"), AgentUpdateStatus::Current);
        assert!(matches!(status("0.0.9"), AgentUpdateStatus::Available { offer } if offer.installed.as_deref() == Some("0.0.9")));
        assert!(matches!(status("0.0.0"), AgentUpdateStatus::Available { offer } if offer.installed.is_none()));
        assert!(parse_version("not a version").is_err());
    }

    #[test]
    fn reads_codex_release_tags_and_antigravity_manifests() {
        let all = updaters();
        let tag = serde_json::json!({"tag_name": "rust-v0.178.0"});
        let manifest = serde_json::json!({"version": "1.5.32"});
        assert_eq!(all["codex-acp"].release_version(&tag).unwrap(), Version::new(0, 178, 0));
        assert_eq!(all["antigravity-acp"].release_version(&manifest).unwrap(), Version::new(1, 5, 32));
        assert!(all["antigravity-acp"].release_version(&tag).is_err());
        assert!(all["qudiks-acp"].release_version(&tag).is_err());
    }

    #[test]
    fn leaves_package_managed_claude_to_its_package_manager() {
        let dir = tempfile::tempdir().unwrap();
        for (file, native) in [
            ("claude/versions/2.1.336", true),
            ("node_modules/claude-code/cli.js", false),
            ("Caskroom/claude-code/2.1.336/claude", false),
        ] {
            let target = dir.path().join(file);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(&target, "").unwrap();
            assert_eq!(native_claude(&target), native);
        }
    }

    #[test]
    fn reads_each_native_version_and_respects_claudes_channel() {
        let updates = updaters();
        for (agent, output, expected) in [
            ("codex-acp", "codex-cli 0.172.0\n", "0.172.0"),
            ("antigravity-acp", "1.5.32\n", "1.5.32"),
            ("claude-acp", "2.1.336 (Claude Code)\n", "2.1.336"),
        ] {
            assert_eq!(updates[agent].parse_installed(output).unwrap().to_string(), expected);
        }
        assert!(updates["codex-acp"].parse_installed("2.1.336 (Claude Code)").is_err());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        assert_eq!(claude_channel(&path).unwrap(), "latest");
        std::fs::write(&path, r#"{"autoUpdatesChannel":"stable"}"#).unwrap();
        assert_eq!(claude_channel(&path).unwrap(), "stable");
        std::fs::write(&path, r#"{"autoUpdatesChannel":"other"}"#).unwrap();
        assert!(claude_channel(&path).is_err());
    }

    #[tokio::test]
    async fn only_one_install_can_run_and_checks_report_it() {
        let all = updaters();
        let updates = &all["qudiks-acp"];
        let confirm = AgentUpdateOffer {
            agent: "qudiks-acp".into(),
            launcher: "qudiks".into(),
            installed: None,
            latest: "0.0.15".into(),
            channel: None,
        };
        let first = updates.clone().install(PathBuf::new(), confirm.clone()).unwrap();
        assert!(updates.clone().install(PathBuf::new(), confirm).is_err());
        assert_eq!(updates.clone().check(PathBuf::new()).await.unwrap(), AgentUpdateStatus::Updating);
        assert!(!all["codex-acp"].updating());
        drop(first);
        assert!(!updates.updating());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn runs_only_the_reviewed_launcher_and_verifies_the_result() {
        let dir = tempfile::tempdir().unwrap();
        let launcher = dir.path().join("qudiks");
        std::fs::write(
            &launcher,
            r#"#!/bin/sh
case "$1" in
  --version) echo "codex-cli $(cat "$0.version")" ;;
  update) echo 0.0.15 > "$0.version" ;;
  *) exit 1 ;;
esac
"#,
        )
        .unwrap();
        silt_os::make_executable(&launcher).unwrap();
        std::fs::write(launcher.with_extension("version"), "0.0.9").unwrap();
        let all = updaters();
        let updater = &all["qudiks-acp"];
        let before = updater.version(&launcher, dir.path()).await.unwrap();
        let status = updater.offer(launcher.clone(), before.clone(), Version::new(0, 0, 15), None);
        let AgentUpdateStatus::Available { offer: confirmed } = status.clone() else { panic!("expected an offer") };
        let mut stale = confirmed.clone();
        stale.latest = "0.0.14".into();
        assert!(updater.install_confirmed(status.clone(), stale, dir.path()).await.is_err());
        assert_eq!(updater.version(&launcher, dir.path()).await.unwrap(), before);
        assert_eq!(updater.install_confirmed(status, confirmed, dir.path()).await.unwrap(), "0.0.15");
        let unchanged = AgentUpdateOffer {
            agent: "qudiks-acp".into(),
            launcher,
            installed: Some("0.0.15".into()),
            latest: "0.0.16".into(),
            channel: None,
        };
        assert!(
            updater
                .install_confirmed(AgentUpdateStatus::Available { offer: unchanged.clone() }, unchanged, dir.path())
                .await
                .is_err()
        );
    }
}
