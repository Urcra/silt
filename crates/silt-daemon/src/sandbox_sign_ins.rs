//! The config folder an agent gets in Silt's sandbox, where it signs in for
//! itself through its own flow: its stored sign-in elsewhere stays hidden,
//! and Silt never reads, keeps or adds the one made here (ADR 0215).
//!
//! The folder holds the agent's own sign-in and links to everything else in
//! the person's folder for it, so the run keeps their settings, plugins and
//! sessions.

use std::io;
use std::path::{Path, PathBuf};

use silt_agents::Agent;

const DIR: &str = "sandbox-sign-ins";

/// Where an older Silt kept a token `claude setup-token` printed (ADR 0167).
const KEPT: &str = "kept-sign-ins";

/// What stays the folder's own rather than a link to the person's: the
/// sign-in itself and the locks its writes take.
fn own(name: &str) -> bool {
    name == ".credentials.json" || name == ".claude.json" || name.ends_with(".lock")
}

/// The folder `agent` gets in the sandbox, and the variable naming it, when
/// it can keep a sign-in in a folder of its own: one per account, as each
/// signs in for itself (ADR 0230).
pub(crate) fn folder(data_dir: &Path, agent: &dyn Agent, account: Option<&str>) -> Option<(&'static str, PathBuf)> {
    let name = match account.filter(|account| *account != silt_workspace::DEFAULT_ACCOUNT) {
        Some(account) => format!("{}@{account}", agent.id()),
        None => agent.id().to_owned(),
    };
    Some((agent.own_config()?, data_dir.join(DIR).join(name)))
}

/// Makes `folder`, linking it to what `person` holds but its own sign-in.
/// A link already there is left, and so is anything the agent made itself.
pub(crate) fn prepare(folder: &Path, person: &Path) -> io::Result<()> {
    std::fs::create_dir_all(folder)?;
    // Where its sessions go: capture and resuming read them from the
    // person's folder.
    std::fs::create_dir_all(person.join("projects"))?;
    for entry in std::fs::read_dir(person)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_str().is_some_and(own) {
            continue;
        }
        let link = folder.join(&name);
        if link.symlink_metadata().is_err() {
            silt_os::link(&entry.path(), &link)?;
        }
    }
    Ok(())
}

/// The sign-in file in the agent's folder, which the agent is told not to
/// read: Silt never reads it.
pub(crate) fn sign_in_file(agent: &dyn Agent, folder: &Path, home: &Path) -> Vec<PathBuf> {
    let Some(variable) = agent.own_config() else { return Vec::new() };
    let value = folder.to_string_lossy().into_owned();
    agent.sign_in(home, &|name| (name == variable).then(|| value.clone()))
}

/// Removes the tokens an older Silt kept for its sandbox, noting for each
/// agent that its card says why it asks again. The agents it removed one for.
pub(crate) fn forget_kept(data_dir: &Path) -> Vec<String> {
    let kept = data_dir.join(KEPT);
    let Ok(entries) = std::fs::read_dir(&kept) else { return Vec::new() };
    let mut removed = Vec::new();
    for entry in entries.flatten() {
        let agent = entry.file_name().to_string_lossy().into_owned();
        if std::fs::remove_file(entry.path()).is_ok() {
            let note = asked_again_note(data_dir, &agent);
            if let Some(dir) = note.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(note, "");
            removed.push(agent);
        }
    }
    let _ = std::fs::remove_dir(kept);
    removed
}

/// Beside the folder, never in it, so the sandbox doesn't see it.
fn asked_again_note(data_dir: &Path, agent: &str) -> PathBuf {
    data_dir.join(DIR).join(format!("{agent}.asked-again"))
}

/// Whether `agent` is asked to sign in again because Silt removed the token
/// it kept for it.
pub(crate) fn asked_again(data_dir: &Path, agent: &str) -> bool {
    asked_again_note(data_dir, agent).exists()
}

/// `agent` signed in again: its card no longer says why.
pub(crate) fn signed_in_again(data_dir: &Path, agent: &str) {
    let _ = std::fs::remove_file(asked_again_note(data_dir, agent));
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn claude() -> &'static dyn Agent {
        silt_agents::AGENTS.iter().copied().find(|agent| agent.own_config().is_some()).unwrap()
    }

    #[test]
    fn the_folder_links_the_person_s_but_keeps_its_own_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let person = dir.path().join("home/.claude");
        std::fs::create_dir_all(person.join("plugins")).unwrap();
        for file in ["settings.json", ".credentials.json", ".credentials.json.lock"] {
            std::fs::write(person.join(file), "{}").unwrap();
        }
        let (variable, folder) = folder(&dir.path().join("data"), claude(), None).unwrap();
        assert_eq!(variable, "CLAUDE_CONFIG_DIR");
        prepare(&folder, &person).unwrap();
        prepare(&folder, &person).unwrap();
        for name in ["settings.json", "plugins", "projects"] {
            assert_eq!(std::fs::read_link(folder.join(name)).unwrap(), person.join(name), "{name}");
        }
        assert!(folder.join(".credentials.json").symlink_metadata().is_err(), "the person's sign-in isn't linked");
        assert!(folder.join(".credentials.json.lock").symlink_metadata().is_err());
        assert_eq!(sign_in_file(claude(), &folder, dir.path()), [folder.join(".credentials.json")]);
    }

    #[test]
    fn an_agent_with_no_folder_of_its_own_gets_none() {
        let other = silt_agents::AGENTS.iter().copied().find(|agent| agent.own_config().is_none()).unwrap();
        assert_eq!(folder(Path::new("/data"), other, None), None);
        assert!(sign_in_file(other, Path::new("/data/x"), Path::new("/home")).is_empty());
    }

    #[test]
    fn a_kept_token_is_removed_once_and_the_agent_asked_again() {
        let data = tempfile::tempdir().unwrap();
        assert!(forget_kept(data.path()).is_empty());
        std::fs::create_dir_all(data.path().join(KEPT)).unwrap();
        std::fs::write(data.path().join(KEPT).join("claude"), "sk-ant-oat01-old").unwrap();
        assert_eq!(forget_kept(data.path()), ["claude"]);
        assert!(!data.path().join(KEPT).exists());
        assert!(asked_again(data.path(), "claude"));
        signed_in_again(data.path(), "claude");
        assert!(!asked_again(data.path(), "claude"));
        assert!(forget_kept(data.path()).is_empty());
    }
}
