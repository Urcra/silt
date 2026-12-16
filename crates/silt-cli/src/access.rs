//! `silt access doctor`: whether Silt's sandbox and its gateway work on this
//! machine, and how to fix what doesn't (ADR 0093).

use clap::Subcommand;
use exn::Exn;

use crate::CliError;

#[derive(Debug, Subcommand)]
pub enum AccessCommand {
    /// Check that Silt's sandbox can run here, and say how to fix what can't
    Doctor,
    /// What reached a thread's sandboxes through Silt: plugin calls, grants and what the gateway refused
    Show { thread: String },
    /// Let go of a device relayed to a thread's sandboxes, ending its session
    Release { thread: String, device: String },
    /// Take a folder back from a thread's agents; they lose it when their turn ends
    Unfolder { thread: String, path: String },
}

pub fn run(command: AccessCommand) -> Result<(), Exn<CliError>> {
    match command {
        AccessCommand::Doctor => {
            if doctor() {
                Ok(())
            } else {
                Err(crate::commands::fail("Silt's sandbox can't run here; the checks above say what to fix"))
            }
        }
        AccessCommand::Show { thread } => crate::plugin::access(&thread),
        AccessCommand::Unfolder { thread, path } => {
            let said: String = crate::commands::call(&silt_daemon::protocol::Request::FolderRevoke { thread, path })?;
            println!("{said}");
            Ok(())
        }
        AccessCommand::Release { thread, device } => {
            let said: String = crate::commands::call(&silt_daemon::protocol::Request::ReleaseDevice { thread, device })?;
            println!("{said}");
            Ok(())
        }
    }
}

fn line(ok: bool, said: &str) {
    println!("{} {said}", if ok { "✓" } else { "✗" });
}

/// Whether Silt's sandbox can be made on this machine. Prints each check,
/// and returns false when the sandbox itself can't run, so scripts and the
/// gate can tell a working machine from one that needs fixing.
#[cfg(target_os = "linux")]
fn doctor() -> bool {
    use silt_os::sandbox;
    use silt_workspace::Network;

    let mut ok = true;
    match sandbox::tools(Network::None) {
        Ok(tools) => {
            line(true, &format!("bubblewrap: {}", tools.bwrap.display()));
            match sandbox::check(&tools) {
                Ok(()) => line(true, "a sandbox can be made here"),
                Err(error) => {
                    line(false, &error.to_string());
                    ok = false;
                }
            }
            match &tools.pasta {
                Some(pasta) => line(true, &format!("pasta, for full internet: {}", pasta.display())),
                None => line(false, "no pasta: full internet needs it (the `passt` package); other networks work without it"),
            }
        }
        Err(error) => {
            line(false, &error.to_string());
            ok = false;
        }
    }
    let restricted =
        std::fs::read_to_string("/proc/sys/kernel/apparmor_restrict_unprivileged_userns").is_ok_and(|value| value.trim() == "1");
    if restricted {
        println!(
            "! AppArmor restricts user namespaces here (Ubuntu 24.04 and later). If the sandbox can't be made, install bubblewrap's profile once, as root:\n    sudo cp /usr/share/apparmor/extra-profiles/bwrap-userns-restrict /etc/apparmor.d/ && sudo systemctl reload apparmor"
        );
    }
    if rustix::process::getuid().is_root() {
        println!(
            "! Silt runs as root: in some containers pasta then can't lock full internet down, and a workspace needs another network"
        );
    }
    computer_use();
    credentials();
    ok
}

/// What computer use finds on this machine (ADR 0161). It doesn't decide
/// the doctor's answer: a machine without it still runs agents.
#[cfg(target_os = "linux")]
fn computer_use() {
    use silt_os::session::{Session, SessionEnv};

    println!("Computer use:");
    for need in silt_daemon::computer::needs() {
        line(need.met, &need.said);
    }
    let env = SessionEnv::of_process();
    let reached = "as this terminal sees it; Silt's daemon reaches the session it was started in";
    match env.session() {
        Session::Wayland => {
            line(true, &format!("your own desktop: a Wayland session, driven through its portal (xdg-desktop-portal), {reached}"))
        }
        Session::X11(display) => {
            line(true, &format!("your own desktop: X11 on {}, {reached}", display.to_string_lossy()));
        }
        Session::Wslg(display) => println!(
            "! your own desktop: WSLg's display {}, which shows Linux programs' windows only; Windows' own apps need Silt's Windows build",
            display.to_string_lossy()
        ),
        Session::None => println!("! your own desktop: {}", env.why_none()),
    }
}

#[cfg(target_os = "macos")]
fn doctor() -> bool {
    let ok = match silt_os::seatbelt::check() {
        Ok(()) => {
            println!("✓ Seatbelt (sandbox-exec) applies a profile here");
            true
        }
        Err(error) => {
            println!(
                "✗ Seatbelt can't apply a profile here: {error}. Inside another sandbox, an agent's own included, it can't nest; run Silt outside it"
            );
            false
        }
    };
    println!(
        "! On macOS full internet goes through Silt's gateway, as HTTP(S) only, and agents' own sandboxes can't run inside Silt's"
    );
    credentials();
    ok
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn doctor() -> bool {
    println!(
        "Silt's own sandbox runs on Linux and macOS; here, agents don't start in a workspace that runs them in it, and the agent's own sandbox is what a workspace can require."
    );
    credentials();
    true
}

fn credentials() {
    let data = silt_daemon::paths::data_dir();
    let all = silt_daemon::credentials::load(&data);
    let mut workspaces: Vec<&str> = all.iter().map(|stored| stored.workspace.as_str()).collect();
    workspaces.dedup();
    for workspace in workspaces {
        let (_, _, missing) = silt_daemon::credentials::resolve(&data, workspace, &|_| false);
        for stored in all.iter().filter(|stored| stored.workspace == workspace) {
            if missing.contains(&stored.name) {
                line(
                    false,
                    &format!("credential {}: its secret can't be had (the keyring, or its command, gave nothing)", stored.name),
                );
            } else {
                line(true, &format!("credential {} for {} in {workspace}", stored.name, stored.host));
            }
        }
    }
    for handed in silt_daemon::handed::load(&data) {
        let unhad = handed
            .files
            .iter()
            .enumerate()
            .find(|(index, file)| silt_daemon::handed::content(&handed.name, *index, &file.source).is_none());
        match unhad {
            Some((_, file)) => line(
                false,
                &format!("credential {}: {} can't be had (the keyring, or its command, gave nothing)", handed.name, file.at),
            ),
            None if cfg!(target_os = "macos") => line(
                false,
                &format!(
                    "credential {}: macOS's sandbox can't hand files to the agent yet, so its runs don't get it",
                    handed.name
                ),
            ),
            None => {
                line(true, &format!("credential {} handed to the agent in {}: the agent holds it", handed.name, handed.workspace))
            }
        }
    }
}
