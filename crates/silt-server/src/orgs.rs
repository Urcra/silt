//! The server's org: a server is one org (ADR 0172). Every account is a
//! member, and the users' `admin` flag is the admin role.

use axum::Json;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use silt_proto::{ErrorReply, OrgChange, OrgInfo, OrgMember, OrgRole, OrgSync, SyncLowering, Visibility};
use sqlx::SqliteExecutor;
use sqlx::sqlite::SqlitePool;

use crate::accounts;
use crate::{ApiError, Caller, Server, UserId, bad_request, forbidden, now_ms};

/// The id of the user `asker` named. Unknown names count against the asker,
/// so nobody signed in can use this to list the server's accounts.
pub(crate) async fn named_user(server: &Server, asker: UserId, name: &str) -> Result<UserId, ApiError> {
    let guesses = format!("user-names:{asker}");
    let checks = &server.shared.passwords;
    if checks.cooling_down(&guesses) {
        return Err(ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorReply::Invalid { message: "too many unknown user names; try again in a while".into() },
        ));
    }
    match accounts::user_by_name(server.db(), name).await? {
        Some(user) => Ok(user.id),
        None => {
            checks.record(&guesses, false);
            Err(bad_request(format!("no user named {name}")))
        }
    }
}

pub(crate) async fn is_admin(db: &SqlitePool, user: UserId) -> Result<bool, ApiError> {
    Ok(accounts::user_by_id(db, user).await?.is_some_and(|user| user.admin))
}

/// Fails unless `user` administers the server's org.
pub(crate) async fn require_admin(db: &SqlitePool, user: UserId) -> Result<(), ApiError> {
    if is_admin(db, user).await? { Ok(()) } else { Err(forbidden("only the org's admins can change it")) }
}

/// Records a project the first time one of its threads reaches the server.
pub(crate) async fn note_project(db: impl SqliteExecutor<'_>, repo: &str) -> Result<(), sqlx::Error> {
    sqlx::query!("INSERT OR IGNORE INTO projects (repo) VALUES (?)", repo).execute(db).await?;
    Ok(())
}

/// The org's settings, from its one row.
pub(crate) struct Settings {
    pub name: String,
    pub default_visibility: Visibility,
    pub links: bool,
    pub links_off_ms: i64,
    pub policy: silt_workspace::Policy,
    pub sync: OrgSync,
    /// When the policy last changed.
    pub policy_ms: i64,
    pub defaults: silt_workspace::Defaults,
}

pub(crate) async fn settings(db: impl SqliteExecutor<'_>) -> Result<Settings, sqlx::Error> {
    let row = sqlx::query!(
        r#"SELECT name, default_visibility, links AS "links: bool", links_off_ms, policy,
                  sync_threads AS "sync_threads: bool", sync_unclaimed AS "sync_unclaimed: bool",
                  sync_agent_status AS "sync_agent_status: bool", show_last_seen AS "show_last_seen: bool", policy_ms,
                  sync_artifacts AS "sync_artifacts: bool", defaults
           FROM org WHERE id = 1"#
    )
    .fetch_optional(db)
    .await?;
    Ok(match row {
        Some(row) => Settings {
            name: row.name,
            default_visibility: row.default_visibility.parse().unwrap_or(Visibility::Org),
            links: row.links,
            links_off_ms: row.links_off_ms,
            policy: serde_json::from_str(&row.policy).unwrap_or_default(),
            sync: OrgSync {
                threads: row.sync_threads,
                unclaimed: row.sync_unclaimed,
                agent_status: row.sync_agent_status,
                last_seen: row.show_last_seen,
                artifacts: row.sync_artifacts,
            },
            policy_ms: row.policy_ms,
            defaults: serde_json::from_str(&row.defaults).unwrap_or_default(),
        },
        None => Settings {
            name: String::new(),
            default_visibility: Visibility::Org,
            links: true,
            links_off_ms: 0,
            policy: silt_workspace::Policy::default(),
            sync: OrgSync { threads: true, unclaimed: true, agent_status: true, last_seen: false, artifacts: false },
            policy_ms: 0,
            defaults: silt_workspace::Defaults::default(),
        },
    })
}

/// What the org is called: its name, else the server's host.
fn shown_name(server: &Server, name: String) -> String {
    if !name.is_empty() {
        return name;
    }
    let url = server.config().public_url();
    url.split_once("://").map_or(url.as_str(), |(_, rest)| rest).to_owned()
}

pub(crate) async fn info(server: &Server, caller: UserId) -> Result<OrgInfo, ApiError> {
    let db = server.db();
    let admin = is_admin(db, caller).await?;
    let settings = settings(db).await?;
    let members = sqlx::query!(r#"SELECT name, admin AS "admin: bool" FROM users WHERE disabled = 0 ORDER BY name"#)
        .fetch_all(db)
        .await?
        .into_iter()
        .map(|row| OrgMember { user: row.name, role: if row.admin { OrgRole::Admin } else { OrgRole::Member } })
        .collect();
    let projects = sqlx::query_scalar!("SELECT repo FROM projects WHERE repo != '' ORDER BY repo")
        .fetch_all(db)
        .await?
        .into_iter()
        .filter(|repo| !silt_types::is_personal(repo))
        .collect();
    let claims = claims(db).await?;
    Ok(OrgInfo {
        claims,
        sync: settings.sync,
        defaults: settings.defaults,
        name: shown_name(server, settings.name),
        role: if admin { OrgRole::Admin } else { OrgRole::Member },
        may_change: admin,
        default_visibility: settings.default_visibility,
        members,
        projects,
        links: settings.links,
        policy: settings.policy,
    })
}

/// The remote patterns the org claims (ADR 0172).
pub(crate) async fn claims(db: impl SqliteExecutor<'_>) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar!("SELECT pattern FROM org_claims ORDER BY pattern").fetch_all(db).await
}

/// Refuses a thread of `project` the org's sync level doesn't take.
pub(crate) async fn require_thread(db: &SqlitePool, project: &str) -> Result<(), ApiError> {
    let sync = settings(db).await?.sync;
    if !sync.threads {
        return Err(forbidden("this server takes only its org's policy, not threads; its admins can turn threads on"));
    }
    let claims = claims(db).await?;
    // A multi-repo project's thread holds every member's files, so the org
    // must take each member's threads (ADR 0225).
    let projects = if silt_types::is_multi(project) {
        let members = crate::projects::member_projects(db, project).await?;
        if members.is_empty() {
            return Err(forbidden(format!("{project} isn't a multi-repo project this server knows; make it first")));
        }
        members
    } else {
        vec![project.to_owned()]
    };
    if let Some(refused) = projects.iter().find(|project| !sync.takes_thread(project, &claims)) {
        return Err(forbidden(format!(
            "this server takes threads only of the projects its org claims, and {refused} isn't one of them"
        )));
    }
    Ok(())
}

/// Refuses blobs when the org takes neither threads nor published
/// artifacts.
pub(crate) async fn require_blobs(db: &SqlitePool) -> Result<(), ApiError> {
    if settings(db).await?.sync.takes_artifacts() {
        Ok(())
    } else {
        Err(forbidden("this server takes only its org's policy, not threads or artifacts; its admins can turn them on"))
    }
}

/// Refuses deltas and blobs when the org takes no threads.
pub(crate) async fn require_threads(db: &SqlitePool) -> Result<(), ApiError> {
    if settings(db).await?.sync.threads {
        Ok(())
    } else {
        Err(forbidden("this server takes only its org's policy, not threads; its admins can turn threads on"))
    }
}

/// The threads `sync` wouldn't take that the server holds now.
async fn not_taken(db: &SqlitePool, sync: OrgSync) -> Result<Vec<(Vec<u8>, String)>, sqlx::Error> {
    let claims = claims(db).await?;
    let held = sqlx::query!("SELECT id, repo FROM threads WHERE deleted_ms IS NULL").fetch_all(db).await?;
    Ok(held.into_iter().filter(|row| !sync.takes_thread(&row.repo, &claims)).map(|row| (row.id, row.repo)).collect())
}

/// What lowering the sync level to `sync` would move to the trash.
pub(crate) async fn lowering(server: &Server, sync: OrgSync) -> Result<SyncLowering, ApiError> {
    let db = server.db();
    let mut projects: Vec<(String, u32)> = Vec::new();
    let going = not_taken(db, sync).await?;
    for (_, repo) in &going {
        // People's own threads count together, not by their folders.
        let shown = if silt_types::is_memory(repo) {
            "memory"
        } else if silt_types::is_personal(repo) {
            "chats"
        } else {
            repo.as_str()
        };
        match projects.iter_mut().find(|(kept, _)| kept == shown) {
            Some((_, count)) => *count += 1,
            None => projects.push((shown.to_owned(), 1)),
        }
    }
    projects.sort_by(|one, other| other.1.cmp(&one.1).then_with(|| one.0.cmp(&other.0)));
    Ok(SyncLowering {
        threads: u32::try_from(going.len()).unwrap_or(u32::MAX),
        projects,
        agent_status: settings(db).await?.sync.agent_status && !sync.agent_status,
        artifacts: if sync.takes_artifacts() {
            0
        } else {
            u32::try_from(
                sqlx::query_scalar!("SELECT COUNT(*) FROM published_artifacts WHERE removed_ms IS NULL").fetch_one(db).await?,
            )
            .unwrap_or(u32::MAX)
        },
        trash_days: server.config().trash_days,
    })
}

pub(crate) async fn preview_sync(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    Json(sync): Json<OrgSync>,
) -> Result<Json<SyncLowering>, ApiError> {
    require_admin(server.db(), caller.user).await?;
    Ok(Json(lowering(&server, sync).await?))
}

/// Sets what reaches the server: what `sync` no longer takes goes to the
/// trash, and what it takes again comes back from it (ADR 0172).
pub async fn set_sync(db: &SqlitePool, sync: OrgSync, now: i64) -> Result<(), sqlx::Error> {
    let going = not_taken(db, sync).await?;
    let claims = claims(db).await?;
    let mut tx = crate::write_transaction(db).await?;
    for (id, _) in &going {
        sqlx::query!("UPDATE threads SET deleted_ms = ?, sync_trashed = 1 WHERE id = ? AND deleted_ms IS NULL", now, id)
            .execute(&mut *tx)
            .await?;
    }
    if sync.takes_artifacts() {
        sqlx::query!("UPDATE published_artifacts SET removed_ms = NULL, removed_by_sync = 0 WHERE removed_by_sync = 1")
            .execute(&mut *tx)
            .await?;
    } else {
        sqlx::query!("UPDATE published_artifacts SET removed_ms = ?, removed_by_sync = 1 WHERE removed_ms IS NULL", now)
            .execute(&mut *tx)
            .await?;
    }
    let trashed = sqlx::query!("SELECT id, repo FROM threads WHERE sync_trashed = 1").fetch_all(&mut *tx).await?;
    for row in trashed.iter().filter(|row| sync.takes_thread(&row.repo, &claims)) {
        sqlx::query!("UPDATE threads SET deleted_ms = NULL, sync_trashed = 0 WHERE id = ?", row.id).execute(&mut *tx).await?;
    }
    sqlx::query!(
        "UPDATE org SET sync_threads = ?, sync_unclaimed = ?, sync_agent_status = ?, show_last_seen = ?, sync_artifacts = ?
         WHERE id = 1",
        sync.threads,
        sync.unclaimed,
        sync.agent_status,
        sync.last_seen,
        sync.artifacts,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

pub(crate) async fn get(State(server): State<Server>, Extension(caller): Extension<Caller>) -> Result<Json<OrgInfo>, ApiError> {
    let info = info(&server, caller.user).await?;
    // A machine fetching the policy runs it from now on, which its admins see.
    if caller.device != silt_types::DeviceId(0) {
        let (device, policy_ms) = (crate::id_bytes(caller.device.0), settings(server.db()).await?.policy_ms);
        sqlx::query!("UPDATE devices SET policy_ms = ? WHERE id = ? AND policy_ms IS NOT ?", policy_ms, device, policy_ms)
            .execute(server.db())
            .await?;
    }
    Ok(Json(info))
}

pub(crate) async fn change(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    Json(change): Json<OrgChange>,
) -> Result<StatusCode, ApiError> {
    let db = server.db();
    if let OrgChange::ProjectSettings { repo, .. } = &change
        && silt_types::is_personal(repo)
    {
        return Err(bad_request("chats and memory have no settings of a project"));
    }
    require_admin(db, caller.user).await?;
    match change {
        OrgChange::Name { name } => {
            let name = name.trim();
            if name.chars().count() > 100 || name.chars().any(char::is_control) {
                return Err(bad_request("an org's name is at most 100 characters, on one line"));
            }
            sqlx::query!("UPDATE org SET name = ? WHERE id = 1", name).execute(db).await?;
        }
        OrgChange::DefaultVisibility { visibility } => {
            let visibility = visibility.to_string();
            sqlx::query!("UPDATE org SET default_visibility = ? WHERE id = 1", visibility).execute(db).await?;
        }
        OrgChange::Links { on } => {
            // Turned off, every link made until now stops for good.
            let now = now_ms();
            sqlx::query!(
                "UPDATE org SET links = ?, links_off_ms = CASE WHEN ? THEN links_off_ms ELSE ? END WHERE id = 1",
                on,
                on,
                now,
            )
            .execute(db)
            .await?;
        }
        OrgChange::Policy { policy } => {
            let policy = serde_json::to_string(&policy).map_err(|error| bad_request(error.to_string()))?;
            let now = now_ms();
            sqlx::query!("UPDATE org SET policy = ?, policy_ms = ? WHERE id = 1", policy, now).execute(db).await?;
        }
        OrgChange::Claims { claims } => {
            let claims = silt_workspace::check_claims(&claims).map_err(|bad| bad_request(bad.to_string()))?;
            let mut tx = crate::write_transaction(db).await?;
            sqlx::query!("DELETE FROM org_claims").execute(&mut *tx).await?;
            for claim in &claims {
                sqlx::query!("INSERT INTO org_claims (pattern) VALUES (?)", claim).execute(&mut *tx).await?;
            }
            tx.commit().await?;
        }
        OrgChange::Defaults { defaults } => {
            if let Some(mib) = defaults.record_limit_mib {
                silt_workspace::check_record_limit(mib).map_err(|bad| bad_request(bad.to_string()))?;
            }
            let defaults = serde_json::to_string(&defaults).map_err(|error| bad_request(error.to_string()))?;
            sqlx::query!("UPDATE org SET defaults = ? WHERE id = 1", defaults).execute(db).await?;
        }
        OrgChange::Sync { sync } => {
            set_sync(db, sync, now_ms()).await?;
            if !sync.agent_status {
                crate::control::forget_reports(&server).await;
            }
        }
        OrgChange::ProjectSettings { repo, name, default_agent, default_preset, git_notes, forge_comments } => {
            let change = crate::projects::SettingsChange { name, default_agent, default_preset, git_notes, forge_comments };
            crate::projects::change_settings(db, &repo, change).await?;
        }
    }
    // The org's sync level may have put threads in the trash, or out.
    server.threads_changed(crate::events::Moved::Everyone);
    Ok(StatusCode::NO_CONTENT)
}
