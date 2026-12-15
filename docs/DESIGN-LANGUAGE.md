# Mirume UI Design Language

Mirume is a color-critical RAW photo & video darkroom. Its UI follows **native macOS craft** paired with **strict darkroom neutrality**: chrome recedes behind photography, controls feel tactile and intentional, and desktop wallpaper hues never bleed into photo-judging surfaces or notice bars.

The executable tokens and primitives live in [`crates/ui/src/design.rs`](../crates/ui/src/design.rs) alongside [`crates/ui/src/theme.rs`](../crates/ui/src/theme.rs) and [`crates/ui/src/widgets.rs`](../crates/ui/src/widgets.rs).

---

## 1. Core Principles

1. **Neutrality First (Color-Grading Guardrail)**
   - Content canvases (`p.content`), Develop/Edit inspector columns (`p.panel`), top/bottom `.bar` strips (`p.bar`), and notice banners are **strictly opaque (`alpha = 255`)** neutral greys.
   - Only the navigation Sidebar (when Liquid Glass transparency is enabled and *Reduce Transparency* is off) and floating viewer capsules use translucency.
   - Any semantic tint (`warning`, `accent`, `danger`, `success`) painted on a surface **must** be pre-blended over an opaque base with `design::blend_over_opaque(base, tint, alpha)` so alpha is always `255` and the OS background never bleeds through.

2. **Tactile Restraint**
   - Prefer grouped inset cards (`settings_card`) with hairline rules over raw unstyled grids or floating boxes.
   - Use native macOS controls: animated pill toggle switches (`toggle_switch`), sliding segmented controls (`segmented_control`), semantic buttons (`button` with `Primary / Secondary / Destructive / Subtle`), and crisp rectangular swatches (`surround_swatch_picker`).
   - Reserve the system accent colour for active state, primary calls to action, and focus rings — never as decorative noise.

3. **Clear Information Hierarchy**
   - Every settings row has a primary label (`12.5 pt`) on the left, an optional concise caption (`11 pt`, `p.secondary`) directly underneath, and its control aligned cleanly on the right.
   - Monospace tabular figures (`11.5–12 pt`) are used for counts, file sizes, durations, and numeric readouts.

---

## 2. Tokens

### Spacing (4 pt grid — `design::Space`)
| Token | Value | Use |
|---|---|---|
| `XS` | `4 pt` | Tight inner gaps (icon-to-label, caption beneath label) |
| `SM` | `8 pt` | Standard control spacing, horizontal button clusters |
| `MD` | `12 pt` | Card internal padding, row gaps, banner padding |
| `LG` | `16 pt` | Section spacing, window outer margin |
| `XL` | `20 pt` | Preferences pane horizontal margins |
| `XXL` | `24 pt` | Major visual breaks |

### Corner Radii (`design::Radius`)
| Token | Value | Use |
|---|---|---|
| `MICRO` | `4 pt` | Inline badges, small tag chips, swatch inner tile |
| `CONTROL` | `6 pt` | Buttons, text inputs, dropdowns, segmented tracks |
| `BANNER` | `8 pt` | Inline callout cards inside panels/sheets |
| `CARD` | `10 pt` | Grouped settings cards, elevated content sections |
| `SHEET` | `12 pt` | Modal windows, floating popovers |
| `PILL` | `half height` | Toggle switches, status pills, floating chrome pills |

### Typography (`design::Type`)
| Token | Size & Weight | Use |
|---|---|---|
| `TITLE` | `16 pt Semibold` | Window/sheet headings, hero status titles |
| `SECTION` | `12 pt Semibold` | Card/group headers (above `settings_card`) |
| `BODY` | `12.5 pt Regular` | Primary row labels, dialog body copy |
| `CONTROL` | `12 pt Regular/Semibold` | Buttons, segmented labels, tab labels |
| `CAPTION` | `11 pt Regular` | Secondary row descriptions, helper text |
| `MICRO` | `10.5 pt Regular` | Status badges, license footnotes, toolbar sub-labels |
| `MONO` | `11.5 pt Monospace` | Byte sizes, asset counts, EXIF numbers, paths |

### Surface Hierarchy (`theme::Palette` + `design::SurfaceTone`)
| Surface | Dark | Light | Alpha | Use |
|---|---|---|---|---|
| `p.content` | `#161618` | `#FAFAFB` | `255` | Photo grid & canvas backdrop |
| `p.window` | `#1E1E1E` | `#F5F5F7` | `255` | Preferences / utility window canvas |
| `p.panel` | `#242426` | `#EEEEF0` | `255` | Inspector / solid sidebar |
| `p.bar` | `#252528` | `#F3F3F5` | `255` | Top toolbars, tab strips, sub-bars, status bars |
| `p.surface_elevated` | `#2C2C30` | `#FFFFFF` | `255` | Grouped inset cards, popovers, modal sheets |
| `blend_over_opaque(p.bar, semantic, α)` | Blended | Blended | **`255`** | Notice bars (XMP, Team Claim, Confirmations) |

---

## 3. Standard Components (`crates/ui/src/design.rs`)

- **`toggle_switch`**: 34 × 19 pt animated macOS pill switch (replaces raw checkboxes in Settings and grouped forms).
- **`segmented_control`**: Smooth sliding capsule segmented picker (replaces radio button groups).
- **`button`**: Unified button with `ButtonVariant::{Primary, Secondary, Destructive, Subtle}` and `ButtonSize::{Regular, Small}` with hover/press transitions and optional leading `Icon`.
- **`settings_card` / `settings_row` / `settings_row_divider`**: Grouped macOS System Settings card with optional uppercase/semibold header, opaque elevated surface, 1 px hairline rim, and cleanly aligned label/subtitle + right-hand control rows.
- **`notice_bar`**: Full-width strictly-opaque flat bar for contextual notices (Foreign XMP sidecar detected, Team claim bar, Empty Bin confirmation). Never transparent over the OS backdrop.
- **`callout_banner`**: Rounded (`8 pt`) strictly-opaque inline callout card for status/error/info messages inside Settings and sheets.
- **`status_badge`**: Compact pill badge (`Neutral`, `Accent`, `Success`, `Warning`, `Danger`) with optional leading status dot.
- **`icon_tab_bar`**: macOS Preferences-style centered icon-over-label tab toolbar (`General`, `Immich`, `Team`) with smooth hover and active selection capsule.
- **`surround_swatch_picker`**: 5-tone neutral grey viewer surround picker (`32 × 20 pt` rounded swatches with accent focus ring and active tone caption).
- **`text_input`**: Consistent single-line styled text field with crisp border and focus treatment.
