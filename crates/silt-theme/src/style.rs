//! Declarative effects, chrome and icon styles a theme may ask for.
//!
//! Everything here is a closed enum or strictly validated SVG path data on a
//! 16x16 viewBox: a theme file is untrusted, so Silt compiles these into safe
//! CSS custom properties and React SVG `<path>` elements without passing raw
//! CSS or markup through (ADR 0098).

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

/// The longest SVG `d` string one icon path may hold.
pub const MAX_PATH_LEN: usize = 512;
/// How many `<path>` elements one overridden icon may draw.
pub const MAX_PATHS_PER_ICON: usize = 8;

/// Every icon name Silt's UI draws (`web/src/ui/icons.tsx`).
pub const ICON_NAMES: &[&str] = &[
    "thread",
    "merge",
    "branch",
    "inbox",
    "search",
    "agent",
    "terminal",
    "check",
    "x",
    "plus",
    "chevronDown",
    "chevronLeft",
    "expand",
    "collapse",
    "download",
    "reload",
    "code",
    "chevronRight",
    "play",
    "stop",
    "alert",
    "info",
    "sun",
    "moon",
    "monitor",
    "copy",
    "more",
    "fork",
    "graph",
    "laptop",
    "phone",
    "cloud",
    "clock",
    "lock",
    "shield",
    "shieldCheck",
    "shieldAlert",
    "handoff",
    "link",
    "comment",
    "eye",
    "eyeOff",
    "revert",
    "selector",
    "settings",
    "sliders",
    "grid",
    "file",
    "panel",
    "bell",
    "list",
    "folder",
    "attach",
    "arrowUp",
    "mic",
    "external",
    "plug",
    "edit",
    "image",
    "video",
    "pause",
    "playSolid",
    "sound",
    "audio",
    "muted",
    "loop",
    "pip",
    "fullscreen",
    "minus",
    "keyboard",
    "pointer",
];

macro_rules! style_enum {
    ($name:ident { $first:ident => $first_wire:literal $(, $variant:ident => $wire:literal)* $(,)? }) => {
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "lowercase")]
        pub enum $name {
            #[default]
            $first,
            $($variant,)*
        }

        impl $name {
            pub const ALL: &'static [Self] = &[Self::$first, $(Self::$variant,)*];
            pub const NAMES: &'static [&'static str] = &[$first_wire, $($wire,)*];

            pub fn parse(value: &str) -> Option<Self> {
                match value {
                    $first_wire => Some(Self::$first),
                    $($wire => Some(Self::$variant),)*
                    _ => None,
                }
            }

            pub fn as_str(self) -> &'static str {
                match self {
                    Self::$first => $first_wire,
                    $(Self::$variant => $wire,)*
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

style_enum!(Texture { None => "none", Scanlines => "scanlines", Crt => "crt", Grid => "grid", Dots => "dots" });
style_enum!(Glow { None => "none", Subtle => "subtle", Phosphor => "phosphor" });
style_enum!(Hazard { None => "none", Stripes => "stripes" });

style_enum!(HeaderStyle { Plain => "plain", Plate => "plate", Rule => "rule" });
style_enum!(CornerStyle { Plain => "plain", Ticks => "ticks", Brackets => "brackets", Chamfer => "chamfer" });
style_enum!(BorderStyle { Hairline => "hairline", Crisp => "crisp", Double => "double" });
style_enum!(BadgeStyle { Soft => "soft", Solid => "solid", Outline => "outline" });
style_enum!(IndicatorStyle { Dot => "dot", Lamp => "lamp", Block => "block" });
style_enum!(ChromeCasing { Normal => "normal", Caps => "caps" });
style_enum!(SelectionStyle { Tint => "tint", Solid => "solid" });
style_enum!(CaretStyle { Auto => "auto", Accent => "accent", Block => "block" });

style_enum!(IconStyle { Nous => "nous", Hud => "hud", Sharp => "sharp" });
style_enum!(IconStroke { Regular => "regular", Thin => "thin", Bold => "bold" });

impl IconStroke {
    pub fn css_width(self) -> &'static str {
        match self {
            Self::Thin => "1.1",
            Self::Regular => "1.4",
            Self::Bold => "1.75",
        }
    }
}

/// Atmospheric and surface effects (all respect reduced motion).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Effects {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub texture: Option<Texture>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glow: Option<Glow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hazard: Option<Hazard>,
}

impl Effects {
    pub fn is_empty(&self) -> bool {
        self.texture.is_none() && self.glow.is_none() && self.hazard.is_none()
    }
}

/// Structural UI chrome styling: headers, corners, borders, badges, indicators,
/// uppercase chrome, and text selection/caret.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Chrome {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<HeaderStyle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corners: Option<CornerStyle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub borders: Option<BorderStyle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub badges: Option<BadgeStyle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indicators: Option<IndicatorStyle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub casing: Option<ChromeCasing>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection: Option<SelectionStyle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caret: Option<CaretStyle>,
}

impl Chrome {
    pub fn is_empty(&self) -> bool {
        self.headers.is_none()
            && self.corners.is_none()
            && self.borders.is_none()
            && self.badges.is_none()
            && self.indicators.is_none()
            && self.casing.is_none()
            && self.selection.is_none()
            && self.caret.is_none()
    }
}

/// A validated SVG path `d` attribute string, restricted to SVG path commands,
/// numbers and ASCII spaces, drawn inside a 16x16 viewBox.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(into = "String")]
pub struct SvgPath(String);

impl SvgPath {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_PATH_LEN {
            return None;
        }
        let first = trimmed.as_bytes()[0];
        if first != b'M' && first != b'm' {
            return None;
        }
        let valid = trimmed.bytes().all(|b| {
            b.is_ascii_digit()
                || matches!(
                    b,
                    b'M' | b'm'
                        | b'L'
                        | b'l'
                        | b'H'
                        | b'h'
                        | b'V'
                        | b'v'
                        | b'C'
                        | b'c'
                        | b'S'
                        | b's'
                        | b'Q'
                        | b'q'
                        | b'T'
                        | b't'
                        | b'A'
                        | b'a'
                        | b'Z'
                        | b'z'
                        | b'.'
                        | b','
                        | b'+'
                        | b'-'
                        | b' '
                )
        });
        valid.then(|| Self(trimmed.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<SvgPath> for String {
    fn from(path: SvgPath) -> Self {
        path.0
    }
}

/// Icon set choice, stroke weight, and optional per-icon vector path overrides.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Icons {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<IconStyle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stroke: Option<IconStroke>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub overrides: BTreeMap<String, Vec<SvgPath>>,
}

impl Icons {
    pub fn is_empty(&self) -> bool {
        self.style.is_none() && self.stroke.is_none() && self.overrides.is_empty()
    }
}

/// Whether `name` is one of Silt's known icon names.
pub fn is_icon_name(name: &str) -> bool {
    ICON_NAMES.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_path_accepts_valid_commands_and_rejects_markup_or_urls() {
        assert!(SvgPath::parse("M2 2h12v12H2z").is_some());
        assert!(SvgPath::parse("m3.5 8.5 3 3 6-7").is_some());
        assert!(SvgPath::parse("M8 2 A6 6 0 1 1 7.99 2 Z").is_some());
        assert!(SvgPath::parse("").is_none());
        assert!(SvgPath::parse("L2 2").is_none(), "must start with M/m");
        assert!(SvgPath::parse("M2 2\" onload=\"alert(1)").is_none());
        assert!(SvgPath::parse("M2 2; url(https://evil.example)").is_none());
        assert!(SvgPath::parse("M2 2\nL4 4").is_none(), "no control chars");
        assert!(SvgPath::parse(&format!("M{}", "1 ".repeat(300))).is_none(), "capped length");
    }
}
