# 0174: Expressive themes (effects, chrome, and icons)

- Status: accepted
- Date: 2026-12-10
- Builds on: [ADR 0098](0098-themes-for-silts-ui.md), [ADR 0099](0099-themes-sync-ship-fonts-and-reach-the-window.md)

## Context
Themes in ADR 0098 can change colours, syntax highlighting, fonts, and corner radii. That covers palettes well, but a retro console, HUD, or tactile editorial theme needs more than a recolouring: surface textures (scanlines, grids, CRT vignette), phosphor bloom, hazard stripes on warning banners, structured section plates, bracketed or chamfered panel corners, LED status lamps, solid or outline badges, uppercase HUD labels, solid selection blocks, and icons that match the theme's geometry.

Theme files remain untrusted JSON (they can be imported, shared, and synced). Allowing raw CSS or arbitrary SVG markup would break ADR 0098's security boundary and make themes fragile across UI changes.

## Decision
**Extend the theme format with three optional, purely declarative sections: `effects`, `chrome`, and `icons`.** Every field is a closed enum—except `icons.overrides`, which accepts strictly validated SVG `d` path strings—and every default leaves Nous pixel-identical.

### Schema and validation (`silt-theme`)
- **`effects`** (surface atmosphere):
  - `texture`: `none | scanlines | grid | dots | crt`
  - `glow`: `none | subtle | phosphor`
  - `hazard`: `none | stripes`
- **`chrome`** (structural UI framing and typography treatment):
  - `headers`: `plain | rule | plate`
  - `corners`: `plain | ticks | brackets | chamfer`
  - `borders`: `hairline | crisp | double`
  - `badges`: `soft | outline | solid`
  - `indicators`: `dot | lamp | block`
  - `casing`: `normal | caps`
  - `selection`: `tint | solid`
  - `caret`: `auto | accent | block`
- **`icons`** (vector icon set, stroke weight, and bespoke overrides):
  - `style`: `nous | hud | sharp`
  - `stroke`: `thin | regular | bold`
  - `overrides`: map from known `IconName` to a non-empty list of SVG `d` paths (at most 8 paths per icon, each at most 512 bytes, containing only SVG path commands `MmLlHhVvCcSsQqTtAaZz`, digits, sign, `.`, `,`, and whitespace).

Unknown keys, unknown icon names, and invalid paths emit warnings with their JSON pointer and fall back to defaults so the rest of the theme still loads.

### Compilation and delivery
- **`silt-theme` compiles `effects`, `chrome`, and `icons` stroke/cap/join directly into CSS custom properties** (`--fx-*`, `--ch-*`, `--icon-*`) across all three appearance blocks (light, dark media query, and dark explicit attribute) so switching between a retro dark theme and a plain light theme never leaks properties.
- **Composable `box-shadow` variables default to `0 0 0 0 transparent`**, not `none`, so CSS multi-shadow lists stay valid when individual glow or inset layers are disabled.
- **Icons travel as typed JSON alongside the CSS.** `ThemeCss` gains `light_icons` and `dark_icons` (`ThemeIconsView`), returned by both the daemon's `/api/themes/css` and the server's `/app/api/themes/css` via `silt_proto::theme::bundle()`. `ThemeDetail` exposes `effects`, `chrome`, and `icons` for inspection and preview.
- **No protocol bump.** Themes sync as raw family JSON (`ThemeCopy`), and older or newer fields parse leniently.

### Web UI (`web/`)
- `web/src/theme-chrome.css` binds semantic `.silt-*` classes on `Layout`, `Page`, `Button`, `SectionLabel`, `Tag`, `Dot`, `Spinner`, `Banner`, `DiffHeader`, `Dialog`, and `Palette` to the `--fx-*`, `--ch-*`, and `--icon-*` properties, with zero-impact defaults matching Nous.
- **Readable CRT and clean artifacts:** `scanlines` and `crt` render crisp scanlines on chrome only (`.silt-sidebar`, `.silt-section-label`, `.silt-diff-header`) and a faint background raster *behind* content on `.silt-shell`—never as a viewport overlay—so conversation prose stays sharp and artifacts never have scanlines or vignette painted over them.
- **Indicator spinners:** `indicators: "dot"` keeps the circular spinning ring; `lamp` and `block` render a grid-aligned 2×2 chasing LED/pixel matrix (`silt-spinner-chase`) with phosphor afterglow on `lamp`, stopping cleanly under `prefers-reduced-motion`.
- `web/src/ui/iconsHud.tsx` ships a complete 68-icon retro HUD/console vector pack (`hud`), while `sharp` reuses Nous geometry with miter joins and square caps.
- `web/src/ui/iconTheme.ts` keeps a single shared `MutationObserver` + `matchMedia` store so all `<Icon>` instances stay reactive to appearance changes and live Cmd+K previews without per-icon observers.
- `ThemePage` shows `Effects`, `Chrome`, and `Icons` sections with an inline icon strip rendered using the inspected theme's own `detail.icons`.

## Consequences
- Themes can achieve strong visual identities (CRT consoles, monochrome HUDs, blueprint grids) without opening CSS injection or XSS surfaces.
- Existing themes and Nous require no changes and remain visually identical.
- Any new `IconName` added to `web/src/ui/icons.tsx` must also be added to `web/src/ui/iconsHud.tsx` (enforced by TypeScript `satisfies Record<IconName, ReactNode>`) and `crates/silt-theme/src/style.rs` (`ICON_NAMES`).
