//! Projects as the org's members see them (ADR 0023, ADR 0172).

use std::collections::HashMap;

use std::str::FromStr;

use axum::Json;
use axum::extract::{Extension, Path as UrlPath, State};
use axum::http::StatusCode;
use silt_proto::project::{Member, MemberSource, SetMembers, check_change, check_members};
use silt_proto::{GitNotes, MoveChat, ProjectInfo, ProjectsReply, Visibility, project_name};
use silt_types::MemberPath;
use silt_types::ThreadId;
use sqlx::SqliteExecutor;
use sqlx::sqlite::SqlitePool;

use crate::{ApiError, Caller, Server, UserId, bad_request, forbidden, id_bytes, not_found, now_ms, orgs};

/// The org's projects, with how many of their threads the caller can see.
/// Chats and memory are no project's.
pub(crate) async fn list(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<ProjectsReply>, ApiError> {
    let db = server.db();
    let viewer = server.viewer(caller.user).await?;
    let threads =
        sqlx::query!(r#"SELECT id AS "id!: Vec<u8>", repo FROM threads WHERE deleted_ms IS NULL"#).fetch_all(db).await?;
    let mut seen: HashMap<String, u32> = HashMap::new();
    for thread in threads {
        let Ok(bytes) = <[u8; 16]>::try_from(thread.id.as_slice()) else {
            continue;
        };
        if viewer.sees_thread(ThreadId(u128::from_be_bytes(bytes))) {
            *seen.entry(thread.repo).or_default() += 1;
        }
    }
    let rows = sqlx::query!(
        r#"SELECT repo AS "repo!", name, origin_url, visibility, default_agent, default_preset, git_notes,
            forge_comments AS "forge_comments: bool"
        FROM projects ORDER BY repo"#,
    )
    .fetch_all(db)
    .await?;
    let mut members = all_members(db).await?;
    let projects = rows
        .into_iter()
        .filter(|row| !row.repo.is_empty() && !silt_types::is_personal(&row.repo))
        .map(|row| ProjectInfo {
            members: members.remove(&row.repo).unwrap_or_default(),
            name: row.name.unwrap_or_else(|| project_name(&row.repo)),
            threads: seen.get(&row.repo).copied().unwrap_or_default(),
            origin_url: row.origin_url,
            visibility: row.visibility.and_then(|visibility| visibility.parse::<Visibility>().ok()),
            default_agent: row.default_agent,
            default_preset: row.default_preset,
            git_notes: row.git_notes.parse().unwrap_or_default(),
            forge_comments: row.forge_comments,
            repo: row.repo,
        })
        .collect();
    Ok(Json(ProjectsReply { projects }))
}

/// Keeps where the project is cloned from, as the machine registering one
/// of its threads fetches it.
pub(crate) async fn note_origin(db: &SqlitePool, repo: &str, origin_url: &str) -> Result<(), sqlx::Error> {
    sqlx::query!("UPDATE projects SET origin_url = ? WHERE repo = ?", origin_url, repo).execute(db).await?;
    Ok(())
}

/// Moves one of the caller's chats into the project its folder became
/// (ADR 0059). It keeps its own visibility, private unless they shared it.
pub(crate) async fn move_chat(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    UrlPath(thread): UrlPath<String>,
    Json(body): Json<MoveChat>,
) -> Result<StatusCode, ApiError> {
    let db = server.db();
    let thread = ThreadId::from_str(&thread).map_err(|_| bad_request("invalid thread id"))?;
    let repo = body.repo.trim();
    if repo.is_empty() || silt_types::is_chat(repo) {
        return Err(bad_request("name the project the chat moves to"));
    }
    let id = id_bytes(thread.0);
    let row = sqlx::query!(
        r#"SELECT owner_id AS "owner_id: UserId", repo, family_id FROM threads WHERE id = ? AND deleted_ms IS NULL"#,
        id
    )
    .fetch_optional(db)
    .await?
    .ok_or_else(not_found)?;
    if row.owner_id != caller.user {
        return Err(forbidden("only the chat's owner can move it"));
    }
    if !silt_types::is_chat(&row.repo) {
        return Err(bad_request("the thread isn't a chat"));
    }
    let mut tx = crate::write_transaction(db).await?;
    sqlx::query!("UPDATE threads SET repo = ? WHERE id = ?", repo, id).execute(&mut *tx).await?;
    sqlx::query!("UPDATE families SET repo = ? WHERE id = ? AND root_thread = ?", repo, row.family_id, id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    crate::orgs::note_project(db, repo).await?;
    if let Some(origin_url) = body.origin_url {
        note_origin(db, repo, &silt_proto::shareable_url(&origin_url)).await?;
    }
    server.threads_changed(crate::events::Moved::Thread { thread, owner: caller.user });
    Ok(StatusCode::NO_CONTENT)
}

/// A setting as the change gives it: `None` to keep it, empty to clear it.
fn cleared(value: Option<String>) -> Option<Option<String>> {
    value.map(|value| Some(value.trim().to_owned()).filter(|value| !value.is_empty()))
}

/// Names agents and presets: what registries and daemons use for ids.
fn valid_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 100 && value.chars().all(|c| c.is_ascii_alphanumeric() || "-_.@/".contains(c))
}

/// What a settings change sets; `None` keeps a setting as it is.
pub(crate) struct SettingsChange {
    pub name: Option<String>,
    pub default_agent: Option<String>,
    pub default_preset: Option<String>,
    pub git_notes: Option<GitNotes>,
    pub forge_comments: Option<bool>,
}

pub(crate) async fn change_settings(db: &SqlitePool, repo: &str, change: SettingsChange) -> Result<(), ApiError> {
    let SettingsChange { name, default_agent, default_preset, git_notes, forge_comments } = change;
    sqlx::query_scalar!("SELECT 1 FROM projects WHERE repo = ?", repo).fetch_optional(db).await?.ok_or_else(not_found)?;
    let (name, agent, preset) = (cleared(name), cleared(default_agent), cleared(default_preset));
    if name.as_ref().and_then(Option::as_ref).is_some_and(|name| name.chars().count() > 100) {
        return Err(bad_request("a project's name is at most 100 characters"));
    }
    if [&agent, &preset].into_iter().flatten().flatten().any(|id| !valid_id(id)) {
        return Err(bad_request("agents and presets are named by their ids"));
    }
    let mut tx = crate::write_transaction(db).await?;
    if let Some(name) = name {
        sqlx::query!("UPDATE projects SET name = ? WHERE repo = ?", name, repo).execute(&mut *tx).await?;
    }
    if let Some(agent) = agent {
        sqlx::query!("UPDATE projects SET default_agent = ? WHERE repo = ?", agent, repo).execute(&mut *tx).await?;
    }
    if let Some(preset) = preset {
        sqlx::query!("UPDATE projects SET default_preset = ? WHERE repo = ?", preset, repo).execute(&mut *tx).await?;
    }
    if let Some(notes) = git_notes.map(|notes| notes.to_string()) {
        sqlx::query!("UPDATE projects SET git_notes = ? WHERE repo = ?", notes, repo).execute(&mut *tx).await?;
    }
    if let Some(on) = forge_comments {
        sqlx::query!("UPDATE projects SET forge_comments = ? WHERE repo = ?", on, repo).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// What a member is kept as: its kind, its source and its subfolder.
fn stored(source: &MemberSource) -> (&'static str, &str, Option<&str>) {
    match source {
        MemberSource::Repository { project } => ("repository", project, None),
        MemberSource::Folder { path } => ("folder", path, None),
        MemberSource::Subfolder { project, subfolder } => ("subfolder", project, Some(subfolder)),
    }
}

/// The project whose threads the org must take for a member to be one:
/// a repository's, or a folder's own (ADR 0053).
pub(crate) fn member_project(source: &MemberSource) -> &str {
    stored(source).1
}

struct StoredMember {
    member: Member,
    added_ms: i64,
}

/// The members of every multi-repo project, in their order, each marked
/// fixed once a thread made after it was added holds it: new threads get
/// every member (ADR 0225).
async fn all_members(db: &SqlitePool) -> Result<HashMap<String, Vec<Member>>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT m.project, m.path, m.kind, m.source, m.subfolder,
            EXISTS (SELECT 1 FROM threads t WHERE t.repo = m.project AND t.created_ms >= m.added_ms) AS "fixed!: bool"
        FROM project_members m ORDER BY m.project, m.position"#
    )
    .fetch_all(db)
    .await?;
    let mut members: HashMap<String, Vec<Member>> = HashMap::new();
    for row in rows {
        if let Some(member) = member_of(&row.path, &row.kind, row.source, row.subfolder, row.fixed) {
            members.entry(row.project).or_default().push(member);
        }
    }
    Ok(members)
}

async fn members_of(db: impl SqliteExecutor<'_>, project: &str) -> Result<Vec<StoredMember>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT m.path, m.kind, m.source, m.subfolder, m.added_ms,
            EXISTS (SELECT 1 FROM threads t WHERE t.repo = m.project AND t.created_ms >= m.added_ms) AS "fixed!: bool"
        FROM project_members m WHERE m.project = ? ORDER BY m.position"#,
        project,
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let member = member_of(&row.path, &row.kind, row.source, row.subfolder, row.fixed)?;
            Some(StoredMember { member, added_ms: row.added_ms })
        })
        .collect())
}

fn member_of(path: &str, kind: &str, source: String, subfolder: Option<String>, fixed: bool) -> Option<Member> {
    let source = match (kind, subfolder) {
        ("repository", None) => MemberSource::Repository { project: source },
        ("folder", None) => MemberSource::Folder { path: source },
        ("subfolder", Some(subfolder)) => MemberSource::Subfolder { project: source, subfolder },
        _ => return None,
    };
    Some(Member { path: MemberPath::new(path).ok()?, source, fixed })
}

/// Makes a multi-repo project, or changes its name and members (ADR 0225).
/// Anyone in the org makes one, and changes one no thread is in yet; once
/// one is, only the org's admins change it, as they do other projects.
pub(crate) async fn set_members(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<SetMembers>,
) -> Result<StatusCode, ApiError> {
    let db = server.db();
    if silt_types::multi_of(&body.repo).is_none() {
        return Err(bad_request("name a multi-repo project as silt:multi/<id>"));
    }
    let name = body.name.trim();
    if name.is_empty() || name.len() > 200 || name.chars().any(char::is_control) {
        return Err(bad_request("a project's name is 1 to 200 characters"));
    }
    check_members(&body.members).map_err(|error| bad_request(error.to_string()))?;
    for member in &body.members {
        orgs::require_thread(db, member_project(&member.source)).await?;
    }
    let threads = sqlx::query_scalar!("SELECT COUNT(*) FROM threads WHERE repo = ?", body.repo).fetch_one(db).await?;
    if threads > 0 {
        orgs::require_admin(db, caller.user).await?;
    }
    let mut tx = db.begin().await?;
    orgs::note_project(&mut *tx, &body.repo).await?;
    let now = members_of(&mut *tx, &body.repo).await?;
    let held: Vec<Member> = now.iter().map(|stored| stored.member.clone()).collect();
    check_change(&held, &body.members).map_err(|error| bad_request(error.to_string()))?;
    sqlx::query!("UPDATE projects SET name = ? WHERE repo = ?", name, body.repo).execute(&mut *tx).await?;
    sqlx::query!("DELETE FROM project_members WHERE project = ?", body.repo).execute(&mut *tx).await?;
    let at = now_ms();
    for (position, member) in body.members.iter().enumerate() {
        // A member kept as it was keeps when it was added, so threads made
        // since still hold it.
        let added_ms = now
            .iter()
            .find(|stored| stored.member.path == member.path && stored.member.source == member.source)
            .map_or(at, |stored| stored.added_ms);
        let (kind, source, subfolder) = stored(&member.source);
        let (path, position) = (member.path.as_str(), i64::try_from(position).unwrap_or(i64::MAX));
        sqlx::query!(
            "INSERT INTO project_members (project, path, kind, source, subfolder, position, added_ms) VALUES (?, ?, ?, ?, ?, ?, ?)",
            body.repo,
            path,
            kind,
            source,
            subfolder,
            position,
            added_ms,
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The projects of a multi-repo project's members, for its threads' checks.
pub(crate) async fn member_projects(db: &SqlitePool, project: &str) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar!("SELECT source FROM project_members WHERE project = ? ORDER BY position", project).fetch_all(db).await
}
