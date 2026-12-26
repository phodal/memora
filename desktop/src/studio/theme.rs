//! Colors, icons and controls taken from the browser workbench stylesheet.
use gpui_kit::App;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, Bounds, BoxShadow, Div, ElementId, Entity, FontWeight, Hsla, IntoElement,
    ParentElement, Pixels, Stateful, Styled, Window, canvas, div, linear_color_stop,
    linear_gradient, px, rgba, svg,
};
use gpui_kit::{InteractiveElement, StatefulInteractiveElement};

/// Corner radii. Panes and sheets share one step, inner cards another.
/// Controls are capsules: `rounded_full` on divs, [`Radius::CAPSULE`] on kit buttons.
pub struct Radius;

impl Radius {
    pub const PANE: f32 = 28.;
    pub const CARD: f32 = 16.;
    pub const ROW: f32 = 14.;
    /// Larger than a medium control, so the kit button reads as a pill.
    pub const CAPSULE: f32 = 999.;
}

/// In-pane controls. Title-bar kit buttons use `Size::Medium`, which paints the same 14px text and 16px icon.
pub struct Metric;

impl Metric {
    pub const TEXT: f32 = 14.;
    pub const ICON: f32 = 16.;
}

/// Memory sidebar. Title, shelves, and actions share one icon column and one label column.
pub struct Side;

impl Side {
    pub const PAD: f32 = 14.;
    pub const GAP: f32 = 12.;
    pub const SLOT: f32 = 22.;
    pub const LABEL: f32 = Self::PAD + Self::SLOT + Self::GAP;
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
}

impl Palette {
    fn c(self, light: u32, dark: u32) -> Hsla {
        rgba(if self.dark { dark } else { light }).into()
    }
    pub fn ink(self) -> Hsla {
        self.c(0x142b45ff, 0xf1f7ffff)
    }
    pub fn text(self) -> Hsla {
        self.c(0x23394cff, 0xdee9f4ff)
    }
    pub fn muted(self) -> Hsla {
        self.c(0x51677aff, 0xafc3d8ff)
    }
    #[allow(dead_code)]
    pub fn soft(self) -> Hsla {
        self.c(0x687c90ff, 0xa2b6cdff)
    }
    pub fn line(self) -> Hsla {
        self.c(0x536e861f, 0xaec8e827)
    }
    pub fn accent(self) -> Hsla {
        self.c(0x00747eff, 0x66e5deff)
    }
    pub fn strong(self) -> Hsla {
        self.c(0x005b69ff, 0x9ef5ecff)
    }
    pub fn wash(self) -> Hsla {
        self.c(0x00adbd16, 0x43dfdf1c)
    }
    pub fn hover(self) -> Hsla {
        self.c(0xffffff79, 0xbddeff14)
    }
    pub fn surface(self) -> Hsla {
        self.c(0xffffffc2, 0xffffff1c)
    }
    pub fn edge(self) -> Hsla {
        self.c(0xfffffffa, 0xffffff3d)
    }
    pub fn glass(self) -> Hsla {
        self.c(0xffffff8f, 0x0b182899)
    }
    pub fn read(self) -> Hsla {
        self.c(0xffffffeb, 0x101c2cf0)
    }
    #[allow(dead_code)]
    pub fn sheet(self) -> Hsla {
        self.c(0xf7fbfdf2, 0x101c2cf2)
    }
    pub fn canvas(self) -> Hsla {
        self.c(0xf4f8fcc8, 0x070f18d0)
    }
    pub fn bar(self) -> Hsla {
        self.c(0xffffffc4, 0x0b1828c8)
    }
    pub fn bar_line(self) -> Hsla {
        self.c(0xffffff66, 0xffffff18)
    }
    pub fn track(self) -> Hsla {
        self.c(0xffffff55, 0xffffff14)
    }
    pub fn track_line(self) -> Hsla {
        self.c(0xffffffaa, 0xffffff28)
    }
    #[allow(dead_code)]
    pub fn dock(self) -> Hsla {
        self.c(0xffffffcc, 0x101c2ccc)
    }
    pub fn toolbar(self) -> Hsla {
        self.c(0xffffffff, 0xffffffaa)
    }
    pub fn toolbar_hover(self) -> Hsla {
        self.c(0xffffffd0, 0xffffff33)
    }
    pub fn toolbar_active(self) -> Hsla {
        self.c(0xffffffee, 0xffffff44)
    }
    pub fn warn(self) -> Hsla {
        self.c(0x895412ff, 0xffce86ff)
    }
    pub fn warn_bg(self) -> Hsla {
        self.c(0xfff2d7ff, 0x5c432cff)
    }
    pub fn success(self) -> Hsla {
        self.c(0x146844ff, 0x83efc4ff)
    }
    pub fn success_bg(self) -> Hsla {
        self.c(0xdaffecff, 0x164532ff)
    }
    pub fn danger(self) -> Hsla {
        self.c(0xab424eff, 0xff999fff)
    }
    #[allow(dead_code)]
    pub fn action(self) -> Hsla {
        self.c(0x007383ff, 0x0c8f96ff)
    }
    #[allow(dead_code)]
    pub fn muted_hex(self) -> &'static str {
        if self.dark { "#afc3d8" } else { "#51677a" }
    }
    pub fn accent_hex(self) -> &'static str {
        if self.dark { "#66e5de" } else { "#00747e" }
    }
    #[allow(dead_code)]
    pub fn strong_hex(self) -> &'static str {
        if self.dark { "#9ef5ec" } else { "#005b69" }
    }
    pub fn soft_hex(self) -> &'static str {
        if self.dark { "#a2b6cd" } else { "#687c90" }
    }
}

pub fn orbit(seed: i64) -> AnyElement {
    let shift = seed.rem_euclid(5) as f32 * 18.;
    let mut lines = String::new();
    for index in 0..48 {
        let t = index as f32 / 47.;
        let turn = t * std::f32::consts::TAU;
        lines.push_str(&format!(
            r#"<ellipse rx="{:.1}" ry="{:.1}" transform="translate({:.1} {:.1}) rotate({:.1})"/>"#,
            85. + 18. * turn.sin(),
            28. + 16. * turn.cos(),
            260. + 22. * turn.cos(),
            88. + 19. * turn.sin(),
            index as f32 * 2.7 + shift,
        ));
    }
    let data = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="50 0 350 180"><defs><linearGradient id="prism" gradientUnits="userSpaceOnUse" x1="-80" y1="-40" x2="94" y2="36"><stop stop-color="#009997"/><stop offset=".35" stop-color="#00cacf"/><stop offset=".65" stop-color="#6596ef"/><stop offset="1" stop-color="#945eea"/></linearGradient></defs><g fill="none" stroke="url(#prism)" stroke-width="1.24" opacity=".74" transform="translate(50 17) scale(.80)">{lines}</g></svg>"##
    );
    svg()
        .data(data.as_bytes())
        .w(px(280.))
        .h(px(150.))
        .into_any_element()
}

pub fn icon_svg(name: &str, color: &str) -> String {
    let path = match name {
        "settings" => {
            "M3 6h9m4 0h5M3 12h3m4 0h11M3 18h10m4 0h4M12 6a2 2 0 1 0 4 0 2 2 0 1 0-4 0M6 12a2 2 0 1 0 4 0 2 2 0 1 0-4 0M13 18a2 2 0 1 0 4 0 2 2 0 1 0-4 0"
        }
        "clock" => "M3 12a9 9 0 1 0 18 0 9 9 0 1 0-18 0M12 6v6l4 2",
        "book" => "M12 6C9 4 6 4 2 5v14c4-1 7-1 10 1 3-2 6-2 10-1V5c-4-1-7-1-10 1v14",
        "up" => "M12 20V4m-7 7 7-7 7 7",
        "down" => "M5 9l7 7 7-7",
        "inbox" => "M4 5h16l2 10v5H2v-5z M2 14h6l2 3h4l2-3h6",
        "flask" => "M9 3h6M10 3v7L4 19q-1 2 2 2h12q3 0 2-2l-6-9V3M7 15h10",
        "folder" => "M3 6a2 2 0 0 1 2-2h5l2 3h7a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z",
        "branch" => {
            "M6 3v12m0 6a3 3 0 1 0 0-6 3 3 0 1 0 0 6M18 9a3 3 0 1 0 0-6 3 3 0 1 0 0 6M6 15c0-5 12 0 12-6"
        }
        "panel-left" => "M4 4h16v16H4zM9 4v16",
        "focus" => "M4 9V4h5m6 0h5v5m0 6v5h-5m-6 0H4v-5",
        "restore" => "M9 4v5H4m16 0h-5V4m0 16v-5h5M4 15h5v5",
        "panel" => "M4 4h16v16H4zM15 4v16",
        "external" => "M14 5h5v5M19 5l-9 9M9 5H5v14h14v-4",
        "refresh" => "M21 10A9 9 0 1 0 19 18M21 4v6h-6",
        "moon" => "M20 15A9 9 0 0 1 9 4a9 9 0 1 0 11 11Z",
        "sun" => {
            "M17 12a5 5 0 1 1-10 0 5 5 0 0 1 10 0M12 2v2M12 20v2M2 12h2M20 12h2M5 5l1.5 1.5M17.5 17.5L19 19M19 5l-1.5 1.5M6.5 17.5L5 19"
        }
        "filter" => {
            "M3 7h3M10 7h11M3 17h11M18 17h3M10 7a2 2 0 1 1-4 0 2 2 0 0 1 4 0M18 17a2 2 0 1 1-4 0 2 2 0 0 1 4 0"
        }
        "search" => "M18 10.5a7.5 7.5 0 1 1-15 0 7.5 7.5 0 1 1 15 0M16 16l5 5",
        "lock" => "M7 10V7a5 5 0 0 1 10 0v3M5 10h14v11H5zM12 14v3",
        "play" => "M6 4l14 8-14 8z",
        "check" => "M4 12l5 5L20 6",
        "x" => "M6 6l12 12M6 18 18 6",
        "star" => "M12 3q0 9 9 9-9 0-9 9 0-9-9-9 9 0 9-9ZM19 2v5M16.5 4.5h5",
        "left" => "M15 6l-6 6 6 6",
        "right" => "M9 6l6 6-6 6",
        "copy" => "M8 8h12v13H8zM16 5V3H4v14h1",
        "agent" => "M5 8h14l2 3v7H3v-7zM9 12v2M15 12v2M12 5v3",
        "codex" => "M7 9l3 3-3 3M13 15h4M2 5h20v14H2z",
        "cursor" => "M3 7l9-5 9 5v10l-9 5-9-5zM3 7l9 5 9-5M12 12v10M3 7l9 15 9-15",
        "claude" => "M12 2v20M2 12h20M5 5l14 14M5 19L19 5M8 3l8 18M3 8l18 8M3 16l18-8M8 21l8-18",
        "qoder" => "M19 18a9 9 0 1 0-6 3M13 13l8 8",
        "opencode" => "M4 3h16v18H4zM9 8h6v8H9z",
        "pi" => "M3 7h18M8 7l-2 12M16 7v10q0 2 3 2",
        "project" => "M4 4h16v16H4zM8 8h8M8 12h8M8 16h4",
        _ => "M5 8h14l2 3v7H3v-7zM9 12v2M15 12v2M12 5v3",
    };
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="{color}" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="{path}"/></svg>"#
    )
}

pub fn stroke_icon(name: &str) -> Icon {
    Icon::default().data(icon_svg(name, "currentColor").as_bytes())
}

fn ink(color: &str) -> Hsla {
    let hex = color.strip_prefix('#').unwrap_or(color);
    let value = u32::from_str_radix(hex, 16).unwrap_or(0x142b45);
    let packed = match hex.len() {
        8 => value,
        6 => (value << 8) | 0xff,
        _ => 0x142b45ff,
    };
    rgba(packed).into()
}

pub fn icon(name: &str, color: &str, size: f32) -> AnyElement {
    svg()
        .data(icon_svg(name, color).as_bytes())
        .size(px(size))
        .flex_shrink_0()
        .text_color(ink(color))
        .into_any_element()
}

pub fn icon_slot(name: &str, color: &str, size: f32, slot: f32) -> Div {
    div()
        .w(px(slot))
        .h(px(slot))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(icon(name, color, size))
}

pub fn agent_mark(agent: &str, size: f32) -> Div {
    let (name, color) = match agent {
        "codex" => ("codex", 0x3655beff),
        "claude" => ("claude", 0xc16c49ff),
        "cursor" => ("cursor", 0x182637ff),
        "qoder" => ("qoder", 0x0e866eff),
        "pi" => ("pi", 0x7559c9ff),
        "opencode" => ("opencode", 0x52498cff),
        "project" => ("project", 0x00747eff),
        _ => ("agent", 0x426586ff),
    };
    div()
        .size(px(size))
        .rounded(px(size * 0.33))
        .flex_shrink_0()
        .bg(rgba(color))
        .flex()
        .items_center()
        .justify_center()
        .child(icon(name, "#ffffff", size * 0.62))
}

pub fn badge(state: &str, label: &str, p: Palette) -> Div {
    let (bg, fg) = match state {
        "pending" | "rejected" => (p.warn_bg(), p.warn()),
        "active" => (p.success_bg(), p.success()),
        _ => (p.surface(), p.muted()),
    };
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(10.))
        .rounded_full()
        .bg(bg)
        .text_color(fg)
        .text_size(px(12.))
        .child(div().size(px(6.)).rounded_full().bg(fg))
        .child(label.to_string())
}

#[derive(Clone, Copy)]
pub enum Btn {
    Primary,
    Secondary,
    Ghost,
    Danger,
    Quiet,
}

pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<String>,
    kind: Btn,
    p: Palette,
) -> Stateful<Div> {
    control(id, None, label, kind, p, Metric::ICON)
}

pub fn icon_button(
    id: impl Into<ElementId>,
    symbol: &str,
    label: impl Into<String>,
    kind: Btn,
    p: Palette,
) -> Stateful<Div> {
    control(id, Some(symbol), label, kind, p, Metric::ICON)
}

/// Full-width sidebar action. Icon and label share the shelf columns.
pub fn side_button(
    id: impl Into<ElementId>,
    symbol: &str,
    label: impl Into<String>,
    kind: Btn,
    p: Palette,
) -> Stateful<Div> {
    control(id, Some(symbol), label, kind, p, Side::SLOT)
        .w_full()
        .justify_start()
        .px(px(Side::PAD))
        .gap(px(Side::GAP))
}

fn control(
    id: impl Into<ElementId>,
    symbol: Option<&str>,
    label: impl Into<String>,
    kind: Btn,
    p: Palette,
    icon_slot_size: f32,
) -> Stateful<Div> {
    let label = label.into();
    let mut el = div()
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(label.clone())
        .tab_index(0)
        .focus_visible(|style| style.border_2().border_color(p.accent()))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .px(px(14.))
        .py(px(8.))
        .rounded_full()
        .text_size(px(Metric::TEXT))
        .cursor_pointer();
    el = match kind {
        Btn::Primary => el
            .bg(linear_gradient(
                135.,
                linear_color_stop(rgba(0x007f80ff), 0.),
                linear_color_stop(rgba(0x00687bff), 1.),
            ))
            .text_color(rgba(0xffffffff))
            .border(px(1.))
            .border_color(rgba(0xffffff55))
            .shadow(capsule(p)),
        Btn::Secondary => el
            .bg(p.surface())
            .border(px(1.))
            .border_color(p.edge())
            .text_color(p.strong())
            .shadow(capsule(p)),
        Btn::Danger => el.text_color(p.danger()),
        Btn::Quiet => el
            .bg(p.glass())
            .border(px(1.))
            .border_color(p.line())
            .text_color(p.strong()),
        Btn::Ghost => el
            .bg(p.glass())
            .border(px(1.))
            .border_color(p.line())
            .text_color(p.text()),
    };
    let el = el.hover(move |style| {
        if matches!(kind, Btn::Primary) {
            style.bg(rgba(0x006575ff))
        } else if matches!(kind, Btn::Ghost | Btn::Danger | Btn::Quiet) {
            style
                .bg(p.hover())
                .text_color(if matches!(kind, Btn::Danger) {
                    p.danger()
                } else {
                    p.ink()
                })
        } else {
            style.bg(p.hover())
        }
    });
    let color = if matches!(kind, Btn::Primary) {
        "#ffffff"
    } else {
        p.strong_hex()
    };
    if let Some(symbol) = symbol {
        el.child(icon_slot(
            symbol,
            color,
            Metric::ICON.min(icon_slot_size),
            icon_slot_size,
        ))
        .child(label)
    } else {
        el.child(label)
    }
}

pub fn pane(read: bool, p: Palette) -> Div {
    div()
        .relative()
        .flex()
        .flex_col()
        .min_h(px(0.))
        .min_w(px(0.))
        .overflow_hidden()
        .rounded(px(Radius::PANE))
        .child(glass_fill(Radius::PANE, read, p.dark))
}

pub fn empty(symbol: &str, title: &str, hint: &str, p: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .py(px(38.))
        .px(px(24.))
        .text_color(p.muted())
        .child(icon(symbol, p.accent_hex(), 38.))
        .child(
            div()
                .mt(px(12.))
                .text_size(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.ink())
                .child(title.to_string()),
        )
        .child(
            div()
                .mt(px(7.))
                .text_size(px(14.))
                .text_center()
                .child(hint.to_string()),
        )
}

pub fn heading(text: impl Into<String>, size: f32, p: Palette) -> Div {
    div()
        .text_size(px(size))
        .font_weight(FontWeight::BOLD)
        .text_color(p.ink())
        .child(text.into())
}

pub fn muted(text: impl Into<String>, p: Palette) -> Div {
    div()
        .text_size(px(13.))
        .text_color(p.muted())
        .child(text.into())
}

pub fn h(gap: f32) -> Div {
    div().flex().flex_row().items_center().gap(px(gap))
}

pub fn v(gap: f32) -> Div {
    div().flex().flex_col().gap(px(gap))
}

pub fn check(on: bool, p: Palette) -> Div {
    div()
        .size(px(16.))
        .rounded(px(4.))
        .flex_shrink_0()
        .border(px(1.5))
        .border_color(p.accent())
        .when(on, |mark| {
            mark.bg(p.accent()).child(icon("check", "#ffffff", 12.))
        })
}

pub fn view_tab(
    id: impl Into<ElementId>,
    label: impl Into<String>,
    on: bool,
    p: Palette,
) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(label.clone())
        .aria_toggled(if on {
            gpui_kit::Toggled::True
        } else {
            gpui_kit::Toggled::False
        })
        .tab_index(0)
        .focus_visible(|style| style.border_2().border_color(p.accent()))
        .px(px(14.))
        .py(px(7.))
        .rounded_full()
        .cursor_pointer()
        .text_size(px(14.))
        .text_color(if on { p.strong() } else { p.muted() })
        .font_weight(if on {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        })
        .bg(if on {
            p.glass()
        } else {
            rgba(0x00000000).into()
        })
        .border_1()
        .border_color(if on {
            p.edge()
        } else {
            rgba(0x00000000).into()
        })
        .child(label)
}

pub fn shelf_row(
    id: impl Into<ElementId>,
    symbol: &str,
    title: impl Into<String>,
    count: Option<String>,
    on: bool,
    p: Palette,
) -> Stateful<Div> {
    let title = title.into();
    let mut row = div()
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(title.clone())
        .aria_toggled(if on {
            gpui_kit::Toggled::True
        } else {
            gpui_kit::Toggled::False
        })
        .tab_index(0)
        .focus_visible(|style| style.border_2().border_color(p.accent()))
        .flex()
        .items_center()
        .gap(px(Side::GAP))
        .px(px(Side::PAD))
        .py(px(12.))
        .rounded(px(Radius::CARD))
        .cursor_pointer()
        .hover(move |style| style.bg(p.hover()))
        .text_size(px(15.))
        .text_color(if on { p.strong() } else { p.text() })
        .font_weight(if on {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        })
        .border_1()
        .border_color(if on {
            p.edge()
        } else {
            rgba(0x00000000).into()
        });
    if on {
        row = row.bg(p.surface()).shadow(capsule(p));
    }
    row = row
        .child(icon_slot(symbol, p.accent_hex(), 18., Side::SLOT))
        .child(title);
    if let Some(count) = count {
        row = row
            .child(div().flex_1())
            .child(div().text_size(px(13.)).child(count));
    }
    row
}

pub fn chip(
    id: impl Into<ElementId>,
    label: impl Into<String>,
    on: bool,
    p: Palette,
) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(label.clone())
        .aria_toggled(if on {
            gpui_kit::Toggled::True
        } else {
            gpui_kit::Toggled::False
        })
        .tab_index(0)
        .focus_visible(|style| style.border_2().border_color(p.accent()))
        .px(px(12.))
        .py(px(7.))
        .rounded_full()
        .cursor_pointer()
        .text_size(px(13.))
        .bg(if on {
            p.glass()
        } else {
            rgba(0x00000000).into()
        })
        .border_1()
        .border_color(if on {
            p.edge()
        } else {
            rgba(0x00000000).into()
        })
        .text_color(if on { p.strong() } else { p.text() })
        .child(label)
}

pub fn search_field(state: &Entity<InputState>, symbol: &str, p: Palette) -> Div {
    search_box(state, symbol, p).child(
        div()
            .px(px(6.))
            .py(px(1.))
            .rounded(px(5.))
            .border_1()
            .border_color(p.line())
            .text_size(px(12.))
            .text_color(p.muted())
            .child("/"),
    )
}

pub fn search_box(state: &Entity<InputState>, symbol: &str, p: Palette) -> Div {
    div()
        .relative()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(14.))
        .h(px(42.))
        .rounded_full()
        .child(glass_fill(21., false, p.dark))
        .child(icon(symbol, p.soft_hex(), 16.))
        .child(Input::new(state).appearance(false).bordered(false).w_full())
}

pub fn text_box(state: &Entity<TextareaState>, height: f32) -> Textarea {
    Textarea::new(state)
        .appearance(false)
        .bordered(false)
        .h(px(height))
}

/// A glass surface behind the children painted after it.
pub fn glass_fill(radius: f32, regular: bool, dark: bool) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, _, window: &mut Window, _| {
            window.paint_glass(bounds, px(radius), regular, dark);
        },
    )
    .absolute()
    .top(px(0.))
    .left(px(0.))
    .size_full()
}

/// Specular rim and a soft drop. Used where a control still paints a flat fill.
pub fn frost(p: Palette) -> Vec<BoxShadow> {
    let highlight = rgba(if p.dark { 0xffffff38 } else { 0xffffffd0 }).into();
    let shade = rgba(if p.dark { 0x00000066 } else { 0x3d7ea018 }).into();
    let near = rgba(if p.dark { 0x00000073 } else { 0x1d416128 }).into();
    let far = rgba(if p.dark { 0x00000055 } else { 0x20457922 }).into();
    vec![
        BoxShadow::new(px(0.), px(1.), near).blur_radius(px(2.)),
        BoxShadow::new(px(0.), px(14.), far)
            .blur_radius(px(34.))
            .spread_radius(px(-16.)),
        BoxShadow::new(px(0.), px(1.), highlight).inset(),
        BoxShadow::new(px(0.), px(-1.), shade)
            .blur_radius(px(2.))
            .inset(),
    ]
}

fn capsule(p: Palette) -> Vec<BoxShadow> {
    let highlight = rgba(if p.dark { 0xffffff2a } else { 0xffffffc8 }).into();
    let drop = rgba(if p.dark { 0x00000040 } else { 0x057f8d2e }).into();
    vec![
        BoxShadow::new(px(0.), px(5.), drop)
            .blur_radius(px(12.))
            .spread_radius(px(-5.)),
        BoxShadow::new(px(0.), px(1.), highlight).inset(),
    ]
}

#[allow(dead_code)]
pub fn material(thick: bool, p: Palette) -> gpui_kit::Background {
    let (top, bottom) = if p.dark {
        if thick {
            (0x1a3148e6, 0x101c2cc4)
        } else {
            (0x1c3a52b8, 0x0b182878)
        }
    } else if thick {
        (0xfffffffa, 0xf4f8fcea)
    } else {
        (0xffffffee, 0xffffff78)
    };
    linear_gradient(
        180.,
        linear_color_stop(rgba(top), 0.),
        linear_color_stop(rgba(bottom), 1.),
    )
}

pub fn lights(dark: bool) -> Div {
    let glow = |rgb: u32, size: f32| {
        let ring = |alpha: u32, scale: f32| {
            let diameter = size * scale;
            div()
                .absolute()
                .size(px(diameter))
                .top(px((size - diameter) / 2.))
                .left(px((size - diameter) / 2.))
                .rounded_full()
                .bg(rgba((rgb << 8) | alpha))
        };
        div()
            .absolute()
            .size(px(size))
            .child(ring(if dark { 0x10 } else { 0x08 }, 1.))
            .child(ring(if dark { 0x18 } else { 0x10 }, 0.74))
            .child(ring(if dark { 0x24 } else { 0x16 }, 0.5))
            .child(ring(if dark { 0x14 } else { 0x0c }, 0.3))
    };
    div()
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .right(px(0.))
        .bottom(px(0.))
        .overflow_hidden()
        .child(
            glow(if dark { 0x115f68 } else { 0x8ee9df }, 920.)
                .top(px(-260.))
                .left(px(-220.)),
        )
        .child(
            glow(if dark { 0x423f87 } else { 0xb4bcff }, 780.)
                .top(px(-160.))
                .right(px(-220.)),
        )
        .child(
            glow(if dark { 0x115f68 } else { 0x8ee9df }, 840.)
                .bottom(px(-280.))
                .left(px(180.)),
        )
        .child(
            glow(if dark { 0x164164 } else { 0xb4e3ff }, 720.)
                .bottom(px(-180.))
                .left(px(-160.)),
        )
        .child(
            glow(if dark { 0x543e50 } else { 0xffe3c5 }, 800.)
                .top(px(160.))
                .left(px(80.)),
        )
}

/// Title-bar capsule. Same size step as in-pane buttons: medium text, 16px stroke icon.
pub fn toolbar_button(id: impl Into<ElementId>, p: Palette, cx: &App) -> Button {
    Button::new(id)
        .with_size(Size::Medium)
        .outline()
        .rounded(px(Radius::CAPSULE))
        .custom(
            ButtonCustomVariant::new(cx)
                .color(p.toolbar())
                .hover(p.toolbar_hover())
                .active(p.toolbar_active())
                .foreground(p.ink()),
        )
}

pub fn kind_color(kind: &str, p: Palette) -> Hsla {
    match kind {
        "preference" => rgba(if p.dark { 0xcfac_faff } else { 0x7950_aeff }).into(),
        "decision" => rgba(if p.dark { 0xf7af_78ff } else { 0xb164_2cff }).into(),
        "semantic" => rgba(if p.dark { 0x9bc1_ffff } else { 0x3262_a6ff }).into(),
        _ => p.accent(),
    }
}
