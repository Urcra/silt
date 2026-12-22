//! Accounts, orgs and the server's own administration (ADR 0013):
//! `silt auth`, `silt org`, `silt team`, `silt project` and the
//! `silt server` commands that work on its data dir.

use std::env;
use std::fs;
use std::io::{self, BufRead, IsTerminal};
use std::path::{Path, PathBuf};
use std::time::Duration;

use exn::{Exn, ResultExt};
use silt_daemon::paths;
use silt_daemon::remote::{self, Remote, RemoteConfig};
use silt_proto::{OrgChange, Visibility};
use silt_server::{Admin, Config};

use crate::CliError;
use crate::commands::{call, fail, is_running};

const SERVER_UNIT: &str = include_str!("../../../packaging/systemd/silt-server.service");

fn runtime() -> Result<tokio::runtime::Runtime, Exn<CliError>> {
    tokio::runtime::Runtime::new().or_raise(|| CliError("cannot start the async runtime".into()))
}

pub fn server_data(data: Option<PathBuf>) -> PathBuf {
    data.unwrap_or_else(|| paths::data_dir().join("server"))
}

/// A password from stdin when asked to or when stdin isn't a terminal,
/// else typed without echo.
fn read_password(prompt: &str, from_stdin: bool) -> Result<String, Exn<CliError>> {
    let password = if from_stdin || !io::stdin().is_terminal() {
        let mut line = String::new();
        io::stdin().lock().read_line(&mut line).or_raise(|| CliError("cannot read the password".into()))?;
        line.trim_end_matches(['\r', '\n']).to_owned()
    } else {
        rpassword::prompt_password(prompt).or_raise(|| CliError("cannot read the password".into()))?
    };
    if password.is_empty() {
        return Err(fail("no password given"));
    }
    Ok(password)
}

fn generated_password() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..20].to_owned()
}

fn device_name(name: Option<String>) -> String {
    name.or_else(|| fs::read_to_string("/etc/hostname").ok().map(|name| name.trim().to_owned()))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "device".into())
}

pub struct InitOptions {
    pub data: Option<PathBuf>,
    pub listen: Option<String>,
    pub public_url: Option<String>,
    pub admin: String,
    pub password_stdin: bool,
    pub systemd: Option<PathBuf>,
    pub service_user: String,
    pub force: bool,
    pub take_threads: bool,
}

/// Writes `server.toml`, creates the first admin and, if asked, the
/// systemd unit.
pub fn server_init(options: InitOptions) -> Result<(), Exn<CliError>> {
    let data = server_data(options.data);
    let config_path = data.join(silt_server::config::CONFIG_FILE);
    if config_path.exists() && !options.force {
        return Err(fail(format!("{} exists; pass --force to replace it", config_path.display())));
    }
    let exe = env::current_exe().or_raise(|| CliError("cannot find the silt executable".into()))?;
    if options.systemd.is_some() && [Path::new("/home"), Path::new("/root")].iter().any(|home| exe.starts_with(home)) {
        return Err(fail(format!(
            "the unit would run {}, but it keeps the service out of home directories; install silt elsewhere first, for example `sudo install -m 755 {} /usr/local/bin/silt`, and run that",
            exe.display(),
            exe.display()
        )));
    }
    // The service user may own an existing directory, so only a new one is
    // made private here.
    silt_os::create_private_dir(&data).or_raise(|| CliError(format!("cannot create {}", data.display())))?;
    // Replacing a config keeps what these options don't set, sign-in
    // providers above all.
    let fresh = !config_path.exists();
    let mut config = if config_path.exists() {
        Config::load(&data).or_raise(|| CliError(format!("cannot read {}", config_path.display())))?
    } else {
        Config::default()
    };
    if let Some(listen) = options.listen {
        config.listen = listen;
    }
    if let Some(url) = options.public_url {
        config.public_url = Some(url.trim_end_matches('/').to_owned());
    }
    if config.listen.parse::<std::net::SocketAddr>().is_err() {
        return Err(fail(format!("{} is not an address to listen on, such as 127.0.0.1:8090", config.listen)));
    }
    let password = if options.password_stdin { read_password("", true)? } else { generated_password() };
    // The admin is made first, which also checks the name and password, so
    // a refused one leaves no config behind.
    runtime()?
        .block_on(async {
            let admin = Admin::open(&data).await?;
            admin.add_user(&options.admin, Some(&password), true).await?;
            // A new server takes only its org's policy unless asked for more
            // (ADR 0172); replacing a config leaves what it takes alone.
            let all = options.take_threads;
            if fresh || all {
                admin
                    .set_sync(silt_proto::OrgSync {
                        threads: all,
                        unclaimed: all,
                        agent_status: all,
                        last_seen: false,
                        artifacts: false,
                    })
                    .await?;
            }
            Ok::<(), silt_server::AccountError>(())
        })
        .or_raise(|| CliError("cannot create the admin".into()))?;
    fs::write(&config_path, config.to_toml()).or_raise(|| CliError(format!("cannot write {}", config_path.display())))?;
    println!("wrote {}", config_path.display());
    println!("created admin {}", options.admin);
    if !options.password_stdin {
        println!("  password: {password}   (shown once; change it with `silt server user passwd {}`)", options.admin);
    }
    if let Some(unit) = options.systemd {
        hand_over(&data, &options.service_user);
        let text = SERVER_UNIT
            .replace("@SILT@", &exe.to_string_lossy())
            .replace("@DATA@", &data.to_string_lossy())
            .replace("@USER@", &options.service_user);
        fs::write(&unit, text).or_raise(|| CliError(format!("cannot write {}", unit.display())))?;
        println!(
            "wrote {}; start it with: systemctl daemon-reload && systemctl enable --now {}",
            unit.display(),
            unit.file_stem().map_or_else(String::new, |stem| stem.to_string_lossy().into_owned())
        );
    } else {
        println!("start it with: silt server run --data {}", data.display());
    }
    println!("then sign in from a machine with: silt auth login --server {}", config.public_url());
    Ok(())
}

/// Gives the data dir to the service's user, which runs the server: run as
/// root, init has made it root's.
fn hand_over(data: &Path, user: &str) {
    if !silt_os::is_root() {
        return;
    }
    let owner = format!("{user}:{user}");
    let given = std::process::Command::new("chown").arg("-R").arg(&owner).arg(data).status();
    if !given.is_ok_and(|status| status.success()) {
        eprintln!("silt: could not give {} to {owner}; do so before starting the service", data.display());
    }
}

pub fn server_run(listen: Option<String>, data: Option<PathBuf>) -> Result<(), Exn<CliError>> {
    crate::logs::init_server();
    let data = server_data(data);
    let mut config = Config::load(&data).or_raise(|| CliError("cannot read the server's config".into()))?;
    if let Some(listen) = listen {
        config.listen = listen;
    }
    runtime()?.block_on(async {
        let listen = config.listen.clone();
        let server = silt_server::Server::open_with(&data, config)
            .await
            .or_raise(|| CliError(format!("cannot open server data in {}", data.display())))?;
        let listener =
            tokio::net::TcpListener::bind(&listen).await.or_raise(|| CliError(format!("cannot listen on {listen}")))?;
        eprintln!("silt server listening on {listen}, data in {}", data.display());
        // What a request freed goes back within seconds, as the daemon's does (ADR 0187).
        silt_os::memory::release_freed_every(std::time::Duration::from_secs(1));
        server.serve(listener).await.or_raise(|| CliError("the server stopped".into()))
    })
}

pub fn server_pair(data: Option<PathBuf>, user: &str) -> Result<(), Exn<CliError>> {
    let data = server_data(data);
    let code = runtime()?
        .block_on(silt_server::create_pairing_code(&data, user))
        .or_raise(|| CliError("cannot create a pairing code".into()))?;
    println!("{code}");
    eprintln!("valid for 15 minutes; on the device run: silt auth login --server <url> --code {code}");
    Ok(())
}

fn admin(data: Option<PathBuf>) -> Result<(tokio::runtime::Runtime, Admin), Exn<CliError>> {
    let data = server_data(data);
    let runtime = runtime()?;
    let admin =
        runtime.block_on(Admin::open(&data)).or_raise(|| CliError(format!("cannot open server data in {}", data.display())))?;
    Ok((runtime, admin))
}

pub fn user_add(data: Option<PathBuf>, name: &str, is_admin: bool, password_stdin: bool) -> Result<(), Exn<CliError>> {
    let password = if password_stdin { read_password("", true)? } else { generated_password() };
    let (runtime, admin) = admin(data)?;
    runtime.block_on(admin.add_user(name, Some(&password), is_admin)).or_raise(|| CliError(format!("cannot add {name}")))?;
    println!("added {name}{}", if is_admin { " (admin)" } else { "" });
    if !password_stdin {
        println!("  password: {password}   (shown once)");
    }
    Ok(())
}

pub fn user_list(data: Option<PathBuf>) -> Result<(), Exn<CliError>> {
    let (runtime, admin) = admin(data)?;
    let users = runtime.block_on(admin.users()).or_raise(|| CliError("cannot list users".into()))?;
    for user in users {
        let mut notes = Vec::new();
        if user.admin {
            notes.push("admin");
        }
        if !user.has_password {
            notes.push("no password");
        }
        if user.disabled {
            notes.push("disabled");
        }
        println!("{:<20} {:<28} {}", user.name, user.email.unwrap_or_default(), notes.join(", "));
    }
    Ok(())
}

pub fn user_passwd(data: Option<PathBuf>, name: &str, password_stdin: bool) -> Result<(), Exn<CliError>> {
    let password = read_password(&format!("new password for {name}: "), password_stdin)?;
    let (runtime, admin) = admin(data)?;
    runtime.block_on(admin.set_password(name, &password)).or_raise(|| CliError(format!("cannot set {name}'s password")))?;
    println!("password changed");
    Ok(())
}

pub fn user_admin(data: Option<PathBuf>, name: &str, revoke: bool) -> Result<(), Exn<CliError>> {
    let (runtime, admin) = admin(data)?;
    runtime.block_on(admin.set_admin(name, !revoke)).or_raise(|| CliError(format!("cannot change {name}")))?;
    println!("{name} {} an admin", if revoke { "is no longer" } else { "is now" });
    Ok(())
}

pub fn user_disable(data: Option<PathBuf>, name: &str, disabled: bool) -> Result<(), Exn<CliError>> {
    let (runtime, admin) = admin(data)?;
    runtime.block_on(admin.set_disabled(name, disabled)).or_raise(|| CliError(format!("cannot change {name}")))?;
    if disabled {
        println!("{name} is disabled and signed out everywhere");
    } else {
        println!("{name} can sign in again");
    }
    Ok(())
}

pub fn user_sign_out(data: Option<PathBuf>, name: &str) -> Result<(), Exn<CliError>> {
    let (runtime, admin) = admin(data)?;
    runtime.block_on(admin.sign_out(name)).or_raise(|| CliError(format!("cannot sign {name} out")))?;
    println!("{name} is signed out of every device and browser");
    Ok(())
}

pub fn invite(data: Option<PathBuf>, days: u32) -> Result<(), Exn<CliError>> {
    let data = server_data(data);
    let config = Config::load(&data).or_raise(|| CliError("cannot read the server's config".into()))?;
    let (runtime, admin) = admin(Some(data))?;
    let token = runtime.block_on(admin.invite(days)).or_raise(|| CliError("cannot create an invite".into()))?;
    println!("{}/signup?invite={token}", config.public_url());
    eprintln!("valid for {days} days, for one person");
    Ok(())
}

pub fn backup(data: Option<PathBuf>, dest: &std::path::Path) -> Result<(), Exn<CliError>> {
    let data = server_data(data);
    let copied = runtime()?
        .block_on(silt_server::backup::backup(&data, dest))
        .or_raise(|| CliError(format!("could not back up {}", data.display())))?;
    println!("backed up {} to {} ({} MB)", data.display(), dest.display(), copied.bytes / 1_000_000);
    Ok(())
}

pub fn restore(backup: &std::path::Path, data: Option<PathBuf>, replace: bool) -> Result<(), Exn<CliError>> {
    let data = server_data(data);
    silt_server::backup::restore(backup, &data, replace)
        .or_raise(|| CliError(format!("could not restore into {}", data.display())))?;
    println!("restored {} into {}; start the server, and devices push back anything newer", backup.display(), data.display());
    Ok(())
}

fn save(config: &RemoteConfig) -> Result<(), Exn<CliError>> {
    remote::keep_sign_in(&paths::data_dir(), config).or_raise(|| CliError("could not save the server settings".into()))?;
    if let Err(error) = runtime()?.block_on(remote::keep_org_policy(&paths::data_dir(), config)) {
        eprintln!("couldn't fetch the org's policy yet ({error}); agents bound to it start once it arrives");
    }
    if is_running() {
        call::<String>(&silt_daemon::protocol::Request::Reload)?;
    }
    println!("signed in to {} as {}, device {} ({})", config.url, config.user, config.device, config.name);
    Ok(())
}

/// Tries to open `url` in a browser; the URL is printed either way.
fn open_browser(url: &str) {
    crate::commands::open_in_browser(url);
}

pub struct LoginOptions {
    pub server: String,
    pub code: Option<String>,
    pub user: Option<String>,
    pub password_stdin: bool,
    pub name: Option<String>,
    pub no_browser: bool,
}

/// Signs this machine in: with a pairing code, a password, or (by
/// default) by approving it in the browser.
pub fn auth_login(options: LoginOptions) -> Result<(), Exn<CliError>> {
    let name = device_name(options.name);
    let server = options.server.trim_end_matches('/').to_owned();
    let runtime = runtime()?;
    let config = if let Some(code) = options.code {
        runtime.block_on(remote::login(&server, &code, &name)).or_raise(|| CliError(format!("could not sign in to {server}")))?
    } else if let Some(user) = options.user {
        let password = read_password(&format!("password for {user}: "), options.password_stdin)?;
        runtime
            .block_on(remote::login_password(&server, &user, &password, &name))
            .or_raise(|| CliError(format!("could not sign in to {server}")))?
    } else {
        let started =
            runtime.block_on(remote::device_start(&server, &name)).or_raise(|| CliError(format!("could not reach {server}")))?;
        eprintln!("Open {} and approve this device.", started.verification_url);
        eprintln!("Check that the page shows the code {}.", started.user_code);
        if !options.no_browser {
            open_browser(&started.verification_url);
        }
        // `timeout` builds its sleep eagerly, which needs the runtime's
        // context; build it inside `block_on`, not as its argument.
        let waited = runtime.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(started.expires_in_secs),
                remote::device_wait(&server, &name, &started.device_code, Duration::from_secs(started.interval_secs.max(1))),
            )
            .await
        });
        match waited {
            Ok(Ok(Some(config))) => config,
            Ok(Ok(None)) | Err(_) => return Err(fail("the sign-in was denied or expired; run `silt auth login` again")),
            Ok(Err(error)) => return Err(Exn::new(CliError(format!("could not sign in: {error}")))),
        }
    };
    save(&config)
}

fn remote_client() -> Result<Remote, Exn<CliError>> {
    let config = remote::load_config(&paths::data_dir())
        .ok_or_else(|| fail("not signed in to a server; use `silt auth login --server <url>`"))?;
    if config.paused_ms.is_some() {
        return Err(fail(format!("{} is paused; `silt auth resume` syncs with it again", config.url)));
    }
    Ok(Remote::new(config))
}

/// Pauses `server`, or the default server, keeping the sign-in; or resumes
/// it (ADR 0237).
pub fn auth_pause(server: Option<String>, paused: bool) -> Result<(), Exn<CliError>> {
    let data_dir = paths::data_dir();
    let url = match server {
        Some(url) => url.trim_end_matches('/').to_owned(),
        None => remote::load_config(&data_dir)
            .map(|config| config.url)
            .ok_or_else(|| fail("not signed in to a server; use `silt auth login --server <url>`"))?,
    };
    if is_running() {
        let said: String = call(&silt_daemon::protocol::Request::PauseServer { server: url, paused })?;
        println!("{said}");
        return Ok(());
    }
    let at = paused.then(crate::update::now_ms);
    let config = remote::set_paused(&data_dir, &url, at).map_err(|error| fail(error.to_string()))?;
    println!("{} {}", if paused { "paused" } else { "resumed" }, config.url);
    Ok(())
}

/// Signs out of `server`, or of the default server.
pub fn auth_logout(server: Option<String>) -> Result<(), Exn<CliError>> {
    let data_dir = paths::data_dir();
    let config = match &server {
        Some(url) => remote::load_sign_ins(&data_dir)
            .into_iter()
            .find(|kept| kept.url == url.trim_end_matches('/'))
            .ok_or_else(|| fail(format!("not signed in to {url}")))?,
        None => remote_client()?.config,
    };
    let remote = Remote::new(config);
    if let Err(error) = runtime()?.block_on(remote.logout()) {
        eprintln!("silt: the server could not be told ({error}); forgetting the sign-in here anyway");
    }
    remote::forget_sign_in(&data_dir, &remote.config.url).or_raise(|| CliError("cannot remove the server settings".into()))?;
    if is_running() {
        call::<String>(&silt_daemon::protocol::Request::Reload)?;
    }
    println!("signed out of {}", remote.config.url);
    Ok(())
}

/// The default server's org (ADR 0172).
pub fn org() -> Result<(), Exn<CliError>> {
    let remote = remote_client()?;
    let org = runtime()?.block_on(remote.org()).map_err(|error| fail(error.to_string()))?;
    println!("{} ({}; projects default to {})", org.name, org.role, org.default_visibility);
    let members: Vec<String> = org
        .members
        .iter()
        .map(|member| match member.role {
            silt_proto::OrgRole::Admin => format!("{} (admin)", member.user),
            silt_proto::OrgRole::Member => member.user.clone(),
        })
        .collect();
    println!("  members: {}", members.join(", "));
    if !org.claims.is_empty() {
        println!("  claims: {}", org.claims.join(", "));
    }
    for project in &org.projects {
        println!("  project {project}");
    }
    Ok(())
}

/// Changes what the org preselects for new threads; `none` clears one.
pub fn org_defaults(
    agent: Option<String>,
    preset: Option<String>,
    chats_preset: Option<String>,
    design_system: Option<String>,
) -> Result<(), Exn<CliError>> {
    fn text(value: Option<String>, kept: Option<String>) -> Option<String> {
        match value.as_deref() {
            Some("none" | "") => None,
            Some(_) => value,
            None => kept,
        }
    }
    let parse = |value: Option<String>, kept: Option<silt_workspace::Preset>| match value.as_deref() {
        Some("none" | "") => Ok(None),
        Some(name) => silt_workspace::Preset::parse(name).map(Some).ok_or_else(|| fail(format!("no preset {name}"))),
        None => Ok(kept),
    };
    let remote = remote_client()?;
    let runtime = runtime()?;
    let mut defaults = runtime.block_on(remote.org()).map_err(|error| fail(error.to_string()))?.defaults;
    defaults.agent = text(agent, defaults.agent);
    defaults.design_system = text(design_system, defaults.design_system);
    defaults.preset = parse(preset, defaults.preset)?;
    defaults.chats_preset = parse(chats_preset, defaults.chats_preset)?;
    runtime
        .block_on(remote.org_change(&OrgChange::Defaults { defaults: Box::new(defaults) }))
        .map_err(|error| fail(error.to_string()))?;
    println!("done");
    Ok(())
}

/// The org's people, as its admins see them.
pub fn org_members() -> Result<(), Exn<CliError>> {
    let remote = remote_client()?;
    let people = runtime()?.block_on(remote.people()).map_err(|error| fail(error.to_string()))?;
    for person in &people.people {
        let mut tags = Vec::new();
        if person.role == silt_proto::OrgRole::Admin {
            tags.push("admin");
        }
        if person.disabled {
            tags.push("disabled");
        }
        if person.you {
            tags.push("you");
        }
        let tags = if tags.is_empty() { String::new() } else { format!(" ({})", tags.join(", ")) };
        println!("{}{tags}", person.user);
        for machine in &person.machines {
            let policy = match machine.policy_ms {
                Some(ms) if ms >= people.policy_ms => "runs the current policy",
                Some(_) => "runs an older policy",
                None => "hasn't fetched the policy",
            };
            println!("  {}: {policy}", machine.name);
        }
    }
    for invite in &people.invites {
        let by = invite.created_by.as_deref().unwrap_or("the server's host");
        println!("invite …{}{} by {by}", invite.hint, if invite.admin { " (admin)" } else { "" });
    }
    for former in &people.former {
        match &former.removed_by {
            Some(by) => println!("former: {} (removed by {by})", former.user),
            None => println!("former: {}", former.user),
        }
    }
    Ok(())
}

/// Leaves an org through the daemon, which takes it in at once, online or
/// not (ADR 0172).
pub fn org_leave(server: Option<String>) -> Result<(), Exn<CliError>> {
    crate::commands::ensure_daemon()?;
    let said: String = call(&silt_daemon::protocol::Request::LeaveOrg { server })?;
    println!("{said}");
    Ok(())
}

/// Sends a change to the org's people, printing a link or password it
/// hands back.
pub fn org_people(change: silt_proto::PeopleChange) -> Result<(), Exn<CliError>> {
    let remote = remote_client()?;
    let reply = runtime()?.block_on(remote.people_change(&change)).map_err(|error| fail(error.to_string()))?;
    match (reply.link, reply.password) {
        (Some(link), _) => println!("{link}"),
        (_, Some(password)) => println!("{password}"),
        (None, None) => println!("done"),
    }
    Ok(())
}

/// What a server takes, in a line.
fn sync_text(sync: silt_proto::OrgSync) -> String {
    let mut parts = vec!["the org's policy".to_owned()];
    if sync.threads {
        parts.push(if sync.unclaimed { "whole threads".into() } else { "whole threads of the projects it claims".into() });
    }
    if sync.artifacts && !sync.threads {
        parts.push("published artifacts".into());
    }
    if sync.agent_status {
        parts.push("agent status".into());
    }
    let taken = parts.join(", ");
    format!("takes {taken}; last seen times {} admins", if sync.last_seen { "shown to" } else { "hidden from" })
}

/// Shows or changes what the server at `data` takes, on its host.
pub fn server_sync(
    data: Option<PathBuf>,
    change: Option<impl FnOnce(silt_proto::OrgSync) -> silt_proto::OrgSync>,
) -> Result<(), Exn<CliError>> {
    let (runtime, admin) = admin(data)?;
    let mut sync = runtime.block_on(admin.sync()).or_raise(|| CliError("cannot read the server's sync".into()))?;
    if let Some(change) = change {
        sync = change(sync);
        runtime.block_on(admin.set_sync(sync)).or_raise(|| CliError("cannot set the server's sync".into()))?;
    }
    println!("{}", sync_text(sync));
    Ok(())
}

/// Shows or changes what the default server takes (admins). Lowering it
/// says what goes to the trash, and goes ahead only with `yes`.
pub fn org_sync(change: Option<impl FnOnce(silt_proto::OrgSync) -> silt_proto::OrgSync>, yes: bool) -> Result<(), Exn<CliError>> {
    let remote = remote_client()?;
    let runtime = runtime()?;
    let mut sync = runtime.block_on(remote.org()).map_err(|error| fail(error.to_string()))?.sync;
    if let Some(change) = change {
        sync = change(sync);
        let going = runtime.block_on(remote.sync_lowering(sync)).map_err(|error| fail(error.to_string()))?;
        if (going.threads > 0 || going.artifacts > 0 || going.agent_status) && !yes {
            let mut said = String::new();
            if going.threads > 0 {
                let projects: Vec<String> = going.projects.iter().map(|(repo, count)| format!("{repo} ({count})")).collect();
                said.push_str(&format!("{} threads go to the trash: {}. ", going.threads, projects.join(", ")));
            }
            if going.artifacts > 0 {
                said.push_str(&format!("{} published artifacts are taken down. ", going.artifacts));
            }
            if going.agent_status {
                said.push_str("Machines' agent reports stop. ");
            }
            return Err(fail(format!(
                "{said}The trash keeps them {} days, and turning this back on before then brings them back; pass --yes to go ahead",
                going.trash_days
            )));
        }
        runtime.block_on(remote.org_change(&OrgChange::Sync { sync })).map_err(|error| fail(error.to_string()))?;
    }
    println!("{}", sync_text(sync));
    Ok(())
}

/// Adds `patterns` to the org's claims, or takes them out.
pub fn org_claims(patterns: Vec<String>, claim: bool) -> Result<(), Exn<CliError>> {
    let remote = remote_client()?;
    let runtime = runtime()?;
    let mut claims = runtime.block_on(remote.org()).map_err(|error| fail(error.to_string()))?.claims;
    for pattern in patterns {
        let pattern = silt_workspace::check_claim(&pattern).map_err(|bad| fail(bad.to_string()))?;
        if claim {
            claims.push(pattern);
        } else if !claims.contains(&pattern) {
            return Err(fail(format!("the org doesn't claim {pattern}; it claims {}", shown_claims(&claims))));
        } else {
            claims.retain(|kept| *kept != pattern);
        }
    }
    runtime
        .block_on(remote.org_change(&OrgChange::Claims { claims: claims.clone() }))
        .map_err(|error| fail(error.to_string()))?;
    println!("the org claims {}", shown_claims(&silt_workspace::check_claims(&claims).unwrap_or(claims)));
    Ok(())
}

fn shown_claims(claims: &[String]) -> String {
    if claims.is_empty() { "nothing".into() } else { claims.join(", ") }
}

pub fn org_change(change: OrgChange) -> Result<(), Exn<CliError>> {
    let remote = remote_client()?;
    runtime()?.block_on(remote.org_change(&change)).map_err(|error| fail(error.to_string()))?;
    println!("done");
    Ok(())
}

fn repo_here() -> Result<silt_git::Repo, Exn<CliError>> {
    let cwd = env::current_dir().or_raise(|| CliError("cannot read the current directory".into()))?;
    silt_git::Repo::discover(&cwd).map_err(|_| {
        fail("not in a git repository or a folder Silt records; start a thread here first, such as with `silt claude`")
    })
}

/// The project at `cwd`, named as the daemon names it (ADR 0053): its
/// origin remote, else its folder.
pub fn project_here() -> Result<String, Exn<CliError>> {
    repo_here()?.project().or_raise(|| CliError("cannot tell this folder's project".into()))
}

/// The project at `cwd`, for a change the server makes: a project without
/// a remote is known to a server only once its threads sync there.
pub fn server_project_here() -> Result<String, Exn<CliError>> {
    let repo = repo_here()?;
    let project = repo.project().or_raise(|| CliError("cannot tell this folder's project".into()))?;
    if repo.remote_url("origin").ok().flatten().is_none() {
        crate::commands::ensure_daemon()?;
        let projects: Vec<silt_proto::view::Project> = call(&silt_daemon::protocol::Request::Projects)?;
        let home = projects.into_iter().find(|listed| listed.repo == project).and_then(|listed| listed.home);
        if home.is_none_or(|home| home == "local") {
            return Err(fail(format!(
                "{project} has no remote and its threads stay on this machine, so no server knows it; give it a server home first with `silt project home <server>`"
            )));
        }
    }
    Ok(project)
}

/// Changes a project's settings, saying what to do when the server doesn't know it yet.
pub fn project_settings(repo: &str, change: OrgChange) -> Result<(), Exn<CliError>> {
    let remote = remote_client()?;
    match runtime()?.block_on(remote.org_change(&change)) {
        Ok(()) => {
            println!("done");
            Ok(())
        }
        Err(remote::RemoteError::Refused(silt_proto::ErrorReply::NotFound)) => Err(fail(format!(
            "{} doesn't know {repo} yet; its settings can be set once one of its threads syncs there",
            remote.config.url
        ))),
        Err(error) => Err(fail(error.to_string())),
    }
}

pub fn parse_visibility(text: &str) -> Result<Visibility, String> {
    text.parse()
}

pub fn parse_on_off(text: &str) -> Result<bool, String> {
    match text {
        "on" | "true" | "yes" => Ok(true),
        "off" | "false" | "no" => Ok(false),
        _ => Err(format!("on or off, not {text:?}")),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn the_unit_template_names_every_placeholder() {
        for placeholder in ["@SILT@", "@DATA@", "@USER@"] {
            assert!(SERVER_UNIT.contains(placeholder));
        }
        assert!(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/systemd/silt-daemon.service").exists());
    }
}
