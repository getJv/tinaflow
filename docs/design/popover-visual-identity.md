# Tinaflow Popover Visual Identity

Visual specification for the three floating tray popovers in `crates/tinaflow-ui-cosmic` (`Configure Hotkey`, `STT History`, `Uninstall`). Every token and layout is designed for pure-Rust `egui` / `eframe` (0.32+) on dark Linux desktops (Pop!_OS, COSMIC, GNOME, Sway) without custom shaders or external image assets.

## 1. Window dimensions

All views share a fixed `380 px` width and fixed height so `Page::size()` can be applied before the window becomes visible, preventing resize jumps and half-rendered frames.

| View | Width | Height | Notes |
| --- | --- | --- | --- |
| `Configure Hotkey` | `380 px` | `252 px` | Fits default, inline error, and manual-hint states without resizing. |
| `STT History` | `380 px` | `412 px` | Header + `ScrollArea` showing ~4–5 compact rows; same size for empty state. |
| `Uninstall` | `380 px` | `396 px` | Fits all 6 components in one grouped list with zero vertical scrolling. |

## 2. Color tokens

Cool neutral-obsidian surfaces keep borders crisp against dark top bars. Accent blue harmonizes with `assets/icons/tinaflow-transcribing.svg` (`#185ABC`) and destructive crimson harmonizes with `assets/icons/tinaflow-recording.svg` (`#B3261E`).

| Token | Hex | `Color32::from_rgb` | Usage |
| --- | --- | --- | --- |
| `BG_PANEL` | `#14171F` | `(20, 23, 31)` | Outer popover frame fill |
| `BG_SURFACE` | `#1B1F2A` | `(27, 31, 42)` | Elevated cards, grouped checklist container, secondary buttons |
| `BG_SURFACE_HOVER` | `#232836` | `(35, 40, 54)` | Hovered rows, secondary button hover, close button hover |
| `BG_INPUT` | `#10131A` | `(16, 19, 26)` | Recessed `TextEdit` fill and unchecked checkbox well |
| `BORDER_SUBTLE` | `#272D3D` | `(39, 45, 61)` | 1 px outer popover stroke, card/group borders, button outlines |
| `DIVIDER` | `#222736` | `(34, 39, 54)` | 1 px hairline horizontal separators (header, footer, list rows) |
| `TEXT_PRIMARY` | `#F0F3F9` | `(240, 243, 249)` | Titles, row labels, transcript text, primary button labels |
| `TEXT_SECONDARY` | `#9CA5B8` | `(156, 165, 184)` | Subheaders, timestamps, right-side component scope tags |
| `TEXT_MUTED` | `#6E778B` | `(110, 119, 139)` | Helper lines, language/delivery tags, disabled labels |
| `ACCENT_FILL` | `#2B74E4` | `(43, 116, 228)` | Primary action button fill (`Save`), checked checkbox fill |
| `ACCENT_FILL_HOVER` | `#3A82F0` | `(58, 130, 240)` | Primary action button hover |
| `ACCENT_TEXT` | `#68ADFF` | `(104, 173, 255)` | Brand dot, hotkey badge text, `Copy` button text, focus ring |
| `ACCENT_SUBTLE` | `#18263C` | `(24, 38, 60)` | Hotkey badge background, subtle info pills |
| `ACCENT_BORDER` | `#2B4C7E` | `(43, 76, 126)` | 1 px border for hotkey badge and focused input |
| `SUCCESS_TEXT` | `#3ECF8E` | `(62, 207, 142)` | `Copied` confirmation text |
| `SUCCESS_SUBTLE` | `#152C24` | `(21, 44, 36)` | `Copied` button background |
| `DANGER_FILL` | `#B9323B` | `(185, 50, 59)` | Destructive `Uninstall` button fill |
| `DANGER_FILL_HOVER` | `#CF3D47` | `(207, 61, 71)` | Destructive button hover |
| `DANGER_BORDER` | `#DF5A63` | `(223, 90, 99)` | 1 px destructive button border |
| `DANGER_TEXT` | `#F27474` | `(242, 116, 116)` | Uninstall header dot, inline validation/error messages |
| `DANGER_SUBTLE` | `#2C181D` | `(44, 24, 29)` | Confirmation warning card fill |

## 3. Typography, radii, and spacing

Uses `egui`'s bundled default proportional and monospace fonts.

| Role | Font | Size | Weight / Color |
| --- | --- | --- | --- |
| Popover title | Proportional | `15.0` | Strong, `TEXT_PRIMARY` |
| Row title / transcript | Proportional | `13.0` | Regular (Medium/Strong for checklist titles), `TEXT_PRIMARY` |
| Field label / button | Proportional | `12.5` | Strong on primary/destructive CTAs, Regular on secondary |
| Metadata / scope tag | Proportional | `11.5` | Regular, `TEXT_SECONDARY` or `TEXT_MUTED` |
| Hotkey badge / input | Monospace | `12.5` | Regular, `ACCENT_TEXT` (badge) / `TEXT_PRIMARY` (input) |

| Geometry Token | Value | Usage |
| --- | --- | --- |
| `RADIUS_PANEL` | `12 px` | Outer popover `CentralPanel` frame |
| `RADIUS_GROUP` | `10 px` | Grouped checklist container in `Uninstall` |
| `RADIUS_CARD` | `8 px` | `STT History` entry cards, `TextEdit`, confirmation callout |
| `RADIUS_CONTROL` | `6 px` | Action buttons, close button (`26 × 26`), keycap badge, pills |
| `MARGIN_PANEL` | `14 px` H / `12 px` V | Outer popover inner margin |
| `HEADER_HEIGHT` | `28 px` | Single-row header (status dot + title + `×` button) |
| `BUTTON_HEIGHT` | `30 px` | Footer action buttons (`14 px` horizontal padding) |
| `BUTTON_SM_HEIGHT` | `24 px` | Compact `Copy` / `Copied` button (`10 px` horizontal padding) |
| `ROW_HEIGHT` | `38 px` | Each of the 6 checklist rows in `Uninstall` |
| `SECTION_GAP` | `10–12 px` | Vertical spacing around hairline dividers |

## 4. Shared chrome

- **Header (single row, 28 px)**:
  - Left: `6 px` filled circle (`ACCENT_TEXT` on Hotkey/History, `DANGER_TEXT` on Uninstall) + `8 px` gap + view title (`15.0`, strong). Optional subtle count pill on `STT History` (e.g., `12`).
  - Right: `26 × 26 px` flat ghost close button (`×`, `15.0`, `TEXT_SECONDARY`, hover fill `BG_SURFACE_HOVER`, hover text `TEXT_PRIMARY`, tooltip `Close (Esc)`). Disabled during active uninstall removal.
  - Followed by `10 px` space, a `1 px` `DIVIDER` line, and `10–12 px` space.
- **Footer (Hotkey & Uninstall)**:
  - Preceded by `12 px` space, a `1 px` `DIVIDER` line, and `12 px` space.
  - Right-aligned action pair (`8 px` gap): secondary `Cancel` (`BG_SURFACE` fill, `BORDER_SUBTLE` stroke, `TEXT_PRIMARY`) on the left, primary/destructive CTA on the right.

## 5. View specifications and copy

### 5.1 Configure Hotkey (`380 × 252 px`)

Mockup: `docs/design/mockups/configure-hotkey.png`

- **Header**: Blue dot + `Configure Hotkey` + `×`.
- **Current shortcut row**: Horizontal split — `Current` (`12.0`, `TEXT_SECONDARY`) on the left; monospace badge (`Super+Shift+D`, `ACCENT_SUBTLE` fill, `ACCENT_BORDER` 1 px stroke, `ACCENT_TEXT`, `8 × 4 px` padding) on the right.
- **Input field**:
  - Label: `New shortcut` (`12.5`, strong, `TEXT_PRIMARY`).
  - `TextEdit::singleline` (`34 px` height, `BG_INPUT` fill, `1 px` `BORDER_SUBTLE` stroke, `ACCENT_BORDER` when focused, monospace `12.5`, placeholder `Super+Shift+D`).
  - Helper line: `Join keys with + (e.g. Super+Shift+D).` (`11.5`, `TEXT_MUTED`).
- **Inline error state**: Replaces helper line or renders directly below it in `DANGER_TEXT` (`11.5`) when validation fails (e.g., empty input or invalid GNOME binding).
- **Manual hint state** (`View::HotkeyHint` on Sway/COSMIC): Replaces body inside the same `380 × 252 px` frame with `Shortcut saved` (`ACCENT_TEXT`, strong), selectable hint card (`BG_SURFACE`), and a single right-aligned `Done` button.
- **Footer**: `Cancel` + primary `Save` (`ACCENT_FILL`, `#FFFFFF` strong text).

### 5.2 STT History (`380 × 412 px`)

Mockup: `docs/design/mockups/stt-history.png`

- **Header**: Blue dot + `STT History` + compact count pill (e.g. `12`, `BG_SURFACE` fill, `TEXT_SECONDARY`, `11.0`) + `×`.
- **Scrollable list** (`ScrollArea::vertical()`, `auto_shrink([false, false])`, `6 px` vertical gap between cards):
  - Card container: `BG_SURFACE` fill, `1 px` `BORDER_SUBTLE` stroke, `8 px` radius, `10 px` H / `8 px` V padding.
  - Top row (single line):
    - Left: timestamp (`Today · 14:32` or `Jan 2 · 09:15`, `11.5`, `TEXT_SECONDARY`) + `·` + language & delivery (`en · Inserted` or `pt · Saved`, `11.5`, `TEXT_MUTED`).
    - Right: `24 px` tall compact `Copy` button (`BG_PANEL` fill, `1 px` `BORDER_SUBTLE`, `ACCENT_TEXT`). On click, swaps to `Copied` (`SUCCESS_SUBTLE` fill, `SUCCESS_TEXT`).
  - Body: `13.0` `TEXT_PRIMARY` transcript preview, wrapped to at most 2 lines and truncated with `…` (full `entry.text` is always copied on click).
- **Empty state**: Centered `BG_SURFACE` card inside the same `380 × 412 px` frame:
  - Title: `No transcriptions yet` (`13.0`, strong, `TEXT_PRIMARY`).
  - Subtitle: `Press your hotkey to start dictating.` (`12.0`, `TEXT_MUTED`).

### 5.3 Uninstall (`380 × 396 px`)

Mockup: `docs/design/mockups/uninstall.png`

- **Header**: Crimson dot (`DANGER_TEXT`) + `Uninstall` + `×`.
- **Meta row**: Horizontal split — `Select components to remove` (`12.0`, `TEXT_SECONDARY`) on the left; live counter pill (`6 of 6`, `11.0`, `TEXT_SECONDARY`, `BG_SURFACE` fill) on the right.
- **Grouped 6-component checklist**: Single `BG_SURFACE` container (`10 px` radius, `1 px` `BORDER_SUBTLE` stroke, `0 px` outer margin) containing 6 full-width clickable rows (`38 px` tall each, `12 px` H padding, hover fill `BG_SURFACE_HOVER`, separated by `1 px` `DIVIDER` hairlines):

| Component | Short Label (`13.0`, `TEXT_PRIMARY`) | Scope Tag (`11.5`, `TEXT_MUTED`, right-aligned) |
| --- | --- | --- |
| `Package` | `App & CLI` | `Binary & package` |
| `Autostart` | `Autostart` | `Login entry` |
| `Config` | `Config & hotkey` | `Settings & shortcut` |
| `History` | `History & logs` | `Transcripts & logs` |
| `Models` | `Speech models` | `Downloaded models` |
| `Cache` | `Cache` | `Temp files` |

- **Footer**:
  - Left: concise selection summary (`All components` when 6/6, `N selected` for 1–5, `Nothing selected` when 0; `11.5`, `TEXT_MUTED`).
  - Right: `Cancel` + destructive `Uninstall` (`DANGER_FILL`, `DANGER_BORDER`, `#FFFFFF` strong text; disabled at 0 selected).
- **Confirmation step** (`state.confirming == true`, same `380 × 396 px` frame):
  - Warning card (`DANGER_SUBTLE` fill, `DANGER_BORDER` 1 px stroke, `8 px` radius): title `Remove N components permanently?`, body `This cannot be undone. Unchecked items will be kept.`, followed by a compact bulleted/comma list of the selected short labels.
  - Footer: `Back` (secondary) + `Remove Permanently` (destructive).
- **Removing state** (`self.removal.is_some()`, same `380 × 396 px` frame):
  - Centered spinner + `Removing selected components…` (`13.0`, `TEXT_SECONDARY`); close button disabled.

## 6. Pure-Rust `egui` implementation notes

1. **Zero custom shaders or assets**: Render the header status dot with `ui.painter().circle_filled(pos, 3.0, color)`, dividers with `ui.painter().hline(...)` in `DIVIDER`, and rounded surfaces with `egui::Frame::new().fill(...).stroke(...).corner_radius(...)`.
2. **Fixed window sizes & zero flicker**: Return `vec2(380.0, 252.0)` / `vec2(380.0, 412.0)` / `vec2(380.0, 396.0)` from `Page::size()`. Avoid `ScrollArea` wrapping fixed-height views (`Hotkey`, `Uninstall`) so `egui` never computes an oversized intermediate layout pass.
3. **Full-row click targets in `Uninstall`**: Allocate each `38 px` row rect via `ui.allocate_exact_size(vec2(width, 38.0), Sense::click())`, paint the `BG_SURFACE_HOVER` background on hover, draw a `15 × 15 px` rounded checkbox (`4 px` radius, `ACCENT_FILL` + white checkmark stroke when checked, `BG_INPUT` + `BORDER_SUBTLE` when unchecked), and toggle the boolean on row click.
4. **Deterministic 2-line history preview**: Because `egui::Label::truncate()` clamps to a single line, pre-truncate display strings with a small pure-Rust helper (e.g. `truncate_preview(&entry.text, 92)` collapsing newlines to spaces and appending `…`) so cards stay uniform while `Action::Copy` still copies the full `entry.text`.
5. **Visuals setup**: Apply `BG_PANEL`, `BG_SURFACE`, `BG_SURFACE_HOVER`, `BORDER_SUBTLE`, `ACCENT_FILL`, and `TEXT_PRIMARY` once in `configure_style(ctx)` via `egui::Visuals::dark()` and `style.spacing` (`item_spacing = vec2(8.0, 8.0)`, `button_padding = vec2(12.0, 6.0)`).
