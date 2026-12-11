//! A light and a dark theme as the CSS the page gets, after `nous.css`.
//!
//! The light block's selector is `:root:not([data-theme=dark])` and the dark
//! ones `:root:not([data-theme=light])` (under `prefers-color-scheme: dark`)
//! and `:root[data-theme=dark]`. All three outrank `nous.css`'s `:root`
//! wherever the style lands, and with no `data-theme` on a dark system the
//! dark block, coming later, wins. Each block sets every property, so
//! nothing of the light theme shows through the dark one.

use std::fmt::Write as _;

use crate::derive::Palette;
use crate::model::{Appearance, FontName};
use crate::style::{
    BadgeStyle, BorderStyle, CaretStyle, Chrome, ChromeCasing, CornerStyle, Effects, Glow, Hazard, HeaderStyle, IconStroke,
    IconStyle, Icons, IndicatorStyle, SelectionStyle, Texture,
};
use crate::token::{ColorToken, SyntaxTag};

const DEFAULT_UI: &str = "'IBM Plex Sans', ui-sans-serif, system-ui, -apple-system, 'Segoe UI', sans-serif";
const DEFAULT_MONO: &str = "'IBM Plex Mono', ui-monospace, 'SF Mono', Menlo, Consolas, monospace";
const DEFAULT_RADII: [u8; 3] = [2, 4, 8];

fn shadows(appearance: Appearance) -> [&'static str; 2] {
    match appearance {
        Appearance::Light => [
            "0 1px 2px rgb(20 14 8 / 0.04), 0 1px 1px rgb(20 14 8 / 0.06)",
            "0 8px 24px rgb(20 14 8 / 0.1), 0 2px 4px rgb(20 14 8 / 0.06)",
        ],
        Appearance::Dark => {
            ["0 1px 2px rgb(0 0 0 / 0.3), 0 1px 1px rgb(0 0 0 / 0.2)", "0 8px 24px rgb(0 0 0 / 0.4), 0 2px 4px rgb(0 0 0 / 0.25)"]
        }
    }
}

/// The CSS for `light` and `dark`, which the caller has checked are a light
/// and a dark theme.
pub fn compile(light: &Palette, dark: &Palette) -> String {
    format!(
        "{}{}:root:not([data-theme=dark]){{{}}}\n@media (prefers-color-scheme: dark){{:root:not([data-theme=light]){{{}}}}}\n:root[data-theme=dark]{{{}}}\n",
        font_faces(light),
        font_faces(dark),
        declarations(light),
        declarations(dark),
        declarations(dark),
    )
}

/// Each face the theme ships, from `theme-fonts/<id>/<file>`, relative to
/// the page so it resolves under the daemon's `/` and the hosted app's `/app/`.
fn font_faces(palette: &Palette) -> String {
    let mut out = String::new();
    for face in &palette.faces {
        let _ = writeln!(
            out,
            "@font-face{{font-family:\"{}\";src:url(theme-fonts/{}/{}) format(\"{}\");font-weight:{};font-style:{};font-display:swap}}",
            face.family.as_str(),
            palette.id,
            face.file.name(),
            face.file.format().css(),
            face.weight,
            face.style.as_str(),
        );
    }
    out
}

fn declarations(palette: &Palette) -> String {
    let mut out = String::new();
    for token in ColorToken::ALL {
        let _ = write!(out, "--{token}:{};", palette.get(*token));
    }
    let [raised, overlay] = shadows(palette.appearance);
    let _ = write!(out, "--shadow-1:{raised};--shadow-2:{overlay};");
    for tag in SyntaxTag::ALL {
        let style = palette.syntax[tag];
        let color = style.color.map_or_else(|| "initial".to_owned(), |color| color.to_string());
        let font_style = style.font_style.map_or("initial", |font_style| font_style.as_str());
        let weight = style.font_weight.map_or_else(|| "initial".to_owned(), |weight| weight.to_string());
        let _ = write!(out, "--syntax-{tag}:{color};--syntax-{tag}-style:{font_style};--syntax-{tag}-weight:{weight};");
    }
    let _ = write!(out, "--font-sans:{};", stack(palette.ui_font.as_deref(), "sans-serif", DEFAULT_UI));
    let _ = write!(out, "--font-mono:{};", stack(palette.mono_font.as_deref(), "monospace", DEFAULT_MONO));
    let radii = [palette.radii.sm, palette.radii.md, palette.radii.lg];
    for ((name, given), default) in ["sm", "md", "lg"].iter().zip(radii).zip(DEFAULT_RADII) {
        let _ = write!(out, "--radius-{name}:{}px;", given.unwrap_or(default));
    }
    write_effects(&mut out, palette.effects);
    write_chrome(&mut out, palette.chrome);
    write_icons(&mut out, &palette.icons);
    out
}

fn write_effects(out: &mut String, effects: Effects) {
    let texture = effects.texture.unwrap_or_default();
    let scanlines = if matches!(texture, Texture::Scanlines | Texture::Crt) { "1" } else { "0" };
    let vignette = if matches!(texture, Texture::Crt) { "1" } else { "0" };
    let (pattern, pattern_size) = match texture {
        Texture::Grid => (
            "linear-gradient(to right, var(--border-subtle) 1px, transparent 1px), linear-gradient(to bottom, var(--border-subtle) 1px, transparent 1px)",
            "24px 24px",
        ),
        Texture::Dots => ("radial-gradient(circle, var(--border) 1px, transparent 1px)", "16px 16px"),
        Texture::Scanlines => (
            "repeating-linear-gradient(to bottom, transparent 0px, transparent 2px, color-mix(in srgb, var(--fg-1) 2.5%, transparent) 2px, color-mix(in srgb, var(--fg-1) 2.5%, transparent) 3px)",
            "auto",
        ),
        Texture::Crt => (
            "radial-gradient(ellipse at 50% 42%, color-mix(in srgb, var(--accent) 4.5%, transparent) 0%, transparent 66%), repeating-linear-gradient(to bottom, transparent 0px, transparent 2px, color-mix(in srgb, var(--fg-1) 2.5%, transparent) 2px, color-mix(in srgb, var(--fg-1) 2.5%, transparent) 3px)",
            "auto",
        ),
        Texture::None => ("none", "auto"),
    };
    let (glow_text, glow_accent, glow_border, glow_lamp) = match effects.glow.unwrap_or_default() {
        Glow::None => ("none", "0 0 0 0 transparent", "0 0 0 0 transparent", "0 0 0 0 transparent"),
        Glow::Subtle => (
            "0 0 6px color-mix(in srgb, currentColor 35%, transparent)",
            "0 0 8px color-mix(in srgb, var(--accent) 28%, transparent)",
            "0 0 0 1px color-mix(in srgb, var(--accent) 18%, transparent)",
            "0 0 5px currentColor",
        ),
        Glow::Phosphor => (
            "0 0 10px color-mix(in srgb, currentColor 55%, transparent), 0 0 2px color-mix(in srgb, currentColor 35%, transparent)",
            "0 0 14px color-mix(in srgb, var(--accent) 45%, transparent), inset 0 0 8px color-mix(in srgb, var(--accent) 16%, transparent)",
            "0 0 10px color-mix(in srgb, var(--accent) 24%, transparent), inset 0 0 0 1px color-mix(in srgb, var(--accent) 14%, transparent)",
            "0 0 8px currentColor, 0 0 2px currentColor",
        ),
    };
    let hazard = match effects.hazard.unwrap_or_default() {
        Hazard::None => "0px",
        Hazard::Stripes => "6px",
    };
    let _ = write!(
        out,
        "--fx-scanlines-opacity:{scanlines};--fx-vignette-opacity:{vignette};--fx-bg-pattern:{pattern};--fx-bg-pattern-size:{pattern_size};--fx-glow-text:{glow_text};--fx-glow-accent:{glow_accent};--fx-glow-border:{glow_border};--fx-glow-lamp:{glow_lamp};--fx-hazard-bar:{hazard};"
    );
}

const CORNER_TICKS: &str = "linear-gradient(var(--accent), var(--accent)) 3px 6px / 7px 1px no-repeat, linear-gradient(var(--accent), var(--accent)) 6px 3px / 1px 7px no-repeat, linear-gradient(var(--accent), var(--accent)) calc(100% - 3px) 6px / 7px 1px no-repeat, linear-gradient(var(--accent), var(--accent)) calc(100% - 6px) 3px / 1px 7px no-repeat, linear-gradient(var(--accent), var(--accent)) 3px calc(100% - 6px) / 7px 1px no-repeat, linear-gradient(var(--accent), var(--accent)) 6px calc(100% - 3px) / 1px 7px no-repeat, linear-gradient(var(--accent), var(--accent)) calc(100% - 3px) calc(100% - 6px) / 7px 1px no-repeat, linear-gradient(var(--accent), var(--accent)) calc(100% - 6px) calc(100% - 3px) / 1px 7px no-repeat";
const CORNER_BRACKETS: &str = "linear-gradient(var(--accent), var(--accent)) top left / 8px 1.5px no-repeat, linear-gradient(var(--accent), var(--accent)) top left / 1.5px 8px no-repeat, linear-gradient(var(--accent), var(--accent)) top right / 8px 1.5px no-repeat, linear-gradient(var(--accent), var(--accent)) top right / 1.5px 8px no-repeat, linear-gradient(var(--accent), var(--accent)) bottom left / 8px 1.5px no-repeat, linear-gradient(var(--accent), var(--accent)) bottom left / 1.5px 8px no-repeat, linear-gradient(var(--accent), var(--accent)) bottom right / 8px 1.5px no-repeat, linear-gradient(var(--accent), var(--accent)) bottom right / 1.5px 8px no-repeat";
const CORNER_CHAMFER: &str = "polygon(8px 0, calc(100% - 8px) 0, 100% 8px, 100% calc(100% - 8px), calc(100% - 8px) 100%, 8px 100%, 0 calc(100% - 8px), 0 8px)";

fn write_chrome(out: &mut String, chrome: Chrome) {
    let (h_bg, h_fg, h_border, h_rail, h_pad, h_margin, h_weight, d_bg, d_fg, d_muted, d_link, d_ok, d_danger) =
        match chrome.headers.unwrap_or_default() {
            HeaderStyle::Plain => (
                "transparent",
                "var(--fg-2)",
                "transparent",
                "0px",
                "10px 12px 4px",
                "0px",
                "400",
                "var(--surface-1)",
                "var(--fg-1)",
                "var(--fg-2)",
                "var(--accent-fg)",
                "var(--ok)",
                "var(--danger)",
            ),
            HeaderStyle::Plate => (
                "var(--accent)",
                "var(--fg-on-accent)",
                "var(--accent)",
                "0px",
                "3px 10px",
                "8px 8px 4px",
                "700",
                "var(--accent)",
                "var(--fg-on-accent)",
                "var(--fg-on-accent)",
                "var(--fg-on-accent)",
                "var(--fg-on-accent)",
                "var(--fg-on-accent)",
            ),
            HeaderStyle::Rule => (
                "var(--surface-1)",
                "var(--accent-fg)",
                "var(--border-strong)",
                "3px",
                "5px 10px",
                "6px 8px 4px",
                "600",
                "var(--surface-1)",
                "var(--accent-fg)",
                "var(--fg-2)",
                "var(--accent-fg)",
                "var(--ok)",
                "var(--danger)",
            ),
        };
    let (corner_bg, corner_opacity, clip) = match chrome.corners.unwrap_or_default() {
        CornerStyle::Plain => ("none", "0", "none"),
        CornerStyle::Ticks => (CORNER_TICKS, "1", "none"),
        CornerStyle::Brackets => (CORNER_BRACKETS, "1", "none"),
        CornerStyle::Chamfer => ("none", "0", CORNER_CHAMFER),
    };
    let (border_color, border_inset) = match chrome.borders.unwrap_or_default() {
        BorderStyle::Hairline => ("var(--border)", "0 0 0 0 transparent"),
        BorderStyle::Crisp => ("var(--border-strong)", "0 0 0 0 transparent"),
        BorderStyle::Double => (
            "var(--border-strong)",
            "inset 0 0 0 1px var(--bg), inset 0 0 0 2px color-mix(in srgb, var(--border-strong) 75%, transparent)",
        ),
    };
    let (
        tag_border,
        tag_n_bg,
        tag_n_fg,
        tag_a_bg,
        tag_a_fg,
        tag_o_bg,
        tag_o_fg,
        tag_w_bg,
        tag_w_fg,
        tag_d_bg,
        tag_d_fg,
        tag_i_bg,
        tag_i_fg,
    ) = match chrome.badges.unwrap_or_default() {
        BadgeStyle::Soft => (
            "transparent",
            "var(--surface-2)",
            "var(--fg-2)",
            "var(--accent-tint)",
            "var(--accent-fg)",
            "var(--ok-tint)",
            "var(--ok)",
            "var(--warn-tint)",
            "var(--fg-1)",
            "var(--danger-tint)",
            "var(--danger)",
            "var(--info-tint)",
            "var(--info)",
        ),
        BadgeStyle::Solid => (
            "transparent",
            "var(--fg-2)",
            "var(--bg)",
            "var(--accent)",
            "var(--fg-on-accent)",
            "var(--ok)",
            "var(--bg)",
            "var(--warn)",
            "var(--bg)",
            "var(--danger)",
            "var(--bg)",
            "var(--info)",
            "var(--bg)",
        ),
        BadgeStyle::Outline => (
            "currentColor",
            "transparent",
            "var(--fg-2)",
            "transparent",
            "var(--accent-fg)",
            "transparent",
            "var(--ok)",
            "transparent",
            "var(--warn-fg)",
            "transparent",
            "var(--danger)",
            "transparent",
            "var(--info)",
        ),
    };
    const CHASE_BG: &str = "linear-gradient(var(--accent), var(--accent)), linear-gradient(color-mix(in srgb, var(--accent) 44%, transparent), color-mix(in srgb, var(--accent) 44%, transparent)), linear-gradient(color-mix(in srgb, var(--accent) 16%, transparent), color-mix(in srgb, var(--accent) 16%, transparent)), linear-gradient(color-mix(in srgb, var(--accent) 16%, transparent), color-mix(in srgb, var(--accent) 16%, transparent)), linear-gradient(color-mix(in srgb, var(--accent) 16%, transparent), color-mix(in srgb, var(--accent) 16%, transparent)), linear-gradient(color-mix(in srgb, var(--accent) 16%, transparent), color-mix(in srgb, var(--accent) 16%, transparent))";
    let (dot_w, dot_h, dot_radius, dot_shadow, spinner_border, spinner_radius, spinner_bg, spinner_filter, spinner_anim) =
        match chrome.indicators.unwrap_or_default() {
            IndicatorStyle::Dot => (
                "6px",
                "6px",
                "9999px",
                "0 0 0 0 transparent",
                "1.5px",
                "9999px",
                "none",
                "none",
                "silt-spinner-ring 1s linear infinite",
            ),
            IndicatorStyle::Lamp => (
                "10px",
                "6px",
                "1px",
                "0 0 7px currentColor",
                "0px",
                "1px",
                CHASE_BG,
                "drop-shadow(0 0 2px color-mix(in srgb, var(--accent) 70%, transparent))",
                "silt-spinner-chase 0.64s steps(1) infinite",
            ),
            IndicatorStyle::Block => (
                "7px",
                "7px",
                "0px",
                "0 0 0 0 transparent",
                "0px",
                "0px",
                CHASE_BG,
                "none",
                "silt-spinner-chase 0.64s steps(1) infinite",
            ),
        };
    let (transform, tracking, label_tracking) = match chrome.casing.unwrap_or_default() {
        ChromeCasing::Normal => ("none", "normal", "0.06em"),
        ChromeCasing::Caps => ("uppercase", "0.08em", "0.14em"),
    };
    let (sel_bg, sel_fg, cm_sel_bg) = match chrome.selection.unwrap_or_default() {
        SelectionStyle::Tint => ("var(--accent-tint)", "var(--fg-1)", "var(--accent-tint)"),
        SelectionStyle::Solid => ("var(--accent)", "var(--fg-on-accent)", "color-mix(in srgb, var(--accent) 38%, transparent)"),
    };
    let (caret, caret_shape, cm_cursor_color, cm_cursor_width) = match chrome.caret.unwrap_or_default() {
        CaretStyle::Auto => ("auto", "auto", "var(--fg-1)", "1.2px"),
        CaretStyle::Accent => ("var(--accent)", "bar", "var(--accent)", "2px"),
        CaretStyle::Block => ("var(--accent)", "block", "var(--accent)", "0.62em"),
    };
    let _ = write!(
        out,
        "--ch-header-bg:{h_bg};--ch-header-fg:{h_fg};--ch-header-border:{h_border};--ch-header-rail:{h_rail};--ch-header-pad:{h_pad};--ch-header-margin:{h_margin};--ch-header-weight:{h_weight};--ch-diff-header-bg:{d_bg};--ch-diff-header-fg:{d_fg};--ch-diff-header-muted:{d_muted};--ch-diff-header-link:{d_link};--ch-diff-header-ok:{d_ok};--ch-diff-header-danger:{d_danger};--ch-corner-bg:{corner_bg};--ch-corner-opacity:{corner_opacity};--ch-clip:{clip};--ch-border-color:{border_color};--ch-border-inset:{border_inset};--ch-tag-border:{tag_border};--ch-tag-bg-neutral:{tag_n_bg};--ch-tag-fg-neutral:{tag_n_fg};--ch-tag-bg-accent:{tag_a_bg};--ch-tag-fg-accent:{tag_a_fg};--ch-tag-bg-ok:{tag_o_bg};--ch-tag-fg-ok:{tag_o_fg};--ch-tag-bg-warn:{tag_w_bg};--ch-tag-fg-warn:{tag_w_fg};--ch-tag-bg-danger:{tag_d_bg};--ch-tag-fg-danger:{tag_d_fg};--ch-tag-bg-info:{tag_i_bg};--ch-tag-fg-info:{tag_i_fg};--ch-dot-w:{dot_w};--ch-dot-h:{dot_h};--ch-dot-radius:{dot_radius};--ch-dot-shadow:{dot_shadow};--ch-spinner-border:{spinner_border};--ch-spinner-radius:{spinner_radius};--ch-spinner-bg:{spinner_bg};--ch-spinner-filter:{spinner_filter};--ch-spinner-anim:{spinner_anim};--ch-transform:{transform};--ch-tracking:{tracking};--ch-label-tracking:{label_tracking};--ch-selection-bg:{sel_bg};--ch-selection-fg:{sel_fg};--ch-cm-selection-bg:{cm_sel_bg};--ch-caret:{caret};--ch-caret-shape:{caret_shape};--ch-cm-cursor-color:{cm_cursor_color};--ch-cm-cursor-width:{cm_cursor_width};"
    );
}

fn write_icons(out: &mut String, icons: &Icons) {
    let stroke = icons.stroke.unwrap_or(IconStroke::Regular).css_width();
    let (cap, join) = match icons.style.unwrap_or_default() {
        IconStyle::Nous => ("round", "round"),
        IconStyle::Hud | IconStyle::Sharp => ("square", "miter"),
    };
    let _ = write!(out, "--icon-stroke:{stroke};--icon-cap:{cap};--icon-join:{join};");
}

/// Names quoted unless generic, ending in a generic family.
fn stack(names: Option<&[FontName]>, fallback: &str, default: &str) -> String {
    let Some(names) = names.filter(|names| !names.is_empty()) else { return default.to_owned() };
    let mut parts: Vec<String> = names
        .iter()
        .map(|name| if name.generic() { name.as_str().to_owned() } else { format!("\"{}\"", name.as_str()) })
        .collect();
    if !names.iter().any(FontName::generic) {
        parts.push(fallback.to_owned());
    }
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::derive::derive;
    use crate::model::parse;

    fn pair(json: &str) -> (Palette, Palette) {
        let (family, _) = parse(json).expect("parses");
        let find = |appearance| derive(family.themes.iter().find(|theme| theme.appearance == appearance).expect("theme"));
        (find(Appearance::Light), find(Appearance::Dark))
    }

    const PAIR: &str = r##"{ "name": "P", "themes": [
        { "id": "p-light", "name": "P Light", "appearance": "light",
          "colors": { "bg": "#f7f8f6", "fg-1": "#22302c", "accent": "#2f7d6d" },
          "fonts": { "ui": ["Inter", "system-ui"], "mono": ["JetBrains Mono"] }, "radii": { "md": 6 } },
        { "id": "p-dark", "name": "P Dark", "appearance": "dark",
          "colors": { "bg": "#151b20", "fg-1": "#dfe8ee", "accent": "#4fb3a9" } }
    ] }"##;

    #[test]
    fn each_block_sets_everything() {
        let (light, dark) = pair(PAIR);
        let css = compile(&light, &dark);
        let blocks: Vec<&str> = css.split('{').filter(|part| part.contains("--bg:")).collect();
        assert_eq!(blocks.len(), 3, "{css}");
        let count = |block: &str| block.matches(';').count();
        assert!(blocks.iter().all(|block| count(block) == count(blocks[0])), "{css}");
        assert!(css.contains("--font-sans:\"Inter\", system-ui;"), "{css}");
        assert!(css.contains("--font-mono:\"JetBrains Mono\", monospace;"), "{css}");
        assert!(css.contains("--radius-md:6px;") && css.contains("--radius-md:4px;"), "{css}");
        assert!(css.contains("--syntax-variable:initial;"), "{css}");
        assert!(css.starts_with(":root:not([data-theme=dark]){--bg:#f7f8f6;"), "{css}");
    }

    #[test]
    fn the_css_holds_nothing_a_file_could_smuggle_in() {
        let (light, dark) = pair(PAIR);
        let css = compile(&light, &dark);
        let allowed = |c: char| c.is_ascii_alphanumeric() || " #%(),.:;{}[]=\"'_-@/\n".contains(c);
        assert!(css.chars().all(allowed), "{:?}", css.chars().filter(|c| !allowed(*c)).collect::<String>());
        assert!(!css.contains('<') && !css.contains("url(") && !css.contains("@import"));
        assert!(!css.contains("/*"), "a comment would swallow the rest");
    }

    #[test]
    fn a_theme_s_faces_load_from_its_own_fonts_route_and_nothing_else() {
        let json = r##"{ "name": "F", "themes": [
            { "id": "f-light", "name": "F", "appearance": "light",
              "colors": { "bg": "#ffffff", "fg-1": "#111111", "accent": "#0055cc" },
              "fonts": { "ui": ["Harbour Sans", "system-ui"], "faces": [
                { "family": "Harbour Sans", "file": "fonts/harbour-400.woff2" },
                { "family": "Harbour Sans", "file": "fonts/harbour-700.woff2", "weight": 700, "style": "italic" },
                { "family": "x\"}body{", "file": "fonts/x.woff2" },
                { "family": "Evil", "file": "fonts/../../etc/passwd.woff2" },
                { "family": "Evil", "file": "fonts/a.svg" }
              ] } },
            { "id": "f-dark", "name": "F", "appearance": "dark", "colors": { "bg": "#000000", "fg-1": "#eeeeee", "accent": "#66aaff" } }
        ] }"##;
        let (light, dark) = pair(json);
        let css = compile(&light, &dark);
        assert!(css.starts_with(
            "@font-face{font-family:\"Harbour Sans\";src:url(theme-fonts/f-light/harbour-400.woff2) format(\"woff2\");font-weight:400;font-style:normal;font-display:swap}\n"
        ), "{css}");
        assert!(css.contains("url(theme-fonts/f-light/harbour-700.woff2) format(\"woff2\");font-weight:700;font-style:italic"));
        assert_eq!(css.matches("@font-face").count(), 2, "{css}");
        assert_eq!(css.matches("url(").count(), 2);
        assert!(css.match_indices("url(").all(|(at, _)| css[at..].starts_with("url(theme-fonts/f-light/")));
        let allowed = |c: char| c.is_ascii_alphanumeric() || " #%(),.:;{}[]=\"'_-@/\n".contains(c);
        assert!(css.chars().all(allowed));
        assert!(!css.contains("..") && !css.contains("passwd") && !css.contains("body{"));
    }

    #[test]
    fn expressive_effects_and_chrome_compile_safely_and_keep_blocks_balanced() {
        let json = r##"{ "name": "E", "themes": [
            { "id": "e-light", "name": "E Light", "appearance": "light",
              "colors": { "bg": "#ffffff", "fg-1": "#111111", "accent": "#0055cc" } },
            { "id": "e-dark", "name": "E Dark", "appearance": "dark",
              "colors": { "bg": "#030202", "fg-1": "#ffad42", "accent": "#ff8c1a" },
              "effects": { "texture": "crt", "glow": "phosphor", "hazard": "stripes" },
              "chrome": { "headers": "plate", "corners": "ticks", "borders": "double", "badges": "solid", "indicators": "lamp", "casing": "caps", "selection": "solid", "caret": "block" },
              "icons": { "style": "hud", "stroke": "bold" } }
        ] }"##;
        let (light, dark) = pair(json);
        let css = compile(&light, &dark);
        let blocks: Vec<&str> = css.split('{').filter(|part| part.contains("--bg:")).collect();
        assert_eq!(blocks.len(), 3);
        let count = |block: &str| block.matches(';').count();
        assert!(blocks.iter().all(|block| count(block) == count(blocks[0])), "every appearance block sets every property");
        assert!(css.contains("--fx-scanlines-opacity:0;") && css.contains("--fx-scanlines-opacity:1;"));
        assert!(css.contains("--ch-header-bg:var(--accent);"));
        assert!(css.contains("--ch-selection-bg:var(--accent);"));
        assert!(css.contains(
            "--ch-caret:var(--accent);--ch-caret-shape:block;--ch-cm-cursor-color:var(--accent);--ch-cm-cursor-width:0.62em;"
        ));
        assert!(css.contains("--ch-spinner-anim:silt-spinner-ring 1s linear infinite;"));
        assert!(css.contains("--ch-spinner-anim:silt-spinner-chase 0.64s steps(1) infinite;"));
        assert!(css.contains("--icon-stroke:1.75;--icon-cap:square;--icon-join:miter;"));
        let allowed = |c: char| c.is_ascii_alphanumeric() || " #%(),.:;{}[]=\"'_-@/\n".contains(c);
        assert!(css.chars().all(allowed), "{:?}", css.chars().filter(|c| !allowed(*c)).collect::<String>());
        assert!(!css.contains('<') && !css.contains("url(") && !css.contains("/*"));
    }
}
