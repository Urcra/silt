//! Credentials a person hands the agent (ADR 0170): files, such as a lab's
//! shared SSH key, that a workspace's sandboxed runs hold themselves, unlike
//! the gateway's credentials, which they only see a placeholder of. Kept per
//! machine: which workspace each is for and where in the sandbox its files
//! go, in `handed.json`; their contents in the system's keyring, or from a
//! command run on this machine as a run starts. Each run gets its own copy,
//! outside the checkout and the home folder, removed when the run ends.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::CoreError;
use crate::credentials::Source;

const FILE: &str = "handed.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandedCredential {
    /// Its name, unique on this machine among every credential.
    pub name: String,
    /// The workspace whose agents hold it.
    pub workspace: String,
    pub files: Vec<HandedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandedFile {
    /// Where it is in the sandbox, `~/` being the home folder.
    pub at: String,
    pub source: Source,
}

pub fn load(data_dir: &Path) -> Vec<HandedCredential> {
    std::fs::read(data_dir.join(FILE)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

pub fn save(data_dir: &Path, all: &[HandedCredential]) -> Result<(), CoreError> {
    let bytes = serde_json::to_vec_pretty(all).map_err(|error| CoreError::Invalid(error.to_string()))?;
    silt_os::write_private(&data_dir.join(FILE), &bytes)?;
    Ok(())
}

/// Each file its own entry, as the keyring holds text.
fn keyring_name(name: &str, index: usize) -> String {
    format!("handed:{name}:{index}")
}

/// Keeps the `index`th file of `name` in the keyring, or forgets it.
pub fn set_content(name: &str, index: usize, content: Option<&[u8]>) -> Result<(), CoreError> {
    let encoded = content.map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes));
    silt_os::set_secret(&keyring_name(name, index), encoded.as_deref())
        .map_err(|error| CoreError::Invalid(format!("the keyring refused it: {error}")))
}

/// What the `index`th file of `name` holds; `None` when it can't be had.
pub fn content(name: &str, index: usize, source: &Source) -> Option<Vec<u8>> {
    let bytes = match source {
        Source::Keyring => {
            let encoded = silt_os::secret(&keyring_name(name, index)).ok().flatten()?;
            base64::engine::general_purpose::STANDARD.decode(encoded).ok()?
        }
        // Kept as printed: a key without its last newline is refused.
        Source::Command { argv } => {
            let (program, args) = argv.split_first()?;
            let output = std::process::Command::new(program).args(args).stdin(std::process::Stdio::null()).output().ok()?;
            output.status.success().then_some(output.stdout)?
        }
    };
    (!bytes.is_empty()).then_some(bytes)
}

/// The run's copies of what's handed to its agent, removed when dropped:
/// when the run ends, as its sandbox holds them from its start.
#[derive(Debug, Default)]
pub struct Copies(Option<PathBuf>);

impl Drop for Copies {
    fn drop(&mut self) {
        if let Some(dir) = &self.0 {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// What's handed to a run's agent.
#[derive(Debug, Default)]
pub struct Placed {
    pub files: Vec<silt_workspace::HandedFile>,
    pub copies: Copies,
    /// The credentials whose files couldn't all be had, by name.
    pub missing: Vec<String>,
    /// Why each left out for another reason was.
    pub refused: Vec<String>,
}

/// What's said of a credential the rules expect handed to the agent and
/// this machine doesn't have, with how to add it.
pub fn expected_note(name: &str, about: &str, workspace: &str) -> String {
    format!(
        "the workspace's rules expect the credential {name} handed to the agent ({about}); `silt credential hand {name} --workspace {workspace} --file <path in the sandbox>=<file>` adds it"
    )
}

/// Where a run's copies go: the runtime folder, in memory on most systems,
/// so a run that dies leaves nothing on disk; never where the sandbox looks.
fn copies_dir(data_dir: &Path, scratch: &Path) -> PathBuf {
    let run = scratch.file_name().map_or_else(|| "run".into(), std::ffi::OsStr::to_os_string);
    #[cfg(unix)]
    let root = {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|dir| !dir.is_empty())
            .map_or_else(|| std::env::temp_dir().join(format!("silt-{}", silt_os::uid())), PathBuf::from);
        runtime.join(format!("silt-handed-{:016x}", crate::paths::fnv1a(data_dir.as_os_str().as_encoded_bytes())))
    };
    #[cfg(not(unix))]
    let root = data_dir.join("handed");
    root.join(run)
}

/// Writes the run's copies of what's handed to `workspace`'s agents, each
/// for this user alone, and says where each goes in the sandbox.
pub fn place(data_dir: &Path, workspace: &str, scratch: &Path, home: Option<&Path>) -> Result<Placed, CoreError> {
    let mine: Vec<HandedCredential> = load(data_dir).into_iter().filter(|handed| handed.workspace == workspace).collect();
    let mut placed = Placed::default();
    if mine.is_empty() {
        return Ok(placed);
    }
    let dir = copies_dir(data_dir, scratch);
    // A run's earlier copies, from a run that didn't end cleanly, go first.
    if dir.symlink_metadata().is_ok() {
        std::fs::remove_dir_all(&dir)?;
    }
    if let Some(parent) = dir.parent() {
        silt_os::make_private_dir(parent)?;
    }
    silt_os::make_private_dir(&dir)?;
    placed.copies = Copies(Some(dir.clone()));
    for handed in mine {
        let at: Result<Vec<PathBuf>, String> =
            handed.files.iter().map(|file| silt_workspace::handed_at(&file.at, home)).collect();
        let at = match at {
            Ok(at) => at,
            Err(why) => {
                placed.refused.push(format!("{} isn't handed to the agent: {why}", handed.name));
                continue;
            }
        };
        let contents: Option<Vec<Vec<u8>>> =
            handed.files.iter().enumerate().map(|(index, file)| content(&handed.name, index, &file.source)).collect();
        let Some(contents) = contents else {
            placed.missing.push(handed.name.clone());
            continue;
        };
        for (index, (at, content)) in at.into_iter().zip(contents).enumerate() {
            let source = dir.join(format!("{}-{index}", handed.name));
            silt_os::write_private(&source, &content)?;
            placed.files.push(silt_workspace::HandedFile { credential: handed.name.clone(), at, source });
        }
    }
    Ok(placed)
}

/// A credential handed to a workspace's agents, as shown: the agent holds
/// it, where a gateway credential's agent sees only a placeholder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct HandedView {
    pub name: String,
    /// The workspace's id.
    pub workspace: String,
    /// Where each of its files is in the sandbox.
    pub at: Vec<String>,
    /// Where each file's content comes from: `the keyring`, or the command
    /// that prints it.
    pub from: Vec<String>,
    /// What the workspace's rules say it is, when they expect it.
    pub expected: Option<String>,
    /// Why runs don't get it, when they don't.
    pub refused: Option<String>,
}

/// A credential a workspace's rules expect handed to its agents that this
/// machine doesn't have.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ExpectedView {
    pub workspace: String,
    pub name: String,
    /// What the rules say it is and where to get it.
    pub about: String,
}

pub fn source_text(source: &Source) -> String {
    match source {
        Source::Keyring => "the keyring".to_owned(),
        Source::Command { argv } => format!("`{}`", argv.join(" ")),
    }
}

/// What's handed to `workspace`'s agents under `reach`, its rules, and what
/// those rules expect that isn't.
pub fn shown(all: &[HandedCredential], workspace: &str, reach: &silt_workspace::Reach) -> (Vec<HandedView>, Vec<ExpectedView>) {
    let refused = silt_workspace::handed_refusal(reach);
    let mine: Vec<&HandedCredential> = all.iter().filter(|handed| handed.workspace == workspace).collect();
    let views = mine
        .iter()
        .map(|handed| HandedView {
            name: handed.name.clone(),
            workspace: handed.workspace.clone(),
            at: handed.files.iter().map(|file| file.at.clone()).collect(),
            from: handed.files.iter().map(|file| source_text(&file.source)).collect(),
            expected: reach.expect_handed.get(&handed.name).cloned(),
            refused: refused.map(str::to_owned),
        })
        .collect();
    let present: Vec<&str> = mine.iter().map(|handed| handed.name.as_str()).collect();
    let expected = reach
        .missing_handed(&present)
        .into_iter()
        .map(|(name, about)| ExpectedView { workspace: workspace.to_owned(), name: name.to_owned(), about: about.to_owned() })
        .collect();
    (views, expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lab(workspace: &str) -> HandedCredential {
        HandedCredential {
            name: "cc-lab-ssh".into(),
            workspace: workspace.into(),
            files: vec![
                HandedFile {
                    at: "~/.ssh/id_ed25519".into(),
                    source: Source::Command { argv: vec!["printf".into(), "lab key\\n".into()] },
                },
                HandedFile {
                    at: "~/.ssh/config".into(),
                    source: Source::Command { argv: vec!["printf".into(), "Port 1022\\n".into()] },
                },
            ],
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_runs_copies_are_its_own_and_gone_when_it_ends() {
        use std::os::unix::fs::PermissionsExt as _;

        let data = tempfile::tempdir().unwrap();
        save(data.path(), &[lab("cc"), HandedCredential { name: "elsewhere".into(), ..lab("personal") }]).unwrap();
        let scratch = data.path().join("runs").join("t1-1");
        let placed = place(data.path(), "cc", &scratch, Some(Path::new("/home/ana"))).unwrap();
        assert!(placed.missing.is_empty());
        let at: Vec<&Path> = placed.files.iter().map(|file| file.at.as_path()).collect();
        assert_eq!(at, [Path::new("/home/ana/.ssh/id_ed25519"), Path::new("/home/ana/.ssh/config")], "its own workspace's only");
        let key = placed.files[0].source.clone();
        assert_eq!(std::fs::read(&key).unwrap(), b"lab key\n", "as printed, its last newline kept");
        assert_eq!(std::fs::metadata(&key).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(!key.starts_with(data.path()) && !key.starts_with(&scratch), "never where the sandbox looks");
        drop(placed);
        assert!(!key.exists(), "gone when the run ends");
    }

    #[test]
    fn a_credential_with_a_file_that_cant_be_had_is_missing_whole() {
        let data = tempfile::tempdir().unwrap();
        let mut broken = lab("cc");
        broken.files[1].source = Source::Command { argv: vec!["false".into()] };
        save(data.path(), &[broken]).unwrap();
        let placed = place(data.path(), "cc", &data.path().join("runs").join("t1-2"), Some(Path::new("/home/ana"))).unwrap();
        assert_eq!(placed.missing, ["cc-lab-ssh"]);
        assert!(placed.files.is_empty());
    }
}
