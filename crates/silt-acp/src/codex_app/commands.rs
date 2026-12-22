//! The commands a prompt can run in a Codex thread, as `codex-acp` offered
//! them: Codex's own (`/goal`, `/compact`, `/review`…) and the person's
//! skills, each `/$<skill>`. A prompt that starts with one runs it rather
//! than going to Codex as text.

use serde_json::{Value, json};

use crate::modes::SlashCommand;

/// A skill Codex lists for the thread's folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Skill {
    pub(super) name: String,
    pub(super) description: String,
    pub(super) path: String,
}

/// The enabled skills in a `skills/list` answer, each name once.
pub(super) fn skills_of(listed: &Value) -> Vec<Skill> {
    let mut skills: Vec<Skill> = Vec::new();
    let entries = listed.get("data").and_then(Value::as_array).into_iter().flatten();
    for skill in entries.flat_map(|entry| entry.get("skills").and_then(Value::as_array).into_iter().flatten()) {
        let text = |key: &str| skill.get(key).and_then(Value::as_str).map(str::to_owned);
        let (Some(name), Some(path)) = (text("name"), text("path")) else { continue };
        if skill.get("enabled").and_then(Value::as_bool) == Some(false) || skills.iter().any(|known| known.name == name) {
            continue;
        }
        let description = text("shortDescription").or_else(|| text("description")).unwrap_or_else(|| name.clone());
        skills.push(Skill { name, description, path });
    }
    skills
}

/// Codex's own commands, and how each is used.
const BUILT_IN: [(&str, &str, Option<&str>); 12] = [
    (
        "goal",
        "Set a goal for Codex to keep pursuing, or show, pause, resume or clear it.",
        Some("[<objective>|clear|pause|resume]"),
    ),
    ("compact", "Summarize the conversation to free its context window.", None),
    ("review", "Review uncommitted changes, or review with instructions of your own.", Some("optional review instructions")),
    ("review-branch", "Review the changes against a base branch.", Some("branch name")),
    ("review-commit", "Review a commit.", Some("commit sha")),
    ("init", "Write an AGENTS.md for this repository, with what agents working in it should know.", None),
    ("plan", "Turn Codex's plan mode on or off.", None),
    ("status", "Show the thread's model, permissions, account and context window.", None),
    ("skills", "List the skills Codex has here.", None),
    ("mcp", "Show the MCP servers Codex runs and how each is doing.", None),
    ("rename", "Rename Codex's thread.", Some("new name")),
    ("logout", "Sign out of Codex.", None),
];

/// The commands to offer: Codex's own, then each skill as `$<skill>`.
pub(super) fn offered(skills: &[Skill]) -> Vec<SlashCommand> {
    let built_in = BUILT_IN.iter().map(|(name, description, hint)| SlashCommand {
        name: (*name).to_owned(),
        description: (*description).to_owned(),
        hint: hint.map(str::to_owned),
    });
    let skills = skills.iter().map(|skill| SlashCommand {
        name: format!("${}", skill.name),
        description: skill.description.clone(),
        hint: None,
    });
    built_in.chain(skills).collect()
}

/// What a prompt runs.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Run {
    /// It isn't a command: it goes to Codex as it is.
    Prompt,
    /// A prompt that uses a skill: its text, without the `/`, and the skill.
    Skill { text: String, name: String, path: String },
    /// A prompt in Silt's words, as `/init` sends.
    Text(String),
    /// A request that runs a turn of its own; the thread's id goes in
    /// with its params.
    Turn { method: &'static str, params: Value },
    /// A goal request, answered with the goal as it then stands.
    Goal { method: &'static str, params: Value },
    /// Answered here, without a turn.
    Local(Local),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Local {
    /// Words to say, such as how a command is used.
    Say(String),
    Status,
    Skills,
    Plan,
    Mcp,
    Logout,
    Rename(String),
}

/// What `prompt` runs, with `skills` the skills Codex has here.
pub(super) fn run(prompt: &str, skills: &[Skill]) -> Run {
    let trimmed = prompt.trim_start();
    let Some(command) = trimmed.strip_prefix('/').or_else(|| trimmed.starts_with('$').then_some(trimmed)) else {
        return Run::Prompt;
    };
    let (name, rest) = command.split_once(char::is_whitespace).unwrap_or((command, ""));
    let rest = rest.trim();
    if let Some(skill) = name.strip_prefix('$') {
        return match skills.iter().find(|known| known.name == skill) {
            Some(skill) => Run::Skill { text: command.to_owned(), name: skill.name.clone(), path: skill.path.clone() },
            None => Run::Prompt,
        };
    }
    let usage = |hint: &str| Run::Local(Local::Say(format!("`/{name}` needs {hint}.")));
    match name.to_ascii_lowercase().as_str() {
        "goal" => goal(rest),
        "compact" => Run::Turn { method: "thread/compact/start", params: json!({}) },
        "review" if rest.is_empty() => review(json!({"type": "uncommittedChanges"})),
        "review" => review(json!({"type": "custom", "instructions": rest})),
        "review-branch" if rest.is_empty() => usage("a branch name"),
        "review-branch" => review(json!({"type": "baseBranch", "branch": rest})),
        "review-commit" if rest.is_empty() => usage("a commit sha"),
        "review-commit" => review(json!({"type": "commit", "sha": rest, "title": null})),
        "init" => Run::Text(INIT.to_owned()),
        "plan" => Run::Local(Local::Plan),
        "status" => Run::Local(Local::Status),
        "skills" => Run::Local(Local::Skills),
        "mcp" => Run::Local(Local::Mcp),
        "logout" => Run::Local(Local::Logout),
        "rename" if rest.is_empty() => usage("a new name"),
        "rename" => Run::Local(Local::Rename(rest.to_owned())),
        // Codex may know it; it reads the prompt as it is.
        _ => Run::Prompt,
    }
}

/// What `/init` asks.
const INIT: &str = "Write an AGENTS.md at the root of this repository, or bring the one there up to date, for coding \
    agents that work in it: what the project is and how it's laid out, how to build, test and lint it, and the \
    conventions its code follows. Read the code before you write it, keep it short, and say only what's true of \
    this repository.";

/// The longest objective Codex takes.
const OBJECTIVE: usize = 4000;

fn goal(rest: &str) -> Run {
    let set = |params: Value| Run::Goal { method: "thread/goal/set", params };
    match rest.to_ascii_lowercase().as_str() {
        "" => Run::Goal { method: "thread/goal/get", params: json!({}) },
        "clear" => Run::Goal { method: "thread/goal/clear", params: json!({"origin": "user"}) },
        "pause" => set(json!({"status": "paused", "origin": "user"})),
        "resume" => set(json!({"status": "active", "origin": "user"})),
        _ if rest.chars().count() > OBJECTIVE => Run::Local(Local::Say(format!("A goal can be at most {OBJECTIVE} characters."))),
        _ => set(json!({"objective": rest, "status": "active", "origin": "user"})),
    }
}

fn review(target: Value) -> Run {
    Run::Turn { method: "review/start", params: json!({"target": target, "delivery": "inline"}) }
}

/// What to say of a goal request's answer: the goal as it stands, or that
/// there's none.
pub(super) fn goal_said(method: &str, answer: &Value) -> String {
    if method == "thread/goal/clear" {
        return "Goal cleared.".to_owned();
    }
    let Some(goal) = answer.get("goal").filter(|goal| !goal.is_null()) else {
        return "No goal is set. `/goal <objective>` sets one.".to_owned();
    };
    let objective = goal.get("objective").and_then(Value::as_str).unwrap_or_default();
    let status = match goal.get("status").and_then(Value::as_str).unwrap_or_default() {
        "active" => "Goal",
        "paused" => "Goal (paused)",
        "blocked" => "Goal (blocked)",
        "usageLimited" => "Goal (stopped at the usage limit)",
        "budgetLimited" => "Goal (stopped at its token budget)",
        "complete" => "Goal (complete)",
        _ => "Goal",
    };
    format!("{status}: {objective}")
}

/// Whether a goal request leaves Codex working on its goal.
pub(super) fn works_on(answer: &Value) -> bool {
    answer.pointer("/goal/status").and_then(Value::as_str) == Some("active")
}

/// The skills, listed.
pub(super) fn skills_said(skills: &[Skill]) -> String {
    if skills.is_empty() {
        return "Codex has no skills here.".to_owned();
    }
    let lines: Vec<String> = skills.iter().map(|skill| format!("- `${}`: {}", skill.name, skill.description)).collect();
    format!("Skills:\n{}", lines.join("\n"))
}

/// The MCP servers in a `mcpServerStatus/list` answer, listed.
pub(super) fn servers_said(listed: &Value) -> String {
    let servers = listed.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
    if servers.is_empty() {
        return "Codex runs no MCP servers here.".to_owned();
    }
    let lines: Vec<String> = servers
        .iter()
        .map(|server| {
            let name = server.get("name").and_then(Value::as_str).unwrap_or("?");
            let status = match server.get("runtimeStatus").and_then(Value::as_str) {
                Some("connected") => "connected",
                Some("starting") => "starting",
                Some("authenticationRequired") => "needs a sign-in",
                Some("failed") => "failed",
                Some("disabled") => "off",
                Some("notStarted") | None => "not started",
                Some(other) => other,
            };
            let tools = server.get("tools").and_then(Value::as_object).map_or(0, serde_json::Map::len);
            format!("- `{name}`: {status}, {tools} tools")
        })
        .collect();
    format!("MCP servers:\n{}", lines.join("\n"))
}

/// What `/status` says.
pub(super) struct Status<'a> {
    pub(super) model: &'a str,
    pub(super) effort: Option<&'a str>,
    pub(super) mode: &'a str,
    pub(super) cwd: &'a str,
    pub(super) thread: &'a str,
    pub(super) account: &'a str,
    /// The context used and its size, as Codex last said.
    pub(super) context: Option<(u64, u64)>,
}

impl Status<'_> {
    pub(super) fn said(&self) -> String {
        let context = match self.context {
            Some((used, size)) if size > 0 => {
                format!("{}% used ({} of {})", used * 100 / size, super::settings::tokens(used), super::settings::tokens(size))
            }
            _ => "not known until a turn has run".to_owned(),
        };
        [
            format!("**Model:** {}{}", self.model, self.effort.map(|effort| format!(" ({effort})")).unwrap_or_default()),
            format!("**Mode:** {}", self.mode),
            format!("**Directory:** {}", self.cwd),
            format!("**Account:** {}", self.account),
            format!("**Thread:** `{}`", self.thread),
            format!("**Context window:** {context}"),
        ]
        .join("  \n")
    }
}

/// An account in an `account/read` answer, as `/status` says it.
pub(super) fn account_said(read: &Value) -> String {
    let account = read.get("account").unwrap_or(&Value::Null);
    match account.get("type").and_then(Value::as_str) {
        Some("chatgpt") => {
            let plan = account.get("planType").and_then(Value::as_str).unwrap_or("account");
            match account.get("email").and_then(Value::as_str) {
                Some(email) => format!("ChatGPT {plan} ({email})"),
                None => format!("ChatGPT {plan}"),
            }
        }
        Some("apiKey") => "an API key".to_owned(),
        Some("amazonBedrock") => "Amazon Bedrock".to_owned(),
        Some(other) => other.to_owned(),
        None => "not signed in".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skills() -> Vec<Skill> {
        // As Codex 0.179.0 listed a person's skill and a system one.
        let listed = json!({"data": [{"cwd": "/work", "errors": [], "skills": [
            {"name": "pineapple", "description": "Answers any request with the single word PINEAPPLE.", "path": "/codex/skills/pineapple/SKILL.md", "scope": "user", "enabled": true},
            {"name": "imagegen", "description": "Generate images", "shortDescription": "Make an image", "path": "/codex/skills/.system/imagegen/SKILL.md", "scope": "system", "enabled": true},
            {"name": "off", "description": "x", "path": "/x", "scope": "user", "enabled": false},
        ]}]});
        skills_of(&listed)
    }

    #[test]
    fn codexs_commands_and_the_skills_are_offered() {
        let offered = offered(&skills());
        let names: Vec<&str> = offered.iter().map(|command| command.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "goal",
                "compact",
                "review",
                "review-branch",
                "review-commit",
                "init",
                "plan",
                "status",
                "skills",
                "mcp",
                "rename",
                "logout",
                "$pineapple",
                "$imagegen"
            ]
        );
        assert_eq!(offered[13].description, "Make an image", "a skill's short description first");
        assert_eq!(offered[0].hint.as_deref(), Some("[<objective>|clear|pause|resume]"));
    }

    #[test]
    fn a_prompt_that_starts_with_a_command_runs_it() {
        let skills = skills();
        let run = |prompt: &str| run(prompt, &skills);
        assert_eq!(
            run("/goal ship the release"),
            Run::Goal {
                method: "thread/goal/set",
                params: json!({"objective": "ship the release", "status": "active", "origin": "user"})
            }
        );
        assert_eq!(run("/goal"), Run::Goal { method: "thread/goal/get", params: json!({}) });
        assert_eq!(run("/goal clear"), Run::Goal { method: "thread/goal/clear", params: json!({"origin": "user"}) });
        assert_eq!(run("/compact"), Run::Turn { method: "thread/compact/start", params: json!({}) });
        assert_eq!(
            run("/review check the tests"),
            Run::Turn {
                method: "review/start",
                params: json!({"target": {"type": "custom", "instructions": "check the tests"}, "delivery": "inline"})
            }
        );
        assert_eq!(run("/review-branch"), Run::Local(Local::Say("`/review-branch` needs a branch name.".to_owned())));
        assert!(matches!(run("/init"), Run::Text(text) if text.contains("AGENTS.md")));
        assert_eq!(run("/status"), Run::Local(Local::Status));
        assert_eq!(
            run("/$pineapple what fruit?"),
            Run::Skill {
                text: "$pineapple what fruit?".to_owned(),
                name: "pineapple".to_owned(),
                path: "/codex/skills/pineapple/SKILL.md".to_owned()
            }
        );
        assert!(matches!(run("$imagegen a fox"), Run::Skill { name, .. } if name == "imagegen"));
        assert_eq!(run("/$unknown x"), Run::Prompt);
        assert_eq!(run("/etc/hosts is broken"), Run::Prompt, "a path isn't a command");
        assert_eq!(run("make it faster"), Run::Prompt);
    }

    #[test]
    fn a_goal_is_said_as_it_stands() {
        // As Codex 0.179.0 answered `thread/goal/set`.
        let set = json!({"goal": {"threadId": "t", "objective": "Reply GOAL once", "status": "active", "tokenBudget": null, "tokensUsed": 0}});
        assert_eq!(goal_said("thread/goal/set", &set), "Goal: Reply GOAL once");
        assert!(works_on(&set));
        let done = json!({"goal": {"objective": "Reply GOAL once", "status": "complete"}});
        assert_eq!(goal_said("thread/goal/get", &done), "Goal (complete): Reply GOAL once");
        assert!(!works_on(&done));
        assert_eq!(goal_said("thread/goal/get", &json!({"goal": null})), "No goal is set. `/goal <objective>` sets one.");
        assert_eq!(goal_said("thread/goal/clear", &json!({"cleared": true})), "Goal cleared.");
    }
}
