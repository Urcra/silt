use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use semver::Version;
use serde::Deserialize;
use silt_acp::registry::{
    ANTIGRAVITY_AGENT, CLAUDE_AGENT, CODEX_AGENT, CliSource, CliVersionCheck, MAJOR_CLIS, QUDIKS_AGENT, checked_cli_range,
    cli_source, parse_cli_version, probe_cli_version,
};
use tokio::process::Command;
use tokio::sync::Mutex;

use crate::core::CoreError;
use crate::protocol::{
    AgentCliEntry, AgentCliSettingsView, AgentCliSource, AgentCliVersionState, AgentUpdateOffer, AgentUpdateStatus,
};

const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const AGY_MANIFESTS: &str = "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests";
const MAX_STDERR_LINES: usize = 6;
const MAX_STDERR_CHARS: usize = 600;
const CLAUDE_DISABLE_VARS: [&str; 3] = ["DISABLE_AUTOUPDATER", "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "DISABLE_UPDATES"];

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
        // Only offer updates when this agent actually runs the installed CLI (ADR 0233).
        if cli_source(self.agent, data_dir) != CliSource::Installed {
            return Ok(AgentUpdateStatus::Unsupported);
        }
        let Some(launcher) = self.launcher(data_dir) else {
            return Ok(AgentUpdateStatus::Unsupported);
        };
        let channel = if self.cli == "claude" {
            let dir =
                silt_agents::claude::config_dir().ok_or_else(|| CoreError::Invalid("Cannot locate Claude settings.".into()))?;
            let settings = read_claude_settings(&dir.join("settings.json"))?;
            if claude_updates_disabled(&settings) {
                return Ok(AgentUpdateStatus::Unsupported);
            }
            Some(claude_channel(&settings)?)
        } else {
            None
        };
        let installed = self.version(&launcher, data_dir).await?;
        // Never offer an update beyond the highest version Silt checked (ADR 0233).
        let checked_max = checked_cli_range(self.agent).map(|range| range.max);
        if checked_max.as_ref().is_some_and(|max| !max.cmp_precedence(&installed).is_gt()) {
            return Ok(AgentUpdateStatus::Current);
        }
        let mut cached = self.latest.lock().await;
        let latest = match &*cached {
            Some((at, source, latest)) if !refresh && *source == channel && at.elapsed() < CHECK_INTERVAL => latest.clone(),
            _ => {
                let latest = self.release(channel.as_deref()).await?;
                *cached = Some((Instant::now(), channel.clone(), latest.clone()));
                latest
            }
        };
        let target = match checked_max {
            Some(max) if latest.cmp_precedence(&max).is_gt() => max,
            _ => latest,
        };
        Ok(self.offer(launcher, installed, target, channel))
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
            // The upstream command installs the latest release. Recheck both ends of the offer before running it.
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
            "claude" if env_disables_claude_updates() || !native_claude(&launcher) => None,
            "codex" if !native_codex(&launcher) => None,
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
        let expected = parse_version(&offer.latest)?;
        self.run(&offer.launcher, data_dir, "update", Duration::from_secs(300)).await?;
        let installed = self.version(&offer.launcher, data_dir).await?;
        if installed.cmp_precedence(&expected).is_lt() {
            return Err(CoreError::Invalid(format!(
                "Expected {} {} or newer, but the launcher reports {installed}.",
                self.cli, offer.latest
            )));
        }
        Ok(installed.to_string())
    }

    async fn version(&self, launcher: &Path, data_dir: &Path) -> Result<Version, CoreError> {
        let output = self.run(launcher, data_dir, "--version", Duration::from_secs(5)).await?;
        self.parse_installed(&String::from_utf8_lossy(&output))
    }

    fn parse_installed(&self, text: &str) -> Result<Version, CoreError> {
        parse_cli_version(self.cli, text)
            .ok_or_else(|| CoreError::Invalid(format!("Could not read the installed {} version.", self.cli)))
    }

    async fn run(&self, launcher: &Path, data_dir: &Path, arg: &str, limit: Duration) -> Result<Vec<u8>, CoreError> {
        let mut command = Command::new(launcher);
        command
            .arg(arg)
            .current_dir(data_dir)
            .env_clear()
            .envs(silt_acp::registry::agent_environment(self.agent, data_dir))
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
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
            let detail = tail_stderr(&output.stderr);
            let message = if detail.is_empty() {
                format!("`{} {arg}` failed ({}). Check the installation and retry.", self.cli, output.status)
            } else {
                format!("`{} {arg}` failed ({}):\n{detail}", self.cli, output.status)
            };
            return Err(CoreError::Invalid(message));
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

/// Inspects every major agent's Bundled/Installed setting and its CLI on PATH (ADR 0233).
pub(crate) async fn cli_settings_view(data_dir: PathBuf) -> Result<AgentCliSettingsView, CoreError> {
    let programs = silt_os::Programs::on(&silt_os::linux_path(&silt_os::program_path()));
    let mut entries = Vec::with_capacity(MAJOR_CLIS.len());
    for major in MAJOR_CLIS {
        let source = match cli_source(major.agent_id, &data_dir) {
            CliSource::Bundled => AgentCliSource::Bundled,
            CliSource::Installed => AgentCliSource::Installed,
        };
        let range = checked_cli_range(major.agent_id);
        let installed_path = programs.find(major.cli);
        let version_state = match installed_path.as_deref() {
            None => AgentCliVersionState::NotFound,
            Some(path) => match probe_cli_version(major.agent_id, major.cli, path, &data_dir).await {
                None => AgentCliVersionState::Unknown,
                Some(version) => match range.as_ref().map(|r| r.check(&version)) {
                    Some(CliVersionCheck::BelowMin { installed, min }) => {
                        AgentCliVersionState::BelowMin { version: installed.to_string(), min: min.to_string() }
                    }
                    Some(CliVersionCheck::AboveMax { installed, max }) => {
                        AgentCliVersionState::AboveMax { version: installed.to_string(), max: max.to_string() }
                    }
                    Some(CliVersionCheck::Checked) | None => AgentCliVersionState::Checked { version: version.to_string() },
                },
            },
        };
        entries.push(AgentCliEntry {
            agent: major.agent_id.to_owned(),
            name: major.name.to_owned(),
            cli: major.cli.to_owned(),
            source,
            has_bundled: major.has_bundled,
            min_checked: range.as_ref().map(|r| r.min.to_string()),
            max_checked: range.as_ref().map(|r| r.max.to_string()),
            installed_path,
            version_state,
        });
    }
    Ok(AgentCliSettingsView { agents: entries })
}

/// Returns the major agents currently in Installed mode whose CLI on PATH is newer than Silt checked.
pub(crate) async fn unchecked_installed_agents(data_dir: PathBuf) -> Vec<String> {
    let Ok(view) = cli_settings_view(data_dir).await else {
        return Vec::new();
    };
    view.agents
        .into_iter()
        .filter(|entry| {
            entry.source == AgentCliSource::Installed && matches!(entry.version_state, AgentCliVersionState::AboveMax { .. })
        })
        .map(|entry| entry.agent)
        .collect()
}

pub(crate) fn set_cli_source(data_dir: &Path, agent: &str, source: AgentCliSource) -> Result<(), CoreError> {
    let Some(major) = silt_acp::registry::major_cli(agent) else {
        return Err(CoreError::Invalid(format!("Unknown agent CLI setting: {agent}.")));
    };
    if !major.has_bundled && source == AgentCliSource::Bundled {
        return Err(CoreError::Invalid(format!("{} has no bundled build and always uses its installed CLI.", major.name)));
    }
    let mut sources = silt_acp::registry::cli_sources(data_dir);
    let value = match source {
        AgentCliSource::Bundled => CliSource::Bundled,
        AgentCliSource::Installed => CliSource::Installed,
    };
    sources.insert(agent.to_owned(), value);
    silt_acp::registry::save_cli_sources(data_dir, &sources)?;
    Ok(())
}

fn tail_stderr(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text.lines().map(str::trim_end).filter(|line| !line.trim().is_empty()).collect();
    let start = lines.len().saturating_sub(MAX_STDERR_LINES);
    let joined = lines[start..].join("\n");
    if joined.chars().count() <= MAX_STDERR_CHARS {
        return joined;
    }
    let skip = joined.chars().count() - MAX_STDERR_CHARS;
    let tail: String = joined.chars().skip(skip).collect();
    format!("…{tail}")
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

fn native_codex(launcher: &Path) -> bool {
    // Homebrew, npm and Cargo own their copies. Codex's standalone installer
    // unpacks releases under packages/standalone/releases/<release>/bin/codex[.exe].
    let Ok(target) = silt_os::canonicalize(launcher) else { return false };
    let Some(bin) = target.parent() else { return false };
    let Some(release) = bin.parent() else { return false };
    let Some(releases) = release.parent() else { return false };
    let Some(standalone) = releases.parent() else { return false };
    bin.file_name().is_some_and(|name| name == "bin")
        && releases.file_name().is_some_and(|name| name == "releases")
        && standalone.ends_with("packages/standalone")
}

#[derive(Deserialize, Default)]
struct ClaudeSettings {
    #[serde(rename = "autoUpdatesChannel")]
    channel: Option<String>,
    #[serde(default)]
    env: HashMap<String, serde_json::Value>,
}

fn read_claude_settings(settings: &Path) -> Result<ClaudeSettings, CoreError> {
    let bytes = match std::fs::read(settings) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(ClaudeSettings::default()),
        Err(error) => return Err(error.into()),
    };
    serde_json::from_slice(&bytes)
        .map_err(|_| CoreError::Invalid("Could not read the update settings in Claude’s settings.json.".into()))
}

fn is_truthy(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty() && !matches!(trimmed.to_ascii_lowercase().as_str(), "0" | "false")
}

fn json_value_truthy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Bool(flag) => *flag,
        serde_json::Value::Number(number) => number.as_i64() != Some(0),
        serde_json::Value::String(text) => is_truthy(text),
        _ => false,
    }
}

fn env_disables_claude_updates() -> bool {
    CLAUDE_DISABLE_VARS.iter().any(|name| std::env::var(name).is_ok_and(|value| is_truthy(&value)))
}

fn claude_updates_disabled(settings: &ClaudeSettings) -> bool {
    env_disables_claude_updates() || CLAUDE_DISABLE_VARS.iter().any(|name| settings.env.get(*name).is_some_and(json_value_truthy))
}

fn claude_channel(settings: &ClaudeSettings) -> Result<String, CoreError> {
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
    fn leaves_package_managed_claude_and_codex_to_their_package_managers() {
        let dir = tempfile::tempdir().unwrap();
        for (file, native) in [
            ("claude/versions/2.1.336", true),
            ("node_modules/claude-code/cli.js", false),
            ("Caskroom/claude-code/2.1.336/claude", false),
        ] {
            let target = dir.path().join(file);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(&target, "").unwrap();
            assert_eq!(native_claude(&target), native, "{file}");
        }
        for (file, native) in [
            (".codex/packages/standalone/releases/0.172.0-x86_64-unknown-linux-musl/bin/codex", true),
            ("node_modules/@openai/codex/bin/codex.js", false),
            ("Caskroom/codex/0.172.0/codex", false),
            (".cargo/bin/codex", false),
        ] {
            let target = dir.path().join(file);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(&target, "").unwrap();
            assert_eq!(native_codex(&target), native, "{file}");
        }
    }

    #[test]
    fn reads_each_native_version_and_respects_claudes_channel_and_disable_env() {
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
        let empty = read_claude_settings(&path).unwrap();
        assert_eq!(claude_channel(&empty).unwrap(), "latest");
        assert!(!claude_updates_disabled(&empty));

        std::fs::write(&path, r#"{"autoUpdatesChannel":"stable","env":{"DISABLE_AUTOUPDATER":"1"}}"#).unwrap();
        let stable = read_claude_settings(&path).unwrap();
        assert_eq!(claude_channel(&stable).unwrap(), "stable");
        assert!(claude_updates_disabled(&stable));

        std::fs::write(&path, r#"{"env":{"DISABLE_AUTOUPDATER":"0","CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC":"false"}}"#)
            .unwrap();
        assert!(!claude_updates_disabled(&read_claude_settings(&path).unwrap()));

        std::fs::write(&path, r#"{"env":{"CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC":"1"}}"#).unwrap();
        assert!(claude_updates_disabled(&read_claude_settings(&path).unwrap()));

        std::fs::write(&path, r#"{"autoUpdatesChannel":"other"}"#).unwrap();
        assert!(claude_channel(&read_claude_settings(&path).unwrap()).is_err());
    }

    #[tokio::test]
    async fn bundled_mode_offers_no_cli_update_and_qudiks_cannot_switch_to_bundled() {
        let dir = tempfile::tempdir().unwrap();
        let all = updaters();
        assert_eq!(all[CLAUDE_AGENT].clone().check(dir.path().to_path_buf()).await.unwrap(), AgentUpdateStatus::Unsupported);
        assert_eq!(all[CODEX_AGENT].clone().check(dir.path().to_path_buf()).await.unwrap(), AgentUpdateStatus::Unsupported);
        assert!(set_cli_source(dir.path(), QUDIKS_AGENT, AgentCliSource::Bundled).is_err());
        set_cli_source(dir.path(), CLAUDE_AGENT, AgentCliSource::Installed).unwrap();
        assert_eq!(cli_source(CLAUDE_AGENT, dir.path()), CliSource::Installed);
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
    async fn runs_only_the_reviewed_launcher_accepts_newer_versions_and_keeps_stderr_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let launcher = dir.path().join("qudiks");
        std::fs::write(
            &launcher,
            r#"#!/bin/sh
case "$1" in
  --version) echo "codex-cli $(cat "$0.version")" ;;
  update)
    if [ -f "$0.fail" ]; then
      echo "download error: 503 service unavailable" >&2
      exit 1
    fi
    cat "$0.next" > "$0.version"
    ;;
  *) exit 1 ;;
esac
"#,
        )
        .unwrap();
        silt_os::make_executable(&launcher).unwrap();
        std::fs::write(launcher.with_extension("version"), "0.0.9").unwrap();
        std::fs::write(launcher.with_extension("next"), "0.0.15").unwrap();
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

        // A version newer than the offered release still succeeds (e.g. a release landed mid-update).
        std::fs::write(launcher.with_extension("next"), "0.0.17").unwrap();
        let newer = AgentUpdateOffer {
            agent: "qudiks-acp".into(),
            launcher: launcher.clone(),
            installed: Some("0.0.15".into()),
            latest: "0.0.16".into(),
            channel: None,
        };
        assert_eq!(
            updater.install_confirmed(AgentUpdateStatus::Available { offer: newer.clone() }, newer, dir.path()).await.unwrap(),
            "0.0.17"
        );

        // Staying below the offered version still fails.
        std::fs::write(launcher.with_extension("next"), "0.0.17").unwrap();
        let unchanged = AgentUpdateOffer {
            agent: "qudiks-acp".into(),
            launcher: launcher.clone(),
            installed: Some("0.0.17".into()),
            latest: "0.0.18".into(),
            channel: None,
        };
        assert!(
            updater
                .install_confirmed(AgentUpdateStatus::Available { offer: unchanged.clone() }, unchanged.clone(), dir.path())
                .await
                .is_err()
        );

        // A non-zero exit keeps the tail of stderr in the error message.
        std::fs::write(launcher.with_extension("fail"), "1").unwrap();
        let err = updater
            .install_confirmed(AgentUpdateStatus::Available { offer: unchanged.clone() }, unchanged, dir.path())
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("503 service unavailable"), "expected stderr detail in: {err}");
    }
}
