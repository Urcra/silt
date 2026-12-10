//! The colours the TUI draws with: a Silt theme's tokens in truecolor, or
//! the terminal's own 16 (ADR 0171).

use ratatui::style::{Color, Modifier, Style};
use silt_proto::view::ThemeColorView;
use silt_theme::{ColorToken, Rgba};

/// The styles each part of the screen is drawn in.
#[derive(Debug, Clone, PartialEq)]
pub struct Palette {
    /// Whether it paints its own grounds; the terminal's 16 leave them to
    /// the terminal.
    grounds: bool,
    pub bg: Color,
    pub surface1: Color,
    pub surface2: Color,
    pub fg1: Color,
    pub fg2: Color,
    pub fg3: Color,
    pub accent: Color,
    pub accent_fg: Color,
    pub accent_tint: Color,
    pub on_accent: Color,
    pub ok: Color,
    pub warn: Color,
    pub warn_fg: Color,
    pub warn_tint: Color,
    pub danger: Color,
    pub info: Color,
}

impl Palette {
    /// The terminal's own colours, which follow its theme.
    pub fn terminal() -> Self {
        Self {
            grounds: false,
            bg: Color::Reset,
            surface1: Color::Reset,
            surface2: Color::Reset,
            fg1: Color::Reset,
            fg2: Color::Reset,
            fg3: Color::DarkGray,
            accent: Color::Yellow,
            accent_fg: Color::Yellow,
            accent_tint: Color::Reset,
            on_accent: Color::Black,
            ok: Color::Green,
            warn: Color::Yellow,
            warn_fg: Color::Yellow,
            warn_tint: Color::Reset,
            danger: Color::Red,
            info: Color::Blue,
        }
    }

    /// A theme's colours, as `ThemeDetail` gives them; tokens it lacks or
    /// can't be read keep the terminal's.
    pub fn theme(colors: &[ThemeColorView]) -> Self {
        let get = |token: ColorToken| {
            colors.iter().find(|color| color.token == token.as_str()).and_then(|color| Rgba::parse(&color.value).ok())
        };
        let Some(bg) = get(ColorToken::Bg) else { return Self::terminal() };
        let fallback = Self::terminal();
        let pick = |token: ColorToken, fallback: Color| get(token).map_or(fallback, |rgba| rgb(rgba.over(bg)));
        Self {
            grounds: true,
            bg: rgb(bg),
            surface1: pick(ColorToken::Surface1, fallback.surface1),
            surface2: pick(ColorToken::Surface2, fallback.surface2),
            fg1: pick(ColorToken::Fg1, fallback.fg1),
            fg2: pick(ColorToken::Fg2, fallback.fg2),
            fg3: pick(ColorToken::Fg3, fallback.fg3),
            accent: pick(ColorToken::Accent, fallback.accent),
            accent_fg: pick(ColorToken::AccentFg, fallback.accent_fg),
            accent_tint: pick(ColorToken::AccentTint, fallback.accent_tint),
            on_accent: pick(ColorToken::FgOnAccent, fallback.on_accent),
            ok: pick(ColorToken::Ok, fallback.ok),
            warn: pick(ColorToken::Warn, fallback.warn),
            warn_fg: pick(ColorToken::WarnFg, fallback.warn_fg),
            warn_tint: pick(ColorToken::WarnTint, fallback.warn_tint),
            danger: pick(ColorToken::Danger, fallback.danger),
            info: pick(ColorToken::Info, fallback.info),
        }
    }

    /// The page behind everything.
    pub fn page(&self) -> Style {
        Style::new().fg(self.fg1).bg(self.bg)
    }

    /// The top bar and the hints line.
    pub fn bar(&self) -> Style {
        if self.grounds { Style::new().bg(self.surface1) } else { Style::new().add_modifier(Modifier::REVERSED) }
    }

    /// A popup over the page.
    pub fn panel(&self) -> Style {
        if self.grounds { Style::new().fg(self.fg1).bg(self.surface1) } else { self.page() }
    }

    /// A key in the hints line.
    pub fn key(&self) -> Style {
        if self.grounds {
            Style::new().fg(self.fg1).bg(self.surface2).add_modifier(Modifier::BOLD)
        } else {
            Style::new().add_modifier(Modifier::BOLD)
        }
    }

    /// The chosen row.
    pub fn selected(&self) -> Style {
        if self.grounds { Style::new().bg(self.accent_tint) } else { Style::new().add_modifier(Modifier::REVERSED) }
    }

    /// A warning's banner.
    pub fn warning(&self) -> Style {
        if self.grounds { Style::new().fg(self.fg1).bg(self.warn_tint) } else { Style::new().fg(self.warn_fg) }
    }

    /// The mode's badge in the hints line.
    pub fn mode(&self, insert: bool) -> Style {
        let style = Style::new().add_modifier(Modifier::BOLD);
        match (insert, self.grounds) {
            (true, true) => style.fg(self.on_accent).bg(self.accent),
            (true, false) => style.fg(Color::Black).bg(Color::Yellow),
            (false, true) => style.fg(self.fg1).bg(self.surface2),
            (false, false) => style.add_modifier(Modifier::REVERSED),
        }
    }
}

fn rgb(color: Rgba) -> Color {
    Color::Rgb(color.r, color.g, color.b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn color(token: &str, value: &str) -> ThemeColorView {
        ThemeColorView { token: token.to_owned(), value: value.to_owned(), derived: false, about: String::new() }
    }

    #[test]
    fn a_translucent_token_is_laid_over_the_page() {
        let palette = Palette::theme(&[color("bg", "#ffffff"), color("accent-tint", "#00000080")]);
        assert_eq!(palette.accent_tint, Color::Rgb(127, 127, 127));
    }

    #[test]
    fn a_theme_without_a_page_keeps_the_terminals_colours() {
        assert_eq!(Palette::theme(&[color("fg-1", "#123456")]), Palette::terminal());
    }
}
