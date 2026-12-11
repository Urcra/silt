//! `$SILT_HOME/tui.toml`: the TUI's own settings on this machine
//! (ADR 0171). A mistake in it is a problem to show, never a reason not to
//! start: what's wrong is left out and the rest applies.

use toml::Spanned;
use toml::de::{DeTable, DeValue};

use crate::keymap::{Action, Keymap, Keys, Mode, Preset};

/// Which colours `colors` asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorsSetting {
    /// The Silt theme in truecolor terminals, the terminal's elsewhere.
    Theme,
    Terminal,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub keymap: Keymap,
    pub colors: ColorsSetting,
    /// Each mistake, naming its line.
    pub problems: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self { keymap: Keymap::new(Preset::Vim), colors: ColorsSetting::Theme, problems: Vec::new() }
    }
}

/// Reads `tui.toml`.
pub fn read(text: &str) -> Config {
    let mut problems: Vec<(usize, String)> = Vec::new();
    let line = |offset: usize| text[..offset.min(text.len())].matches('\n').count() + 1;
    let (table, errors) = DeTable::parse_recoverable(text);
    for error in errors {
        let at = error.span().map_or(1, |span| line(span.start));
        let message = error.message().lines().next().unwrap_or("isn't TOML").to_owned();
        problems.push((at, message));
    }
    let table = table.into_inner();
    let mut colors = ColorsSetting::Theme;
    let mut preset = Preset::Vim;
    let mut modes: Vec<(Mode, &DeTable<'_>)> = Vec::new();
    for (key, value) in &table {
        let at = line(key.span().start);
        match (key.get_ref().as_ref(), value.get_ref()) {
            ("colors", DeValue::String(name)) => match name.as_ref() {
                "theme" => colors = ColorsSetting::Theme,
                "terminal" => colors = ColorsSetting::Terminal,
                other => problems.push((at, format!("colors is \"theme\" or \"terminal\", not \"{other}\""))),
            },
            ("keys", DeValue::String(name)) => match Preset::from_name(name) {
                Some(named) => preset = named,
                None => problems.push((at, format!("no preset {name}; vim and plain are"))),
            },
            ("keys", DeValue::Table(keys)) => {
                for (key, value) in keys {
                    let at = line(key.span().start);
                    match (key.get_ref().as_ref(), value.get_ref()) {
                        ("preset", DeValue::String(name)) => match Preset::from_name(name) {
                            Some(named) => preset = named,
                            None => problems.push((at, format!("no preset {name}; vim and plain are"))),
                        },
                        ("normal", DeValue::Table(bindings)) => modes.push((Mode::Normal, bindings)),
                        ("insert", DeValue::Table(bindings)) => modes.push((Mode::Insert, bindings)),
                        ("preset" | "normal" | "insert", _) => problems.push((at, format!("keys.{key} has the wrong type"))),
                        (other, _) => problems.push((at, format!("no mode {other}; normal and insert are"))),
                    }
                }
            }
            ("colors" | "keys", _) => problems.push((at, format!("{key} has the wrong type"))),
            (other, _) => problems.push((at, format!("no setting {other}"))),
        }
    }
    let mut keymap = Keymap::new(preset);
    for (mode, bindings) in modes {
        for (keys, action) in bindings {
            if let Err(problem) = bind(&mut keymap, mode, keys, action) {
                problems.push((line(keys.span().start), problem));
            }
        }
    }
    problems.sort_by_key(|(at, _)| *at);
    Config {
        keymap,
        colors,
        problems: problems.into_iter().map(|(at, problem)| format!("tui.toml line {at}: {problem}")).collect(),
    }
}

fn bind(
    keymap: &mut Keymap,
    mode: Mode,
    keys: &Spanned<std::borrow::Cow<'_, str>>,
    action: &Spanned<DeValue<'_>>,
) -> Result<(), String> {
    let written = keys.get_ref();
    let keys: Keys = written.parse().map_err(|_| format!("{written:?} isn't a key"))?;
    let DeValue::String(name) = action.get_ref() else {
        return Err(format!("{written} needs an action's name, or \"none\""));
    };
    if name == "none" {
        keymap.unbind(mode, keys);
        return Ok(());
    }
    let Some(action) = Action::from_name(name) else {
        let kept = match keymap.get(mode, &keys) {
            Some(kept) => format!("{written} still does {}", kept.name()),
            None => format!("{written} does nothing"),
        };
        return Err(format!("no action {name}; {kept}"));
    };
    keymap.bind(mode, keys, action);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::Key;

    #[test]
    fn bindings_apply_over_the_preset() {
        let config = read("[keys]\npreset = \"vim\"\n\n[keys.normal]\n\"ctrl+j\" = \"list.down\"\nq = \"none\"\n");
        assert_eq!(config.problems, Vec::<String>::new());
        assert_eq!(config.keymap.get(Mode::Normal, &Keys(vec![Key::ctrl('j')])), Some(Action::Down));
        assert_eq!(config.keymap.get(Mode::Normal, &Keys(vec![Key::char('q')])), None);
        assert!(config.keymap.changed(Mode::Normal, &Keys(vec![Key::char('q')])));
        assert_eq!(config.keymap.get(Mode::Normal, &Keys(vec![Key::char('j')])), Some(Action::Down));
    }

    #[test]
    fn a_mistake_names_its_line_and_the_rest_applies() {
        let config = read("colors = \"terminal\"\n[keys.normal]\nj = \"list.dwon\"\nX = \"thread.frok\"\nk = \"list.down\"\n");
        assert_eq!(config.colors, ColorsSetting::Terminal);
        assert_eq!(
            config.problems,
            vec![
                "tui.toml line 3: no action list.dwon; j still does list.down",
                "tui.toml line 4: no action thread.frok; X does nothing",
            ]
        );
        assert_eq!(config.keymap.get(Mode::Normal, &Keys(vec![Key::char('k')])), Some(Action::Down));
    }

    #[test]
    fn a_file_that_isnt_toml_still_starts() {
        let config = read("colors = \nkeys = 3\n");
        assert_eq!(config.keymap, Keymap::new(Preset::Vim));
        assert!(config.problems.first().is_some_and(|problem| problem.starts_with("tui.toml line 1:")), "{config:?}");
    }

    #[test]
    fn keys_as_a_string_picks_the_preset() {
        let plain = read("keys = \"plain\"\ncolors = \"terminal\"\n");
        assert_eq!(plain.problems, Vec::<String>::new());
        assert_eq!(plain.keymap, Keymap::new(Preset::Plain));
        assert_eq!(plain.colors, ColorsSetting::Terminal);

        let bad = read("keys = \"emacs\"\n");
        assert_eq!(bad.keymap, Keymap::new(Preset::Vim));
        assert_eq!(bad.problems, vec!["tui.toml line 1: no preset emacs; vim and plain are"]);
    }
}
