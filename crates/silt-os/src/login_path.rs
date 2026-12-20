//! The `PATH` the person's terminal has, for a `silt` started without it.
//!
//! macOS starts whatever Finder, the Dock or launchd opens with launchd's
//! bare `PATH`, and a command run over SSH gets little more, so a daemon
//! started either way found none of the agent CLIs installed by Homebrew,
//! nvm or npm, and an agent found by its full path couldn't run its
//! `#!/usr/bin/env node`. Elsewhere a desktop session hands its apps the
//! session's own `PATH`.

#[cfg(any(target_os = "macos", test))]
use std::ffi::{OsStr, OsString};
#[cfg(any(target_os = "macos", test))]
use std::path::Path;

/// Every login shell on macOS runs `path_helper` (`/etc/zprofile`,
/// `/etc/profile`), whose `/etc/paths` starts with it; launchd's `PATH`, and
/// a command run over SSH without a login shell, lack it.
#[cfg(any(target_os = "macos", test))]
const LOGIN_MARK: &str = "/usr/local/bin";

/// Brackets the `PATH` a shell prints, apart from whatever its profile prints.
#[cfg(any(target_os = "macos", test))]
const MARKER: &str = "__silt_login_path__";

/// Gives this process the login shell's `PATH`, ahead of its own, when its
/// own didn't come from a login shell. Call it first thing in `main`, before
/// any other thread starts: it changes the process's environment.
pub fn adopt() {
    #[cfg(target_os = "macos")]
    {
        let current = std::env::var_os("PATH").unwrap_or_default();
        if !lacks_login_path(&current) {
            return;
        }
        let Some(login) = from_shell(std::time::Duration::from_secs(5)) else { return };
        let merged = crate::with_dirs(OsStr::new(&login), std::env::split_paths(&current).collect());
        #[expect(unsafe_code, reason = "setting a variable is unsafe while other threads may read the environment")]
        // SAFETY: called first in `main`, before any other thread starts.
        unsafe {
            std::env::set_var("PATH", merged);
        }
    }
}

#[cfg(any(target_os = "macos", test))]
fn lacks_login_path(path: &OsStr) -> bool {
    !std::env::split_paths(path).any(|dir| dir == Path::new(LOGIN_MARK))
}

/// The command printing `PATH` between markers, in `shell`'s own syntax:
/// fish keeps `PATH` as a list.
#[cfg(any(target_os = "macos", test))]
fn printing_path(shell: &str) -> String {
    if shell == "fish" {
        format!("printf '%s%s%s' {MARKER} (string join : $PATH) {MARKER}")
    } else {
        format!("printf '%s%s%s' {MARKER} \"$PATH\" {MARKER}")
    }
}

/// The `PATH` between the markers in a shell's output.
#[cfg(any(target_os = "macos", test))]
fn between_markers(output: &str) -> Option<&str> {
    let (_, rest) = output.split_once(MARKER)?;
    let (path, _) = rest.split_once(MARKER)?;
    (!path.trim().is_empty()).then_some(path)
}

/// The person's login shell, by name and path: `$SHELL` where it's one Silt
/// can ask, else macOS's default.
#[cfg(any(target_os = "macos", test))]
fn login_shell(shell: Option<OsString>) -> (String, OsString) {
    let known = ["bash", "zsh", "ksh", "dash", "sh", "fish"];
    shell
        .and_then(|shell| {
            let name = Path::new(&shell).file_name()?.to_str()?.to_owned();
            known.contains(&name.as_str()).then_some((name, shell))
        })
        .unwrap_or_else(|| ("zsh".to_owned(), OsString::from("/bin/zsh")))
}

/// The `PATH` the person's login shell sets up, as an interactive one, where
/// nvm and the like usually are; nothing if it takes longer than `wait`.
#[cfg(target_os = "macos")]
fn from_shell(wait: std::time::Duration) -> Option<OsString> {
    use std::io::Read as _;
    use std::process::{Command, Stdio};

    let (name, shell) = login_shell(std::env::var_os("SHELL"));
    let mut child = Command::new(&shell)
        .args(["-l", "-i", "-c", &printing_path(&name)])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let started = std::time::Instant::now();
    while child.try_wait().ok()?.is_none() {
        if started.elapsed() > wait {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let mut output = String::new();
    child.stdout.take()?.read_to_string(&mut output).ok()?;
    between_markers(&output).map(OsString::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_without_path_helpers_entries_lacks_the_login_shells() {
        assert!(lacks_login_path(OsStr::new("/usr/bin:/bin:/usr/sbin:/sbin")), "launchd's");
        assert!(
            lacks_login_path(OsStr::new("/Users/ada/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin")),
            "over SSH, with a profile's additions"
        );
        assert!(lacks_login_path(OsStr::new("")));
        let terminal =
            "/Users/ada/.nvm/versions/node/v26/bin:/opt/homebrew/bin:/usr/local/bin:/System/Cryptexes/App/usr/bin:/usr/bin:/bin";
        assert!(!lacks_login_path(OsStr::new(terminal)));
        assert!(!lacks_login_path(OsStr::new("/usr/local/bin:/usr/bin:/bin")));
    }

    #[test]
    fn the_path_is_read_between_markers_whatever_the_profile_prints() {
        let printed = format!("Welcome!\nnvm: using node v26\n{MARKER}/opt/homebrew/bin:/usr/bin{MARKER}\nbye\n");
        assert_eq!(between_markers(&printed), Some("/opt/homebrew/bin:/usr/bin"));
        assert_eq!(between_markers("no markers here"), None);
        assert_eq!(between_markers(&format!("{MARKER}/usr/bin")), None, "unfinished");
        assert_eq!(between_markers(&format!("{MARKER}{MARKER}")), None, "empty");
    }

    #[test]
    fn the_login_shell_is_one_silt_can_ask_else_macos_default() {
        assert_eq!(login_shell(Some("/opt/homebrew/bin/fish".into())), ("fish".to_owned(), "/opt/homebrew/bin/fish".into()));
        assert_eq!(login_shell(Some("/bin/bash".into())), ("bash".to_owned(), "/bin/bash".into()));
        assert_eq!(login_shell(Some("/usr/bin/nu".into())), ("zsh".to_owned(), "/bin/zsh".into()));
        assert_eq!(login_shell(None), ("zsh".to_owned(), "/bin/zsh".into()));
        assert!(printing_path("fish").contains("string join : $PATH"));
        assert!(printing_path("zsh").contains("\"$PATH\""));
    }

    #[cfg(unix)]
    #[test]
    fn a_real_shell_prints_its_path_between_markers() {
        let output = std::process::Command::new("/bin/sh").args(["-c", &printing_path("sh")]).output().expect("sh runs");
        let printed = String::from_utf8_lossy(&output.stdout);
        let path = between_markers(&printed).expect("the path");
        assert_eq!(OsStr::new(path), std::env::var_os("PATH").unwrap_or_default());
    }
}
