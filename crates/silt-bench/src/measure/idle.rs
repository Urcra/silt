//! The daemon left alone on the real-shaped store (ADR 0178), once both
//! sides answered and the heaviest thread was opened, as a machine sits
//! between sessions: its CPU over a minute, and how much its memory, WAL,
//! threads and open files grew meanwhile, which should be nothing.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use exn::{Exn, ResultExt};
use silt_daemon::protocol::Request;

use super::real_shape::{Api, FIRST_PAGE, copy, resident};
use crate::budgets::{IDLE_CPU, IDLE_GROWTH, Measured};
use crate::daemon::{Daemon, Home};
use crate::generate::{self, Scale};
use crate::shape::Profile;
use crate::{BenchError, fail};

const WINDOW: Duration = Duration::from_secs(60);
const SAMPLE: Duration = Duration::from_secs(10);

pub async fn measure(
    silt: &Path,
    root: &Path,
    fixtures: &Path,
    profile: &Profile,
    scale: Scale,
) -> Result<Vec<(&'static str, Measured)>, Exn<BenchError>> {
    let (data, generated) = generate::cached(fixtures, profile, scale, silt).await?;
    let home = Home::new(silt, root);
    copy(&data, &home.data)?;
    let mut daemon = home.spawn()?;
    daemon.ready()?;
    let url = home.request(&Request::OpenWeb { cwd: None, once: false })?;
    let api = Api::new(url.as_str().ok_or_else(|| fail(format!("the daemon gave no web address: {url}")))?)?;
    let heaviest = generated.threads.first().ok_or_else(|| fail("the generated store has no threads"))?;
    api.get(&format!("/api/threads/{}/{FIRST_PAGE}", heaviest.id)).await?;
    api.get(&format!("/api/threads/{}/diff/stats", heaviest.id)).await?;
    super::busy::settle(daemon.pid()).await?;

    let pid = daemon.pid();
    let wal = home.data.join("silt.sqlite-wal");
    let (start, ran) = (Instant::now(), super::cpu_ns(pid)?);
    let first = resident(pid)?;
    eprintln!("silt-bench: idle at the start: {} MiB resident, {}", first >> 20, super::daemon_resources(pid));
    while start.elapsed() < WINDOW {
        tokio::time::sleep(SAMPLE).await;
        eprintln!(
            "silt-bench: idle after {:>3.0?}: {} MiB resident, {}, WAL {} KiB",
            start.elapsed(),
            resident(pid)? >> 20,
            super::daemon_resources(pid),
            fs::metadata(&wal).map_or(0, |meta| meta.len()) >> 10
        );
    }
    #[expect(clippy::cast_precision_loss, reason = "nanoseconds over a minute")]
    let cpu = super::cpu_ns(pid)?.saturating_sub(ran) as f64 / 1e9 / start.elapsed().as_secs_f64();
    let grown = resident(pid)?.saturating_sub(first);
    Daemon::stop(daemon).or_raise(|| BenchError("the idle daemon didn't stop".into()))?;
    Ok(vec![(IDLE_CPU, Measured::CoreShare(cpu)), (IDLE_GROWTH, Measured::Bytes(grown))])
}
