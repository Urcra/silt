//! Keys as named actions, in vim's modes or none (ADR 0171).

use std::collections::{HashMap, HashSet};
use std::fmt;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Where keys go: to actions, or to the text being written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    Normal,
    Insert,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Insert => "insert",
        }
    }
}

macro_rules! actions {
    ($($variant:ident = $name:literal: $about:literal,)*) => {
        /// Something a key can do, by the name `tui.toml` and `:` use.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum Action {
            $($variant,)*
        }

        impl Action {
            pub const ALL: &[Action] = &[$(Action::$variant,)*];

            pub fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }

            pub fn about(self) -> &'static str {
                match self {
                    $(Self::$variant => $about,)*
                }
            }
        }
    };
}

actions! {
    Quit = "app.quit": "Quit",
    Command = "app.command": "Run an action by name",
    Keys = "app.keys": "List the keys",
    Back = "app.back": "Go back, or close what's open",
    Down = "list.down": "Move or scroll down",
    Up = "list.up": "Move or scroll up",
    Top = "list.top": "Go to the top",
    Bottom = "list.bottom": "Go to the bottom",
    PageDown = "list.page-down": "Move down half a page",
    PageUp = "list.page-up": "Move up half a page",
    Open = "list.open": "Open the chosen thread or project",
    Filter = "list.filter": "Filter the threads",
    Focus = "app.focus": "Move between the projects and the threads",
    NewThread = "thread.new": "Start a new thread",
    Fork = "thread.fork": "Fork the thread",
    Prompt = "thread.prompt": "Write a prompt to the agent",
    Stop = "thread.stop": "Stop the agent's turn",
    NextTurn = "thread.next-turn": "Go to the next turn",
    PreviousTurn = "thread.previous-turn": "Go to the previous turn",
    Fold = "steps.fold": "Fold or unfold the chosen turn's steps",
    FoldAll = "steps.fold-all": "Fold every turn's steps",
    UnfoldAll = "steps.unfold-all": "Unfold every turn's steps",
    OpenArtifact = "artifact.open": "Open the artifact in the browser",
    Settings = "app.settings": "Open settings in the browser",
    Send = "prompt.send": "Send the prompt, or queue it while the agent works",
    Newline = "prompt.newline": "Start a new line in the prompt",
    Editor = "prompt.edit-in-editor": "Write the prompt in $EDITOR",
}

impl Action {
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|action| action.name() == name)
    }
}

/// One key press, with the modifiers that matter to a binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    pub code: KeyCode,
    pub modifiers: KeyModifiers,
}

impl Key {
    pub const fn plain(code: KeyCode) -> Self {
        Self { code, modifiers: KeyModifiers::NONE }
    }

    pub const fn char(c: char) -> Self {
        Self::plain(KeyCode::Char(c))
    }

    pub const fn ctrl(c: char) -> Self {
        Self { code: KeyCode::Char(c), modifiers: KeyModifiers::CONTROL }
    }

    /// The key as a binding sees it: a character's shift is in the character.
    pub fn from_event(event: KeyEvent) -> Self {
        let mut modifiers = event.modifiers & (KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT);
        let code = match event.code {
            KeyCode::Char(c) => {
                modifiers.remove(KeyModifiers::SHIFT);
                KeyCode::Char(if modifiers.contains(KeyModifiers::CONTROL) { c.to_ascii_lowercase() } else { c })
            }
            KeyCode::BackTab => {
                modifiers.remove(KeyModifiers::SHIFT);
                KeyCode::BackTab
            }
            code => code,
        };
        Self { code, modifiers }
    }
}

const NAMED: &[(&str, KeyCode)] = &[
    ("enter", KeyCode::Enter),
    ("esc", KeyCode::Esc),
    ("tab", KeyCode::Tab),
    ("backtab", KeyCode::BackTab),
    ("space", KeyCode::Char(' ')),
    ("backspace", KeyCode::Backspace),
    ("delete", KeyCode::Delete),
    ("up", KeyCode::Up),
    ("down", KeyCode::Down),
    ("left", KeyCode::Left),
    ("right", KeyCode::Right),
    ("home", KeyCode::Home),
    ("end", KeyCode::End),
    ("pageup", KeyCode::PageUp),
    ("pagedown", KeyCode::PageDown),
];

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (modifier, name) in [(KeyModifiers::CONTROL, "ctrl+"), (KeyModifiers::ALT, "alt+"), (KeyModifiers::SHIFT, "shift+")] {
            if self.modifiers.contains(modifier) {
                f.write_str(name)?;
            }
        }
        match self.code {
            KeyCode::Enter => f.write_str("⏎"),
            KeyCode::Char(' ') => f.write_str("space"),
            KeyCode::Char(c) => write!(f, "{c}"),
            KeyCode::F(n) => write!(f, "f{n}"),
            code => {
                let name = NAMED.iter().find(|(_, named)| *named == code).map_or("?", |(name, _)| name);
                f.write_str(name)
            }
        }
    }
}

/// Keys pressed one after another, as `gg`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Keys(pub Vec<Key>);

impl fmt::Display for Keys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Characters run together as vim writes them; named keys stand apart.
        let character = |key: &Key| matches!(key.code, KeyCode::Char(c) if c != ' ') && key.modifiers.is_empty();
        for (index, key) in self.0.iter().enumerate() {
            if index > 0 && !(character(key) && character(&self.0[index - 1])) {
                f.write_str(" ")?;
            }
            write!(f, "{key}")?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} isn't a key")]
pub struct NotAKey(pub String);

impl std::str::FromStr for Keys {
    type Err = NotAKey;

    /// Keys as `tui.toml` writes them: `j`, `gg`, `ctrl+n`, `f1` or `g enter`.
    /// A word that isn't a key's name is its characters, one after another.
    fn from_str(text: &str) -> Result<Self, NotAKey> {
        let mut keys = Vec::new();
        for word in text.split_whitespace() {
            match named(word) {
                Some(key) => keys.push(key),
                None if word.contains('+') && word.len() > 1 => return Err(NotAKey(text.to_owned())),
                None => keys.extend(word.chars().map(Key::char)),
            }
        }
        if keys.is_empty() { Err(NotAKey(text.to_owned())) } else { Ok(Self(keys)) }
    }
}

fn named(word: &str) -> Option<Key> {
    let lower = word.to_ascii_lowercase();
    let mut modifiers = KeyModifiers::NONE;
    let mut rest = lower.as_str();
    while let Some((modifier, after)) = rest.split_once('+').filter(|(_, after)| !after.is_empty()) {
        modifiers |= match modifier {
            "ctrl" => KeyModifiers::CONTROL,
            "alt" => KeyModifiers::ALT,
            "shift" => KeyModifiers::SHIFT,
            _ => return None,
        };
        rest = after;
    }
    let code = if let Some((_, code)) = NAMED.iter().find(|(name, _)| *name == rest) {
        *code
    } else if let Some(n) = rest.strip_prefix('f').and_then(|n| n.parse().ok()).filter(|n| (1..=12).contains(n)) {
        KeyCode::F(n)
    } else if modifiers != KeyModifiers::NONE && rest.chars().count() == 1 {
        // `ctrl+N` is `ctrl+n`, as terminals send it.
        let original = word.rsplit('+').next().unwrap_or(rest);
        let c = original.chars().next()?;
        return Some(Key { code: KeyCode::Char(c.to_ascii_lowercase()), modifiers: modifiers - KeyModifiers::SHIFT });
    } else {
        return None;
    };
    Some(Key { code, modifiers })
}

/// The bindings `keys` starts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Preset {
    #[default]
    Vim,
    Plain,
}

impl Preset {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "vim" => Some(Self::Vim),
            "plain" => Some(Self::Plain),
            _ => None,
        }
    }

    /// Whether a thread's keys act until `i`, rather than always writing
    /// its prompt.
    pub fn modal(self) -> bool {
        self == Self::Vim
    }

    /// Its bindings, each action's first key first.
    fn bindings(self) -> Vec<(Mode, &'static str, Action)> {
        use Action::*;
        let shared = [
            (Mode::Normal, "down", Down),
            (Mode::Normal, "up", Up),
            (Mode::Normal, "home", Top),
            (Mode::Normal, "end", Bottom),
            (Mode::Normal, "pagedown", PageDown),
            (Mode::Normal, "pageup", PageUp),
            (Mode::Normal, "enter", Open),
            (Mode::Normal, "esc", Back),
            (Mode::Normal, "tab", Focus),
            (Mode::Normal, "backtab", Focus),
            (Mode::Normal, "f1", Keys),
            (Mode::Normal, "ctrl+n", NewThread),
            (Mode::Normal, "ctrl+c", Stop),
            (Mode::Insert, "enter", Send),
            (Mode::Insert, "alt+enter", Newline),
            (Mode::Insert, "shift+enter", Newline),
            (Mode::Insert, "ctrl+j", Newline),
            (Mode::Insert, "ctrl+g", Editor),
            (Mode::Insert, "ctrl+n", NewThread),
            (Mode::Insert, "esc", Back),
            (Mode::Insert, "ctrl+c", Stop),
            (Mode::Insert, "f1", Keys),
        ];
        let own: &[(Mode, &str, Action)] = match self {
            Self::Vim => &[
                (Mode::Normal, "enter", Open),
                (Mode::Normal, "tab", Focus),
                (Mode::Normal, "j", Down),
                (Mode::Normal, "k", Up),
                (Mode::Normal, "gg", Top),
                (Mode::Normal, "G", Bottom),
                (Mode::Normal, "ctrl+d", PageDown),
                (Mode::Normal, "ctrl+u", PageUp),
                (Mode::Normal, "l", Open),
                (Mode::Normal, "h", Back),
                (Mode::Normal, "/", Filter),
                (Mode::Normal, ":", Command),
                (Mode::Normal, "?", Keys),
                (Mode::Normal, "q", Quit),
                (Mode::Normal, "F", Fork),
                (Mode::Normal, "i", Prompt),
                (Mode::Normal, "a", Prompt),
                (Mode::Normal, "}", NextTurn),
                (Mode::Normal, "{", PreviousTurn),
                (Mode::Normal, "za", Fold),
                (Mode::Normal, "zM", FoldAll),
                (Mode::Normal, "zR", UnfoldAll),
                (Mode::Normal, "o", OpenArtifact),
            ],
            Self::Plain => &[
                (Mode::Normal, "ctrl+f", Filter),
                (Mode::Normal, "ctrl+p", Command),
                (Mode::Normal, "ctrl+q", Quit),
                (Mode::Normal, "alt+f", Fork),
                (Mode::Normal, "alt+o", OpenArtifact),
                // A thread's keys go to its prompt, so it moves with keys that don't write.
                (Mode::Insert, "ctrl+q", Quit),
                (Mode::Insert, "ctrl+p", Command),
                (Mode::Insert, "alt+f", Fork),
                (Mode::Insert, "alt+o", OpenArtifact),
                (Mode::Insert, "ctrl+down", Down),
                (Mode::Insert, "ctrl+up", Up),
                (Mode::Insert, "pagedown", PageDown),
                (Mode::Insert, "pageup", PageUp),
                (Mode::Insert, "ctrl+end", Bottom),
                (Mode::Insert, "ctrl+home", Top),
                (Mode::Insert, "alt+down", NextTurn),
                (Mode::Insert, "alt+up", PreviousTurn),
                (Mode::Insert, "ctrl+o", Fold),
            ],
        };
        own.iter().copied().chain(shared).collect()
    }
}

/// What a key press came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pressed {
    Action(Action),
    /// It starts a binding of more keys; wait for the next.
    Pending,
    /// No binding has it.
    Unbound,
}

/// Each mode's bindings.
#[derive(Debug, Clone, PartialEq)]
pub struct Keymap {
    pub preset: Preset,
    /// Each binding's action, and its rank among the action's keys: the
    /// lowest is the one hints show.
    bindings: HashMap<(Mode, Keys), (Action, usize)>,
    /// The bindings `tui.toml` changed.
    changed: HashSet<(Mode, Keys)>,
    /// Actions whose bindings `tui.toml` added, replaced or removed.
    changed_actions: HashSet<Action>,
}

impl Keymap {
    pub fn new(preset: Preset) -> Self {
        let mut bindings = HashMap::new();
        for (rank, (mode, keys, action)) in preset.bindings().into_iter().enumerate() {
            bindings.entry((mode, keys.parse().expect("a preset's keys parse"))).or_insert((action, rank + 1));
        }
        Self { preset, bindings, changed: HashSet::new(), changed_actions: HashSet::new() }
    }

    pub fn bind(&mut self, mode: Mode, keys: Keys, action: Action) {
        self.changed.insert((mode, keys.clone()));
        self.changed_actions.insert(action);
        // The person's own key is the one hints show.
        if let Some((previous, _)) = self.bindings.insert((mode, keys), (action, 0)) {
            self.changed_actions.insert(previous);
        }
    }

    pub fn unbind(&mut self, mode: Mode, keys: Keys) {
        if let Some((previous, _)) = self.bindings.remove(&(mode, keys.clone())) {
            self.changed_actions.insert(previous);
        }
        self.changed.insert((mode, keys));
    }

    pub fn get(&self, mode: Mode, keys: &Keys) -> Option<Action> {
        self.bindings.get(&(mode, keys.clone())).map(|(action, _)| *action)
    }

    /// Whether `tui.toml` changed what `keys` do.
    pub fn changed(&self, mode: Mode, keys: &Keys) -> bool {
        self.changed.contains(&(mode, keys.clone()))
    }

    /// Whether `tui.toml` changed any binding for `action`.
    pub fn action_changed(&self, action: Action) -> bool {
        self.changed_actions.contains(&action)
    }

    /// What `keys`, pressed one after another in `mode`, do.
    pub fn press(&self, mode: Mode, keys: &[Key]) -> Pressed {
        if let Some((action, _)) = self.bindings.get(&(mode, Keys(keys.to_vec()))) {
            return Pressed::Action(*action);
        }
        let longer = self
            .bindings
            .keys()
            .any(|(bound, sequence)| *bound == mode && sequence.0.len() > keys.len() && sequence.0.starts_with(keys));
        if longer { Pressed::Pending } else { Pressed::Unbound }
    }

    /// The keys bound to `action` in `mode`, the one to show first.
    pub fn keys_for(&self, mode: Mode, action: Action) -> Vec<Keys> {
        let mut keys: Vec<(usize, Keys)> = self
            .bindings
            .iter()
            .filter(|((bound, _), (bound_action, _))| *bound == mode && *bound_action == action)
            .map(|((_, keys), (_, rank))| (*rank, keys.clone()))
            .collect();
        keys.sort_by_key(|(rank, keys)| (*rank, keys.to_string()));
        keys.into_iter().map(|(_, keys)| keys).collect()
    }

    /// The first key bound to `action` in normal mode, for hints.
    pub fn hint(&self, action: Action) -> Option<String> {
        self.hint_in(Mode::Normal, action)
    }

    pub fn hint_in(&self, mode: Mode, action: Action) -> Option<String> {
        self.keys_for(mode, action).first().map(ToString::to_string)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(text: &str) -> Vec<Key> {
        text.parse::<Keys>().unwrap().0
    }

    #[test]
    fn keys_read_as_vim_writes_them() {
        assert_eq!(keys("gg"), vec![Key::char('g'), Key::char('g')]);
        assert_eq!(keys("ctrl+N"), vec![Key::ctrl('n')]);
        assert_eq!(keys("g enter"), vec![Key::char('g'), Key::plain(KeyCode::Enter)]);
        assert_eq!(keys("F"), vec![Key::char('F')]);
        assert_eq!(keys("f5"), vec![Key::plain(KeyCode::F(5))]);
        assert!("hyper+x".parse::<Keys>().is_err());
        assert_eq!("gg".parse::<Keys>().unwrap().to_string(), "gg");
        assert_eq!("g enter".parse::<Keys>().unwrap().to_string(), "g ⏎");
    }

    #[test]
    fn a_shifted_letter_is_its_capital() {
        let event = KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT);
        assert_eq!(Key::from_event(event), Key::char('G'));
    }

    #[test]
    fn a_sequence_waits_for_its_last_key() {
        let keymap = Keymap::new(Preset::Vim);
        assert_eq!(keymap.press(Mode::Normal, &keys("g")), Pressed::Pending);
        assert_eq!(keymap.press(Mode::Normal, &keys("gg")), Pressed::Action(Action::Top));
        assert_eq!(keymap.press(Mode::Normal, &keys("gx")), Pressed::Unbound);
        assert_eq!(keymap.press(Mode::Insert, &keys("j")), Pressed::Unbound);
    }

    #[test]
    fn hints_show_each_actions_first_key() {
        let keymap = Keymap::new(Preset::Vim);
        assert_eq!(keymap.hint(Action::Down).as_deref(), Some("j"));
        assert_eq!(keymap.hint(Action::Open).as_deref(), Some("⏎"));
        assert_eq!(Keymap::new(Preset::Plain).hint(Action::Down).as_deref(), Some("down"));
    }
}
