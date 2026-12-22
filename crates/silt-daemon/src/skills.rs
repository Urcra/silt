//! The skills on this machine and the loads recorded in a thread.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;

use silt_agents::conventions::{self, Skill, SkillScope};

use crate::core::{Core, CoreError};
use crate::protocol::{HistoryEntry, SkillUse, SkillView};

const DISABLED: &str = "skills/disabled.json";

fn disabled(data: &Path) -> std::io::Result<BTreeSet<String>> {
    match fs::read(data.join(DISABLED)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(std::io::Error::other),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(error) => Err(error),
    }
}

pub(crate) fn set_enabled(data: &Path, name: String, enabled: bool) -> Result<(), CoreError> {
    let mut names = disabled(data)?;
    if enabled {
        names.remove(&name);
    } else {
        names.insert(name);
    }
    fs::create_dir_all(data.join("skills"))?;
    crate::design::write_atomically(&data.join(DISABLED), &serde_json::to_vec(&names).map_err(std::io::Error::other)?)
}

/// The same choice for launch instructions, native handoff and every MCP
/// lookup. Turning a name off never exposes another copy of that skill.
pub fn enabled(data: &Path, checkout: &Path, home: Option<&Path>, builtin: Option<&Path>) -> Vec<Skill> {
    let Ok(off) = disabled(data) else {
        tracing::warn!("cannot read disabled skills, withholding skills for this run");
        return Vec::new();
    };
    conventions::discover_skills_with(checkout, home, builtin).into_iter().filter(|s| !off.contains(&s.name)).collect()
}

impl Core {
    pub(crate) fn skills(
        &self,
        repo: Option<String>,
        source: Option<String>,
    ) -> Result<impl Future<Output = Result<Vec<SkillView>, CoreError>> + Send + 'static, CoreError> {
        let checkout = repo
            .map(|repo| {
                self.clones.get(&repo).cloned().ok_or_else(|| CoreError::Invalid("This project has no local clone.".into()))
            })
            .transpose()?;
        let data = self.data_dir.clone();
        Ok(async move {
            tokio::task::spawn_blocking(move || {
                catalog(&data, checkout.as_deref(), silt_os::home_dir().as_deref(), source.as_deref())
            })
            .await?
        })
    }
}

fn catalog(data: &Path, checkout: Option<&Path>, home: Option<&Path>, source: Option<&str>) -> Result<Vec<SkillView>, CoreError> {
    let builtin = silt_agents::builtin::builtin_skills_root(data)?;
    let off = disabled(data)?;
    let mut views = Vec::new();
    for skill in conventions::skill_candidates(checkout, home, Some(&builtin)) {
        let file = skill.dir.join("SKILL.md");
        let path = file.to_string_lossy().into_owned();
        if source.is_some_and(|wanted| wanted != path) {
            continue;
        }
        let scope = match skill.scope {
            SkillScope::Silt => "silt",
            SkillScope::Project => "project",
            SkillScope::Personal => "personal",
            SkillScope::Builtin => "builtin",
        };
        // Only a discovered file can be viewed. A repository's links must
        // not turn the viewer into a reader for files outside its clone.
        let source = if source.is_some() {
            let resolved = file.canonicalize()?;
            if matches!(skill.scope, SkillScope::Project | SkillScope::Silt)
                && let Some(root) = checkout
                && !resolved.starts_with(root.canonicalize()?)
            {
                return Err(CoreError::Invalid("This file links outside the project.".into()));
            }
            Some(fs::read_to_string(resolved)?)
        } else {
            None
        };
        views.push(SkillView {
            enabled: !off.contains(&skill.name),
            name: skill.name,
            description: skill.description,
            scope: scope.into(),
            path,
            model_invocable: skill.model_invocable,
            user_invocable: skill.user_invocable,
            source,
        });
    }
    Ok(views)
}

enum Access {
    Load(String),
    Read(String),
}

fn access(entry: &HistoryEntry) -> Option<Access> {
    let tool = entry.tool.as_ref()?;
    let title = tool.name.as_str();
    let field = if crate::presets::silt_tool(title.strip_prefix("silt: ").unwrap_or(title)) == Some("silt_use_skill") {
        "name"
    } else if title.eq_ignore_ascii_case("skill") || title.starts_with("Load skill: ") {
        "skill"
    } else {
        return read_file(tool);
    };
    let input: serde_json::Value = serde_json::from_str(entry.text.strip_prefix(title)?.trim()).ok()?;
    let name = input[field].as_str().or_else(|| input["name"].as_str())?.trim();
    (!name.is_empty()).then(|| Access::Load(name.into()))
}

fn read_file(tool: &crate::protocol::ToolView) -> Option<Access> {
    let subject = tool.subject.as_deref()?;
    let path = match tool.kind.as_str() {
        "read" => subject,
        "execute" => {
            // A simple cat, never a command that merely mentions a skill.
            let mut words = subject.split_whitespace();
            if words.next()? != "cat" {
                return None;
            }
            let file = words.next()?;
            if words.next().is_some() {
                return None;
            }
            file.trim_matches(['\'', '"'])
        }
        _ => return None,
    };
    let mut parts = path.rsplit(['/', '\\']);
    if parts.next()? != "SKILL.md" {
        return None;
    }
    let folder = parts.next()?;
    (!matches!(folder, "" | "." | "..")).then(|| Access::Read(folder.to_owned()))
}

/// Count each completed call once, even when ACP recorded several updates
/// for it. Subagents can reuse their parent's call ids.
pub(crate) fn used<'a>(entries: impl Iterator<Item = &'a HistoryEntry>) -> Vec<SkillUse> {
    let mut pending = HashMap::new();
    let mut uses = BTreeMap::new();
    for entry in entries.filter(|e| e.origin == "own" && !e.rewound) {
        let agent = entry.side.as_deref();
        if let Some(tool) = &entry.tool
            && let Some(access) = access(entry)
        {
            pending.insert((agent, tool.id.as_str()), access);
        }
        let Some(result) = &entry.outcome else { continue };
        let Some(access) = pending.remove(&(agent, result.call.as_str())) else { continue };
        if result.failed {
            continue;
        }
        let (name, read) = match access {
            Access::Load(name) => (name, false),
            Access::Read(name) => (name, true),
        };
        let row = uses.entry((agent, name.clone())).or_insert_with(|| SkillUse {
            name,
            agent: agent.map(str::to_owned),
            loads: 0,
            reads: 0,
        });
        if read {
            row.reads += 1;
        } else {
            row.loads += 1;
        }
    }
    uses.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use silt_agents::Entry;

    #[test]
    fn catalog_keeps_shadowed_files_and_disabling_a_name_covers_every_copy() {
        let data = tempfile::tempdir().unwrap();
        let checkout = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let data = data.path();
        let root = checkout.path();
        let home = home.path();
        for dir in [root.join(".silt/skills"), root.join(".agents/skills"), home.join(".agents/skills")] {
            let folder = dir.join("review");
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("SKILL.md"), "---\nname: artifact-design\n---\nLook at the patch.").unwrap();
        }
        let home = Some(home);
        let views = catalog(data, Some(root), home, None).unwrap();
        let copies: Vec<_> = views.iter().filter(|v| v.name == "artifact-design").collect();
        assert_eq!(copies.iter().map(|v| v.scope.as_str()).collect::<Vec<_>>(), ["silt", "project", "personal", "builtin"]);
        assert!(copies.iter().all(|v| v.source.is_none() && v.enabled));
        let source = catalog(data, Some(root), home, Some(&copies[1].path)).unwrap();
        assert_eq!(source.len(), 1);
        assert!(source[0].source.as_ref().unwrap().contains("Look at the patch."));
        assert!(catalog(data, Some(root), home, Some("/arbitrary")).unwrap().is_empty());
        set_enabled(data, "artifact-design".into(), false).unwrap();
        assert!(enabled(data, root, home, None).is_empty());
        let global = catalog(data, None, home, None).unwrap();
        assert_eq!(global.iter().filter(|v| !v.enabled).count(), 2);
        let builtin = silt_agents::builtin::builtin_skills_root(data).unwrap();
        let names = enabled(data, root, home, Some(&builtin));
        assert!(names.iter().all(|s| s.name != "artifact-design"));
        assert!(names.iter().any(|s| s.name == "artifact-doc"));
        set_enabled(data, "artifact-design".into(), true).unwrap();
        assert_eq!(enabled(data, root, home, None)[0].scope, SkillScope::Silt);
    }

    #[test]
    fn counts_successful_skill_calls_and_reads_in_their_own_transcripts() {
        let shown = |entry| silt_agents::tool::shown(entry).unwrap().into_entry(0, "t".into(), "own", 0, false);
        let call = |id: &str, name: &str, input| {
            shown(Entry::ToolCall { id: id.into(), name: name.into(), input, kind: None, paths: vec![] })
        };
        let result = |id: &str, is_error| shown(Entry::ToolResult { tool_use_id: id.into(), text: String::new(), is_error });
        let mut entries = vec![
            call("1", "mcp__silt__silt_use_skill", json!({"name":"review"})),
            call("1", "Skill", json!({"skill":"release"})),
            result("1", false),
            result("1", false),
            call("2", "Load skill: review", json!({"skill":"review"})),
            call("2", "Load skill: review", json!({"skill":"review"})),
            result("2", false),
            call("3", "Read", json!({"file_path": "C:\\skills\\review\\SKILL.md"})),
            result("3", false),
            call("4", "exec_command", json!({"cmd":"cat /skills/review/SKILL.md"})),
            result("4", false),
            call("5", "Skill", json!({"skill":"bad"})),
            result("5", true),
            call("6", "Skill", json!({"skill":"pending"})),
            call("7", "silt_skills", json!({})),
            result("7", false),
            call("8", "Bash", json!({"command":"echo cat /foo/SKILL.md"})),
            result("8", false),
            call("9", "Skill", json!({"skill":"parent"})),
            result("9", false),
        ];
        for entry in &mut entries[1..3] {
            entry.side = Some("helper".into());
        }
        entries[18].origin = "inherited".into();
        assert_eq!(
            used(entries.iter()),
            [
                SkillUse { name: "review".into(), agent: None, loads: 2, reads: 2 },
                SkillUse { name: "release".into(), agent: Some("helper".into()), loads: 1, reads: 0 },
            ]
        );
    }
}
