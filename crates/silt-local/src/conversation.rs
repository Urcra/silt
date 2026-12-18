//! A conversation with a local model: what is sent each turn, the session
//! file it's kept in, and compaction as it nears the model's context.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const SYSTEM: &str = "You are Silt's local assistant, answering on a model that runs on this machine. \
Answer plainly and to the point, in Markdown where it helps.";

pub const SYSTEM_WITH_TOOLS: &str = "You are Silt's local assistant, a coding agent on a model that runs on this machine. \
You work in the project folder you were started in, with tools to read, search, edit and write files there and to run \
commands. Look before you change anything, change only what the task needs, and say plainly what you did. Paths are \
relative to the project folder.";

pub const SYSTEM_WITH_COMPUTER: &str = "You also have a desktop of this thread's own, a virtual Linux screen in a \
sandbox, which your computer tools see and drive. Look at it before acting, and again after anything changes it: an \
action on a screen that changed since you last looked is refused until you look again.";

/// Images kept on the wire, at least; older ones are left out in steps of
/// [`IMAGE_STEP`], so the prompt's prefix changes only every few images.
const KEPT_IMAGES: usize = 3;
const IMAGE_STEP: usize = 3;
const IMAGE_LEFT_OUT: &str = "(an earlier image, no longer shown)";

/// Messages kept as they are when the rest is summarized, at least.
const KEPT_ON_COMPACTION: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
    /// A tool's result, answering one of the assistant's calls.
    Tool,
}

/// An image in a prompt or a tool's result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Image {
    pub mime: String,
    /// Base64.
    pub data: String,
}

impl Image {
    fn part(&self) -> Value {
        json!({"type": "image_url", "image_url": {"url": format!("data:{};base64,{}", self.mime, self.data)}})
    }
}

/// A tool the model asked to call, as it asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Call {
    pub id: String,
    pub name: String,
    /// JSON, as the model wrote it; it may not parse.
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<Call>,
    /// For a tool's result, the call it answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Image>,
    /// What the model thought before it answered, sent back with its answer
    /// so a model that plans across tool calls keeps its plan.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning: String,
}

impl Message {
    pub fn said(role: Role, text: impl Into<String>) -> Self {
        Self { role, text: text.into(), calls: Vec::new(), answers: None, images: Vec::new(), reasoning: String::new() }
    }

    pub fn result(call: &str, text: impl Into<String>) -> Self {
        Self { answers: Some(call.to_owned()), ..Self::said(Role::Tool, text) }
    }

    #[must_use]
    pub fn with_images(mut self, images: Vec<Image>) -> Self {
        self.images = images;
        self
    }

    /// The model's answer, with the calls it made and what it thought first.
    pub fn answer(text: String, calls: Vec<Call>, reasoning: String) -> Self {
        Self { calls, reasoning, ..Self::said(Role::Assistant, text) }
    }

    /// The message's text, then its images where they're `shown`, else a
    /// note in their place.
    fn parts(&self, text: &str, shown: &mut impl FnMut() -> bool) -> Value {
        let mut parts = vec![json!({"type": "text", "text": text})];
        parts.extend(
            self.images.iter().map(|image| if shown() { image.part() } else { json!({"type": "text", "text": IMAGE_LEFT_OUT}) }),
        );
        Value::Array(parts)
    }

    fn wire(&self, shown: &mut impl FnMut() -> bool, reasoning: bool) -> Value {
        let mut wire = match self.role {
            Role::Tool => return json!({"role": "tool", "tool_call_id": self.answers, "content": self.text}),
            Role::User if !self.images.is_empty() => {
                return json!({"role": "user", "content": self.parts(&self.text, shown)});
            }
            Role::User => return json!({"role": "user", "content": self.text}),
            Role::Assistant => json!({"role": "assistant", "content": self.text}),
        };
        if !self.calls.is_empty() {
            wire["tool_calls"] = self
                .calls
                .iter()
                .map(|call| {
                    json!({
                        "id": call.id,
                        "type": "function",
                        "function": {"name": call.name, "arguments": call.arguments},
                    })
                })
                .collect();
        }
        if reasoning && !self.reasoning.is_empty() {
            wire["reasoning_content"] = Value::String(self.reasoning.clone());
        }
        wire
    }
}

/// A line of a session file. A session is these, in order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Entry {
    Said(Message),
    /// The messages before the last `kept` were summarized as `summary`.
    Compacted {
        summary: String,
        kept: usize,
    },
    /// The tool results at these places in the messages were cut to their
    /// head and tail, `to` bytes or so.
    Shortened {
        messages: Vec<usize>,
        to: usize,
    },
    Model {
        id: String,
    },
    Mode {
        id: String,
    },
}

/// What a request offers, which its system prompt says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offered {
    Nothing,
    Tools,
    /// The tools and a computer.
    Computer,
}

/// A request's size in tokens, as the model counted it, and in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Measured {
    pub tokens: u64,
    pub bytes: u64,
}

/// Bytes per token where nothing has been measured yet: few, as code and
/// JSON take more tokens than prose, so the guess errs large.
const BYTES_PER_TOKEN: u64 = 3;

/// A request's size in bytes, as it's sent.
pub fn size(request: &Value) -> u64 {
    serde_json::to_vec(request).map_or(0, |bytes| bytes.len() as u64)
}

/// The tokens a request of `bytes` takes, from the last one measured: what
/// it took plus what was added, or a share of it when less is sent now.
pub fn estimate(bytes: u64, last: Option<Measured>) -> u64 {
    match last {
        Some(last) if bytes >= last.bytes => last.tokens + (bytes - last.bytes).div_ceil(BYTES_PER_TOKEN),
        Some(last) if last.bytes > 0 => last.tokens.saturating_mul(bytes).div_ceil(last.bytes),
        _ => bytes.div_ceil(BYTES_PER_TOKEN),
    }
}

/// Whether `tokens` take four fifths of the context or more, leaving too
/// little for an answer.
pub fn is_nearly_full(tokens: u64, context: u64) -> bool {
    context > 0 && tokens.saturating_mul(5) >= context.saturating_mul(4)
}

/// What a summary is asked to keep.
const SUMMARIZE: &str = "Summarize the conversation so far for yourself to carry on from: what was asked, what was found \
    and decided, what was changed, and what's still open. Keep names, paths and numbers exact.";

/// The bytes a summary request's messages may take in a context of
/// `context` tokens: about half, leaving room for the system prompt, the
/// model's reasoning and the summary itself.
pub fn summary_budget(context: u64) -> usize {
    usize::try_from(context.saturating_mul(BYTES_PER_TOKEN) / 2).unwrap_or(usize::MAX)
}

/// About how many bytes a message takes on the wire.
fn wire_size(message: &Message) -> usize {
    let calls: usize = message.calls.iter().map(|call| call.name.len() + call.arguments.len() + 32).sum();
    message.text.len() + calls + 64
}

/// Tool results are cut to about this many bytes once the context fills.
pub const SHORTENED_TO: usize = 2048;
/// What a cut must save at least, so a result is cut only once.
const WORTH_CUTTING: usize = 512;

/// `text`'s head and tail, about `to` bytes together, at line ends where
/// they're near, and how much was cut between them; `None` when it's short.
pub fn shorten(text: &str, to: usize) -> Option<String> {
    if text.len() <= to + WORTH_CUTTING {
        return None;
    }
    let half = to / 2;
    let mut head = half;
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    if let Some(end) = text[..head].rfind('\n').filter(|end| *end >= half / 2) {
        head = end + 1;
    }
    let mut tail = text.len() - half;
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    if let Some(end) = text[tail..].find('\n').filter(|end| *end < half / 2) {
        tail += end + 1;
    }
    let cut = tail - head;
    Some(format!(
        "{}[… {cut} bytes cut here to save context; call the tool again to see them …]\n{}",
        &text[..head],
        &text[tail..]
    ))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Conversation {
    pub messages: Vec<Message>,
    /// What the messages compaction dropped said.
    pub summary: Option<String>,
    /// Everything said, compacted or not, as it's replayed on a load.
    pub said: Vec<Message>,
    pub model: Option<String>,
    pub mode: Option<String>,
    /// What the model is told of where it runs: its own name, the folder,
    /// the OS and the day. Set by the session, not kept in its file.
    pub about: String,
    /// What its MCP servers say about their tools, told when tools are
    /// offered.
    pub instructions: String,
}

impl Conversation {
    /// The conversation a session file holds; unreadable lines are skipped.
    pub fn replay(lines: &str) -> Self {
        let mut conversation = Self::default();
        for entry in lines.lines().filter_map(|line| serde_json::from_str::<Entry>(line).ok()) {
            conversation.apply(entry);
        }
        conversation
    }

    pub fn apply(&mut self, entry: Entry) {
        match entry {
            Entry::Said(message) => {
                self.said.push(message.clone());
                self.messages.push(message);
            }
            Entry::Compacted { summary, kept } => {
                let dropped = self.messages.len().saturating_sub(kept);
                self.messages.drain(..dropped);
                self.summary = Some(summary);
            }
            Entry::Shortened { messages, to } => {
                for at in messages {
                    if let Some(message) = self.messages.get_mut(at).filter(|message| message.role == Role::Tool)
                        && let Some(short) = shorten(&message.text, to)
                    {
                        message.text = short;
                    }
                }
            }
            Entry::Model { id } => self.model = Some(id),
            Entry::Mode { id } => self.mode = Some(id),
        }
    }

    fn system(&self, offered: Offered) -> String {
        let base = match offered {
            Offered::Nothing => SYSTEM.to_owned(),
            Offered::Tools => SYSTEM_WITH_TOOLS.to_owned(),
            Offered::Computer => format!("{SYSTEM_WITH_TOOLS} {SYSTEM_WITH_COMPUTER}"),
        };
        let mut base = base;
        if !self.about.is_empty() {
            base = format!("{base}\n\n{}", self.about);
        }
        if offered != Offered::Nothing && !self.instructions.is_empty() {
            base = format!("{base}\n\n{}", self.instructions);
        }
        match &self.summary {
            Some(summary) => format!("{base}\n\nWhat was said earlier in this conversation, summarized:\n{summary}"),
            None => base,
        }
    }

    /// `messages` as the API takes them, showing the images of the latest
    /// when `seeing`, and the model's reasoning with its answers when
    /// `reasoning`. A tool's images follow its run of results as a user
    /// message, since the chat API takes only text from a tool.
    fn wire(&self, messages: &[Message], offered: Offered, seeing: bool, reasoning: bool) -> Vec<Value> {
        let total: usize = messages.iter().map(|message| message.images.len()).sum();
        let hidden = if seeing { total.saturating_sub(KEPT_IMAGES) / IMAGE_STEP * IMAGE_STEP } else { total };
        let mut counted = 0;
        let mut shown = || {
            counted += 1;
            counted > hidden
        };
        let mut wire = vec![json!({"role": "system", "content": self.system(offered)})];
        // Chat templates want a prompt first, and a cut inside a turn keeps none.
        if messages.first().is_some_and(|first| first.role != Role::User) {
            wire.push(json!({"role": "user", "content": "Carry on with the task summarized above."}));
        }
        let mut pending: Vec<&Message> = Vec::new();
        for (at, message) in messages.iter().enumerate() {
            wire.push(message.wire(&mut shown, reasoning));
            if message.role == Role::Tool && !message.images.is_empty() {
                pending.push(message);
            }
            let run_ends = messages.get(at + 1).is_none_or(|next| next.role != Role::Tool);
            if run_ends && !pending.is_empty() {
                let mut parts = Vec::new();
                for result in pending.drain(..) {
                    let said = format!("The image from call {}:", result.answers.as_deref().unwrap_or_default());
                    parts.extend(result.parts(&said, &mut shown).as_array().cloned().unwrap_or_default());
                }
                wire.push(json!({"role": "user", "content": parts}));
            }
        }
        wire
    }

    /// The next request, streamed, with its usage at the end, offering
    /// `tools` when there are any, and showing images when the model sees.
    pub fn request(&self, model: &str, tools: Option<&Value>, offered: Offered, seeing: bool) -> Value {
        let offered = if tools.is_some() { offered } else { Offered::Nothing };
        let mut request = json!({
            "model": model,
            "messages": self.wire(&self.messages, offered, seeing, true),
            "stream": true,
            "stream_options": {"include_usage": true},
        });
        if let Some(tools) = tools {
            request["tools"] = tools.clone();
        }
        request
    }

    /// Where the last step starts: the model's latest answer, whose results
    /// it hasn't read yet.
    fn recent_from(&self) -> usize {
        self.messages.iter().rposition(|message| message.role == Role::Assistant).unwrap_or(self.messages.len())
    }

    /// Cuts long tool results short, if there are any: those before the last
    /// step, or with `all`, its own too.
    pub fn shortening(&self, all: bool) -> Option<Entry> {
        let until = if all { self.messages.len() } else { self.recent_from() };
        let messages: Vec<usize> = self.messages[..until]
            .iter()
            .enumerate()
            .filter(|(_, message)| message.role == Role::Tool && shorten(&message.text, SHORTENED_TO).is_some())
            .map(|(at, _)| at)
            .collect();
        (!messages.is_empty()).then_some(Entry::Shortened { messages, to: SHORTENED_TO })
    }

    /// Where the kept messages start: at least the last few, and never at a
    /// tool's result, so none is kept without the call it answers. It may be
    /// inside the turn going on.
    fn kept_from(&self) -> Option<usize> {
        let mut from = self.messages.len().checked_sub(KEPT_ON_COMPACTION)?;
        while from > 0 && self.messages[from].role == Role::Tool {
            from -= 1;
        }
        (from > 0).then_some(from)
    }

    /// A request for a summary of what isn't kept, without the model's
    /// reasoning, so the summary has the room.
    pub fn compaction_request(&self, model: &str) -> Option<Value> {
        let dropped = self.kept_from()?;
        let mut messages = self.wire(&self.messages[..dropped], Offered::Nothing, false, false);
        messages.push(json!({"role": "user", "content": SUMMARIZE}));
        Some(json!({"model": model, "messages": messages, "stream": false}))
    }

    /// What compaction summarizes, in runs each small enough to summarize
    /// in one request of about `budget` bytes, so a conversation far longer
    /// than the model's context can still be summarized. A run never starts
    /// at a tool's result, which would part it from its call, and a message
    /// too large alone is cut down to fit.
    pub fn compaction_runs(&self, budget: usize) -> Option<Vec<Vec<Message>>> {
        let dropped = self.kept_from()?;
        let mut runs = Vec::new();
        let mut run: Vec<Message> = Vec::new();
        let mut size = 0;
        for message in &self.messages[..dropped] {
            let mut message = message.clone();
            message.reasoning.clear();
            if let Some(short) = shorten(&message.text, budget / 2) {
                message.text = short;
            }
            let bytes = wire_size(&message);
            if size + bytes > budget && !run.is_empty() && message.role != Role::Tool {
                runs.push(std::mem::take(&mut run));
                size = 0;
            }
            size += bytes;
            run.push(message);
        }
        if !run.is_empty() {
            runs.push(run);
        }
        Some(runs)
    }

    /// A request for a summary of `run`, carrying on from `earlier`, what
    /// the runs before it were summarized as.
    pub fn summary_request(&self, model: &str, run: &[Message], earlier: Option<&str>) -> Value {
        let mut messages = self.wire(run, Offered::Nothing, false, false);
        let before =
            earlier.map(|earlier| format!("What came before these messages, summarized:\n{earlier}\n\n")).unwrap_or_default();
        messages.push(json!({"role": "user", "content": format!("{before}{SUMMARIZE}")}));
        json!({"model": model, "messages": messages, "stream": false})
    }

    /// The entry a summary makes. It replaces the summary before it, which
    /// the request for it showed the model, rather than adding to it, so the
    /// system prompt doesn't grow with every compaction until nothing fits.
    pub fn compacted(&self, summary: String) -> Entry {
        let kept = self.kept_from().map_or(self.messages.len(), |from| self.messages.len() - from);
        Entry::Compacted { summary, kept }
    }
}

/// A session id this agent makes: 32 hex digits, so it's safe as a file name.
pub fn is_session_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(role: Role, text: &str) -> Entry {
        Entry::Said(Message::said(role, text))
    }

    #[test]
    fn a_session_file_replays_to_the_conversation() {
        let lines: String = [
            said(Role::User, "hi"),
            said(Role::Assistant, "hello"),
            Entry::Model { id: "gpt-oss-20b".into() },
            Entry::Mode { id: "chat".into() },
        ]
        .iter()
        .map(|entry| serde_json::to_string(entry).expect("serializes") + "\n")
        .collect::<String>()
            + "not json\n";
        let conversation = Conversation::replay(&lines);
        assert_eq!(conversation.messages.len(), 2);
        assert_eq!(conversation.model.as_deref(), Some("gpt-oss-20b"));
        assert_eq!(conversation.mode.as_deref(), Some("chat"));
        let request = conversation.request("gpt-oss-20b", None, Offered::Tools, false);
        assert_eq!(request["messages"][0]["role"], "system");
        assert_eq!(request["messages"][1], json!({"role": "user", "content": "hi"}));
        assert_eq!(request["messages"][2], json!({"role": "assistant", "content": "hello"}));
        assert_eq!(request["stream"], true);
        assert!(request.get("tools").is_none());
    }

    #[test]
    fn tool_calls_and_results_go_out_as_the_api_has_them() {
        let mut conversation = Conversation::default();
        conversation.apply(said(Role::User, "read it"));
        let call = Call { id: "c1".into(), name: "read_file".into(), arguments: r#"{"path":"a"}"#.into() };
        conversation.apply(Entry::Said(Message::answer(String::new(), vec![call], "I'll read a".into())));
        conversation.apply(Entry::Said(Message::result("c1", "1: x")));
        let tools = json!([{"type": "function"}]);
        let request = conversation.request("m", Some(&tools), Offered::Tools, false);
        assert_eq!(request["tools"], tools);
        assert!(request["messages"][0]["content"].as_str().is_some_and(|system| system.contains("tools")));
        assert_eq!(request["messages"][2]["tool_calls"][0]["function"]["name"], "read_file");
        assert_eq!(request["messages"][2]["reasoning_content"], "I'll read a", "the call's follow-up carries its reasoning");
        assert_eq!(request["messages"][3], json!({"role": "tool", "tool_call_id": "c1", "content": "1: x"}));
    }

    fn image(n: u8) -> Image {
        Image { mime: "image/png".into(), data: format!("img{n}") }
    }

    #[test]
    fn images_go_with_prompts_and_after_their_tools_results() {
        let mut conversation = Conversation::default();
        conversation.apply(Entry::Said(Message::said(Role::User, "what's this?").with_images(vec![image(0)])));
        let calls = vec![
            Call { id: "a".into(), name: "computer_use".into(), arguments: "{}".into() },
            Call { id: "b".into(), name: "read_file".into(), arguments: "{}".into() },
        ];
        conversation.apply(Entry::Said(Message { calls, ..Message::said(Role::Assistant, "") }));
        conversation.apply(Entry::Said(Message::result("a", "Done.").with_images(vec![image(1)])));
        conversation.apply(Entry::Said(Message::result("b", "1: x")));
        let tools = json!([]);
        let request = conversation.request("m", Some(&tools), Offered::Computer, true);
        let messages = request["messages"].as_array().expect("messages");
        assert!(messages[0]["content"].as_str().is_some_and(|system| system.contains("desktop")));
        assert_eq!(
            messages[1]["content"],
            json!([{"type": "text", "text": "what's this?"}, {"type": "image_url", "image_url": {"url": "data:image/png;base64,img0"}}])
        );
        assert_eq!(messages[3], json!({"role": "tool", "tool_call_id": "a", "content": "Done."}));
        assert_eq!(messages[4]["role"], "tool", "the results of one turn stay together");
        assert_eq!(
            messages[5],
            json!({"role": "user", "content": [
                {"type": "text", "text": "The image from call a:"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,img1"}},
            ]})
        );
        let blind = conversation.request("m", Some(&tools), Offered::Tools, false);
        assert_eq!(
            blind["messages"][1]["content"][1],
            json!({"type": "text", "text": IMAGE_LEFT_OUT}),
            "a model that can't see isn't sent them"
        );
    }

    #[test]
    fn older_images_are_left_out_a_few_at_a_time() {
        let shown = |count: u8| {
            let mut conversation = Conversation::default();
            for n in 0..count {
                conversation.apply(Entry::Said(Message::said(Role::User, "look").with_images(vec![image(n)])));
            }
            let request = conversation.request("m", None, Offered::Nothing, true);
            request["messages"]
                .as_array()
                .expect("messages")
                .iter()
                .filter(|message| message["content"][1]["type"] == "image_url")
                .count()
        };
        assert_eq!([shown(2), shown(3), shown(5), shown(6), shown(8), shown(9)], [2, 3, 5, 3, 5, 3]);
    }

    #[test]
    fn reasoning_is_kept_in_the_session_file_but_not_summarized() {
        let mut conversation = Conversation::default();
        for index in 0..3 {
            conversation.apply(said(Role::User, &format!("u{index}")));
            conversation.apply(Entry::Said(Message::answer(format!("a{index}"), Vec::new(), format!("thought {index}"))));
        }
        let lines: String = conversation
            .said
            .iter()
            .map(|message| serde_json::to_string(&Entry::Said(message.clone())).expect("serializes") + "\n")
            .collect();
        assert_eq!(Conversation::replay(&lines).messages, conversation.messages, "it loads again");
        let old = r#"{"kind":"said","role":"assistant","text":"from before reasoning was kept"}"#;
        assert_eq!(Conversation::replay(old).messages[0].reasoning, "", "an older session file still loads");
        let ask = conversation.compaction_request("m").expect("something to summarize").to_string();
        assert!(ask.contains("a0") && !ask.contains("thought"), "{ask}");
        assert!(conversation.request("m", None, Offered::Nothing, false).to_string().contains("thought 2"));
    }

    fn call(id: &str) -> Message {
        Message::answer(String::new(), vec![Call { id: id.into(), name: "run".into(), arguments: "{}".into() }], String::new())
    }

    #[test]
    fn compaction_keeps_the_last_messages_whole() {
        let mut conversation = Conversation::default();
        for index in 0..6 {
            conversation.apply(said(if index % 2 == 0 { Role::User } else { Role::Assistant }, &format!("m{index}")));
        }
        let request = conversation.compaction_request("m").expect("something to summarize");
        assert_eq!(request["messages"].as_array().map(Vec::len), Some(1 + 2 + 1), "the system prompt, the two dropped, the ask");
        conversation.apply(conversation.compacted("they said m0 and m1".into()));
        assert_eq!(
            conversation.messages.iter().map(|message| message.text.as_str()).collect::<Vec<_>>(),
            ["m2", "m3", "m4", "m5"]
        );
        assert_eq!(conversation.said.len(), 6, "a load still replays everything");
        let next = conversation.request("m", None, Offered::Tools, false);
        assert!(next["messages"][0]["content"].as_str().is_some_and(|system| system.contains("they said m0 and m1")));
    }

    #[test]
    fn a_conversation_longer_than_the_context_is_summarized_in_runs_that_fit() {
        let mut long = Conversation::default();
        long.apply(said(Role::User, "review every file"));
        for step in 0..12 {
            long.apply(Entry::Said(call(&format!("c{step}"))));
            long.apply(Entry::Said(Message::result(&format!("c{step}"), "x".repeat(6000))));
        }
        long.apply(said(Role::Assistant, "done"));
        long.apply(said(Role::User, "now explain"));
        let budget = 16_000;
        let runs = long.compaction_runs(budget).expect("something to summarize");
        assert!(runs.len() > 1, "{} runs", runs.len());
        assert!(runs.iter().all(|run| run[0].role != Role::Tool), "no run starts at a result");
        let summarized: usize = runs.iter().map(Vec::len).sum();
        assert_eq!(summarized, long.kept_from().unwrap(), "every message dropped is summarized, once");
        assert!(runs.iter().flatten().all(|message| message.text.len() <= budget / 2 + 200), "a huge one is cut to fit");
        let ask = long.summary_request("m", &runs[1], Some("read c0 to c2")).to_string();
        assert!(ask.contains("read c0 to c2"), "a run carries on from the summary so far");
    }

    #[test]
    fn a_turn_compacts_inside_its_tool_loop_never_parting_a_result_from_its_call() {
        let mut turn = Conversation::default();
        turn.apply(said(Role::User, "fix the build"));
        for step in 0..5 {
            turn.apply(Entry::Said(call(&format!("c{step}"))));
            turn.apply(Entry::Said(Message::result(&format!("c{step}"), format!("out {step}"))));
        }
        turn.apply(Entry::Said(Message::answer(
            String::new(),
            vec![
                Call { id: "x".into(), name: "run".into(), arguments: "{}".into() },
                Call { id: "y".into(), name: "run".into(), arguments: "{}".into() },
                Call { id: "z".into(), name: "run".into(), arguments: "{}".into() },
            ],
            String::new(),
        )));
        for id in ["x", "y", "z"] {
            turn.apply(Entry::Said(Message::result(id, "done")));
        }
        assert!(turn.compaction_request("m").is_some(), "the first prompt's own loop can compact");
        turn.apply(turn.compacted("ran c0 to c4".into()));
        assert_eq!(turn.messages.len(), 4, "the last call kept with all three results: {:?}", turn.messages);
        assert_eq!(turn.messages[0].calls.len(), 3);
        let next = turn.request("m", None, Offered::Nothing, false);
        assert_eq!(next["messages"][1]["role"], "user", "a prompt comes before the kept call");
        assert_eq!(next["messages"][2]["tool_calls"][0]["id"], "x");

        let mut short = Conversation::default();
        short.apply(said(Role::User, "a"));
        short.apply(Entry::Said(call("c")));
        short.apply(Entry::Said(Message::result("c", "x")));
        assert_eq!(short.compaction_request("m"), None, "nothing before the last few to summarize");
    }

    #[test]
    fn old_tool_results_are_cut_to_their_head_and_tail_and_stay_cut_on_a_load() {
        let long: String = (0..2000).map(|line| format!("line {line}\n")).collect();
        let mut conversation = Conversation::default();
        let mut entries = vec![said(Role::User, "look")];
        for step in 0..3 {
            entries.push(Entry::Said(call(&format!("c{step}"))));
            entries.push(Entry::Said(Message::result(&format!("c{step}"), long.clone())));
        }
        for entry in &entries {
            conversation.apply(entry.clone());
        }
        let shortened = conversation.shortening(false).expect("something to cut");
        assert_eq!(
            shortened,
            Entry::Shortened { messages: vec![2, 4], to: SHORTENED_TO },
            "the last step's result is left whole"
        );
        conversation.apply(shortened.clone());
        let cut = &conversation.messages[2].text;
        assert!(cut.starts_with("line 0\n") && cut.ends_with("line 1999\n"), "{cut}");
        assert!(cut.contains("bytes cut here to save context"), "{cut}");
        assert!(cut.len() < SHORTENED_TO + 200);
        assert_eq!(conversation.messages[6].text, long);
        assert_eq!(conversation.shortening(false), None, "what's cut isn't cut again");
        assert_eq!(conversation.shortening(true), Some(Entry::Shortened { messages: vec![6], to: SHORTENED_TO }));

        entries.push(shortened);
        let lines: String = entries.iter().map(|entry| serde_json::to_string(entry).expect("serializes") + "\n").collect();
        assert_eq!(Conversation::replay(&lines).messages, conversation.messages);
        assert_eq!(shorten("short", 10), None);
        let wide = "é".repeat(3000);
        assert!(shorten(&wide, 1001).is_some_and(|cut| cut.starts_with('é')), "cuts land between characters");
    }

    #[test]
    fn a_requests_size_is_estimated_from_the_last_one_measured() {
        assert_eq!(estimate(3000, None), 1000);
        let last = Some(Measured { tokens: 1000, bytes: 4000 });
        assert_eq!(estimate(4300, last), 1100, "what was added, on what was measured");
        assert_eq!(estimate(2000, last), 500, "a share of it, once less is sent");
        assert!(is_nearly_full(800, 1000));
        assert!(!is_nearly_full(799, 1000));
        assert!(!is_nearly_full(800, 0), "an unknown context is never full");
    }

    #[test]
    fn session_ids_are_plain_hex() {
        assert!(is_session_id(&"a".repeat(32)));
        assert!(!is_session_id("../../etc/passwd"));
        assert!(!is_session_id(&"A".repeat(32)));
    }
}
