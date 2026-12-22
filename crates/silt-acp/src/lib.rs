//! Runs coding agents over the Agent Client Protocol for the web UI
//! (ADR 0005, ADR 0014): finding them in the ACP registry, starting one in
//! a checkout, and relaying its session to the daemon over channels.

mod claude_stream;
mod codex_app;
mod copilot;
mod host;
mod jsonl;
mod modes;
mod processes;
mod prompt;
pub mod registry;
mod sign_in;
mod stderr;
mod steering;
mod turn_usage;
mod v1;
mod v2;

/// Claude Code's own artifact tools, which publish to claude.ai. A session
/// Silt starts has them off, so an agent's pages are Silt's
/// (`silt_artifact`), kept with the thread (ADR 0068).
pub const CLAUDE_TOOLS_OFF: &[&str] = &["Artifact", "ArtifactData", "ArtifactComments"];

/// What every session Silt starts tells its agent: Claude's adapter reads
/// `claudeCode.options` as Claude Code's own options; other agents ignore it.
/// Its `settings` are Claude Code's flag settings, which keep its memory in
/// `memory` when given (ADR 0137), and `systemPrompt.append` adds
/// `instructions` to Claude Code's own prompt. `start.deny_read` goes in
/// as deny rules for its tools, and for its own sandbox when that runs.
fn session_meta(start: &Start) -> serde_json::Map<String, serde_json::Value> {
    let mut meta = serde_json::json!({"claudeCode": {"options": {"disallowedTools": CLAUDE_TOOLS_OFF}}});
    if let Some(settings) = claude_settings(start) {
        meta["claudeCode"]["options"]["settings"] = settings;
    }
    if let Some(instructions) = &start.instructions {
        meta["systemPrompt"] = serde_json::json!({"append": instructions});
    }
    meta.as_object().cloned().unwrap_or_default()
}

/// Claude Code's flag settings for a session Silt starts, if it needs any:
/// where it keeps its memory, and `start.deny_read` as deny rules for its
/// tools and its own sandbox.
fn claude_settings(start: &Start) -> Option<serde_json::Value> {
    let mut settings = serde_json::json!({});
    if let Some(memory) = &start.memory {
        settings["autoMemoryDirectory"] = serde_json::json!(memory.to_string_lossy());
    }
    if !start.deny_read.is_empty() {
        let paths: Vec<String> = start.deny_read.iter().map(|path| path.to_string_lossy().replace('\\', "/")).collect();
        let rules: Vec<String> = paths.iter().flat_map(|path| ["Read", "Edit"].map(|tool| format!("{tool}(/{path})"))).collect();
        settings["permissions"]["deny"] = serde_json::json!(rules);
        settings["sandbox"]["filesystem"]["denyRead"] = serde_json::json!(paths);
    }
    settings.as_object().is_some_and(|settings| !settings.is_empty()).then_some(settings)
}

pub use host::{
    AgentHandle, Command, Driver, Event, HostError, McpStart, Milestone, Permission, Question, QuestionChoice, QuestionField,
    Start, StopReason, TaskNews, ToolImage, Update, start,
};
pub use modes::{Choice, Modes, Setting, SlashCommand, built_in, plan_mode, presents_plans};
pub use prompt::{Accepts, Attachment};
pub use sign_in::{SignInHow, SignInMethod};
pub use steering::Steered;
pub use turn_usage::ModelUsage;

#[cfg(test)]
mod meta_tests {
    fn start(memory: Option<&str>, instructions: Option<&str>) -> super::Start {
        super::Start {
            program: String::new(),
            args: Vec::new(),
            env: Vec::new(),
            cwd: "/c".into(),
            mcp: None,
            computer: None,
            servers: Vec::new(),
            load: None,
            sign_in_first: None,
            memory: memory.map(Into::into),
            instructions: instructions.map(str::to_owned),
            deny_read: Vec::new(),
            driver: super::Driver::Acp,
        }
    }

    #[test]
    fn a_session_denies_claude_codes_tools_its_sign_in_in_the_sandbox() {
        let mut denying = start(None, None);
        denying.deny_read = vec!["/data/sandbox-sign-ins/claude-code/.credentials.json".into()];
        let settings = &super::session_meta(&denying)["claudeCode"]["options"]["settings"];
        assert_eq!(
            settings["permissions"]["deny"],
            serde_json::json!([
                "Read(//data/sandbox-sign-ins/claude-code/.credentials.json)",
                "Edit(//data/sandbox-sign-ins/claude-code/.credentials.json)"
            ])
        );
        assert_eq!(
            settings["sandbox"]["filesystem"]["denyRead"],
            serde_json::json!(["/data/sandbox-sign-ins/claude-code/.credentials.json"])
        );
    }

    #[test]
    fn a_session_turns_claude_codes_own_artifact_tools_off() {
        let meta = super::session_meta(&start(None, None));
        let off = &meta["claudeCode"]["options"]["disallowedTools"];
        assert_eq!(off, &serde_json::json!(["Artifact", "ArtifactData", "ArtifactComments"]));
        assert_eq!(meta["claudeCode"]["options"].get("settings"), None);
        assert_eq!(meta.get("systemPrompt"), None);
    }

    #[test]
    fn a_session_keeps_claude_codes_memory_where_silt_says() {
        let meta = super::session_meta(&start(Some("/c/projects/-repo/memory"), Some("# Memory everywhere")));
        assert_eq!(meta["systemPrompt"], serde_json::json!({"append": "# Memory everywhere"}));
        let settings = &meta["claudeCode"]["options"]["settings"];
        assert_eq!(settings, &serde_json::json!({"autoMemoryDirectory": "/c/projects/-repo/memory"}));
    }
}
