//! Leaving an org, or hearing that an admin removed you from it (ADR 0172).
//! A leave takes effect on this machine at once, online or not; the server
//! hears of it when the machine next reaches it, and nothing else of the
//! person's goes there before.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::core::{Core, CoreError, Event, now_ms};
use crate::remote::{self, Remote, RemoteConfig, RemoteError};

const FILE: &str = "leaving.json";

/// A leave the server hasn't heard yet, with the sign-in to tell it with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingLeave {
    pub config: RemoteConfig,
    pub left_ms: i64,
}

fn path(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE)
}

pub fn pending(data_dir: &Path) -> Vec<PendingLeave> {
    fs::read(path(data_dir)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

/// Keeps the pending leaves, with their sign-ins' tokens, for this user's
/// eyes only.
fn save(data_dir: &Path, leaves: &[PendingLeave]) -> Result<(), CoreError> {
    if leaves.is_empty() {
        match fs::remove_file(path(data_dir)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => return Ok(()),
        }
    }
    crate::paths::make_private(data_dir)?;
    silt_os::write_private(&path(data_dir), &serde_json::to_vec_pretty(leaves).map_err(std::io::Error::other)?)?;
    Ok(())
}

/// What the server answered a leave with: done when it heard it, or had
/// already let the person go.
fn heard(result: &Result<(), RemoteError>) -> bool {
    matches!(result, Ok(()) | Err(RemoteError::Refused(silt_proto::ErrorReply::Departed | silt_proto::ErrorReply::Unauthorized)))
}

impl Core {
    /// Leaves the org of `server`, the default server when `None`.
    pub(crate) async fn leave_org(&mut self, server: Option<String>) -> Result<String, CoreError> {
        // Leaving needs no pause lifted: the server hears of it once it's reached.
        let url = server.as_deref().map(|url| url.trim_end_matches('/')).or(self.default_server.as_deref());
        let config = url
            .and_then(|url| {
                self.remotes.iter().map(|remote| &remote.config).find(|config| config.url == url).or_else(|| self.paused_at(url))
            })
            .cloned()
            .ok_or_else(|| CoreError::Invalid("not signed in to that server; `silt auth status` lists them".into()))?;
        let left_ms = now_ms();
        let name = self.workspaces().org_workspace(&config.url).map(|workspace| workspace.name.clone());
        let mut leaves = pending(&self.data_dir);
        leaves.retain(|leave| leave.config.url != config.url);
        leaves.push(PendingLeave { config: config.clone(), left_ms });
        save(&self.data_dir, &leaves)?;
        self.departed(&config.url, left_ms, false)?;
        self.drive_leaves();
        let org = name.unwrap_or_else(|| "the org".into());
        Ok(format!(
            "left {org}; its policy no longer applies here, and {} hears of it when this machine next reaches it",
            config.url
        ))
    }

    /// Frees `server`'s org workspace and forgets the sign-in to it, after
    /// leaving or being removed.
    pub(crate) fn departed(&mut self, server: &str, at_ms: i64, removed: bool) -> Result<(), CoreError> {
        if self.workspaces.is_some() || !crate::workspaces::unreadable(&self.data_dir) {
            let mut all = self.workspaces();
            if all.leave_org(server, at_ms, removed) || self.workspaces.is_some() {
                crate::workspaces::save(&self.data_dir, &all)?;
                self.workspaces = Some(all);
            }
        }
        remote::forget_sign_in(&self.data_dir, server).map_err(|error| CoreError::Invalid(error.to_string()))?;
        self.load_servers();
        self.org_syncs.remove(server);
        self.last_listings.remove(server);
        self.listed_versions.remove(server);
        // The daemon's other side reads the workspaces and sign-ins again.
        self.store.records_changed();
        self.share_workspace_homes();
        self.announce(crate::protocol::BusEvent::Threads);
        Ok(())
    }

    /// Tells servers of leaves they haven't heard, each once at a time.
    pub(crate) fn drive_leaves(&mut self) {
        for leave in pending(&self.data_dir) {
            let url = leave.config.url.clone();
            if self.leaving.get(&url).is_some_and(|retry| std::time::Instant::now() < *retry) {
                continue;
            }
            self.leaving.insert(url.clone(), std::time::Instant::now() + LEAVE_RETRY);
            let events = self.events.clone();
            tokio::spawn(async move {
                let result = Remote::new(leave.config).leave(leave.left_ms).await;
                let _ = events.send(Event::LeaveSent { server: url, heard: heard(&result) });
            });
        }
    }

    pub(crate) fn leave_sent(&mut self, server: &str, heard: bool) {
        if !heard {
            return;
        }
        self.leaving.remove(server);
        let mut leaves = pending(&self.data_dir);
        leaves.retain(|leave| leave.config.url != server);
        if let Err(error) = save(&self.data_dir, &leaves) {
            tracing::warn!(%error, "could not note that a server heard of a leave");
        }
        self.announce(crate::protocol::BusEvent::Threads);
    }
}

/// How long until a leave the server didn't hear is sent again.
const LEAVE_RETRY: std::time::Duration = std::time::Duration::from_secs(15);
