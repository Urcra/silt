//! A memory limit for a measured daemon, standing in for a smaller machine
//! (ADR 0182): a cgroup of its own under this process's, so the kernel
//! kills the daemon when it holds more than the limit, page cache included,
//! as it would on a machine that size.

use std::fs;
use std::path::PathBuf;

use exn::{Exn, ResultExt};

use crate::BenchError;

/// One cgroup, removed when dropped.
pub struct Limited {
    dir: PathBuf,
    v1: bool,
}

const V1: &str = "/sys/fs/cgroup/memory";
const V2: &str = "/sys/fs/cgroup";

impl Limited {
    /// A new cgroup named `name` under this process's, limited to `bytes`.
    pub fn new(name: &str, bytes: u64) -> Result<Self, Exn<BenchError>> {
        let own = fs::read_to_string("/proc/self/cgroup")
            .or_raise(|| BenchError("--daemon-memory needs Linux's cgroups; /proc/self/cgroup doesn't read".into()))?;
        let v1 = own.lines().find_map(|line| line.split_once(":memory:").map(|(_, path)| path.to_owned()));
        let (dir, v1) = match v1 {
            Some(path) if fs::metadata(V1).is_ok() => (PathBuf::from(format!("{V1}{path}")).join(name), true),
            _ => {
                let path = own.lines().find_map(|line| line.strip_prefix("0::")).unwrap_or("/");
                (PathBuf::from(format!("{V2}{path}")).join(name), false)
            }
        };
        let shown = dir.display().to_string();
        let failed = || {
            BenchError(format!(
                "cannot make a cgroup at {shown} for --daemon-memory; without a writable memory cgroup, \
                 limit the whole run instead (`systemd-run --user --scope -p MemoryMax=…`)"
            ))
        };
        fs::create_dir(&dir).or_raise(failed)?;
        let limited = Self { dir, v1 };
        let file = if v1 { "memory.limit_in_bytes" } else { "memory.max" };
        fs::write(limited.dir.join(file), bytes.to_string()).or_raise(failed)?;
        Ok(limited)
    }

    /// Moves process `pid` into it.
    pub fn add(&self, pid: u32) -> Result<(), Exn<BenchError>> {
        fs::write(self.dir.join("cgroup.procs"), pid.to_string())
            .or_raise(|| BenchError(format!("cannot move the daemon into {}", self.dir.display())))
    }

    /// How many times the kernel killed a process in it for want of memory.
    pub fn oom_kills(&self) -> u64 {
        let (file, key) = if self.v1 { ("memory.oom_control", "oom_kill ") } else { ("memory.events", "oom_kill ") };
        fs::read_to_string(self.dir.join(file))
            .ok()
            .and_then(|text| text.lines().find_map(|line| line.strip_prefix(key)?.trim().parse().ok()))
            .unwrap_or(0)
    }
}

impl Drop for Limited {
    fn drop(&mut self) {
        // Empty once the daemon is gone; a cgroup is removed with rmdir.
        let _ = fs::remove_dir(&self.dir);
    }
}

/// A size such as `3G`, `3GiB`, `512M` or a number of bytes.
pub fn parse_size(text: &str) -> Result<u64, String> {
    let text = text.trim();
    let digits = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    let (number, unit) = text.split_at(digits);
    let number: u64 = number.parse().map_err(|_| format!("{text:?} isn't a size, such as 3G or 512M"))?;
    let shift = match unit.trim().to_ascii_uppercase().trim_end_matches("IB").trim_end_matches('B') {
        "" => 0,
        "K" => 10,
        "M" => 20,
        "G" => 30,
        _ => return Err(format!("{text:?} has an unknown unit; it takes K, M or G")),
    };
    number.checked_mul(1 << shift).ok_or_else(|| format!("{text:?} is too large"))
}

#[cfg(test)]
mod tests {
    use super::parse_size;

    #[test]
    fn sizes_read_in_binary_units() {
        assert_eq!(parse_size("3G"), Ok(3 << 30));
        assert_eq!(parse_size("3GiB"), Ok(3 << 30));
        assert_eq!(parse_size("512M"), Ok(512 << 20));
        assert_eq!(parse_size("1024"), Ok(1024));
        assert!(parse_size("3T").is_err());
        assert!(parse_size("G").is_err());
    }
}
