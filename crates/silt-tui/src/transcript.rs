//! A thread's history as the lines its view shows: turns, the agent's steps
//! folded into a line, and its words as they stream in (ADR 0171).

use std::collections::HashMap;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use silt_daemon::protocol::AgentStatus;
use silt_proto::AgentState;
use silt_proto::view::{HistoryEntry, opens_turn};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{Clock, age};
use crate::palette::Palette;

/// The widest the conversation gets, for lines that read well.
pub const MOST: usize = 100;
const INDENT: usize = 2;

/// Which turns show their steps, by the index of each turn's first entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Folds {
    /// Every turn's, unless the turn says otherwise; none means the
    /// running turn's steps show and the rest fold.
    pub all: Option<bool>,
    pub turns: HashMap<usize, bool>,
}

impl Folds {
    fn open(&self, turn: usize, running: bool) -> bool {
        self.turns.get(&turn).copied().or(self.all).unwrap_or(running)
    }
}

/// What the view needs of the thread to lay out its lines.
pub struct Shown<'a> {
    pub entries: &'a [HistoryEntry],
    /// The agent's name, for its turns.
    pub agent: &'a str,
    pub status: Option<&'a AgentStatus>,
    /// Words the agent said that the history doesn't hold yet.
    pub said: Option<&'a str>,
    pub folds: &'a Folds,
    pub width: usize,
    pub clock: Clock,
    pub palette: &'a Palette,
}

pub struct Transcript {
    pub lines: Vec<Line<'static>>,
    /// Each turn: its first entry's index, and its first and last lines.
    pub turns: Vec<TurnLines>,
    /// Each artifact line in the transcript, for `o` and OSC 8 hyperlinks.
    pub artifacts: Vec<ArtifactLine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactLine {
    pub line: usize,
    pub title_col: usize,
    pub title_text: String,
    pub turn: usize,
    pub id: String,
    pub version: u32,
    pub title: String,
    pub kind: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnLines {
    pub key: usize,
    pub first: usize,
    pub last: usize,
}

/// The lines for `shown`, its turns in order.
pub fn lay_out(shown: &Shown) -> Transcript {
    let mut out = Out { lines: Vec::new(), artifacts: Vec::new(), width: shown.width.clamp(20, MOST), pal: shown.palette };
    let entries: Vec<&HistoryEntry> = shown.entries.iter().filter(|entry| entry.side.is_none()).collect();
    let mut starts: Vec<usize> =
        entries.iter().enumerate().filter(|(at, entry)| *at == 0 || opens_turn(&entry.kind)).map(|(at, _)| at).collect();
    let running = shown.status.is_some_and(|status| matches!(status.state, AgentState::Working | AgentState::AwaitingPermission));
    let live = running || shown.said.is_some_and(|said| !said.is_empty());
    // A prompt the history doesn't hold yet still gets the agent's turn.
    if starts.is_empty() && live {
        starts.push(0);
    }
    let mut turns = Vec::with_capacity(starts.len());
    for (number, start) in starts.iter().enumerate() {
        let end = starts.get(number + 1).copied().unwrap_or(entries.len());
        let last = number + 1 == starts.len();
        let first_line = out.lines.len();
        let key = entries.get(*start).map_or(0, |entry| entry.index);
        turn(&mut out, shown, &entries[*start..end], key, last && running, last && live);
        turns.push(TurnLines { key, first: first_line, last: out.lines.len().saturating_sub(2).max(first_line) });
    }
    if let Some(status) = shown.status
        && status.state == AgentState::Error
    {
        let error = status.error.as_deref().unwrap_or("the agent stopped with an error");
        out.wrap(vec![Span::styled(format!("✗ {error}"), Style::new().fg(out.pal.danger))], INDENT, INDENT + 2);
        out.blank();
    }
    while out.lines.last().is_some_and(|line| line.width() == 0) {
        out.lines.pop();
    }
    Transcript { lines: out.lines, turns, artifacts: out.artifacts }
}

struct Out<'a> {
    lines: Vec<Line<'static>>,
    artifacts: Vec<ArtifactLine>,
    width: usize,
    pal: &'a Palette,
}

impl Out<'_> {
    fn push(&mut self, line: Line<'static>) {
        self.lines.push(line);
    }

    fn blank(&mut self) {
        if self.lines.last().is_some_and(|line| line.width() > 0) {
            self.lines.push(Line::default());
        }
    }

    fn wrap(&mut self, spans: Vec<Span<'static>>, first: usize, rest: usize) {
        let lines = wrap(spans, self.width, first, rest);
        self.lines.extend(lines);
    }
}

fn turn(out: &mut Out, shown: &Shown, entries: &[&HistoryEntry], key: usize, running: bool, live: bool) {
    let pal = out.pal;
    let (prompt, rest) = match entries.split_first() {
        Some((first, rest)) if opens_turn(&first.kind) => (Some(*first), rest),
        _ => (None, entries),
    };
    if let Some(prompt) = prompt {
        match prompt.kind.as_str() {
            "wake" => out.push(Line::styled(
                format!("{}{} went on by itself · {}", pad(INDENT), shown.agent, time(shown.clock, prompt.time_ms)),
                Style::new().fg(pal.fg3),
            )),
            kind => {
                let name = if kind == "notice" { "Silt" } else { "You" };
                speaker(out, name, &time(shown.clock, prompt.time_ms), None);
                let style = rewound(Style::new().fg(pal.fg1), prompt);
                for line in prompt.text.trim_end().lines() {
                    out.wrap(vec![Span::styled(line.to_owned(), style)], INDENT, INDENT);
                }
            }
        }
        out.blank();
    }
    let said = if live { shown.said.filter(|said| !said.is_empty()) } else { None };
    let thinking = shown.status.filter(|_| running).map(|status| status.thinking.as_str()).filter(|text| !text.is_empty());
    if rest.is_empty() && !running && said.is_none() {
        return;
    }
    let when = rest.first().map_or_else(|| "now".to_owned(), |entry| time(shown.clock, entry.time_ms));
    let state = running.then(|| match shown.status.map(|status| status.state) {
        Some(AgentState::AwaitingPermission) => "waits for you",
        _ => "working",
    });
    speaker(out, shown.agent, &when, state);
    let groups = group(rest);
    let open = |running_group: bool| shown.folds.open(key, running_group);
    for (at, item) in groups.iter().enumerate() {
        let last = at + 1 == groups.len();
        match item {
            Item::Steps(steps) => {
                let running_group = running && last && said.is_none();
                steps_lines(out, steps, open(running_group), running_group);
            }
            Item::Said(entry) => {
                markdown(out, &entry.text, rewound(Style::new().fg(pal.fg1), entry));
                out.blank();
            }
            Item::Note(entry) => {
                let mark = match entry.kind.as_str() {
                    "compaction" => "◇",
                    "merge" | "pull" => "⇄",
                    _ => "·",
                };
                let text = entry.text.lines().next().unwrap_or_default();
                out.wrap(vec![Span::styled(format!("{mark} {text}"), Style::new().fg(pal.fg3))], INDENT, INDENT + 2);
            }
            Item::Artifact(entry) => {
                if let Some(artifact) = &entry.artifact {
                    let meta = format!(" · {} · v{}", artifact.kind, artifact.version);
                    let room = out.width.saturating_sub(INDENT + 2 + meta.width());
                    let title_text = crate::view::trunc(&artifact.title, room.max(8));
                    let line = out.lines.len();
                    out.push(Line::from(vec![
                        Span::raw(pad(INDENT)),
                        Span::styled("◆ ", Style::new().fg(pal.accent)),
                        Span::styled(
                            title_text.clone(),
                            Style::new().fg(pal.accent_fg).add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
                        ),
                        Span::styled(meta, Style::new().fg(pal.fg3)),
                    ]));
                    out.artifacts.push(ArtifactLine {
                        line,
                        title_col: INDENT + 2,
                        title_text,
                        turn: key,
                        id: artifact.id.clone(),
                        version: artifact.version,
                        title: artifact.title.clone(),
                        kind: artifact.kind.clone(),
                    });
                    out.blank();
                }
            }
            Item::Plan(entry) => {
                for step in entry.plan.iter().flatten() {
                    let (mark, fg) = match step.status.as_str() {
                        "completed" => ("✓", pal.ok),
                        "in_progress" => ("◐", pal.accent),
                        _ => ("○", pal.fg3),
                    };
                    out.wrap(
                        vec![
                            Span::styled(format!("{mark} "), Style::new().fg(fg)),
                            Span::styled(step.text.clone(), Style::new().fg(pal.fg1)),
                        ],
                        INDENT,
                        INDENT + 2,
                    );
                }
                out.blank();
            }
        }
    }
    if let Some(thinking) = thinking.filter(|_| said.is_none()) {
        let last = thinking.trim().lines().last().unwrap_or_default();
        let text = crate::view::trunc(&format!("∴ {last}"), out.width.saturating_sub(INDENT));
        out.push(Line::styled(format!("{}{text}", pad(INDENT)), Style::new().fg(pal.fg3).add_modifier(Modifier::ITALIC)));
    }
    if let Some(said) = said {
        markdown(out, said, Style::new().fg(pal.fg1));
        if running && let Some(last) = out.lines.last_mut() {
            last.spans.push(Span::styled("▍", Style::new().fg(pal.accent)));
        }
    } else if running && !matches!(groups.last(), Some(Item::Steps(_))) && thinking.is_none() {
        out.push(Line::styled(format!("{}◐ working…", pad(INDENT)), Style::new().fg(pal.accent)));
    }
    out.blank();
}

fn speaker(out: &mut Out, name: &str, when: &str, state: Option<&str>) {
    let pal = out.pal;
    let mut spans = vec![
        Span::raw(pad(INDENT)),
        Span::styled(name.to_owned(), Style::new().fg(pal.fg1).add_modifier(Modifier::BOLD)),
        Span::styled(format!(" · {when}"), Style::new().fg(pal.fg3)),
    ];
    if let Some(state) = state {
        spans.push(Span::styled(format!(" · {state}"), Style::new().fg(pal.accent)));
    }
    out.push(Line::from(spans));
}

enum Item<'a> {
    Steps(Vec<&'a HistoryEntry>),
    Said(&'a HistoryEntry),
    Note(&'a HistoryEntry),
    Artifact(&'a HistoryEntry),
    Plan(&'a HistoryEntry),
}

/// The agent's part of a turn: what it said, with the steps between folded
/// together.
fn group<'a>(entries: &[&'a HistoryEntry]) -> Vec<Item<'a>> {
    let mut items: Vec<Item<'a>> = Vec::new();
    for entry in entries {
        let item = match entry.kind.as_str() {
            "assistant" if !entry.text.trim().is_empty() => Item::Said(entry),
            "assistant" | "usage" | "auto" => continue,
            "compaction" | "merge" | "pull" => Item::Note(entry),
            "artifact" if entry.artifact.is_some() => Item::Artifact(entry),
            "plan" if entry.plan.as_ref().is_some_and(|plan| !plan.is_empty()) => Item::Plan(entry),
            _ => {
                if let Some(Item::Steps(steps)) = items.last_mut() {
                    steps.push(entry);
                } else {
                    items.push(Item::Steps(vec![entry]));
                }
                continue;
            }
        };
        items.push(item);
    }
    items
}

fn steps_lines(out: &mut Out, steps: &[&HistoryEntry], open: bool, running: bool) {
    let pal = out.pal;
    let calls: Vec<&HistoryEntry> = steps.iter().copied().filter(|entry| entry.tool.is_some()).collect();
    let failed: Vec<&str> = steps
        .iter()
        .filter_map(|entry| entry.outcome.as_ref().filter(|outcome| outcome.failed).map(|outcome| outcome.call.as_str()))
        .collect();
    let ended = |id: &str| steps.iter().any(|entry| entry.outcome.as_ref().is_some_and(|outcome| outcome.call == id));
    let mut summary = summary(&calls);
    if summary.is_empty() {
        summary =
            if steps.iter().any(|entry| entry.kind == "thinking") { "Thought".to_owned() } else { plural(steps.len(), "step") };
    }
    let took = match (steps.first(), steps.last()) {
        (Some(first), Some(last)) if !running => took(last.time_ms - first.time_ms),
        _ => String::new(),
    };
    let mut spans = vec![
        Span::raw(pad(INDENT)),
        Span::styled(if open { "▾ " } else { "▸ " }, Style::new().fg(pal.fg3)),
        Span::styled(summary, Style::new().fg(pal.fg2)),
    ];
    if !failed.is_empty() {
        spans.push(Span::styled(format!(" · {} failed", failed.len()), Style::new().fg(pal.danger)));
    }
    let used: usize = spans.iter().map(Span::width).sum();
    let room = out.width.saturating_sub(used + took.width());
    if !took.is_empty() && room > 1 {
        spans.push(Span::raw(pad(room)));
        spans.push(Span::styled(took, Style::new().fg(pal.fg3)));
    }
    out.push(Line::from(spans));
    if !open {
        return;
    }
    for entry in steps {
        let (mark, fg, text) = match (&entry.tool, entry.kind.as_str()) {
            (Some(tool), _) => {
                let (mark, fg) = if failed.contains(&tool.id.as_str()) {
                    ("✗", pal.danger)
                } else if ended(&tool.id) || !running {
                    ("✓", pal.ok)
                } else {
                    ("◐", pal.accent)
                };
                let subject = tool.subject.as_deref().unwrap_or_default();
                let text = if tool.kind == "execute" { format!("$ {subject}") } else { format!("{} {subject}", tool.name) };
                (mark, fg, text)
            }
            (None, "thinking") => ("∴", pal.fg3, entry.text.trim().lines().next().unwrap_or_default().to_owned()),
            _ => continue,
        };
        let text = crate::view::trunc(text.trim_end(), out.width.saturating_sub(INDENT + 4));
        out.push(Line::from(vec![
            Span::raw(pad(INDENT + 2)),
            Span::styled(format!("{mark} "), Style::new().fg(fg)),
            Span::styled(text, Style::new().fg(pal.fg2)),
        ]));
    }
}

/// What the calls did, as `Read 2 files · Ran 3 commands`.
fn summary(calls: &[&HistoryEntry]) -> String {
    const KINDS: &[(&str, &str, &str)] = &[
        ("read", "Read", "file"),
        ("edit", "Edited", "file"),
        ("execute", "Ran", "command"),
        ("search", "Searched", "pattern"),
        ("fetch", "Fetched", "page"),
        ("question", "Asked", "question"),
    ];
    let mut counts: Vec<(&str, &str, usize)> = Vec::new();
    for call in calls {
        let kind = call.tool.as_ref().map_or("other", |tool| tool.kind.as_str());
        let (verb, noun) =
            KINDS.iter().find(|(known, ..)| *known == kind).map_or(("Used", "tool"), |(_, verb, noun)| (*verb, *noun));
        match counts.iter_mut().find(|(seen, ..)| *seen == verb) {
            Some((.., count)) => *count += 1,
            None => counts.push((verb, noun, 1)),
        }
    }
    counts.into_iter().map(|(verb, noun, count)| format!("{verb} {}", plural(count, noun))).collect::<Vec<_>>().join(" · ")
}

fn plural(count: usize, noun: &str) -> String {
    if count == 1 { format!("1 {noun}") } else { format!("{count} {noun}s") }
}

fn took(ms: i64) -> String {
    let seconds = ms.max(0) / 1000;
    match seconds {
        0 => String::new(),
        1..60 => format!("{seconds}s"),
        _ => format!("{}m {:02}s", seconds / 60, seconds % 60),
    }
}

/// When it was: the time today, else how long ago.
pub fn time(clock: Clock, ms: i64) -> String {
    if ms >= clock.today_ms {
        let minutes = (ms + clock.offset_ms).div_euclid(60_000);
        format!("{:02}:{:02}", minutes.div_euclid(60).rem_euclid(24), minutes.rem_euclid(60))
    } else {
        format!("{} ago", age(clock.now_ms, ms))
    }
}

fn rewound(style: Style, entry: &HistoryEntry) -> Style {
    if entry.rewound { style.add_modifier(Modifier::DIM | Modifier::CROSSED_OUT) } else { style }
}

fn pad(width: usize) -> String {
    " ".repeat(width)
}

/// The agent's Markdown, with what matters in a terminal: code blocks,
/// headings, lists, quotes, and inline code and bold.
fn markdown(out: &mut Out, text: &str, base: Style) {
    let pal = out.pal;
    let mut code = false;
    for line in text.trim_end().lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            code = !code;
            continue;
        }
        if code || trimmed.starts_with('|') {
            let shown = crate::view::trunc(line, out.width.saturating_sub(INDENT + 2));
            out.push(Line::styled(format!("{}{shown}", pad(INDENT + 2)), Style::new().fg(pal.fg2)));
            continue;
        }
        if trimmed.is_empty() {
            out.blank();
            continue;
        }
        let nested = INDENT + (line.len() - trimmed.len()).min(8);
        if let Some(heading) = trimmed.strip_prefix('#') {
            let heading = heading.trim_start_matches('#').trim();
            out.wrap(inline(heading, base.add_modifier(Modifier::BOLD), pal), INDENT, INDENT);
        } else if let Some(item) = ["- ", "* ", "+ "].iter().find_map(|bullet| trimmed.strip_prefix(bullet)) {
            let mut spans = vec![Span::styled("• ", Style::new().fg(pal.fg3))];
            spans.extend(inline(item, base, pal));
            out.wrap(spans, nested, nested + 2);
        } else if let Some(number) = numbered(trimmed) {
            let mut spans = vec![Span::styled(trimmed[..number].to_owned(), Style::new().fg(pal.fg3))];
            spans.extend(inline(&trimmed[number..], base, pal));
            out.wrap(spans, nested, nested + number);
        } else if let Some(quote) = trimmed.strip_prefix('>') {
            let mut spans = vec![Span::styled("│ ", Style::new().fg(pal.fg3))];
            spans.extend(inline(quote.trim_start(), base.fg(pal.fg2), pal));
            out.wrap(spans, nested, nested + 2);
        } else {
            out.wrap(inline(trimmed, base, pal), nested, nested);
        }
    }
}

/// The length of a list item's number, as `12. `.
fn numbered(line: &str) -> Option<usize> {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    (digits > 0 && line[digits..].starts_with(". ")).then_some(digits + 2)
}

fn inline(text: &str, base: Style, pal: &Palette) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let (mut code, mut bold) = (false, false);
    let mut current = String::new();
    let style = |code: bool, bold: bool| {
        let style = if code { base.fg(pal.accent_fg) } else { base };
        if bold { style.add_modifier(Modifier::BOLD) } else { style }
    };
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let marker = if c == '`' {
            Some(1)
        } else if !code && rest.starts_with("**") {
            Some(2)
        } else {
            None
        };
        match marker {
            Some(len) => {
                if !current.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut current), style(code, bold)));
                }
                if len == 1 {
                    code = !code;
                } else {
                    bold = !bold;
                }
                rest = &rest[len..];
            }
            None => {
                current.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
    }
    if !current.is_empty() {
        spans.push(Span::styled(current, style(code, bold)));
    }
    spans
}

/// `spans` filled into lines `width` wide, the first indented by `first`
/// columns and the rest by `rest`, breaking between words where it can.
pub fn wrap(spans: Vec<Span<'static>>, width: usize, first: usize, rest: usize) -> Vec<Line<'static>> {
    let mut words: Vec<(String, Style)> = Vec::new();
    for span in spans {
        let mut word = String::new();
        for c in span.content.chars() {
            if !word.is_empty() && word.ends_with(' ') != (c == ' ') {
                words.push((std::mem::take(&mut word), span.style));
            }
            word.push(c);
        }
        if !word.is_empty() {
            words.push((word, span.style));
        }
    }
    let mut lines = Vec::new();
    let mut line = vec![Span::raw(pad(first))];
    let mut indent = first;
    let mut used = first;
    let mut next = |line: &mut Vec<Span<'static>>, used: &mut usize, indent: &mut usize| {
        lines.push(Line::from(std::mem::replace(line, vec![Span::raw(pad(rest))])));
        *used = rest;
        *indent = rest;
    };
    for (word, style) in words {
        let space = word.starts_with(' ');
        let w = word.width();
        if used + w > width && used > indent {
            next(&mut line, &mut used, &mut indent);
            if space {
                continue;
            }
        }
        if space && used == indent {
            continue;
        }
        if used + w <= width {
            used += w;
            line.push(Span::styled(word, style));
            continue;
        }
        // A word longer than the line breaks where it must.
        let mut piece = String::new();
        for c in word.chars() {
            let cw = c.width().unwrap_or(0);
            if used + cw > width && used > indent {
                line.push(Span::styled(std::mem::take(&mut piece), style));
                next(&mut line, &mut used, &mut indent);
            }
            piece.push(c);
            used += cw;
        }
        line.push(Span::styled(piece, style));
    }
    if used > indent || lines.is_empty() {
        lines.push(Line::from(line));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: &[Line]) -> Vec<String> {
        lines
            .iter()
            .map(|line| line.spans.iter().map(|span| span.content.as_ref()).collect::<String>().trim_end().to_owned())
            .collect()
    }

    #[test]
    fn words_wrap_under_their_first() {
        let lines = wrap(vec![Span::raw("• one two three four")], 12, 2, 4);
        assert_eq!(text(&lines), ["  • one two", "    three", "    four"]);
        let lines = wrap(vec![Span::raw("abcdefghijkl")], 6, 0, 0);
        assert_eq!(text(&lines), ["abcdef", "ghijkl"]);
    }

    #[test]
    fn inline_code_and_bold_lose_their_marks() {
        let spans = inline("a **bold** and `code`", Style::new(), &Palette::terminal());
        assert_eq!(spans.iter().map(|span| span.content.as_ref()).collect::<String>(), "a bold and code");
    }

    #[test]
    fn steps_are_summed_by_what_they_did() {
        let calls = crate::testing::history();
        let calls: Vec<&HistoryEntry> = calls.iter().filter(|entry| entry.tool.is_some()).collect();
        assert_eq!(summary(&calls), "Read 2 files · Ran 1 command");
    }
}
