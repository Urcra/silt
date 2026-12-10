//! The org's people, as its admins manage them from the web UI: invites,
//! roles, accounts, members' machines and removal (ADR 0172).

use axum::Json;
use axum::extract::{Extension, State};
use silt_proto::{FormerMember, InviteInfo, Machine, OrgPeople, OrgRole, PeopleChange, PeopleReply, Person};
use sqlx::sqlite::SqlitePool;

use crate::accounts::{create_invite, hash_password, random_token, sign_out_everywhere, user_by_name};
use crate::orgs::{require_admin, settings};
use crate::{ApiError, Caller, Server, UserId, bad_request, now_ms};

/// The longest an invite lasts.
const MAX_INVITE_DAYS: u32 = 90;

pub(crate) async fn list(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<OrgPeople>, ApiError> {
    let db = server.db();
    require_admin(db, caller.user).await?;
    let settings = settings(db).await?;
    let users = sqlx::query!(
        r#"SELECT id AS "id!: UserId", name, display_name, admin AS "admin: bool", disabled AS "disabled: bool",
                  removed_ms, (SELECT name FROM users AS by WHERE by.id = users.removed_by) AS removed_by
           FROM users ORDER BY name"#
    )
    .fetch_all(db)
    .await?;
    let devices =
        sqlx::query!(r#"SELECT user_id AS "user_id: UserId", name, last_used_ms, policy_ms FROM devices ORDER BY name"#)
            .fetch_all(db)
            .await?;
    let mut people = Vec::new();
    let mut former = Vec::new();
    for user in users {
        if let Some(at_ms) = user.removed_ms {
            former.push(FormerMember { user: user.name, removed_by: user.removed_by, at_ms });
            continue;
        }
        let machines = devices
            .iter()
            .filter(|device| device.user_id == user.id)
            .map(|device| Machine {
                name: device.name.clone(),
                last_seen_ms: settings.sync.last_seen.then_some(device.last_used_ms),
                policy_ms: device.policy_ms,
            })
            .collect();
        people.push(Person {
            user: user.name,
            display_name: user.display_name,
            role: if user.admin { OrgRole::Admin } else { OrgRole::Member },
            disabled: user.disabled,
            you: user.id == caller.user,
            machines,
        });
    }
    former.sort_by_key(|former| std::cmp::Reverse(former.at_ms));
    let now = now_ms();
    let invites = sqlx::query!(
        r#"SELECT token_hash, hint, admin AS "admin: bool", expires_ms,
                  (SELECT name FROM users WHERE users.id = invites.created_by) AS created_by
           FROM invites WHERE used_by IS NULL AND expires_ms > ? ORDER BY created_ms"#,
        now
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|row| InviteInfo {
        id: invite_id(&row.token_hash),
        hint: row.hint,
        admin: row.admin,
        created_by: row.created_by,
        expires_ms: row.expires_ms,
    })
    .collect();
    Ok(Json(OrgPeople { people, invites, former, policy_ms: settings.policy_ms, last_seen: settings.sync.last_seen }))
}

/// An invite named by the start of its token's hash, which never shows the
/// token itself.
fn invite_id(token_hash: &[u8]) -> String {
    token_hash.iter().take(8).map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) async fn change(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    Json(change): Json<PeopleChange>,
) -> Result<Json<PeopleReply>, ApiError> {
    let db = server.db();
    require_admin(db, caller.user).await?;
    let mut reply = PeopleReply::default();
    match change {
        PeopleChange::Invite { days, admin } => {
            if !(1..=MAX_INVITE_DAYS).contains(&days) {
                return Err(bad_request(format!("an invite lasts 1 to {MAX_INVITE_DAYS} days")));
            }
            let token = create_invite(db, Some(caller.user), days, admin).await?;
            reply.link = Some(format!("{}/signup?invite={token}", server.config().public_url()));
        }
        PeopleChange::RevokeInvite { id } => {
            let pending = sqlx::query_scalar!("SELECT token_hash FROM invites WHERE used_by IS NULL").fetch_all(db).await?;
            let token_hash = pending.into_iter().find(|hash| invite_id(hash) == id).ok_or_else(crate::not_found)?;
            sqlx::query!("DELETE FROM invites WHERE token_hash = ?", token_hash).execute(db).await?;
        }
        PeopleChange::Role { user, admin } => {
            let user = member(db, &user).await?;
            if !admin {
                keeps_an_admin(db, user).await?;
            }
            sqlx::query!("UPDATE users SET admin = ? WHERE id = ?", admin, user).execute(db).await?;
        }
        PeopleChange::ResetPassword { user } => {
            let user = member(db, &user).await?;
            let password = random_token();
            let password_hash = hash_password(&password);
            sqlx::query!("UPDATE users SET password_hash = ? WHERE id = ?", password_hash, user).execute(db).await?;
            reply.password = Some(password);
        }
        PeopleChange::SignOut { user } => sign_out_everywhere(db, member(db, &user).await?).await?,
        PeopleChange::Disable { user, disabled } => {
            let user = member(db, &user).await?;
            if disabled {
                keeps_an_admin(db, user).await?;
            }
            sqlx::query!("UPDATE users SET disabled = ? WHERE id = ?", disabled, user).execute(db).await?;
            if disabled {
                sign_out_everywhere(db, user).await?;
            }
        }
        PeopleChange::Remove { user } => {
            let user = member(db, &user).await?;
            keeps_an_admin(db, user).await?;
            depart(db, user, now_ms(), Some(caller.user)).await?;
        }
    }
    Ok(Json(reply))
}

/// A current member, by name.
async fn member(db: &SqlitePool, name: &str) -> Result<UserId, ApiError> {
    let user = user_by_name(db, name).await?.ok_or_else(|| bad_request(format!("no member named {name}")))?;
    let removed = sqlx::query_scalar!("SELECT removed_ms FROM users WHERE id = ?", user.id).fetch_one(db).await?;
    if removed.is_some() {
        return Err(bad_request(format!("{name} is no longer a member")));
    }
    Ok(user.id)
}

/// Refuses what would leave the org with no admin who can sign in.
async fn keeps_an_admin(db: &SqlitePool, losing: UserId) -> Result<(), ApiError> {
    let others = sqlx::query_scalar!(
        "SELECT COUNT(*) FROM users WHERE admin = 1 AND disabled = 0 AND removed_ms IS NULL AND id != ?",
        losing
    )
    .fetch_one(db)
    .await?;
    if others == 0 {
        return Err(bad_request("the org needs another admin first; make one, then try again"));
    }
    Ok(())
}

/// Ends `user`'s membership at `at_ms`, by `by` or by themselves: their
/// account is disabled and kept for what they made, and their devices,
/// signed out, hear they're no longer a member (ADR 0172).
async fn depart(db: &SqlitePool, user: UserId, at_ms: i64, by: Option<UserId>) -> Result<(), ApiError> {
    let now = now_ms();
    let mut tx = crate::write_transaction(db).await?;
    sqlx::query!(
        "INSERT OR IGNORE INTO departed_devices (token_hash, user_id, departed_ms) SELECT token_hash, user_id, ? FROM devices WHERE user_id = ?",
        now,
        user,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!("UPDATE users SET disabled = 1, admin = 0, removed_ms = ?, removed_by = ? WHERE id = ?", at_ms, by, user,)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    sign_out_everywhere(db, user).await?;
    Ok(())
}

/// A member leaving the org from their machine, which may have left a while
/// before it could say so.
pub(crate) async fn leave(
    State(server): State<Server>,
    Extension(caller): Extension<Caller>,
    Json(request): Json<silt_proto::LeaveRequest>,
) -> Result<axum::http::StatusCode, ApiError> {
    let at_ms = request.left_ms.min(now_ms());
    depart(server.db(), caller.user, at_ms, None).await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}
