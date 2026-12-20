use std::fs;
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};

pub fn shell(line: &str) -> std::process::Command {
    let mut command = std::process::Command::new("sh");
    command.arg("-c").arg(line);
    command
}

pub fn make_private_dir(dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let metadata = fs::symlink_metadata(dir)?;
    if !metadata.is_dir() || metadata.uid() != uid() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a directory of this user's", dir.display()),
        ));
    }
    if metadata.permissions().mode() & 0o777 != 0o700 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Whether `path` was made by this user, so it is safe to talk to.
pub fn owned_by_me(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.uid() == uid())
}

pub fn uid() -> u32 {
    rustix::process::getuid().as_raw()
}

pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    // `mode` only applies to a new file.
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    file.write_all(bytes)
}

pub fn volume(path: &Path) -> io::Result<u64> {
    Ok(fs::metadata(path)?.dev())
}

pub fn is_executable(metadata: &fs::Metadata) -> bool {
    mode_is_executable(metadata.permissions().mode())
}

pub fn mode_is_executable(mode: u32) -> bool {
    mode & 0o111 != 0
}

pub fn stat_extra(metadata: &fs::Metadata) -> (i64, u64, u32) {
    (metadata.ctime().saturating_mul(1_000_000_000).saturating_add(metadata.ctime_nsec()), metadata.ino(), metadata.mode())
}

pub fn without_run_extension(_name: &str) -> Option<&str> {
    None
}

pub fn configured_path_dirs() -> Vec<PathBuf> {
    Vec::new()
}

pub fn make_executable(path: &Path) -> io::Result<()> {
    let mode = fs::metadata(path)?.permissions().mode();
    fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o700 | ((mode & 0o044) >> 2)))
}

pub fn spawn_detached(command: &mut std::process::Command) -> io::Result<()> {
    command.process_group(0).spawn().map(drop)
}

pub fn own_group(command: &mut tokio::process::Command) {
    command.process_group(0);
}

pub fn own_group_std(command: &mut std::process::Command) {
    use std::os::unix::process::CommandExt as _;
    command.process_group(0);
}

#[expect(unsafe_code, reason = "starting a session in the child needs `pre_exec`")]
pub fn own_session_std(command: &mut std::process::Command) {
    // SAFETY: `setsid` is async-signal-safe and touches no memory, so it is
    // sound between fork and exec.
    unsafe {
        command.pre_exec(|| rustix::process::setsid().map(drop).map_err(io::Error::from));
    }
}

pub fn kill_tree(pid: u32) {
    if let Some(group) = rustix::process::Pid::from_raw(pid.cast_signed()) {
        let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
    }
}

fn signal(pid: u32, signal: rustix::process::Signal) -> io::Result<()> {
    let pid = rustix::process::Pid::from_raw(pid.cast_signed()).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    rustix::process::kill_process(pid, signal).map_err(io::Error::from)
}

pub fn kill(pid: u32) -> io::Result<()> {
    signal(pid, rustix::process::Signal::KILL)
}

pub fn suspend(pid: u32) -> io::Result<()> {
    signal(pid, rustix::process::Signal::STOP)
}

pub fn resume(pid: u32) -> io::Result<()> {
    signal(pid, rustix::process::Signal::CONT)
}

pub fn link(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

pub fn unlink(link: &Path) -> io::Result<()> {
    fs::remove_file(link)
}

pub fn is_root() -> bool {
    rustix::process::geteuid().is_root()
}

pub fn needs_polling(root: &Path) -> bool {
    const V9FS: i64 = 0x0102_1997;
    const FUSE: i64 = 0x6573_5546;
    const CIFS: i64 = 0xFF53_4D42;
    const SMB2: i64 = 0xFE53_4D42;
    const NFS: i64 = 0x6969;
    rustix::fs::statfs(root).is_ok_and(|stats| {
        #[allow(
            clippy::unnecessary_cast,
            reason = "`f_type` is i64 here but a different integer type on other platforms, so #[expect] would not hold everywhere"
        )]
        let kind = stats.f_type as i64;
        [V9FS, FUSE, CIFS, SMB2, NFS].contains(&kind)
    })
}

/// macOS refuses a soft limit above `OPEN_MAX` whatever the hard limit says,
/// and the programs a run starts inherit it, so it stays modest elsewhere too.
const OPEN_FILES: u64 = 10_240;

pub fn raise_open_files() {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    let limit = getrlimit(Resource::Nofile);
    if let Some(current) = raised_open_files(limit.current, limit.maximum) {
        let _ = setrlimit(Resource::Nofile, Rlimit { current: Some(current), maximum: limit.maximum });
    }
}

/// The soft limit to raise to, given today's soft and hard limits, where `None` is no limit.
fn raised_open_files(current: Option<u64>, maximum: Option<u64>) -> Option<u64> {
    let target = maximum.map_or(OPEN_FILES, |maximum| maximum.min(OPEN_FILES));
    current.is_some_and(|current| current < target).then_some(target)
}

pub fn listening_tcp_ports() -> io::Result<Vec<u16>> {
    #[cfg(target_os = "linux")]
    let mut ports: Vec<u16> = ["/proc/net/tcp", "/proc/net/tcp6"]
        .into_iter()
        .filter_map(|table| fs::read_to_string(table).ok())
        .flat_map(|text| listening_in_proc(&text))
        .collect();
    #[cfg(not(target_os = "linux"))]
    let mut ports = {
        // Not `lsof`: without root it lists only this user's processes.
        let shown = std::process::Command::new("/usr/sbin/netstat").args(["-anv", "-p", "tcp"]).output()?;
        listening_in_netstat(&String::from_utf8_lossy(&shown.stdout))
    };
    ports.sort_unstable();
    ports.dedup();
    Ok(ports)
}

/// The listening ports in BSD `netstat -an`'s table: a local address's port
/// follows its last dot, whatever the address.
#[cfg_attr(all(target_os = "linux", not(test)), expect(dead_code, reason = "macOS and the BSDs read netstat; Linux tests it"))]
fn listening_in_netstat(table: &str) -> Vec<u16> {
    table
        .lines()
        .filter_map(|line| {
            let columns: Vec<&str> = line.split_whitespace().collect();
            let (proto, local, state) = (columns.first()?, columns.get(3)?, columns.get(5)?);
            (proto.starts_with("tcp") && *state == "LISTEN").then_some(())?;
            local.rsplit_once('.')?.1.parse().ok()
        })
        .collect()
}

/// The listening ports in Linux's `/proc/net/tcp` or `tcp6`: state `0A`, the
/// local address's port in hex after its colon.
#[cfg_attr(not(any(target_os = "linux", test)), expect(dead_code, reason = "Linux reads /proc; the others test it"))]
fn listening_in_proc(table: &str) -> Vec<u16> {
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let columns: Vec<&str> = line.split_whitespace().collect();
            (*columns.get(3)? == "0A").then_some(())?;
            u16::from_str_radix(columns.get(1)?.rsplit_once(':')?.1, 16).ok()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listening_ports_are_read_from_netstat_and_proc() {
        let netstat = "Active Internet connections (including servers)\n\
            Proto Recv-Q Send-Q  Local Address          Foreign Address        (state)      rhiwat\n\
            tcp4       0      0  192.168.10.120.22      192.168.10.110.41418   ESTABLISHED  131072\n\
            tcp4       0      0  127.0.0.1.50178        *.*                    LISTEN       131072\n\
            tcp6       0      0  *.22                   *.*                    LISTEN       131072\n\
            tcp6       0      0  fe80::1%lo0.5432       *.*                    LISTEN       131072\n\
            udp4       0      0  *.5353                 *.*                                 786896\n";
        assert_eq!(listening_in_netstat(netstat), [50178, 22, 5432]);
        let proc = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
            \x20  0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 1\n\
            \x20  1: 0100007F:A1B2 0100007F:1F90 01 00000000:00000000 00:00000000 00000000  1000        0 2\n";
        assert_eq!(listening_in_proc(proc), [8080]);
    }

    #[test]
    fn the_open_files_limit_rises_to_the_hard_one_and_no_further_than_macos_allows() {
        assert_eq!(raised_open_files(Some(256), None), Some(OPEN_FILES), "macOS: soft 256, hard unlimited");
        assert_eq!(raised_open_files(Some(1024), Some(4096)), Some(4096));
        assert_eq!(raised_open_files(Some(1024), Some(1_048_576)), Some(OPEN_FILES));
        assert_eq!(raised_open_files(Some(65_536), Some(1_048_576)), None, "never lowered");
        assert_eq!(raised_open_files(Some(4096), Some(4096)), None);
        assert_eq!(raised_open_files(None, None), None);

        raise_open_files();
        let limit = rustix::process::getrlimit(rustix::process::Resource::Nofile);
        let expected = limit.maximum.map_or(OPEN_FILES, |maximum| maximum.min(OPEN_FILES));
        assert!(limit.current.is_none_or(|current| current >= expected), "{limit:?}");
    }

    #[test]
    fn private_directories_are_closed_to_others_and_traps_refused() {
        let root = tempfile::tempdir().expect("temp dir");
        let made = root.path().join("silt");
        make_private_dir(&made).expect("makes");
        assert_eq!(fs::metadata(&made).expect("stat").permissions().mode() & 0o777, 0o700);

        let open = root.path().join("open");
        fs::create_dir(&open).expect("mkdir");
        fs::set_permissions(&open, fs::Permissions::from_mode(0o755)).expect("chmod");
        make_private_dir(&open).expect("tightens");
        assert_eq!(fs::metadata(&open).expect("stat").permissions().mode() & 0o777, 0o700);

        let elsewhere = root.path().join("elsewhere");
        fs::create_dir(&elsewhere).expect("mkdir");
        std::os::unix::fs::symlink(&elsewhere, root.path().join("link")).expect("symlink");
        assert!(make_private_dir(&root.path().join("link")).is_err(), "a link is not a directory of one's own");
    }

    #[test]
    fn private_files_are_closed_to_others_even_when_they_were_not() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("token");
        fs::write(&path, "old").expect("write");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("chmod");
        write_private(&path, b"new").expect("writes");
        assert_eq!(fs::metadata(&path).expect("stat").permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn executable_where_readable() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("hook");
        fs::write(&path, "#!/bin/sh\n").expect("write");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("chmod");
        make_executable(&path).expect("chmod +x");
        assert_eq!(fs::metadata(&path).expect("stat").permissions().mode() & 0o777, 0o755);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("chmod");
        make_executable(&path).expect("chmod +x");
        assert_eq!(fs::metadata(&path).expect("stat").permissions().mode() & 0o777, 0o700);
    }
}
