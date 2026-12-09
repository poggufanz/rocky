//! Bespoke element-anchored, smoothly animated GPUI tooltip engine and shared card helpers.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, Context, DispatchPhase, Display, Div, Element, ElementId, Entity,
    FontWeight, Global, GlobalElementId, HighlightStyle, Hitbox, HitboxBehavior, Hsla,
    InspectorElementId, LayoutId, MouseDownEvent, MouseExitEvent, MouseMoveEvent, Pixels, Point,
    Position, Rgba, ScrollWheelEvent, SharedString, Size, Stateful, Style, StyledText,
    Subscription, Task, WeakEntity, Window, WindowId, div, point, px, relative, rgb, size, svg,
};
use rocky_proto::pipe::Status;

use crate::cards_model::TooltipLine;
use crate::i18n::{CardMsg, UiLang, card_text, workspace_text};
use crate::ui::motion;
use crate::ui::theme::{
    HairlineExt, ThemeMode, ThemePalette, hairline, keyboard_focus_visible, tooltip_shadow,
};

/// Delay before showing a tooltip on a cold hover (no tooltip recently visible).
pub(crate) const TOOLTIP_COLD_DELAY: Duration = Duration::from_millis(260);
/// Fast handoff delay when moving across adjacent controls while warm.
pub(crate) const TOOLTIP_WARM_DELAY: Duration = Duration::from_millis(35);
/// Grace window after a tooltip was visible during which adjacent hovers stay warm.
pub(crate) const TOOLTIP_WARM_WINDOW: Duration = Duration::from_millis(280);
/// Duration of the smooth directional pop-up entrance animation.
pub(crate) const TOOLTIP_ENTER_DURATION: Duration = Duration::from_millis(motion::TOOLTIP_ENTER_MS);
/// Duration of the graceful fade-out exit animation.
pub(crate) const TOOLTIP_EXIT_DURATION: Duration = Duration::from_millis(motion::TOOLTIP_EXIT_MS);
/// Gap between the hovered control's bounds and the tooltip card.
pub(crate) const TOOLTIP_GAP_PX: f32 = 8.0;
/// Minimum safety margin kept between the tooltip card and all four window edges.
pub(crate) const TOOLTIP_VIEWPORT_MARGIN_PX: f32 = 10.0;
/// Default maximum width for standard tooltips.
pub(crate) const TOOLTIP_DEFAULT_MAX_W_PX: u16 = 290;
/// Wider maximum width for URL/path tooltips so full URLs wrap cleanly without crowding.
pub(crate) const TOOLTIP_URL_MAX_W_PX: u16 = 360;
/// Extra hover padding around the tooltip/anchor union so the pointer can travel
/// from the trigger across the `TOOLTIP_GAP_PX` gap onto the tooltip surface.
pub(crate) const TOOLTIP_BRIDGE_PAD_PX: f32 = 14.0;
/// How long the bilingual `Copied` / `Disalin` feedback stays on the copy pill.
pub(crate) const COPY_FEEDBACK_DURATION: Duration = Duration::from_millis(1_500);

/// Localized label for the tooltip copy pill when the target is a web link.
pub fn copy_link_label(lang: UiLang) -> &'static str {
    workspace_text(lang, "Copy link", "Salin tautan")
}

/// Localized label for the tooltip copy pill when the target is a local path.
pub fn copy_path_label(lang: UiLang) -> &'static str {
    workspace_text(lang, "Copy path", "Salin jalur")
}

/// Localized transient feedback shown on the copy pill after a successful copy.
pub fn copied_label(lang: UiLang) -> &'static str {
    workspace_text(lang, "Copied", "Disalin")
}

fn is_link_copy_target(target: &str) -> bool {
    let t = target.trim();
    t.starts_with("https://")
        || t.starts_with("http://")
        || t.starts_with("ssh://")
        || t.starts_with("git@")
}

/// Pure expiry state for the copy pill's `Copied` / `Disalin` feedback window.
#[derive(Debug, Default)]
pub(crate) struct CopyFeedback {
    until: Option<Instant>,
    target: Option<String>,
}

impl CopyFeedback {
    pub(crate) fn trigger(&mut self, now: Instant, target: impl Into<String>) {
        self.until = Some(now + COPY_FEEDBACK_DURATION);
        self.target = Some(target.into());
    }

    pub(crate) fn is_active_for(&self, now: Instant, target: Option<&str>) -> bool {
        self.until.is_some_and(|until| now < until) && self.target.as_deref() == target
    }

    pub(crate) fn clear(&mut self) {
        self.until = None;
        self.target = None;
    }
}

/// Monospace family name for diffs, code snippets, symbols, and timeline numbers.
pub(crate) fn mono_font() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "Cascadia Mono"
    }
    #[cfg(target_os = "macos")]
    {
        "Menlo"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        "DejaVu Sans Mono"
    }
}

static NEXT_TOOLTIP_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

fn next_tooltip_instance_id() -> u64 {
    NEXT_TOOLTIP_INSTANCE_ID.fetch_add(1, Ordering::Relaxed)
}

fn rgba_from_hex(hex: u32, alpha: f32) -> Rgba {
    Rgba {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a: alpha.clamp(0.0, 1.0),
    }
}

fn rgba_scaled(color: Rgba, alpha: f32) -> Rgba {
    Rgba {
        r: color.r,
        g: color.g,
        b: color.b,
        a: (color.a * alpha).clamp(0.0, 1.0),
    }
}

fn hsla_scaled(mut color: Hsla, alpha: f32) -> Hsla {
    color.a = (color.a * alpha).clamp(0.0, 1.0);
    color
}

fn scaled_tooltip_shadows(
    mode: ThemeMode,
    opacity: f32,
    shadow_scale: f32,
) -> Vec<gpui::BoxShadow> {
    let scale = shadow_scale.clamp(0.5, 1.0);
    tooltip_shadow(mode)
        .into_iter()
        .map(|mut shadow| {
            shadow.color = hsla_scaled(shadow.color, opacity);
            shadow.offset = point(shadow.offset.x, px(f32::from(shadow.offset.y) * scale));
            shadow.blur_radius = px((f32::from(shadow.blur_radius) * scale).max(1.0));
            shadow
        })
        .collect()
}

/// Preferred side of the anchor control where the tooltip should appear.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TooltipPlacement {
    #[default]
    Top,
    Bottom,
    Right,
    Left,
}

/// Optional semantic accent for status tooltips.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TooltipTone {
    #[default]
    Neutral,
    Ok,
    Live,
    Fail,
    Accent,
}

impl TooltipTone {
    pub(crate) const fn from_status(status: Status) -> Self {
        match status {
            Status::Done => Self::Ok,
            Status::Working => Self::Accent,
            Status::NeedsYou => Self::Live,
            Status::Failed => Self::Fail,
            Status::Idle | Status::Ended => Self::Neutral,
        }
    }

    pub(crate) const fn dot_color(self, theme: &ThemePalette) -> Option<u32> {
        match self {
            Self::Neutral => None,
            Self::Ok => Some(theme.status_done.dot),
            Self::Live => Some(theme.status_attention.dot),
            Self::Fail => Some(theme.status_failed.dot),
            Self::Accent => Some(theme.brand),
        }
    }
}

/// One content row inside a [`TooltipSpec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TooltipRow {
    Text { text: String, code: Option<String> },
    Mono(String),
}

impl From<TooltipLine> for TooltipRow {
    fn from(line: TooltipLine) -> Self {
        Self::Text {
            text: line.text,
            code: line.code,
        }
    }
}

/// Structured content and visual tone for a Rocky tooltip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TooltipSpec {
    pub tone: TooltipTone,
    pub shortcut: Option<String>,
    pub max_width_px: Option<u16>,
    pub rows: Vec<TooltipRow>,
    /// Primary full target copied by the pill / first monospace row, if any.
    pub copy_target: Option<String>,
    /// Full targets aligned with monospace rows (ordinal order), for row clicks.
    pub copy_targets: Vec<String>,
    /// Resolved `Copy link` / `Copy path` pill label.
    pub copy_label: String,
    /// Resolved `Copied` / `Disalin` transient feedback label.
    pub copied_label: String,
    /// Language the copy labels were resolved in.
    pub lang: UiLang,
}

impl TooltipSpec {
    fn blank(rows: Vec<TooltipRow>) -> Self {
        Self {
            tone: TooltipTone::Neutral,
            shortcut: None,
            max_width_px: None,
            rows,
            copy_target: None,
            copy_targets: Vec::new(),
            copy_label: copy_link_label(UiLang::En).to_string(),
            copied_label: copied_label(UiLang::En).to_string(),
            lang: UiLang::En,
        }
    }

    pub fn from_lines(lines: Vec<TooltipLine>) -> Self {
        Self::blank(lines.into_iter().map(TooltipRow::from).collect())
    }

    pub fn from_rows(rows: Vec<TooltipRow>) -> Self {
        Self::blank(rows)
    }

    pub fn text(title: impl Into<String>) -> Self {
        Self::blank(vec![TooltipRow::Text {
            text: title.into(),
            code: None,
        }])
    }

    pub fn mono(text: impl Into<String>) -> Self {
        Self::blank(vec![TooltipRow::Mono(text.into())])
    }

    /// Attaches one full copyable target (link or path by scheme) and localizes
    /// the copy pill labels. The monospace row, when present, stays clickable.
    pub fn with_copy_target(mut self, target: impl Into<String>, lang: UiLang) -> Self {
        let target = target.into();
        self.lang = lang;
        self.copied_label = copied_label(lang).to_string();
        self.copy_label = if is_link_copy_target(&target) {
            copy_link_label(lang).to_string()
        } else {
            copy_path_label(lang).to_string()
        };
        self.copy_targets = vec![target.clone()];
        self.copy_target = Some(target);
        self
    }

    /// Attaches several full copyable targets aligned with monospace rows.
    pub fn with_copy_targets(mut self, targets: Vec<String>, lang: UiLang) -> Self {
        let targets: Vec<String> = targets
            .into_iter()
            .filter(|t| !t.trim().is_empty())
            .collect();
        self.lang = lang;
        self.copied_label = copied_label(lang).to_string();
        self.copy_label = targets.first().map_or_else(
            || copy_path_label(lang).to_string(),
            |first| {
                if is_link_copy_target(first) {
                    copy_link_label(lang).to_string()
                } else {
                    copy_path_label(lang).to_string()
                }
            },
        );
        self.copy_target = targets.first().cloned();
        self.copy_targets = targets;
        self
    }

    /// Resolves the copy pill labels in `lang` without attaching a target.
    pub fn with_lang(mut self, lang: UiLang) -> Self {
        self.lang = lang;
        self.copied_label = copied_label(lang).to_string();
        if let Some(target) = &self.copy_target {
            self.copy_label = if is_link_copy_target(target) {
                copy_link_label(lang).to_string()
            } else {
                copy_path_label(lang).to_string()
            };
        }
        self
    }

    pub fn with_tone(mut self, tone: TooltipTone) -> Self {
        self.tone = tone;
        self
    }

    pub fn with_max_width(mut self, max_width_px: u16) -> Self {
        self.max_width_px = Some(max_width_px);
        self
    }

    pub fn with_shortcut(mut self, key: impl Into<String>) -> Self {
        let key = key.into();
        if !key.trim().is_empty() {
            self.shortcut = Some(key);
        }
        self
    }

    pub fn with_line(mut self, text: impl Into<String>) -> Self {
        self.rows.push(TooltipRow::Text {
            text: text.into(),
            code: None,
        });
        self
    }

    #[allow(dead_code)]
    pub fn with_mono(mut self, text: impl Into<String>) -> Self {
        self.rows.push(TooltipRow::Mono(text.into()));
        self
    }

    #[allow(dead_code)]
    pub fn with_code_line(mut self, text: impl Into<String>, code: impl Into<String>) -> Self {
        self.rows.push(TooltipRow::Text {
            text: text.into(),
            code: Some(code.into()),
        });
        self
    }
}

fn is_key_atom(token: &str) -> bool {
    if token.is_empty() || token.chars().any(char::is_whitespace) {
        return false;
    }
    if token.len() == 1 {
        let ch = token.as_bytes()[0];
        return ch.is_ascii_graphic() && ch != b'(' && ch != b')';
    }
    if let Some(rest) = token.strip_prefix('F').or_else(|| token.strip_prefix('f'))
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
        && let Ok(num) = rest.parse::<u8>()
    {
        return (1..=12).contains(&num);
    }
    matches!(
        token.to_ascii_lowercase().as_str(),
        "esc"
            | "tab"
            | "enter"
            | "return"
            | "space"
            | "del"
            | "ins"
            | "home"
            | "end"
            | "pgup"
            | "pgdn"
            | "up"
            | "down"
            | "left"
            | "right"
            | "bksp"
            | "backspace"
    )
}

fn is_modifier_token(token: &str) -> bool {
    matches!(
        token.to_ascii_lowercase().as_str(),
        "ctrl" | "alt" | "shift" | "cmd" | "meta" | "super" | "win" | "opt"
    )
}

fn is_shortcut_token(token: &str) -> bool {
    if token.is_empty() || token.chars().any(char::is_whitespace) {
        return false;
    }
    if token.contains('+') {
        let mut parts = token.split('+').peekable();
        let mut count = 0usize;
        while let Some(part) = parts.next() {
            count += 1;
            if parts.peek().is_some() {
                if !is_modifier_token(part) {
                    return false;
                }
            } else if !is_key_atom(part) {
                return false;
            }
        }
        return count >= 2;
    }
    is_key_atom(token)
}

/// Strictly splits a trailing keyboard shortcut hint such as `"Use light theme (t)"`
/// into `("Use light theme", Some("t"))`, leaving parenthetical prose untouched.
pub(crate) fn extract_trailing_shortcut(text: &str) -> (&str, Option<&str>) {
    let Some(without_close) = text.strip_suffix(')') else {
        return (text, None);
    };
    let Some(open_idx) = without_close.rfind('(') else {
        return (text, None);
    };
    let prefix = &without_close[..open_idx];
    let Some(label) = prefix.strip_suffix(|c: char| c.is_ascii_whitespace()) else {
        return (text, None);
    };
    let label = label.trim_end();
    if label.is_empty() {
        return (text, None);
    }
    let token = &without_close[open_idx + 1..];
    if !is_shortcut_token(token) {
        return (text, None);
    }
    (label, Some(token))
}

/// Computes the pixel-centered, auto-flipped, viewport-clamped top-left origin
/// and resolved placement for a tooltip anchored to `anchor`.
pub(crate) fn compute_tooltip_position(
    anchor: Bounds<Pixels>,
    tooltip_size: Size<Pixels>,
    viewport: Size<Pixels>,
    preferred: TooltipPlacement,
) -> (Point<Pixels>, TooltipPlacement) {
    let gap = px(TOOLTIP_GAP_PX);
    let margin = px(TOOLTIP_VIEWPORT_MARGIN_PX);

    let fits_top = anchor.top() - gap - tooltip_size.height >= margin;
    let fits_bottom = anchor.bottom() + gap + tooltip_size.height <= viewport.height - margin;
    let fits_left = anchor.left() - gap - tooltip_size.width >= margin;
    let fits_right = anchor.right() + gap + tooltip_size.width <= viewport.width - margin;

    let room_above = anchor.top();
    let room_below = viewport.height - anchor.bottom();
    let room_left = anchor.left();
    let room_right = viewport.width - anchor.right();

    let resolved = match preferred {
        TooltipPlacement::Top => {
            if !fits_top && (fits_bottom || room_below > room_above) {
                TooltipPlacement::Bottom
            } else {
                TooltipPlacement::Top
            }
        }
        TooltipPlacement::Bottom => {
            if !fits_bottom && (fits_top || room_above > room_below) {
                TooltipPlacement::Top
            } else {
                TooltipPlacement::Bottom
            }
        }
        TooltipPlacement::Right => {
            if !fits_right && (fits_left || room_left > room_right) {
                TooltipPlacement::Left
            } else {
                TooltipPlacement::Right
            }
        }
        TooltipPlacement::Left => {
            if !fits_left && (fits_right || room_right > room_left) {
                TooltipPlacement::Right
            } else {
                TooltipPlacement::Left
            }
        }
    };

    let (raw_x, raw_y) = match resolved {
        TooltipPlacement::Top => (
            anchor.left() + (anchor.size.width - tooltip_size.width) * 0.5,
            anchor.top() - gap - tooltip_size.height,
        ),
        TooltipPlacement::Bottom => (
            anchor.left() + (anchor.size.width - tooltip_size.width) * 0.5,
            anchor.bottom() + gap,
        ),
        TooltipPlacement::Right => (
            anchor.right() + gap,
            anchor.top() + (anchor.size.height - tooltip_size.height) * 0.5,
        ),
        TooltipPlacement::Left => (
            anchor.left() - gap - tooltip_size.width,
            anchor.top() + (anchor.size.height - tooltip_size.height) * 0.5,
        ),
    };

    let max_x = (viewport.width - margin - tooltip_size.width).max(margin);
    let max_y = (viewport.height - margin - tooltip_size.height).max(margin);
    let x = raw_x.clamp(margin, max_x);
    let y = raw_y.clamp(margin, max_y);
    (point(x, y), resolved)
}

/// Union of the anchor and tooltip bounds, inflated by the bridge pad, that keeps
/// the tooltip open while the pointer travels trigger -> surface (or back).
pub(crate) fn hover_bridge_region(
    anchor: Bounds<Pixels>,
    tooltip: Bounds<Pixels>,
) -> Bounds<Pixels> {
    let origin = point(
        anchor.left().min(tooltip.left()) - px(TOOLTIP_BRIDGE_PAD_PX),
        anchor.top().min(tooltip.top()) - px(TOOLTIP_BRIDGE_PAD_PX),
    );
    let right = anchor.right().max(tooltip.right()) + px(TOOLTIP_BRIDGE_PAD_PX);
    let bottom = anchor.bottom().max(tooltip.bottom()) + px(TOOLTIP_BRIDGE_PAD_PX);
    Bounds::new(origin, size(right - origin.x, bottom - origin.y))
}

fn bounds_contains(bounds: Bounds<Pixels>, position: Point<Pixels>) -> bool {
    position.x >= bounds.left()
        && position.x < bounds.right()
        && position.y >= bounds.top()
        && position.y < bounds.bottom()
}

/// Directional pop-up offset applied relative to the settled tooltip position.
pub(crate) fn tooltip_travel_offset(placement: TooltipPlacement, travel_px: f32) -> Point<Pixels> {
    match placement {
        TooltipPlacement::Top => point(px(0.0), px(travel_px)),
        TooltipPlacement::Bottom => point(px(0.0), px(-travel_px)),
        TooltipPlacement::Right => point(px(-travel_px), px(0.0)),
        TooltipPlacement::Left => point(px(travel_px), px(0.0)),
    }
}

#[derive(Clone)]
pub(crate) struct TooltipTarget {
    pub id: SharedString,
    pub anchor_bounds: Bounds<Pixels>,
    pub placement: TooltipPlacement,
    pub theme: &'static ThemePalette,
    pub spec: TooltipSpec,
}

impl TooltipTarget {
    fn visual_eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.anchor_bounds == other.anchor_bounds
            && self.placement == other.placement
            && std::ptr::eq(self.theme, other.theme)
            && self.spec == other.spec
    }
}

#[derive(Clone, Default)]
enum TooltipPhase {
    #[default]
    Hidden,
    Waiting {
        target: TooltipTarget,
        generation: u64,
    },
    Entering {
        target: TooltipTarget,
        started_at: Instant,
        start_opacity: f32,
        start_travel_frac: f32,
    },
    Settled {
        target: TooltipTarget,
    },
    Exiting {
        target: TooltipTarget,
        started_at: Instant,
        start_opacity: f32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HoverEffect {
    pub needs_notify: bool,
    pub schedule_delay: Option<(Duration, u64)>,
}

#[derive(Clone)]
pub(crate) struct TooltipFrame {
    pub target: TooltipTarget,
    pub opacity: f32,
    pub travel_px: f32,
    pub shadow_scale: f32,
    pub keep_animating: bool,
}

/// Pure, time-parameterized state machine for tooltip hover intent, warm-group
/// handoff, smooth entrance/exit animation, and zero-tick rest states.
#[derive(Default)]
pub(crate) struct TooltipStateMachine {
    phase: TooltipPhase,
    last_visible_at: Option<Instant>,
    generation: u64,
    /// True while the pointer rests on the tooltip surface itself; unhover is a
    /// no-op then so the card stays open for its Copy pill / monospace rows.
    pointer_in_surface: bool,
}

impl TooltipStateMachine {
    fn is_warm(&self, now: Instant) -> bool {
        matches!(
            self.phase,
            TooltipPhase::Entering { .. }
                | TooltipPhase::Settled { .. }
                | TooltipPhase::Exiting { .. }
        ) || self
            .last_visible_at
            .is_some_and(|last| now.saturating_duration_since(last) <= TOOLTIP_WARM_WINDOW)
    }

    pub(crate) fn on_hover(
        &mut self,
        target: TooltipTarget,
        now: Instant,
        reduced_motion: bool,
    ) -> HoverEffect {
        match &mut self.phase {
            TooltipPhase::Settled { target: current }
            | TooltipPhase::Entering {
                target: current, ..
            } if current.id == target.id => {
                let changed = !current.visual_eq(&target);
                *current = target;
                return HoverEffect {
                    needs_notify: changed,
                    schedule_delay: None,
                };
            }
            TooltipPhase::Waiting {
                target: current, ..
            } if current.id == target.id => {
                *current = target;
                return HoverEffect {
                    needs_notify: false,
                    schedule_delay: None,
                };
            }
            TooltipPhase::Exiting {
                target: current,
                started_at,
                start_opacity,
            } if current.id == target.id => {
                let raw = now.saturating_duration_since(*started_at).as_secs_f32()
                    / TOOLTIP_EXIT_DURATION.as_secs_f32();
                let (cur_opacity, _, _) =
                    motion::tooltip_exit_frame(raw, *start_opacity, reduced_motion);
                self.last_visible_at = Some(now);
                if reduced_motion {
                    self.phase = TooltipPhase::Settled { target };
                } else {
                    self.phase = TooltipPhase::Entering {
                        target,
                        started_at: now,
                        start_opacity: cur_opacity,
                        start_travel_frac: (1.0 - cur_opacity).clamp(0.0, 1.0),
                    };
                }
                return HoverEffect {
                    needs_notify: true,
                    schedule_delay: None,
                };
            }
            _ => {}
        }

        let was_visible = matches!(
            self.phase,
            TooltipPhase::Entering { .. }
                | TooltipPhase::Settled { .. }
                | TooltipPhase::Exiting { .. }
        );
        if was_visible {
            self.last_visible_at = Some(now);
        }
        let delay = if self.is_warm(now) {
            TOOLTIP_WARM_DELAY
        } else {
            TOOLTIP_COLD_DELAY
        };
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.phase = TooltipPhase::Waiting { target, generation };
        HoverEffect {
            needs_notify: was_visible,
            schedule_delay: Some((delay, generation)),
        }
    }

    pub(crate) fn on_delay_elapsed(
        &mut self,
        generation: u64,
        now: Instant,
        reduced_motion: bool,
    ) -> bool {
        let matches_pending = matches!(
            self.phase,
            TooltipPhase::Waiting { generation: g, .. } if g == generation
        );
        if !matches_pending {
            return false;
        }
        let TooltipPhase::Waiting { target, .. } = std::mem::take(&mut self.phase) else {
            return false;
        };
        self.last_visible_at = Some(now);
        if reduced_motion {
            self.phase = TooltipPhase::Settled { target };
        } else {
            self.phase = TooltipPhase::Entering {
                target,
                started_at: now,
                start_opacity: 0.0,
                start_travel_frac: 1.0,
            };
        }
        true
    }

    /// Pointer entered the tooltip surface: hold the card open and resume a
    /// fade-out that had just begun. Returns whether a notify is needed.
    pub(crate) fn on_surface_enter(&mut self, now: Instant, reduced_motion: bool) -> bool {
        self.pointer_in_surface = true;
        match &self.phase {
            TooltipPhase::Exiting {
                target,
                started_at,
                start_opacity,
            } => {
                let raw = now.saturating_duration_since(*started_at).as_secs_f32()
                    / TOOLTIP_EXIT_DURATION.as_secs_f32();
                let (cur_opacity, _, _) =
                    motion::tooltip_exit_frame(raw, *start_opacity, reduced_motion);
                self.last_visible_at = Some(now);
                if reduced_motion {
                    self.phase = TooltipPhase::Settled {
                        target: target.clone(),
                    };
                } else {
                    self.phase = TooltipPhase::Entering {
                        target: target.clone(),
                        started_at: now,
                        start_opacity: cur_opacity,
                        start_travel_frac: (1.0 - cur_opacity).clamp(0.0, 1.0),
                    };
                }
                true
            }
            _ => false,
        }
    }

    /// Pointer left the tooltip surface (and is not over the trigger).
    pub(crate) fn on_surface_exit(&mut self) {
        self.pointer_in_surface = false;
    }

    pub(crate) fn active_id(&self) -> Option<SharedString> {
        match &self.phase {
            TooltipPhase::Waiting { target, .. }
            | TooltipPhase::Entering { target, .. }
            | TooltipPhase::Settled { target }
            | TooltipPhase::Exiting { target, .. } => Some(target.id.clone()),
            TooltipPhase::Hidden => None,
        }
    }

    pub(crate) fn on_unhover(&mut self, now: Instant, reduced_motion: bool) -> bool {
        if self.pointer_in_surface {
            return false;
        }
        match std::mem::take(&mut self.phase) {
            TooltipPhase::Hidden => false,
            TooltipPhase::Waiting { .. } => {
                self.generation = self.generation.wrapping_add(1);
                false
            }
            TooltipPhase::Settled { target } => {
                self.last_visible_at = Some(now);
                if reduced_motion {
                    self.phase = TooltipPhase::Hidden;
                } else {
                    self.phase = TooltipPhase::Exiting {
                        target,
                        started_at: now,
                        start_opacity: 1.0,
                    };
                }
                true
            }
            TooltipPhase::Entering {
                target,
                started_at,
                start_opacity,
                start_travel_frac,
            } => {
                self.last_visible_at = Some(now);
                if reduced_motion {
                    self.phase = TooltipPhase::Hidden;
                } else {
                    let raw = now.saturating_duration_since(started_at).as_secs_f32()
                        / TOOLTIP_ENTER_DURATION.as_secs_f32();
                    let (cur_op, _, _) =
                        motion::tooltip_enter_frame(raw, start_opacity, start_travel_frac, false);
                    if cur_op <= 0.02 {
                        self.phase = TooltipPhase::Hidden;
                    } else {
                        self.phase = TooltipPhase::Exiting {
                            target,
                            started_at: now,
                            start_opacity: cur_op,
                        };
                    }
                }
                true
            }
            TooltipPhase::Exiting {
                target,
                started_at,
                start_opacity,
            } => {
                self.phase = TooltipPhase::Exiting {
                    target,
                    started_at,
                    start_opacity,
                };
                false
            }
        }
    }

    pub(crate) fn dismiss_immediately(&mut self) -> bool {
        let was_visible = matches!(
            self.phase,
            TooltipPhase::Entering { .. }
                | TooltipPhase::Settled { .. }
                | TooltipPhase::Exiting { .. }
        );
        if matches!(self.phase, TooltipPhase::Hidden) {
            self.pointer_in_surface = false;
            self.last_visible_at = None;
            return false;
        }
        self.generation = self.generation.wrapping_add(1);
        self.phase = TooltipPhase::Hidden;
        self.pointer_in_surface = false;
        self.last_visible_at = None;
        was_visible
    }

    pub(crate) fn sync_active_target(
        &mut self,
        id: &SharedString,
        anchor_bounds: Bounds<Pixels>,
        placement: TooltipPlacement,
        theme: &'static ThemePalette,
        spec: &TooltipSpec,
    ) -> bool {
        let (target, visible) = match &mut self.phase {
            TooltipPhase::Waiting { target, .. } if &target.id == id => (target, false),
            TooltipPhase::Entering { target, .. } | TooltipPhase::Settled { target }
                if &target.id == id =>
            {
                (target, true)
            }
            _ => return false,
        };
        let changed = target.anchor_bounds != anchor_bounds
            || target.placement != placement
            || !std::ptr::eq(target.theme, theme)
            || &target.spec != spec;
        if changed {
            target.anchor_bounds = anchor_bounds;
            target.placement = placement;
            target.theme = theme;
            target.spec = spec.clone();
        }
        visible && changed
    }

    pub(crate) fn sample_frame(
        &mut self,
        now: Instant,
        reduced_motion: bool,
    ) -> Option<TooltipFrame> {
        match &self.phase {
            TooltipPhase::Hidden | TooltipPhase::Waiting { .. } => None,
            TooltipPhase::Settled { target } => Some(TooltipFrame {
                target: target.clone(),
                opacity: 1.0,
                travel_px: 0.0,
                shadow_scale: 1.0,
                keep_animating: false,
            }),
            TooltipPhase::Entering {
                target,
                started_at,
                start_opacity,
                start_travel_frac,
            } => {
                let raw = now.saturating_duration_since(*started_at).as_secs_f32()
                    / TOOLTIP_ENTER_DURATION.as_secs_f32();
                if reduced_motion || raw >= 1.0 {
                    let target = target.clone();
                    self.last_visible_at = Some(now);
                    self.phase = TooltipPhase::Settled {
                        target: target.clone(),
                    };
                    Some(TooltipFrame {
                        target,
                        opacity: 1.0,
                        travel_px: 0.0,
                        shadow_scale: 1.0,
                        keep_animating: false,
                    })
                } else {
                    let (opacity, travel_px, shadow_scale) =
                        motion::tooltip_enter_frame(raw, *start_opacity, *start_travel_frac, false);
                    self.last_visible_at = Some(now);
                    Some(TooltipFrame {
                        target: target.clone(),
                        opacity,
                        travel_px,
                        shadow_scale,
                        keep_animating: true,
                    })
                }
            }
            TooltipPhase::Exiting {
                target,
                started_at,
                start_opacity,
            } => {
                let raw = now.saturating_duration_since(*started_at).as_secs_f32()
                    / TOOLTIP_EXIT_DURATION.as_secs_f32();
                if reduced_motion || raw >= 1.0 {
                    self.phase = TooltipPhase::Hidden;
                    None
                } else {
                    let (opacity, travel_px, shadow_scale) =
                        motion::tooltip_exit_frame(raw, *start_opacity, false);
                    Some(TooltipFrame {
                        target: target.clone(),
                        opacity,
                        travel_px,
                        shadow_scale,
                        keep_animating: true,
                    })
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn is_hidden(&self) -> bool {
        matches!(self.phase, TooltipPhase::Hidden)
    }

    #[cfg(test)]
    pub(crate) fn is_settled(&self) -> bool {
        matches!(self.phase, TooltipPhase::Settled { .. })
    }

    #[cfg(test)]
    pub(crate) fn is_pointer_in_surface(&self) -> bool {
        self.pointer_in_surface
    }
}

/// Per-window registry mapping `WindowId` to its isolated [`TooltipOverlayView`].
#[derive(Default)]
struct TooltipHost {
    overlays: HashMap<WindowId, WeakEntity<TooltipOverlayView>>,
}

impl Global for TooltipHost {}

fn register_tooltip_overlay(
    window_id: WindowId,
    overlay: WeakEntity<TooltipOverlayView>,
    cx: &mut App,
) {
    if !cx.has_global::<TooltipHost>() {
        cx.set_global(TooltipHost::default());
    }
    cx.update_global::<TooltipHost, _>(|host, _| {
        host.overlays.retain(|_, weak| weak.is_upgradable());
        host.overlays.insert(window_id, overlay);
    });
}

fn tooltip_overlay_for(window: &Window, cx: &App) -> Option<Entity<TooltipOverlayView>> {
    let host = cx.try_global::<TooltipHost>()?;
    host.overlays
        .get(&window.window_handle().window_id())
        .and_then(WeakEntity::upgrade)
}

/// Immediately dismisses any active tooltip in `window` (used on Escape, tab switch,
/// modal/legend open, sidebar collapse, or viewport resize).
pub(crate) fn dismiss_tooltip(window: &Window, cx: &mut App) {
    if let Some(overlay) = tooltip_overlay_for(window, cx) {
        overlay.update(cx, |this, cx| this.dismiss_immediately(cx));
    }
}

/// True when `position` rests on the visible tooltip surface (or its bridge),
/// so window-level capture handlers must not dismiss before a Copy click lands.
pub(crate) fn tooltip_surface_contains(window: &Window, cx: &App, position: Point<Pixels>) -> bool {
    tooltip_overlay_for(window, cx)
        .is_some_and(|overlay| overlay.read(cx).surface_contains(position))
}

/// Isolated per-window overlay entity that owns tooltip hover intent, smooth
/// 60 fps transitions, and top-priority rendering without re-rendering sibling views.
pub(crate) struct TooltipOverlayView {
    window_id: WindowId,
    state: TooltipStateMachine,
    pending_claim: Rc<RefCell<Option<TooltipTarget>>>,
    /// Latest trigger+tooltip hover-bridge region, written during prepaint and
    /// read by every window mouse handler registered by the overlay layer.
    hover_region: Rc<RefCell<Option<Bounds<Pixels>>>>,
    copy_feedback: CopyFeedback,
    copy_reset_task: Option<Task<()>>,
    delay_task: Option<Task<()>>,
    _activation_sub: Option<Subscription>,
}

impl TooltipOverlayView {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let window_id = window.window_handle().window_id();
        let weak = cx.entity().downgrade();
        register_tooltip_overlay(window_id, weak, cx);
        let sub = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.dismiss_immediately(cx);
            }
        });
        Self {
            window_id,
            state: TooltipStateMachine::default(),
            pending_claim: Rc::new(RefCell::new(None)),
            hover_region: Rc::new(RefCell::new(None)),
            copy_feedback: CopyFeedback::default(),
            copy_reset_task: None,
            delay_task: None,
            _activation_sub: Some(sub),
        }
    }

    fn ensure_registered(&mut self, window: &Window, cx: &mut Context<Self>) {
        let wid = window.window_handle().window_id();
        let already = cx
            .try_global::<TooltipHost>()
            .and_then(|host| host.overlays.get(&wid))
            .is_some_and(|w| w.entity_id() == cx.entity().entity_id());
        if !already || self.window_id != wid {
            self.window_id = wid;
            register_tooltip_overlay(wid, cx.entity().downgrade(), cx);
        }
    }

    fn stage_hover_claim(&self, target: TooltipTarget) {
        *self.pending_claim.borrow_mut() = Some(target);
    }

    fn on_hover_claim(&mut self, target: TooltipTarget, cx: &mut Context<Self>) {
        // Pointer is over a trigger, not the surface; retargeting clears any
        // stale `Copied` feedback for the previous tooltip.
        self.state.on_surface_exit();
        if self.state.active_id().as_ref() != Some(&target.id) {
            self.copy_feedback.clear();
            self.copy_reset_task = None;
        }
        let effect = self
            .state
            .on_hover(target, Instant::now(), motion::prefers_reduced_motion());
        if let Some((delay, generation)) = effect.schedule_delay {
            self.delay_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(delay).await;
                let _ = this.update(cx, |overlay, cx| {
                    overlay.on_delay_elapsed(generation, cx);
                });
            }));
        } else if !matches!(self.state.phase, TooltipPhase::Waiting { .. }) {
            self.delay_task = None;
        }
        if effect.needs_notify {
            cx.notify();
        }
    }

    fn on_delay_elapsed(&mut self, generation: u64, cx: &mut Context<Self>) {
        self.delay_task = None;
        if self
            .state
            .on_delay_elapsed(generation, Instant::now(), motion::prefers_reduced_motion())
        {
            cx.notify();
        }
    }

    fn on_hover_none(&mut self, cx: &mut Context<Self>) {
        self.delay_task = None;
        self.state.on_surface_exit();
        if self
            .state
            .on_unhover(Instant::now(), motion::prefers_reduced_motion())
        {
            cx.notify();
        }
    }

    fn on_surface_enter(&mut self, cx: &mut Context<Self>) {
        if self
            .state
            .on_surface_enter(Instant::now(), motion::prefers_reduced_motion())
        {
            cx.notify();
        }
    }

    fn surface_contains(&self, position: Point<Pixels>) -> bool {
        self.hover_region
            .borrow()
            .is_some_and(|region| bounds_contains(region, position))
    }

    /// Copies `target` to the system clipboard and shows the transient
    /// `Copied` / `Disalin` pill feedback, resetting cleanly after the window.
    fn on_copy_clicked(&mut self, target: String, cx: &mut Context<Self>) {
        if target.trim().is_empty() {
            return;
        }
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(target.clone()));
        self.copy_feedback.trigger(Instant::now(), target);
        self.copy_reset_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPY_FEEDBACK_DURATION).await;
            let _ = this.update(cx, |this, cx| {
                this.copy_feedback.clear();
                this.copy_reset_task = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(crate) fn dismiss_immediately(&mut self, cx: &mut Context<Self>) {
        self.delay_task = None;
        self.copy_reset_task = None;
        self.copy_feedback.clear();
        self.pending_claim.borrow_mut().take();
        *self.hover_region.borrow_mut() = None;
        if self.state.dismiss_immediately() {
            cx.notify();
        }
    }

    /// Resets any active or pending tooltip before this overlay renders in the current frame.
    pub(crate) fn dismiss_silently(&mut self) {
        self.delay_task = None;
        self.copy_reset_task = None;
        self.copy_feedback.clear();
        self.pending_claim.borrow_mut().take();
        *self.hover_region.borrow_mut() = None;
        let _ = self.state.dismiss_immediately();
    }

    fn sync_active_target(
        &mut self,
        id: &SharedString,
        anchor_bounds: Bounds<Pixels>,
        placement: TooltipPlacement,
        theme: &'static ThemePalette,
        spec: &TooltipSpec,
    ) -> bool {
        self.state
            .sync_active_target(id, anchor_bounds, placement, theme, spec)
    }
}

impl Render for TooltipOverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_registered(window, cx);
        let frame = self
            .state
            .sample_frame(Instant::now(), motion::prefers_reduced_motion());
        let child = match frame {
            Some(frame) => {
                if frame.keep_animating {
                    window.request_animation_frame();
                }
                let copied = self
                    .copy_feedback
                    .is_active_for(Instant::now(), frame.target.spec.copy_target.as_deref());
                let card = render_tooltip_card(
                    &frame.target.id,
                    frame.target.theme,
                    &frame.target.spec,
                    frame.opacity,
                    frame.shadow_scale,
                    copied,
                    window,
                    &mut *cx,
                );
                Some(
                    PositionedTooltipElement {
                        child: card.into_any_element(),
                        anchor_bounds: frame.target.anchor_bounds,
                        preferred: frame.target.placement,
                        travel_px: frame.travel_px,
                        hover_region: Rc::clone(&self.hover_region),
                    }
                    .into_any_element(),
                )
            }
            None => None,
        };
        TooltipOverlayLayer {
            child,
            overlay: cx.entity().downgrade(),
            pending_claim: Rc::clone(&self.pending_claim),
            hover_region: Rc::clone(&self.hover_region),
        }
    }
}

/// Overlay layer painted last (`deferred(usize::MAX)`) that resolves single-pass
/// `Capture`-phase hover claims, bridges trigger-to-surface hover, and dismisses
/// tooltips on outside click/scroll/exit.
struct TooltipOverlayLayer {
    child: Option<AnyElement>,
    overlay: WeakEntity<TooltipOverlayView>,
    pending_claim: Rc<RefCell<Option<TooltipTarget>>>,
    hover_region: Rc<RefCell<Option<Bounds<Pixels>>>>,
}

impl IntoElement for TooltipOverlayLayer {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for TooltipOverlayLayer {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let layout_id = if let Some(child) = self.child.as_mut() {
            child.request_layout(window, cx)
        } else {
            window.request_layout(Style::default(), None, cx)
        };
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(child) = self.child.as_mut() {
            child.prepaint(window, cx);
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let pending_move = Rc::clone(&self.pending_claim);
        let region_move = Rc::clone(&self.hover_region);
        let overlay_move = self.overlay.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            let claim = pending_move.borrow_mut().take();
            let in_surface = region_move
                .borrow()
                .is_some_and(|region| bounds_contains(region, event.position));
            let _ = overlay_move.update(cx, |this, cx| {
                if let Some(target) = claim {
                    this.on_hover_claim(target, cx);
                } else if in_surface {
                    this.on_surface_enter(cx);
                } else {
                    this.on_hover_none(cx);
                }
            });
        });

        let pending_down = Rc::clone(&self.pending_claim);
        let region_down = Rc::clone(&self.hover_region);
        let overlay_down = self.overlay.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, _window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            // Clicks resting on the tooltip surface (Copy pill / monospace rows)
            // must land; only outside clicks dismiss.
            if region_down
                .borrow()
                .is_some_and(|region| bounds_contains(region, event.position))
            {
                return;
            }
            pending_down.borrow_mut().take();
            let _ = overlay_down.update(cx, |this, cx| this.dismiss_immediately(cx));
        });

        let pending_scroll = Rc::clone(&self.pending_claim);
        let overlay_scroll = self.overlay.clone();
        window.on_mouse_event(move |_: &ScrollWheelEvent, phase, _window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            pending_scroll.borrow_mut().take();
            let _ = overlay_scroll.update(cx, |this, cx| this.dismiss_immediately(cx));
        });

        let pending_exit = Rc::clone(&self.pending_claim);
        let overlay_exit = self.overlay.clone();
        window.on_mouse_event(move |_: &MouseExitEvent, phase, _window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            pending_exit.borrow_mut().take();
            let _ = overlay_exit.update(cx, |this, cx| this.on_hover_none(cx));
        });

        if let Some(child) = self.child.as_mut() {
            child.paint(window, cx);
        }
    }
}

/// Measures the tooltip card during `request_layout` and positions it exact-pixel-centered
/// against `anchor_bounds` with auto-flip, `10px` viewport clamping, and directional travel
/// in a single `prepaint` pass (zero 1-frame jump, zero blocking hitboxes).
struct PositionedTooltipElement {
    child: AnyElement,
    anchor_bounds: Bounds<Pixels>,
    preferred: TooltipPlacement,
    travel_px: f32,
    hover_region: Rc<RefCell<Option<Bounds<Pixels>>>>,
}

impl IntoElement for PositionedTooltipElement {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for PositionedTooltipElement {
    type RequestLayoutState = LayoutId;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, LayoutId) {
        let child_layout_id = self.child.request_layout(window, cx);
        let style = Style {
            position: Position::Absolute,
            display: Display::Flex,
            ..Style::default()
        };
        let layout_id = window.request_layout(style, [child_layout_id], cx);
        (layout_id, child_layout_id)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        child_layout_id: &mut LayoutId,
        window: &mut Window,
        cx: &mut App,
    ) {
        let child_bounds = window.layout_bounds(*child_layout_id);
        let viewport = window.viewport_size();
        let (settled_origin, resolved) = compute_tooltip_position(
            self.anchor_bounds,
            child_bounds.size,
            viewport,
            self.preferred,
        );
        let travel = tooltip_travel_offset(resolved, self.travel_px);
        let desired_origin = settled_origin + travel;
        // Publish the settled card bounds (bridge region) for Capture handlers.
        let card_bounds = Bounds::new(desired_origin, child_bounds.size);
        *self.hover_region.borrow_mut() =
            Some(hover_bridge_region(self.anchor_bounds, card_bounds));

        let scale = window.scale_factor().max(1.0);
        let snap = |v: Pixels| px((f32::from(v) * scale).round() / scale);
        let raw_offset = desired_origin - child_bounds.origin;
        let offset = point(snap(raw_offset.x), snap(raw_offset.y));

        window.with_element_offset(offset, |window| {
            self.child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut LayoutId,
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

/// Zero-layout-overhead element wrapper that captures its child's exact window-space
/// bounds and reports hover to the window's [`TooltipOverlayView`].
struct TooltipTrigger {
    id: SharedString,
    placement: TooltipPlacement,
    theme: &'static ThemePalette,
    spec: TooltipSpec,
    child: AnyElement,
}

impl IntoElement for TooltipTrigger {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for TooltipTrigger {
    type RequestLayoutState = ();
    type PrepaintState = Option<Hitbox>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let layout_id = self.child.request_layout(window, cx);
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Hitbox> {
        let hitbox = if bounds.size.width > px(0.0) && bounds.size.height > px(0.0) {
            Some(window.insert_hitbox(bounds, HitboxBehavior::Normal))
        } else {
            None
        };
        if let Some(overlay) = tooltip_overlay_for(window, cx) {
            let weak = overlay.downgrade();
            let id = self.id.clone();
            let placement = self.placement;
            let theme = self.theme;
            let spec = &self.spec;
            let changed = overlay.update(cx, |this, _| {
                this.sync_active_target(&id, bounds, placement, theme, spec)
            });
            if changed {
                window.on_next_frame(move |_, cx| {
                    let _ = weak.update(cx, |_, cx| cx.notify());
                });
            }
        }
        self.child.prepaint(window, cx);
        hitbox
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        hitbox: &mut Option<Hitbox>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(hitbox) = hitbox.clone() {
            let id = self.id.clone();
            let placement = self.placement;
            let theme = self.theme;
            let spec = self.spec.clone();
            // Register BEFORE painting child so nested triggers write later in Capture phase
            // and the innermost hovered control wins.
            window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                if hitbox.is_hovered(window)
                    && let Some(overlay) = tooltip_overlay_for(window, cx)
                {
                    overlay.read(cx).stage_hover_claim(TooltipTarget {
                        id: id.clone(),
                        anchor_bounds: bounds,
                        placement,
                        theme,
                        spec: spec.clone(),
                    });
                }
            });
        }
        self.child.paint(window, cx);
    }
}

fn kbd_pill(theme: &ThemePalette, border_w: Pixels, key: String, opacity: f32) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .whitespace_nowrap()
        .min_w(px(19.0))
        .ml(px(8.0))
        .font_family(mono_font())
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .line_height(relative(1.2))
        .px(px(5.5))
        .py(px(1.5))
        .rounded(px(4.5))
        .bg(rgba_from_hex(theme.bg_tooltip_kbd, opacity))
        .border(border_w)
        .border_color(rgba_scaled(theme.border_tooltip_kbd, opacity))
        .text_color(rgba_from_hex(theme.text_tooltip_kbd, opacity))
        .child(key)
}

fn inline_code_chip(theme: &ThemePalette, border_w: Pixels, code: String, opacity: f32) -> Div {
    div()
        .font_family(mono_font())
        .text_size(px(11.0))
        .line_height(relative(1.3))
        .px(px(5.5))
        .py(px(1.5))
        .rounded(px(4.5))
        .bg(rgba_from_hex(theme.bg_tooltip_kbd, opacity))
        .border(border_w)
        .border_color(rgba_scaled(theme.border_tooltip_kbd, opacity))
        .text_color(rgba_from_hex(theme.text_tooltip_kbd, opacity))
        .child(code)
}

/// Single clean semantic status indicator: a crisp 6.5 px dot centered inside a soft 12 px halo.
fn tone_dot(color: u32, opacity: f32) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(12.0))
        .rounded_full()
        .bg(rgba_from_hex(color, 0.18 * opacity))
        .child(
            div()
                .size(px(6.5))
                .rounded_full()
                .bg(rgba_from_hex(color, opacity)),
        )
}

/// Renders the bespoke Rocky tooltip surface with explicit alpha across every visual
/// channel (surface fill, sheen, hairline border, text, keycap, status dot, and shadows).
#[allow(clippy::too_many_arguments)]
fn render_tooltip_card(
    tooltip_id: &SharedString,
    theme: &'static ThemePalette,
    spec: &TooltipSpec,
    opacity: f32,
    shadow_scale: f32,
    copied: bool,
    window: &Window,
    cx: &mut Context<TooltipOverlayView>,
) -> Div {
    let opacity = opacity.clamp(0.0, 1.0);
    let border_w = hairline(window);
    let is_multiline = spec.rows.len() > 1;
    let (pad_x, pad_y) = if is_multiline {
        (px(12.0), px(8.0))
    } else {
        (px(11.0), px(6.5))
    };
    let tone_hex = spec.tone.dot_color(theme);
    let primary_fg = rgba_from_hex(theme.text_tooltip_primary, opacity);
    let secondary_fg = rgba_from_hex(theme.text_tooltip_secondary, opacity);

    let mut content = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .px(pad_x)
        .py(pad_y);

    let mut mono_ordinal = 0usize;
    for (index, row) in spec.rows.iter().enumerate() {
        if index == 0 {
            match row {
                TooltipRow::Text { text, code } => {
                    let (label, shortcut) = if let Some(explicit) = &spec.shortcut {
                        (text.as_str(), Some(explicit.as_str()))
                    } else if code.is_none() {
                        extract_trailing_shortcut(text)
                    } else {
                        (text.as_str(), None)
                    };
                    let mut left = div().flex().items_center().gap(px(6.5)).min_w_0();
                    if let Some(dot_color) = tone_hex {
                        left = left.child(tone_dot(dot_color, opacity));
                    }
                    left = left.child(
                        div()
                            .min_w_0()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .line_height(relative(1.38))
                            .text_color(primary_fg)
                            .child(label.to_string()),
                    );
                    let mut primary = div().flex().items_center();
                    if code.is_some() {
                        primary = primary.flex_wrap().gap(px(6.0));
                    } else {
                        primary = primary.justify_between();
                    }
                    primary = primary.child(left);
                    if let Some(code) = code {
                        primary =
                            primary.child(inline_code_chip(theme, border_w, code.clone(), opacity));
                    }
                    if let Some(key) = shortcut {
                        primary =
                            primary.child(kbd_pill(theme, border_w, key.to_string(), opacity));
                    }
                    content = content.child(primary);
                }
                TooltipRow::Mono(mono) => {
                    let mut left = div().flex().items_center().gap(px(6.5)).min_w_0();
                    if let Some(dot_color) = tone_hex {
                        left = left.child(tone_dot(dot_color, opacity));
                    }
                    let mono_div = div()
                        .min_w_0()
                        .font_family(mono_font())
                        .text_size(px(11.5))
                        .line_height(relative(1.38))
                        .text_color(primary_fg)
                        .child(mono.clone());
                    let mono_el: AnyElement =
                        if let Some(target) = spec.copy_targets.get(mono_ordinal).cloned() {
                            let row_id =
                                SharedString::from(format!("{tooltip_id}:copy-row:{mono_ordinal}"));
                            mono_div
                                .id(row_id)
                                .cursor_pointer()
                                .on_mouse_down(gpui::MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.on_copy_clicked(target.clone(), cx);
                                }))
                                .into_any_element()
                        } else {
                            mono_div.into_any_element()
                        };
                    mono_ordinal += 1;
                    left = left.child(mono_el);
                    let mut primary = div().flex().items_center().justify_between().child(left);
                    if let Some(key) = &spec.shortcut {
                        primary = primary.child(kbd_pill(theme, border_w, key.clone(), opacity));
                    }
                    content = content.child(primary);
                }
            }
        } else {
            match row {
                TooltipRow::Text { text, code } => {
                    if let Some(code) = code {
                        content = content.child(
                            div()
                                .mt(px(2.5))
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(6.0))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::NORMAL)
                                .line_height(relative(1.38))
                                .text_color(secondary_fg)
                                .child(div().min_w_0().child(text.clone()))
                                .child(inline_code_chip(theme, border_w, code.clone(), opacity)),
                        );
                    } else {
                        content = content.child(
                            div()
                                .mt(px(2.5))
                                .min_w_0()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::NORMAL)
                                .line_height(relative(1.38))
                                .text_color(secondary_fg)
                                .child(text.clone()),
                        );
                    }
                }
                TooltipRow::Mono(mono) => {
                    let mono_div = div()
                        .mt(px(3.5))
                        .min_w_0()
                        .font_family(mono_font())
                        .text_size(px(11.0))
                        .line_height(relative(1.38))
                        .text_color(secondary_fg)
                        .child(mono.clone());
                    let mono_el: AnyElement =
                        if let Some(target) = spec.copy_targets.get(mono_ordinal).cloned() {
                            let row_id =
                                SharedString::from(format!("{tooltip_id}:copy-row:{mono_ordinal}"));
                            mono_div
                                .id(row_id)
                                .cursor_pointer()
                                .on_mouse_down(gpui::MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.on_copy_clicked(target.clone(), cx);
                                }))
                                .into_any_element()
                        } else {
                            mono_div.into_any_element()
                        };
                    mono_ordinal += 1;
                    content = content.child(mono_el);
                }
            }
        }
    }

    // Copy pill: full hairline border on every side (no single-side accents),
    // keycap tokens only, so Light/Dark contrast stays at the tested >= 4.5:1.
    if let Some(target) = &spec.copy_target {
        let label = if copied {
            spec.copied_label.clone()
        } else {
            spec.copy_label.clone()
        };
        let copy_target = target.clone();
        let mut pill = div()
            .id(SharedString::from(format!("{tooltip_id}:copy")))
            .tab_index(0)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.0))
            .px(px(8.0))
            .py(px(2.5))
            .rounded(px(5.0))
            .bg(rgba_from_hex(theme.bg_tooltip_kbd, opacity))
            .border(border_w)
            .border_color(rgba_scaled(theme.border_tooltip_kbd, opacity))
            .text_size(px(11.0))
            .font_weight(FontWeight::MEDIUM)
            .line_height(relative(1.3))
            .text_color(rgba_from_hex(theme.text_tooltip_kbd, opacity))
            .cursor_pointer()
            .hover(move |s| s.border_color(rgba_scaled(theme.border_tooltip, opacity)))
            .on_mouse_down(gpui::MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.on_copy_clicked(copy_target.clone(), cx);
            }));
        if copied {
            pill = pill.child(
                svg()
                    .path("icons/check.svg")
                    .size(px(11.0))
                    .flex_shrink_0()
                    .text_color(rgba_from_hex(theme.text_tooltip_kbd, opacity)),
            );
        }
        pill = pill.child(label);
        content = content.child(
            div()
                .mt(px(6.0))
                .flex()
                .justify_end()
                .child(pill.into_any_element()),
        );
    }

    let viewport_cap =
        (f32::from(window.viewport_size().width) - 2.0 * TOOLTIP_VIEWPORT_MARGIN_PX).max(160.0);
    let desired_max_w = f32::from(spec.max_width_px.unwrap_or(TOOLTIP_DEFAULT_MAX_W_PX));
    let effective_max_w = desired_max_w.min(viewport_cap);

    let mut card = div()
        .relative()
        .flex()
        .max_w(px(effective_max_w))
        .rounded(px(8.0))
        .bg(rgba_from_hex(theme.bg_tooltip, opacity))
        .border(border_w)
        .border_color(rgba_scaled(theme.border_tooltip, opacity))
        .shadow(scaled_tooltip_shadows(theme.mode(), opacity, shadow_scale));

    if theme.mode() == ThemeMode::Dark {
        card = card.child(
            div()
                .absolute()
                .top(border_w)
                .left(px(7.0))
                .right(px(7.0))
                .h(px(1.0))
                .bg(Rgba {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: (0.06 * opacity).clamp(0.0, 1.0),
                }),
        );
    }

    card.child(content)
}

/// Wraps `child` in an element-anchored Rocky tooltip trigger without altering `child`'s layout.
pub(crate) fn with_rocky_tooltip(
    id: impl Into<SharedString>,
    placement: TooltipPlacement,
    theme: &'static ThemePalette,
    spec: TooltipSpec,
    child: impl IntoElement,
) -> AnyElement {
    TooltipTrigger {
        id: id.into(),
        placement,
        theme,
        spec,
        child: child.into_any_element(),
    }
    .into_any_element()
}

/// Convenience helper for line-based tooltips anchored at `placement`.
pub(crate) fn rocky_tooltip(
    id: impl Into<SharedString>,
    placement: TooltipPlacement,
    theme: &'static ThemePalette,
    lines: Vec<TooltipLine>,
    child: impl IntoElement,
) -> AnyElement {
    with_rocky_tooltip(id, placement, theme, TooltipSpec::from_lines(lines), child)
}

/// Attaches a live-updating, element-anchored tooltip defaulting to [`TooltipPlacement::Top`].
pub(crate) fn live_tooltip(
    key: impl Into<SharedString>,
    theme: &'static ThemePalette,
    lines: Vec<TooltipLine>,
    target: impl IntoElement,
) -> AnyElement {
    rocky_tooltip(key, TooltipPlacement::Top, theme, lines, target)
}

/// Attaches a live-updating, element-anchored tooltip with a structured [`TooltipSpec`],
/// defaulting to [`TooltipPlacement::Top`].
pub(crate) fn live_tooltip_spec(
    key: impl Into<SharedString>,
    theme: &'static ThemePalette,
    spec: TooltipSpec,
    target: impl IntoElement,
) -> AnyElement {
    with_rocky_tooltip(key, TooltipPlacement::Top, theme, spec, target)
}

/// Attaches a command-edit file-count tooltip when `n > 0`.
pub(crate) fn command_edit_tooltip(
    id: impl Into<SharedString>,
    theme: &'static ThemePalette,
    lang: UiLang,
    n: usize,
    target: impl IntoElement,
) -> AnyElement {
    if n > 0 {
        let text = TooltipLine::text(card_text(lang, &CardMsg::CommandEditedFiles { n }));
        rocky_tooltip(id, TooltipPlacement::Top, theme, vec![text], target)
    } else {
        target.into_any_element()
    }
}

/// Compatibility model wrapper preserved for unit tests that verify in-place tooltip syncing.
#[cfg_attr(not(test), allow(dead_code))]
pub struct RockyTooltip {
    instance_id: u64,
    theme: &'static ThemePalette,
    spec: TooltipSpec,
}

/// Compatibility alias for existing unit tests.
#[cfg_attr(not(test), allow(dead_code))]
pub type CardTooltip = RockyTooltip;

#[cfg_attr(not(test), allow(dead_code))]
impl RockyTooltip {
    pub(crate) fn new(theme: &'static ThemePalette, lines: Vec<TooltipLine>) -> Self {
        Self::from_spec(theme, TooltipSpec::from_lines(lines))
    }

    pub(crate) fn from_spec(theme: &'static ThemePalette, spec: TooltipSpec) -> Self {
        Self {
            instance_id: next_tooltip_instance_id(),
            theme,
            spec,
        }
    }

    /// Updates the theme and lines in place only when either changed.
    #[cfg(test)]
    pub(crate) fn sync(&mut self, theme: &'static ThemePalette, lines: &[TooltipLine]) -> bool {
        let spec = TooltipSpec::from_lines(lines.to_vec());
        self.sync_spec(theme, &spec)
    }

    /// Updates the active theme and structured tooltip spec in place only when changed.
    pub(crate) fn sync_spec(&mut self, theme: &'static ThemePalette, spec: &TooltipSpec) -> bool {
        if std::ptr::eq(self.theme, theme) && &self.spec == spec {
            return false;
        }
        self.theme = theme;
        self.spec = spec.clone();
        true
    }
}

pub(crate) fn back_button<T: 'static>(
    theme: &ThemePalette,
    id: &'static str,
    label: impl IntoElement,
    handler: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
    cx: &mut Context<T>,
) -> Stateful<Div> {
    div()
        .id(SharedString::from(id))
        .tab_index(0)
        .flex()
        .items_center()
        .min_h(px(24.0))
        .min_w_0()
        .max_w_full()
        .px_1()
        .py(px(2.0))
        .rounded(px(4.0))
        .border_hairline()
        .border_color(gpui::transparent_black())
        .text_xs()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(theme.text_secondary))
        .hover(|s| s.text_color(rgb(theme.text_primary)))
        .focus(|s| {
            if keyboard_focus_visible() {
                theme.focus_style(s).text_color(rgb(theme.text_primary))
            } else {
                s
            }
        })
        .cursor_pointer()
        .child(label)
        .on_click(cx.listener(move |this, _, window, cx| handler(this, window, cx)))
}

pub(crate) fn chip_badge(theme: &ThemePalette, text: String, high: bool) -> Div {
    let (bg, fg) = if high {
        (theme.status_failed.bg, theme.status_failed.fg)
    } else {
        (theme.bg_surface_hover, theme.text_secondary)
    };
    let mut badge = div()
        .flex()
        .items_center()
        .gap(px(2.0))
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .py(px(2.0))
        .px(px(6.0))
        .rounded(px(4.0))
        .whitespace_nowrap()
        .flex_shrink_0()
        .bg(rgb(bg))
        .text_color(rgb(fg));
    if high {
        badge = badge.child(div().text_size(px(8.0)).child("\u{25b2}"));
    }
    badge.child(text)
}

pub(crate) fn via_cmd_badge(theme: &ThemePalette, lang: UiLang) -> Div {
    chip_badge(theme, card_text(lang, &CardMsg::ViaCmd), false)
        .rounded_full()
        .border_hairline()
        .border_color(rgb(theme.border_strong))
        .px(px(4.0))
        .py_0()
}

/// Dim monospace sequence column shown at the start of edit rows and detail blocks.
pub(crate) fn seq_badge(theme: &ThemePalette, seq: u32) -> Div {
    div()
        .w(px(18.0))
        .flex_shrink_0()
        .text_size(px(11.0))
        .font_family(mono_font())
        .text_color(rgb(theme.text_secondary))
        .whitespace_nowrap()
        .child(seq.to_string())
}

/// Shared card shell container with a 10 px radius and subtle border.
pub(crate) fn card_container(theme: &ThemePalette) -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(10.0))
        .overflow_hidden()
        .bg(rgb(theme.bg_surface))
        .border_hairline()
        .border_color(theme.border_subtle)
}

/// Shared card header container with 10 px top, 12 px side, and 8 px bottom padding.
pub(crate) fn card_header() -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .pt(px(10.0))
        .px(px(12.0))
        .pb(px(8.0))
}

/// Compact display form for absolute/home paths only; relative paths return `None`.
fn compact_absolute_display_path(path: &str) -> Option<String> {
    let t = path.trim();
    let bytes = t.as_bytes();
    let is_absolute = t.starts_with("file://")
        || t.starts_with("~/")
        || t.starts_with("~\\")
        || t.starts_with('/')
        || t.starts_with('\\')
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'/' | b'\\'));
    if !is_absolute {
        return None;
    }
    crate::ui::url_label::compact_path_title(t).map(|target| target.short_title)
}

/// Renders `path › symbol` in 12.5 px monospace with the separator and symbol muted.
/// Absolute/home paths display through the global compact formatter; repository
/// relative paths keep their full context.
pub(crate) fn path_symbol_text(theme: &ThemePalette, path: &str, symbol: Option<&str>) -> Div {
    let shown = compact_absolute_display_path(path).unwrap_or_else(|| path.to_string());
    let container = div()
        .min_w_0()
        .text_size(px(12.5))
        .font_family(mono_font())
        .text_color(rgb(theme.text_primary));
    match symbol.filter(|sym| !sym.is_empty()) {
        Some(sym) => {
            let sep = " \u{203a} ";
            let full = format!("{shown}{sep}{sym}");
            let start = shown.len();
            let end = full.len();
            let style = HighlightStyle {
                color: Some(rgb(theme.text_secondary).into()),
                ..Default::default()
            };
            container.child(StyledText::new(full).with_highlights([(start..end, style)]))
        }
        None => container.child(shown),
    }
}

/// Visual tone for a line inside a snippet or unified diff block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiffLineTone {
    Added,
    Removed,
    Context,
    Fold,
}

/// Shared surface for snippet previews and unified diff blocks.
pub(crate) fn code_block_container(theme: &ThemePalette) -> Div {
    div()
        .flex()
        .flex_col()
        .bg(rgb(theme.bg_canvas))
        .py(px(6.0))
        .text_size(px(11.5))
        .line_height(relative(1.6))
        .overflow_hidden()
}

/// Renders one line in a snippet or unified diff block with full-width tint and 8 px side padding.
pub(crate) fn diff_code_line(theme: &ThemePalette, tone: DiffLineTone, text: String) -> Div {
    let base = div().w_full().px(px(8.0));
    match tone {
        DiffLineTone::Added => base
            .font_family(mono_font())
            .bg(rgb(theme.diff_add_bg))
            .text_color(rgb(theme.diff_add_fg))
            .child(text),
        DiffLineTone::Removed => base
            .font_family(mono_font())
            .bg(rgb(theme.diff_del_bg))
            .text_color(rgb(theme.diff_del_fg))
            .child(text),
        DiffLineTone::Context => base
            .font_family(mono_font())
            .text_color(rgb(theme.text_secondary))
            .child(text),
        DiffLineTone::Fold => base
            .italic()
            .text_size(px(11.0))
            .text_color(rgb(theme.text_secondary))
            .child(text),
    }
}

#[cfg(test)]
mod tests {
    use gpui::size;

    use super::*;
    use crate::ui::theme::ThemeMode;

    fn sample_target(id: &'static str, placement: TooltipPlacement) -> TooltipTarget {
        TooltipTarget {
            id: SharedString::from(id),
            anchor_bounds: Bounds::new(point(px(100.0), px(100.0)), size(px(32.0), px(32.0))),
            placement,
            theme: ThemeMode::Dark.palette(),
            spec: TooltipSpec::text(id),
        }
    }

    #[test]
    fn rocky_tooltip_sync_updates_in_place_only_when_theme_or_spec_changes() {
        let dark = ThemeMode::Dark.palette();
        let light = ThemeMode::Light.palette();
        let working = vec![
            TooltipLine::text("Fix auth"),
            TooltipLine::text("Claude Code \u{00b7} working"),
        ];
        let needs_you = vec![
            TooltipLine::text("Fix auth"),
            TooltipLine::text("Claude Code \u{00b7} needs you"),
        ];
        let done = vec![
            TooltipLine::text("Fix auth"),
            TooltipLine::text("Claude Code \u{00b7} done"),
        ];

        let mut tip = RockyTooltip::new(dark, working.clone());
        let initial_id = tip.instance_id;
        assert!(std::ptr::eq(tip.theme, dark));
        assert_eq!(tip.spec, TooltipSpec::from_lines(working.clone()));

        assert!(!tip.sync(dark, &working));
        assert!(tip.sync(dark, &needs_you));
        assert_eq!(tip.spec, TooltipSpec::from_lines(needs_you.clone()));
        assert!(!tip.sync(dark, &needs_you));
        assert!(tip.sync(dark, &done));
        assert_eq!(tip.spec, TooltipSpec::from_lines(done.clone()));
        assert!(!tip.sync(dark, &done));
        assert!(tip.sync(dark, &working));
        assert_eq!(tip.spec, TooltipSpec::from_lines(working.clone()));
        assert!(tip.sync(light, &working));
        assert!(std::ptr::eq(tip.theme, light));
        assert_eq!(tip.instance_id, initial_id);
        assert!(!tip.sync(light, &working));
    }

    #[test]
    fn extract_trailing_shortcut_accepts_strict_key_tokens() {
        for (input, expected_label, expected_key) in [
            ("Switch to Light theme (t)", "Switch to Light theme", "t"),
            ("Gunakan tema terang (t)", "Gunakan tema terang", "t"),
            ("Toggle sidebar (d)", "Toggle sidebar", "d"),
            ("Search file or repo (/)", "Search file or repo", "/"),
            ("Close inspector (Esc)", "Close inspector", "Esc"),
            ("Next field (Tab)", "Next field", "Tab"),
            ("Open change (Enter)", "Open change", "Enter"),
            ("Quick search (Ctrl+K)", "Quick search", "Ctrl+K"),
            (
                "Command palette (Ctrl+Shift+P)",
                "Command palette",
                "Ctrl+Shift+P",
            ),
            ("Jump back (Alt+Left)", "Jump back", "Alt+Left"),
            ("Find (Cmd+F)", "Find", "Cmd+F"),
            ("Help (F1)", "Help", "F1"),
            ("Devtools (F12)", "Devtools", "F12"),
        ] {
            assert_eq!(
                extract_trailing_shortcut(input),
                (expected_label, Some(expected_key)),
                "expected shortcut extraction for {input:?}"
            );
        }
    }

    #[test]
    fn extract_trailing_shortcut_ignores_ordinary_parenthetical_prose() {
        for input in [
            "Changed (2 files)",
            "Draft (belum disimpan)",
            "Session (active)",
            "Label (optional)",
            "Language (EN)",
            "Schema (v2)",
            "Function (F13)",
            "Incomplete (Ctrl+)",
            "Unknown modifier (Foo+K)",
            "Empty ()",
            "Padded ( t )",
            "Attached(t)",
            "(t)",
            "Plain label without parens",
        ] {
            assert_eq!(
                extract_trailing_shortcut(input),
                (input, None),
                "must not misparse prose {input:?} as shortcut"
            );
        }
    }

    #[test]
    fn tooltip_spec_supports_multiline_mono_and_semantic_tones() {
        let spec = TooltipSpec::text("Rocky connected")
            .with_tone(TooltipTone::Ok)
            .with_shortcut("Ctrl+R")
            .with_line("2 active agents")
            .with_mono("pipe://rockyd");

        assert_eq!(spec.tone, TooltipTone::Ok);
        assert_eq!(spec.shortcut.as_deref(), Some("Ctrl+R"));
        assert_eq!(
            spec.rows,
            vec![
                TooltipRow::Text {
                    text: "Rocky connected".into(),
                    code: None,
                },
                TooltipRow::Text {
                    text: "2 active agents".into(),
                    code: None,
                },
                TooltipRow::Mono("pipe://rockyd".into()),
            ]
        );

        let dark = ThemeMode::Dark.palette();
        let light = ThemeMode::Light.palette();
        for theme in [dark, light] {
            assert_eq!(TooltipTone::Neutral.dot_color(theme), None);
            assert_eq!(
                TooltipTone::Ok.dot_color(theme),
                Some(theme.status_done.dot)
            );
            assert_eq!(
                TooltipTone::Live.dot_color(theme),
                Some(theme.status_attention.dot)
            );
            assert_eq!(
                TooltipTone::Fail.dot_color(theme),
                Some(theme.status_failed.dot)
            );
            assert_eq!(TooltipTone::Accent.dot_color(theme), Some(theme.brand));
        }

        assert_eq!(TooltipTone::from_status(Status::Done), TooltipTone::Ok);
        assert_eq!(
            TooltipTone::from_status(Status::Working),
            TooltipTone::Accent
        );
        assert_eq!(
            TooltipTone::from_status(Status::NeedsYou),
            TooltipTone::Live
        );
        assert_eq!(TooltipTone::from_status(Status::Failed), TooltipTone::Fail);
        assert_eq!(TooltipTone::from_status(Status::Idle), TooltipTone::Neutral);
        assert_eq!(
            TooltipTone::from_status(Status::Ended),
            TooltipTone::Neutral
        );
    }

    #[test]
    fn positioning_centers_on_all_four_sides() {
        let viewport = size(px(1120.0), px(720.0));
        let anchor = Bounds::new(point(px(400.0), px(300.0)), size(px(40.0), px(30.0)));
        let tip = size(px(140.0), px(32.0));

        let (pos, resolved) =
            compute_tooltip_position(anchor, tip, viewport, TooltipPlacement::Top);
        assert_eq!(resolved, TooltipPlacement::Top);
        assert_eq!(pos, point(px(350.0), px(260.0)));

        let (pos, resolved) =
            compute_tooltip_position(anchor, tip, viewport, TooltipPlacement::Bottom);
        assert_eq!(resolved, TooltipPlacement::Bottom);
        assert_eq!(pos, point(px(350.0), px(338.0)));

        let (pos, resolved) =
            compute_tooltip_position(anchor, tip, viewport, TooltipPlacement::Right);
        assert_eq!(resolved, TooltipPlacement::Right);
        assert_eq!(pos, point(px(448.0), px(299.0)));

        let (pos, resolved) =
            compute_tooltip_position(anchor, tip, viewport, TooltipPlacement::Left);
        assert_eq!(resolved, TooltipPlacement::Left);
        assert_eq!(pos, point(px(252.0), px(299.0)));
    }

    #[test]
    fn positioning_auto_flips_and_clamps_to_viewport_margin() {
        let viewport = size(px(1120.0), px(720.0));
        let tip = size(px(160.0), px(32.0));

        // Near top edge: Top flips to Bottom.
        let top_anchor = Bounds::new(point(px(300.0), px(8.0)), size(px(28.0), px(28.0)));
        let (pos, resolved) =
            compute_tooltip_position(top_anchor, tip, viewport, TooltipPlacement::Top);
        assert_eq!(resolved, TooltipPlacement::Bottom);
        assert_eq!(pos.y, px(44.0));

        // Near bottom edge: Bottom flips to Top.
        let bot_anchor = Bounds::new(point(px(300.0), px(686.0)), size(px(28.0), px(28.0)));
        let (pos, resolved) =
            compute_tooltip_position(bot_anchor, tip, viewport, TooltipPlacement::Bottom);
        assert_eq!(resolved, TooltipPlacement::Top);
        assert_eq!(pos.y, px(646.0));

        // Near right edge (e.g. top-right theme toggle): Bottom stays Bottom, X clamps with 10px margin.
        let right_top = Bounds::new(point(px(970.0), px(6.0)), size(px(28.0), px(28.0)));
        let (pos, resolved) =
            compute_tooltip_position(right_top, tip, viewport, TooltipPlacement::Bottom);
        assert_eq!(resolved, TooltipPlacement::Bottom);
        assert!(pos.x + tip.width <= viewport.width - px(TOOLTIP_VIEWPORT_MARGIN_PX));
        assert_eq!(pos.y, px(42.0));

        // Very close to right edge: Right flips to Left.
        let far_right = Bounds::new(point(px(1080.0), px(300.0)), size(px(28.0), px(28.0)));
        let (pos, resolved) =
            compute_tooltip_position(far_right, tip, viewport, TooltipPlacement::Right);
        assert_eq!(resolved, TooltipPlacement::Left);
        assert_eq!(pos.x, px(1080.0 - TOOLTIP_GAP_PX - 160.0));

        // Very close to left edge: Left flips to Right.
        let far_left = Bounds::new(point(px(10.0), px(300.0)), size(px(28.0), px(28.0)));
        let (pos, resolved) =
            compute_tooltip_position(far_left, tip, viewport, TooltipPlacement::Left);
        assert_eq!(resolved, TooltipPlacement::Right);
        assert_eq!(pos.x, px(10.0 + 28.0 + TOOLTIP_GAP_PX));

        // Left-edge horizontal clamp keeps 10px margin on Bottom placement.
        let near_left = Bounds::new(point(px(8.0), px(40.0)), size(px(28.0), px(28.0)));
        let (pos, resolved) =
            compute_tooltip_position(near_left, tip, viewport, TooltipPlacement::Bottom);
        assert_eq!(resolved, TooltipPlacement::Bottom);
        assert_eq!(pos.x, px(TOOLTIP_VIEWPORT_MARGIN_PX));
    }

    #[test]
    fn state_machine_lifecycle_cold_enter_settle_exit_and_warm_handoff() {
        let mut sm = TooltipStateMachine::default();
        let t0 = Instant::now();

        // Cold hover schedules 260ms delay and renders nothing while waiting.
        let eff = sm.on_hover(sample_target("a", TooltipPlacement::Bottom), t0, false);
        assert!(!eff.needs_notify);
        let (delay, gen1) = eff.schedule_delay.expect("cold delay scheduled");
        assert_eq!(delay, TOOLTIP_COLD_DELAY);
        assert!(sm.sample_frame(t0, false).is_none());

        // Delay elapses -> Entering.
        let t1 = t0 + TOOLTIP_COLD_DELAY;
        assert!(sm.on_delay_elapsed(gen1, t1, false));

        // Mid-animation (~90ms into 220ms): intermediate opacity & travel, still animating.
        let mid = sm
            .sample_frame(t1 + Duration::from_millis(90), false)
            .expect("mid-enter frame");
        assert!(mid.opacity > 0.1 && mid.opacity < 0.99);
        assert!(mid.travel_px > 0.0 && mid.travel_px < motion::TOOLTIP_ENTER_TRAVEL_PX);
        assert!(mid.keep_animating);

        // At >= 220ms: settles cleanly with zero ticks.
        let settled = sm
            .sample_frame(t1 + TOOLTIP_ENTER_DURATION, false)
            .expect("settled frame");
        assert_eq!(settled.opacity, 1.0);
        assert_eq!(settled.travel_px, 0.0);
        assert_eq!(settled.shadow_scale, 1.0);
        assert!(!settled.keep_animating);
        assert!(sm.is_settled());

        // Unhover -> Exiting fade-out over 130ms -> Hidden with zero ticks.
        let t2 = t1 + Duration::from_millis(500);
        assert!(sm.on_unhover(t2, false));
        let mid_exit = sm
            .sample_frame(t2 + Duration::from_millis(60), false)
            .expect("mid-exit frame");
        assert!(mid_exit.opacity > 0.0 && mid_exit.opacity < 1.0);
        assert!(mid_exit.travel_px > 0.0);
        assert!(mid_exit.keep_animating);

        let t3 = t2 + TOOLTIP_EXIT_DURATION;
        assert!(sm.sample_frame(t3, false).is_none());
        assert!(sm.is_hidden());

        // Hovering an adjacent control within warm window (280ms) uses fast 35ms handoff!
        let t4 = t2 + Duration::from_millis(200);
        let warm = sm.on_hover(sample_target("b", TooltipPlacement::Right), t4, false);
        let (warm_delay, gen2) = warm.schedule_delay.expect("warm delay scheduled");
        assert_eq!(warm_delay, TOOLTIP_WARM_DELAY);
        assert_ne!(gen1, gen2);
        assert!(!sm.on_delay_elapsed(gen1, t4 + warm_delay, false));
        assert!(sm.on_delay_elapsed(gen2, t4 + warm_delay, false));
    }

    #[test]
    fn state_machine_respects_reduced_motion_and_immediate_dismiss() {
        let mut sm = TooltipStateMachine::default();
        let t0 = Instant::now();

        let eff = sm.on_hover(sample_target("rm", TooltipPlacement::Top), t0, true);
        let (_, gen1) = eff.schedule_delay.expect("delay scheduled");
        assert!(sm.on_delay_elapsed(gen1, t0 + TOOLTIP_COLD_DELAY, true));

        let frame = sm
            .sample_frame(t0 + TOOLTIP_COLD_DELAY, true)
            .expect("instant settled frame");
        assert_eq!(frame.opacity, 1.0);
        assert_eq!(frame.travel_px, 0.0);
        assert!(!frame.keep_animating);
        assert!(sm.is_settled());

        // Reduced-motion unhover hides immediately with zero exit frames.
        assert!(sm.on_unhover(t0 + Duration::from_secs(1), true));
        assert!(sm.is_hidden());
        assert!(sm.sample_frame(t0 + Duration::from_secs(1), true).is_none());

        // Immediate dismiss clears active tooltip and resets warm window.
        let t_later = t0 + Duration::from_secs(5);
        let eff2 = sm.on_hover(sample_target("d", TooltipPlacement::Top), t_later, false);
        let (_, gen2) = eff2.schedule_delay.expect("cold delay");
        assert!(sm.on_delay_elapsed(gen2, t_later + TOOLTIP_COLD_DELAY, false));
        assert!(sm.dismiss_immediately());
        assert!(sm.is_hidden());
        let after_dismiss = sm.on_hover(
            sample_target("e", TooltipPlacement::Top),
            t_later + TOOLTIP_COLD_DELAY + Duration::from_millis(50),
            false,
        );
        assert_eq!(
            after_dismiss.schedule_delay.map(|(d, _)| d),
            Some(TOOLTIP_COLD_DELAY)
        );
    }

    #[test]
    fn copy_spec_labels_localize_link_path_and_copied_feedback() {
        let link_en =
            TooltipSpec::text("repo").with_copy_target("https://github.com/a/b", UiLang::En);
        assert_eq!(link_en.copy_label, "Copy link");
        assert_eq!(link_en.copied_label, "Copied");
        assert_eq!(
            link_en.copy_target.as_deref(),
            Some("https://github.com/a/b")
        );
        assert_eq!(link_en.copy_targets, vec!["https://github.com/a/b"]);

        let link_id =
            TooltipSpec::text("repo").with_copy_target("https://github.com/a/b", UiLang::Id);
        assert_eq!(link_id.copy_label, "Salin tautan");
        assert_eq!(link_id.copied_label, "Disalin");

        let path_en = TooltipSpec::text("repo").with_copy_target(r"C:\Users\me\repo", UiLang::En);
        assert_eq!(path_en.copy_label, "Copy path");
        assert_eq!(path_en.copied_label, "Copied");

        let path_id = TooltipSpec::text("repo").with_copy_target(r"C:\Users\me\repo", UiLang::Id);
        assert_eq!(path_id.copy_label, "Salin jalur");
        assert_eq!(path_id.copied_label, "Disalin");
        assert_eq!(copy_link_label(UiLang::En), "Copy link");
        assert_eq!(copy_path_label(UiLang::Id), "Salin jalur");
        assert_eq!(copied_label(UiLang::En), "Copied");
        assert_eq!(copied_label(UiLang::Id), "Disalin");
    }

    #[test]
    fn surface_bridge_holds_settled_tooltip_and_resumes_exit() {
        let mut sm = TooltipStateMachine::default();
        let t0 = Instant::now();
        let eff = sm.on_hover(sample_target("bridge", TooltipPlacement::Top), t0, false);
        let (_, generation) = eff.schedule_delay.expect("cold delay");
        assert!(sm.on_delay_elapsed(generation, t0 + TOOLTIP_COLD_DELAY, false));
        let settled_at = t0 + TOOLTIP_COLD_DELAY + TOOLTIP_ENTER_DURATION;
        assert!(sm.sample_frame(settled_at, false).is_some());
        assert!(sm.is_settled());

        // Pointer crosses onto the surface: settle holds, unhover is ignored.
        assert!(!sm.on_surface_enter(settled_at, false));
        assert!(sm.is_pointer_in_surface());
        assert!(!sm.on_unhover(settled_at + Duration::from_millis(50), false));
        let held = sm
            .sample_frame(settled_at + Duration::from_millis(80), false)
            .expect("held frame");
        assert_eq!(held.opacity, 1.0);
        assert!(!held.keep_animating);

        // Pointer leaves both surface and trigger: exit begins.
        sm.on_surface_exit();
        assert!(sm.on_unhover(settled_at + Duration::from_millis(100), false));
        let mid_exit = sm
            .sample_frame(settled_at + Duration::from_millis(160), false)
            .expect("mid-exit frame");
        assert!(mid_exit.opacity > 0.0 && mid_exit.opacity < 1.0);

        // Returning to the surface mid-exit resumes the entrance instead.
        assert!(sm.on_surface_enter(settled_at + Duration::from_millis(160), false));
        let resumed = sm
            .sample_frame(settled_at + Duration::from_millis(220), false)
            .expect("resumed frame");
        assert!(resumed.keep_animating);
    }

    #[test]
    fn hover_bridge_region_covers_trigger_tooltip_gap_and_padding() {
        let anchor = Bounds::new(point(px(100.0), px(100.0)), size(px(40.0), px(30.0)));
        // Tooltip settled 8px above the anchor: bottom edge at y=92, anchor top y=100.
        let tip = Bounds::new(point(px(50.0), px(40.0)), size(px(140.0), px(52.0)));
        let region = hover_bridge_region(anchor, tip);
        assert_eq!(region.left(), px(50.0 - TOOLTIP_BRIDGE_PAD_PX));
        assert_eq!(region.top(), px(40.0 - TOOLTIP_BRIDGE_PAD_PX));
        assert!(bounds_contains(region, point(px(120.0), px(96.0)))); // in the gap
        assert!(bounds_contains(region, point(px(120.0), px(115.0)))); // on anchor
        assert!(bounds_contains(region, point(px(60.0), px(50.0)))); // on tooltip
        assert!(bounds_contains(region, point(px(40.0), px(60.0)))); // bridge pad
        assert!(!bounds_contains(region, point(px(10.0), px(60.0))));
        assert!(!bounds_contains(region, point(px(120.0), px(200.0))));
    }

    #[test]
    fn copy_feedback_window_is_target_scoped_and_expires() {
        let mut feedback = CopyFeedback::default();
        let t0 = Instant::now();
        assert!(!feedback.is_active_for(t0, Some(r"C:\a\b.exe")));
        feedback.trigger(t0, r"C:\a\b.exe");
        assert!(feedback.is_active_for(t0, Some(r"C:\a\b.exe")));
        assert!(feedback.is_active_for(t0 + Duration::from_millis(1_000), Some(r"C:\a\b.exe")));
        assert!(!feedback.is_active_for(t0, Some(r"C:\other.exe")));
        assert!(!feedback.is_active_for(t0, None));
        assert!(!feedback.is_active_for(t0 + COPY_FEEDBACK_DURATION, Some(r"C:\a\b.exe")));
        feedback.trigger(t0, r"C:\a\b.exe");
        feedback.clear();
        assert!(!feedback.is_active_for(t0, Some(r"C:\a\b.exe")));
    }

    #[test]
    fn copy_pill_tokens_meet_aa_contrast_in_both_themes() {
        use crate::ui::theme::assert_contrast;
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let t = mode.palette();
            assert_contrast(t.text_tooltip_kbd, t.bg_tooltip_kbd, 4.5);
        }
    }

    #[test]
    fn scaled_tooltip_shadows_always_keep_non_zero_blur_radius() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            for (op, scale) in [(0.0, 0.55), (0.5, 0.75), (1.0, 1.0)] {
                let shadows = scaled_tooltip_shadows(mode, op, scale);
                assert!(shadows.len() >= 2);
                for shadow in shadows {
                    assert!(
                        shadow.blur_radius > px(0.0),
                        "blur_radius must remain strictly > 0.0"
                    );
                }
            }
        }
    }
}
