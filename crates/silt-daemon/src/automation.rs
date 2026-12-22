//! Durable local receipts. Claim an operation before placing a thread or sending a
//! prompt. A crash between claim and completion leaves an unknown outcome.
use crate::{
    core::{Core, CoreError},
    protocol::StartOptions,
    sides::Reach,
};
use rusqlite::{Connection, OptionalExtension, params};
use silt_client::automation::{Binding, Create, Delivery, Operation, Outcome, Phase};
use std::path::Path;
use uuid::Uuid;

/// SQLite can wait for disk or a writer. Keep that wait off the daemon's Tokio worker.
async fn on_disk<T: Send + 'static>(
    dir: &Path,
    work: impl FnOnce(&Path) -> Result<T, CoreError> + Send + 'static,
) -> Result<T, CoreError> {
    let dir = dir.to_owned();
    tokio::task::spawn_blocking(move || work(&dir)).await?
}

fn db_error(_: rusqlite::Error) -> CoreError {
    CoreError::Invalid("automation receipt store unavailable".into())
}
fn db(dir: &Path) -> Result<Connection, CoreError> {
    let db = Connection::open(dir.join("automation.sqlite3")).map_err(db_error)?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS operations (id TEXT PRIMARY KEY, fingerprint TEXT NOT NULL, result TEXT);
    CREATE TABLE IF NOT EXISTS bindings (dispatch TEXT PRIMARY KEY, thread TEXT NOT NULL, run TEXT NOT NULL, current INTEGER NOT NULL);").map_err(db_error)?;
    Ok(db)
}
fn stored(db: &Connection, id: Uuid) -> Result<Option<(String, Option<String>)>, CoreError> {
    db.query_row("SELECT fingerprint,result FROM operations WHERE id=?1", [id.to_string()], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(db_error)
}
fn decode(result: Option<String>) -> Result<Outcome, CoreError> {
    result
        .map(|s| serde_json::from_str(&s).map_err(|_| CoreError::Invalid("invalid automation receipt".into())))
        .unwrap_or(Ok(Outcome::Unknown))
}
pub(crate) async fn receipt(dir: &Path, id: Uuid) -> Result<Outcome, CoreError> {
    on_disk(dir, move |dir| decode(stored(&db(dir)?, id)?.and_then(|r| r.1))).await
}
fn claim(dir: &Path, id: Uuid, work: &Operation) -> Result<Option<Outcome>, CoreError> {
    let fingerprint = blake3::hash(&serde_json::to_vec(work).map_err(CoreError::HookInput)?).to_hex().to_string();
    let db = db(dir)?;
    let inserted = db
        .execute(
            "INSERT INTO operations(id,fingerprint) VALUES(?1,?2) ON CONFLICT(id) DO NOTHING",
            params![id.to_string(), fingerprint],
        )
        .map_err(db_error)?;
    if inserted == 1 {
        return Ok(None);
    }
    match stored(&db, id)? {
        Some((old, result)) if old == fingerprint => Ok(Some(decode(result)?)),
        _ => Ok(Some(Outcome::Conflict)),
    }
}
pub(crate) async fn binding(core: &Core, dispatch: Uuid) -> Result<Option<Binding>, CoreError> {
    let row: Option<(String, String)> = on_disk(&core.data_dir, move |dir| {
        db(dir)?
            .query_row("SELECT thread,run FROM bindings WHERE dispatch=?1 AND current=1", [dispatch.to_string()], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .map_err(db_error)
    })
    .await?;
    let Some((thread, run)) = row else { return Ok(None) };
    let id = core.find_thread(&thread)?;
    let Some(active) = core.acp.get(&id).filter(|_| core.agent_state(id).is_some_and(|s| s.running())) else { return Ok(None) };
    if active.active_dispatch != Some(dispatch) || active.public_id.to_string() != run || core.personal.mine(id).settled {
        return Ok(None);
    }
    let workspace_id = core.start_workspace(Some(&thread), None, None)?.id.as_str().to_owned();
    Ok(Some(Binding { workspace_id, thread_id: thread, dispatch_id: dispatch, run_id: active.public_id }))
}
fn bind(dir: &Path, thread: &str, run: Uuid, dispatch: Uuid) -> Result<bool, CoreError> {
    let mut db = db(dir)?;
    let tx = db.transaction().map_err(db_error)?;
    let existing: Option<(String, String, bool)> = tx
        .query_row("SELECT thread,run,current FROM bindings WHERE dispatch=?1", [dispatch.to_string()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()
        .map_err(db_error)?;
    if let Some((t, r, current)) = existing {
        return Ok(current && t == thread && r == run.to_string());
    }
    tx.execute("UPDATE bindings SET current=0 WHERE thread=?1 AND current=1", [thread]).map_err(db_error)?;
    tx.execute("INSERT INTO bindings VALUES(?1,?2,?3,1)", params![dispatch.to_string(), thread, run.to_string()])
        .map_err(db_error)?;
    tx.commit().map_err(db_error)?;
    Ok(true)
}
async fn bind_dispatch(dir: &Path, thread: &str, run: Uuid, dispatch: Uuid) -> Result<bool, CoreError> {
    let thread = thread.to_owned();
    on_disk(dir, move |dir| bind(dir, &thread, run, dispatch)).await
}

fn refused(thread: Option<String>, phase: Phase, kind: Option<silt_proto::StartErrorKind>, reason: &str) -> Outcome {
    Outcome::Rejected { thread, phase, startup: kind, diagnostic: reason.into() }
}
pub(crate) async fn execute(agents: &Reach, files: &Reach, id: Uuid, work: Operation) -> Result<Outcome, CoreError> {
    let request = work.clone();
    if let Some(prior) = agents
        .call("claim automation operation", move |core| {
            Box::pin(async move { on_disk(&core.data_dir, move |dir| claim(dir, id, &request)).await })
        })
        .await??
    {
        return Ok(prior);
    }
    let result = match work {
        Operation::Create(spec) => create(agents, files, spec).await?,
        Operation::Prompt { thread, dispatch, text } => prompt(agents, files, thread, dispatch, text).await?,
    };
    let saved = result.clone();
    agents
        .call("record automation receipt", move |core| {
            Box::pin(async move {
                on_disk(&core.data_dir, move |dir| {
                    db(dir)?
                        .execute(
                            "UPDATE operations SET result=?2 WHERE id=?1",
                            params![id.to_string(), serde_json::to_string(&saved).map_err(CoreError::HookInput)?],
                        )
                        .map_err(db_error)?;
                    Ok::<_, CoreError>(())
                })
                .await
            })
        })
        .await??;
    Ok(result)
}
async fn create(agents: &Reach, files: &Reach, spec: Create) -> Result<Outcome, CoreError> {
    let options = StartOptions {
        chat: true,
        workspace: Some(spec.workspace),
        title: spec.title,
        settings: spec.settings.into_iter().collect(),
        labels: spec.labels.into_iter().collect(),
        ..Default::default()
    };
    let plan = agents
        .call("plan automation chat", move |core| Box::pin(async move { core.acp_start_plan(None, None, &spec.agent, options) }))
        .await?;
    let plan = match plan {
        Ok(p) => p,
        Err(e) => {
            return Ok(refused(
                None,
                Phase::Plan,
                Some(silt_proto::classify_start_error(&e.to_string(), false)),
                "chat start refused",
            ));
        }
    };
    let place = plan.place.clone();
    let placed = files.call("place automation chat", move |core| Box::pin(core.place_agent(place))).await??;
    let thread = placed.thread.to_string();
    match agents.call("start automation chat", move |core| Box::pin(core.acp_start_placed(plan, placed))).await? {
        Ok(thread) => Ok(Outcome::Created { thread }),
        Err(e) => Ok(refused(
            Some(thread),
            Phase::Start,
            Some(silt_proto::classify_start_error(&e.to_string(), false)),
            "chat created but start refused",
        )),
    }
}
async fn prompt(agents: &Reach, files: &Reach, thread: String, dispatch: Uuid, text: String) -> Result<Outcome, CoreError> {
    let selector = thread.clone();
    let status = agents
        .call("inspect automation thread", move |core| Box::pin(async move { core.thread_status(&selector).await }))
        .await??;
    if thread != status.thread || status.settled || status.waiting_on_owner || status.queued != 0 || text.trim().is_empty() {
        return Ok(refused(Some(thread), Phase::Prepare, None, "thread is unavailable for this objective"));
    }
    if !status.running {
        let Some(agent) = status.agent_id else {
            return Ok(refused(Some(thread), Phase::Prepare, None, "no known agent to resume"));
        };
        // Prepare the checkout without a prompt. Recheck all admission conditions
        // on the agent side after placement, in the same turn as activation.
        let id = thread.parse().map_err(|_| CoreError::Invalid("invalid thread id".into()))?;
        let placed = files
            .call("place automation resume", move |core| Box::pin(core.place_agent(crate::acp::Place::Thread(id))))
            .await??;
        return agents
            .call("activate automation resume", move |core| {
                Box::pin(async move {
                    let current = core.thread_status(&thread).await?;
                    if current.running
                        || current.settled
                        || current.waiting_on_owner
                        || core.background_here(id) > 0
                        || !core.queue(id).await?.is_empty()
                        || !core.approvals_view(Some(&thread), false).await?.is_empty()
                    {
                        return Ok(refused(Some(thread), Phase::Prepare, None, "thread is unavailable for resume"));
                    }
                    let options = StartOptions { prompt: Some(text), ..Default::default() };
                    let plan = match core.acp_start_plan(Some(&thread), None, &agent, options) {
                        Ok(plan) => plan,
                        Err(e) => {
                            return Ok(refused(
                                Some(thread),
                                Phase::Start,
                                Some(silt_proto::classify_start_error(&e.to_string(), false)),
                                "agent restart refused",
                            ));
                        }
                    };
                    let run = Uuid::new_v4();
                    if !bind_dispatch(&core.data_dir, &thread, run, dispatch).await? {
                        return Ok(Outcome::Conflict);
                    }
                    match core.acp_start_bound(plan, placed, run, Some(dispatch)).await {
                        Ok(_) => Ok(Outcome::Delivered { thread, dispatch, run, disposition: Delivery::Started }),
                        Err(_) => Ok(Outcome::Unknown),
                    }
                })
            })
            .await?;
    }
    agents
        .call("deliver automation prompt", move |core| {
            Box::pin(async move {
                let id = core.find_thread(&thread)?;
                let current = core.thread_status(&thread).await?;
                let Some(run) = current.run else {
                    return Ok(refused(Some(thread), Phase::Prepare, current.start_error, "agent stopped"));
                };
                if status.run.is_some_and(|r| r != run)
                    || current.settled
                    || current.waiting_on_owner
                    || core.background_here(id) > 0
                    || !core.queue(id).await?.is_empty()
                    || !core.approvals_view(Some(&thread), false).await?.is_empty()
                    || current.state != silt_proto::AgentState::Idle
                {
                    return Ok(refused(Some(thread), Phase::Prepare, None, "agent is not ready for a new objective"));
                }
                if !bind_dispatch(&core.data_dir, &thread, run, dispatch).await? {
                    return Ok(Outcome::Conflict);
                }
                let disposition = core.acp_prompt_for_dispatch(&thread, &text, false, Default::default(), Some(dispatch)).await?;
                Ok(Outcome::Delivered {
                    thread,
                    dispatch,
                    run,
                    disposition: match disposition {
                        "sent" => Delivery::Sent,
                        "queued" => Delivery::Queued,
                        _ => return Ok(Outcome::Unknown),
                    },
                })
            })
        })
        .await?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn unfinished_operation_survives_reopen_and_conflicting_reuse() {
        let home = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        let dispatch = Uuid::new_v4();
        let work = |text: &str| Operation::Prompt { thread: "t".into(), dispatch, text: text.into() };
        assert!(claim(home.path(), id, &work("first")).unwrap().is_none());
        assert!(matches!(claim(home.path(), id, &work("first")).unwrap(), Some(Outcome::Unknown)));
        assert!(matches!(claim(home.path(), id, &work("second")).unwrap(), Some(Outcome::Conflict)));
        assert!(matches!(receipt(home.path(), id).await.unwrap(), Outcome::Unknown));
    }
    #[test]
    fn a_replaced_dispatch_cannot_be_reactivated() {
        let home = tempfile::tempdir().unwrap();
        let run = Uuid::new_v4();
        let first = Uuid::new_v4();
        assert!(bind(home.path(), "t", run, first).unwrap());
        assert!(bind(home.path(), "t", run, first).unwrap());
        assert!(!bind(home.path(), "t", Uuid::new_v4(), first).unwrap());
        assert!(bind(home.path(), "t", run, Uuid::new_v4()).unwrap());
        assert!(!bind(home.path(), "t", run, first).unwrap());
    }
}
