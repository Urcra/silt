//! Captured Codex children restore through the native rollout store and
//! remain readable as their parent's side transcripts (#108).

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use silt_agents::{Agent, CheckedSession, Entry, RecordedSession, codex};

const FORMER_PARENT: &str = "019a0000-0000-7000-8000-000000000001";
const PARENT: &str = "019a0000-0000-7000-8000-000000000002";
const CHILD: &str = "019a0000-0000-7000-8000-000000000003";
const FORMER_ROOT: &str = "/recorded/root";
const FORMER_CWD: &str = "/recorded/root/project";
const PARENT_STAMP: &str = "2021-01-02T03:04:05.000Z";
const CHILD_STAMP: &str = "2021-01-03T00:00:01.000Z";
const CHILD_ANSWER: &str = "The child independently checked the lexer and found the missing delimiter while reading ";

fn assistant(text: &str) -> String {
    json!({"type": "response_item", "payload": {
        "type": "message", "role": "assistant", "content": [{"type": "output_text", "text": text}]
    }})
    .to_string()
}

fn recorded(legacy_parent: bool) -> CheckedSession {
    let main = vec![
        json!({"type": "session_meta", "payload": {
            "id": FORMER_PARENT, "timestamp": PARENT_STAMP, "cwd": FORMER_CWD
        }})
        .to_string(),
        assistant("The parent delegated the lexer check."),
    ];
    let mut child_meta = json!({"id": CHILD, "timestamp": CHILD_STAMP, "cwd": FORMER_CWD});
    if legacy_parent {
        child_meta["parent_thread_id"] = json!(FORMER_PARENT);
    } else {
        child_meta["source"] = json!({"subagent": {"thread_spawn": {"parent_thread_id": FORMER_PARENT, "depth": 1}}});
    }
    let child = vec![
        json!({"type": "session_meta", "payload": child_meta}).to_string(),
        json!({"type": "event_msg", "payload": {"type": "user_message", "message": "Check the lexer independently."}})
            .to_string(),
        json!({"type": "turn_context", "payload": {"cwd": FORMER_CWD}}).to_string(),
        assistant(&format!("{CHILD_ANSWER}{FORMER_ROOT}/src/answer.rs.")),
    ];
    RecordedSession {
        id: PARENT.into(),
        former_ids: vec![FORMER_PARENT.into()],
        former_cwds: vec![FORMER_CWD.into()],
        former_roots: vec![FORMER_ROOT.into()],
        main,
        subagents: vec![(CHILD.into(), child)],
        ..Default::default()
    }
    .checked()
    .expect("safe recorded names")
}

fn rows(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .expect("reads rollout")
        .lines()
        .map(|line| serde_json::from_str(line).expect("JSON record"))
        .collect()
}

fn answers(agent: &dyn Agent, path: &Path) -> Vec<String> {
    let mut reader = agent.reader();
    fs::read_to_string(path)
        .expect("reads rollout")
        .lines()
        .flat_map(|line| reader.push(line).entries)
        .filter_map(|entry| if let Entry::Assistant { text } = entry { Some(text) } else { None })
        .collect()
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).expect("reads directory") {
        let entry = entry.expect("directory entry");
        if entry.file_type().expect("file type").is_dir() {
            files.extend(files_under(&entry.path()));
        } else {
            files.push(entry.path());
        }
    }
    files
}

fn check_restored(home: &Path, root: &Path, cwd: &Path, parent: &Path, child: &Path, legacy_parent: bool) {
    let agent = silt_agents::agent("codex").expect("Codex adapter");
    assert_eq!(codex::subagent_rollouts(parent), vec![(CHILD.to_owned(), child.to_owned())]);
    assert_eq!(agent.side_transcripts(parent), vec![(CHILD.to_owned(), child.to_owned())]);
    let parent_rows = rows(parent);
    assert_eq!(parent_rows[0]["payload"]["id"], PARENT);
    assert_eq!(parent_rows[0]["payload"]["cwd"], cwd.to_string_lossy().as_ref());
    let child_rows = rows(child);
    assert_eq!(child_rows[0]["payload"]["id"], CHILD, "the child keeps its own identity");
    assert_eq!(child_rows[0]["payload"]["cwd"], cwd.to_string_lossy().as_ref());
    let link = if legacy_parent {
        &child_rows[0]["payload"]["parent_thread_id"]
    } else {
        child_rows[0].pointer("/payload/source/subagent/thread_spawn/parent_thread_id").expect("nested parent link")
    };
    assert_eq!(link, PARENT, "the child now belongs to the restored parent");
    assert_eq!(child_rows[2]["payload"]["cwd"], cwd.to_string_lossy().as_ref());
    assert_eq!(answers(agent, parent), ["The parent delegated the lexer check."]);
    assert_eq!(answers(agent, child), [format!("{CHILD_ANSWER}{}.", root.join("src").join("answer.rs").display())]);
    let listed = codex::on_disk_in(home);
    assert_eq!(listed.iter().map(|session| session.id.as_str()).collect::<Vec<_>>(), [PARENT], "children are not roots");
    assert_eq!(listed[0].transcript, parent);
    assert_eq!(listed[0].cwd.as_deref(), Some(cwd));
    let child_files: Vec<_> = files_under(home)
        .into_iter()
        .filter(|path| path.extension().is_some_and(|extension| extension == "jsonl"))
        .filter(|path| rows(path)[0]["payload"]["id"] == CHILD)
        .collect();
    assert_eq!(child_files, [child], "one native rollout per captured child");
}

#[test]
fn fresh_home_restores_an_earlier_recorded_child_as_a_readable_side_transcript() {
    let dir = tempfile::tempdir().expect("temp dir");
    let home = dir.path().join("codex");
    let root = dir.path().join("new-checkout");
    let cwd = root.join("project");
    let now = silt_agents::time::parse_timestamp("2026-12-02T12:00:00.000Z").expect("restore timestamp");
    let restore = codex::plan_restore(&home, None, &root, &cwd, &recorded(false), now);
    assert!(!restore.transcript.exists(), "planning does not write files");
    restore.apply().expect("applies native restore plan");
    let child = codex::transcript_in(&home, CHILD).expect("captured child gets a native rollout");
    check_restored(&home, &root, &cwd, &restore.transcript, &child, false);
}

#[test]
fn absent_parent_reuses_an_older_child_path_and_backs_up_shorter_divergent_content() {
    let dir = tempfile::tempdir().expect("temp dir");
    let home = dir.path().join("codex");
    let root = dir.path().join("new-checkout");
    let cwd = root.join("project");
    let session = recorded(true);
    let child = home.join("sessions/2021/01/03").join(format!("rollout-2021-01-03T00-00-01-{CHILD}.jsonl"));
    fs::create_dir_all(child.parent().expect("child directory")).expect("creates child directory");
    let original = format!("{}\n{}\n", session.subagents[0].1[0], assistant("Local-only answer not in the recording."));
    fs::write(&child, &original).expect("writes existing child");
    assert!(codex::transcript_in(&home, PARENT).is_none(), "the restored parent is absent");

    let parent = codex::restore_into(&home, &root, &cwd, &session).expect("restores through native apply");
    assert_eq!(codex::transcript_in(&home, CHILD), Some(child.clone()), "native child path is reused");
    let replacement = fs::read_to_string(&child).expect("reads restored child");
    assert_ne!(replacement, original, "captured child content replaces the local copy");
    assert!(original.len() < replacement.len(), "even a shorter non-prefix original needs a backup");
    let prefix = format!("{}.before-silt-", child.file_name().expect("child filename").to_string_lossy());
    let backups: Vec<_> = fs::read_dir(child.parent().expect("child directory"))
        .expect("reads child directory")
        .map(|entry| entry.expect("directory entry").path())
        .filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with(&prefix)))
        .collect();
    assert_eq!(backups.len(), 1, "normal transcript replacement keeps one backup");
    assert_eq!(fs::read(&backups[0]).expect("reads backup"), original.as_bytes());
    check_restored(&home, &root, &cwd, &parent, &child, true);
}

#[test]
fn absent_parent_finds_an_existing_child_from_the_previous_native_local_day() {
    let dir = tempfile::tempdir().expect("temp dir");
    let home = dir.path().join("codex");
    let root = dir.path().join("new-checkout");
    let cwd = root.join("project");
    let mut recording = recorded(true).into_inner();
    let mut child_meta: Value = serde_json::from_str(&recording.subagents[0].1[0]).expect("child metadata");
    // Codex metadata is UTC, while the native filename/day can be UTC-8:
    // this child started 55 seconds after its original parent, not before it.
    child_meta["payload"]["timestamp"] = json!("2021-01-02T03:05:00.000Z");
    recording.subagents[0].1[0] = child_meta.to_string();
    let session = recording.checked().expect("safe recorded names");
    let child = home.join("sessions/2021/01/01").join(format!("rollout-2021-01-01T19-05-00-{CHILD}.jsonl"));
    fs::create_dir_all(child.parent().expect("child directory")).expect("creates child directory");
    let original = format!("{}\n{}\n", session.subagents[0].1[0], assistant("Local-only answer from the earlier native day."));
    fs::write(&child, &original).expect("writes existing child");
    assert!(codex::transcript_in(&home, PARENT).is_none(), "the restored parent is absent");

    let parent = codex::restore_into(&home, &root, &cwd, &session).expect("restores through native apply");
    assert_eq!(codex::transcript_in(&home, CHILD), Some(child.clone()), "native child path is reused");
    let replacement = fs::read_to_string(&child).expect("reads restored child");
    assert_ne!(replacement, original, "captured child content replaces the local copy");
    assert!(original.len() < replacement.len(), "a shorter non-prefix original needs a backup");
    let prefix = format!("{}.before-silt-", child.file_name().expect("child filename").to_string_lossy());
    let backups: Vec<_> = fs::read_dir(child.parent().expect("child directory"))
        .expect("reads child directory")
        .map(|entry| entry.expect("directory entry").path())
        .filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with(&prefix)))
        .collect();
    assert_eq!(backups.len(), 1, "normal transcript replacement keeps one backup");
    assert_eq!(fs::read(&backups[0]).expect("reads backup"), original.as_bytes());
    check_restored(&home, &root, &cwd, &parent, &child, true);
}
