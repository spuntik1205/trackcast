//! Flat black and white building blocks.

use crate::{
    motion::{animate, appear, hover, rise},
    shell::title_bar,
    shortcuts::Shortcut,
    store::store,
    theme::{FONT, MONO, Scheme, mix, outline, readable_on, scheme},
};
use gpui_kit::{
    component::{
        FocusTrapElement,
        input::{Input, InputState, Textarea, TextareaState},
        native_menu::NativeMenu,
        window_corner_radii, window_paddings,
    },
    prelude::*,
    *,
};
use std::{path::PathBuf, rc::Rc};
use trackcast_core::i18n::t;

type OnClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type OnChange<T> = Rc<dyn Fn(T, &mut Window, &mut App)>;

/// Shows that a button has the keyboard's focus.
fn ring(style: StyleRefinement, kind: Kind, s: Scheme) -> StyleRefinement {
    match kind {
        // A border would have the same colour as the button.
        Kind::Accent => {
            let halo = BoxShadow::new(px(0.), px(0.), s.text.opacity(0.45)).spread_radius(px(3.));
            style.shadow(vec![halo])
        }
        _ => style.border_color(s.text),
    }
}

pub fn icon(name: &str, size: f32, color: Hsla) -> Svg {
    svg()
        .path(SharedString::from(format!("m3/{name}.svg")))
        .size(px(size))
        .flex_none()
        .text_color(color)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// The one main action.
    Accent,
    Glass,
    Ghost,
}

impl Kind {
    /// Background at rest, background when hovered, and content.
    fn colors(self, cx: &App) -> (Hsla, Hsla, Hsla) {
        let s = scheme(cx);
        match self {
            Kind::Accent => (s.accent, s.accent_hover, s.on_accent),
            Kind::Glass => (s.control, s.control_hover, s.text),
            Kind::Ghost => (s.control.opacity(0.), s.control, s.text_secondary),
        }
    }
}

#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    spoken: Option<SharedString>,
    icon: Option<&'static str>,
    kind: Kind,
    disabled: bool,
    careful: bool,
    on_click: Option<OnClick>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, kind: Kind) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            spoken: None,
            icon: None,
            kind,
            disabled: false,
            careful: false,
            on_click: None,
        }
    }

    pub fn icon(mut self, icon: &'static str) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }

    /// What screen readers announce, where the label alone says too little.
    pub fn spoken(mut self, text: impl Into<SharedString>) -> Self {
        self.spoken = Some(text.into());
        self
    }

    /// For what cannot be undone: Enter in a dialog presses it only once it has the focus.
    pub fn careful(mut self) -> Self {
        self.careful = true;
        self
    }
}

impl RenderOnce for Button {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let s = scheme(cx);
        let (rest, hovered, content) = self.kind.colors(cx);
        let (amount, on_hover) = hover(&self.id, window, cx);
        let amount = if self.disabled { 0. } else { amount };
        div()
            .id(self.id)
            .role(Role::Button)
            .aria_label(self.spoken.unwrap_or(self.label.clone()))
            .h(px(34.))
            .flex_none()
            .px(px(14.))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(7.))
            .rounded_full()
            .bg(mix(rest, hovered, amount))
            .border_1()
            .border_color(transparent_black())
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if self.kind == Kind::Ghost {
                mix(content, s.text, amount)
            } else {
                content
            })
            .whitespace_nowrap()
            .when_some(self.icon, |this, name| this.child(icon(name, 18., content)))
            .child(self.label)
            .on_hover(on_hover)
            .map(|this| {
                if self.disabled {
                    this.opacity(0.38)
                } else {
                    this.cursor_pointer()
                        .tab_index(0)
                        .focus_visible(move |style| ring(style, self.kind, s))
                        .active(|style| style.opacity(0.7))
                        .when_some(self.on_click, |this, f| {
                            this.on_click(move |event, window, cx| f(event, window, cx))
                        })
                }
            })
            .test_support()
    }
}

#[derive(IntoElement)]
pub struct IconButton {
    id: ElementId,
    icon: &'static str,
    label: SharedString,
    shortcut: Option<Shortcut>,
    tooltip: Option<fn(&mut Window, &mut App) -> AnyView>,
    kind: Kind,
    size: f32,
    disabled: bool,
    on_click: Option<OnClick>,
}

impl IconButton {
    /// `label` is the tooltip and what screen readers announce.
    pub fn new(
        id: impl Into<ElementId>,
        icon: &'static str,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            icon,
            label: label.into(),
            shortcut: None,
            tooltip: None,
            kind: Kind::Ghost,
            size: 34.,
            disabled: false,
            on_click: None,
        }
    }

    pub fn kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }

    /// Adds the keys that do the same to the tooltip.
    pub fn shortcut(mut self, shortcut: Shortcut) -> Self {
        self.shortcut = Some(shortcut);
        self
    }

    /// Shown instead of the label.
    pub fn tooltip(mut self, build: fn(&mut Window, &mut App) -> AnyView) -> Self {
        self.tooltip = Some(build);
        self
    }

    pub fn size(mut self, size: f32) -> Self {
        self.size = size;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }
}

impl RenderOnce for IconButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let s = scheme(cx);
        let (rest, hovered, content) = self.kind.colors(cx);
        let (amount, on_hover) = hover(&self.id, window, cx);
        let amount = if self.disabled { 0. } else { amount };
        let keys = self
            .shortcut
            .map(|s| s.label(&store(cx).settings.shortcuts));
        let label = match keys.filter(|keys| !keys.is_empty()) {
            Some(keys) => format!("{} ({keys})", self.label).into(),
            None => self.label.clone(),
        };
        let tooltip = self.tooltip;
        // Otherwise the tooltip would stay on top of whatever the click has opened.
        let clicked = window.use_keyed_state(format!("{}-clicked", self.id), cx, |_, _| false);
        let hide_tooltip = *clicked.read(cx);
        let hovered_again = clicked.clone();
        div()
            .id(self.id)
            .role(Role::Button)
            .aria_label(self.label)
            .size(px(self.size))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(mix(rest, hovered, amount))
            .border_1()
            .border_color(transparent_black())
            .child(icon(self.icon, (self.size * 0.6).min(22.), content))
            .when(!hide_tooltip, |this| {
                this.tooltip(move |window, cx| match tooltip {
                    Some(build) => build(window, cx),
                    None => cx.new(|_| Tooltip(label.clone())).into(),
                })
            })
            .on_hover(move |hovered, window, cx| {
                hovered_again.write(cx, false);
                on_hover(hovered, window, cx)
            })
            .map(|this| {
                if self.disabled {
                    this.opacity(0.38)
                } else {
                    this.cursor_pointer()
                        .tab_index(0)
                        .focus_visible(move |style| ring(style, self.kind, s))
                        .active(|style| style.opacity(0.7))
                        .when_some(self.on_click, |this, f| {
                            this.on_click(move |event, window, cx| {
                                clicked.write(cx, true);
                                f(event, window, cx)
                            })
                        })
                }
            })
            .test_support()
    }
}

pub struct Tooltip(pub SharedString);

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = scheme(cx);
        div()
            .px(px(9.))
            .py(px(4.))
            .rounded(px(8.))
            .bg(s.accent)
            .text_color(s.on_accent)
            .font_family(FONT)
            .text_size(px(12.))
            .child(self.0.clone())
    }
}

/// A switch that slides.
#[derive(IntoElement)]
pub struct Toggle {
    id: &'static str,
    label: SharedString,
    on: bool,
    on_change: OnChange<bool>,
}

impl Toggle {
    pub fn new(
        id: &'static str,
        label: impl Into<SharedString>,
        on: bool,
        on_change: impl Fn(bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id,
            label: label.into(),
            on,
            on_change: Rc::new(on_change),
        }
    }
}

impl RenderOnce for Toggle {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let s = scheme(cx);
        let target = if self.on { 1. } else { 0. };
        let amount = animate(format!("{}-on", self.id), target, window, cx);
        // The thumb swells a little halfway.
        let size = 17. + 4. * amount * (1. - amount) * 2.;
        let on = self.on;
        div()
            .id(self.id)
            .role(Role::Switch)
            .aria_label(self.label)
            .aria_toggled(on.into())
            .relative()
            .flex_none()
            .w(px(44.))
            .h(px(24.))
            .rounded_full()
            .bg(mix(s.control_hover, s.accent, amount))
            .border_1()
            .border_color(transparent_black())
            .focus_visible(move |style| ring(style, Kind::Accent, s))
            .cursor_pointer()
            .tab_index(0)
            .child(
                div()
                    .absolute()
                    .top(px(11. - size / 2.))
                    .left(px(11. + 20. * amount - size / 2.))
                    .size(px(size))
                    .rounded_full()
                    .bg(mix(s.text, s.on_accent, amount)),
            )
            .on_click(move |_, window, cx| (self.on_change)(!on, window, cx))
            .test_support()
    }
}

/// A button that opens a list to choose one thing from.
#[derive(IntoElement)]
pub struct Select {
    id: &'static str,
    label: SharedString,
    options: Vec<SharedString>,
    chosen: usize,
    /// One for each option. They make it a wide field instead of a button.
    dots: Vec<Hsla>,
    /// Gets the focus once something was chosen with the mouse.
    after: Option<FocusHandle>,
    on_choose: OnChange<usize>,
}

impl Select {
    pub fn new(
        id: &'static str,
        label: impl Into<SharedString>,
        options: Vec<SharedString>,
        chosen: usize,
        on_choose: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id,
            label: label.into(),
            options,
            chosen,
            dots: Vec::new(),
            after: None,
            on_choose: Rc::new(on_choose),
        }
    }

    pub fn dots(mut self, dots: Vec<Hsla>) -> Self {
        self.dots = dots;
        self
    }

    pub fn focus_after(mut self, focus: &FocusHandle) -> Self {
        self.after = Some(focus.clone());
        self
    }
}

/// What a `Select` remembers between frames.
struct List {
    open: bool,
    /// Whether it was open when the mouse was pressed, which closes it.
    was_open: bool,
    by_mouse: bool,
    /// The option that the keyboard is on.
    marked: Option<usize>,
    focus: FocusHandle,
    scroll: ScrollHandle,
}

impl List {
    fn show(&mut self, chosen: usize, keyboard: bool) {
        self.open = true;
        self.by_mouse = !keyboard;
        self.marked = keyboard.then_some(chosen);
        self.scroll.scroll_to_item(chosen);
    }

    fn mark(&mut self, index: usize) {
        self.marked = Some(index);
        self.scroll.scroll_to_item(index);
    }
}

impl RenderOnce for Select {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let s = scheme(cx);
        let id = ElementId::from(self.id);
        let (amount, on_hover) = hover(&id, window, cx);
        let list = window.use_keyed_state(format!("{id}-list-state"), cx, |_, cx| List {
            open: false,
            was_open: false,
            by_mouse: false,
            marked: None,
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            scroll: ScrollHandle::new(),
        });
        let focus = list.read(cx).focus.clone();
        // Tab moves on and leaves no open list behind.
        if list.read(cx).open && !focus.is_focused(window) {
            list.update(cx, |list, _| list.open = false);
        }
        let (is_open, marked) = (list.read(cx).open, list.read(cx).marked);
        let value = self.options.get(self.chosen).cloned().unwrap_or_default();
        let at = marked.filter(|_| is_open).unwrap_or(self.chosen);
        let spoken = self.options.get(at).cloned().unwrap_or_default();
        let (count, chosen) = (self.options.len(), self.chosen);
        let (pressed, clicked, keys) = (list.clone(), list.clone(), list.clone());
        let choose = self.on_choose.clone();
        let wide = !self.dots.is_empty();
        let outlines: Vec<_> = self.dots.iter().map(|color| outline(*color, cx)).collect();
        let dot = |index: usize| {
            let color = *self.dots.get(index)?;
            let line = outlines.get(index).copied().flatten();
            Some(
                div()
                    .size(px(20.))
                    .flex_none()
                    .rounded_full()
                    .bg(color)
                    .when_some(line, |this, line| this.border_1().border_color(line)),
            )
        };
        let after = self.after.clone();
        let give_back = move |list: &List, window: &mut Window, cx: &mut App| {
            if let (true, Some(after)) = (list.by_mouse, &after) {
                window.focus(after, cx);
            }
        };
        let (leave, escape) = (give_back.clone(), give_back.clone());
        div()
            .relative()
            .flex_none()
            .child(
                div()
                    .id(id)
                    .role(Role::ComboBox)
                    .aria_label(self.label)
                    .aria_value(spoken)
                    .aria_expanded(is_open)
                    .flex()
                    .items_center()
                    .map(|this| match wide {
                        true => this.h(px(42.)).px(px(12.)).gap(px(12.)),
                        false => this
                            .h(px(34.))
                            .max_w(px(280.))
                            .pl(px(14.))
                            .pr(px(8.))
                            .gap(px(6.))
                            .text_size(px(13.)),
                    })
                    .rounded(px(10.))
                    .bg(mix(s.control, s.control_hover, amount))
                    .border_1()
                    .border_color(transparent_black())
                    .focus_visible(move |style| style.border_color(s.text))
                    .cursor_pointer()
                    .track_focus(&focus)
                    .children(dot(self.chosen))
                    .child(
                        div()
                            .when(wide, |this| this.flex_1())
                            .min_w_0()
                            .truncate()
                            .child(value),
                    )
                    .child(icon(
                        "expand_more",
                        if wide { 24. } else { 18. },
                        s.text_secondary,
                    ))
                    .on_hover(on_hover)
                    // Comes before the list's own listener, which closes it.
                    .capture_any_mouse_down(move |_, _, cx| {
                        pressed.update(cx, |list, _| list.was_open = list.open)
                    })
                    .on_click(move |event, window, cx| {
                        let picked = clicked.update(cx, |list, cx| {
                            cx.notify();
                            let keyboard = event.is_keyboard();
                            let open = if keyboard { list.open } else { list.was_open };
                            if open {
                                list.open = false;
                                leave(list, window, cx);
                                return list.marked.filter(|_| keyboard);
                            }
                            window.focus(&list.focus, cx);
                            list.show(chosen, keyboard);
                            None
                        });
                        if let Some(index) = picked {
                            choose(index, window, cx);
                        }
                    })
                    .on_key_down(move |event, window, cx| {
                        let key = event.keystroke.key.as_str();
                        let handled = keys.update(cx, |list, cx| {
                            let at = list.marked.unwrap_or(chosen);
                            match key {
                                "up" | "down" if !list.open => list.show(chosen, true),
                                "up" => list.mark(at.saturating_sub(1)),
                                "down" => list.mark((at + 1).min(count.saturating_sub(1))),
                                "home" if list.open => list.mark(0),
                                "end" if list.open => list.mark(count.saturating_sub(1)),
                                "escape" if list.open => {
                                    list.open = false;
                                    escape(list, window, cx);
                                }
                                "tab" | "enter" | "space" => return false,
                                // The page's shortcuts wait until the list is closed.
                                _ => return list.open,
                            }
                            cx.notify();
                            true
                        });
                        if handled {
                            cx.stop_propagation();
                        }
                    })
                    .test_support(),
            )
            .when(is_open, |this| {
                let shown = appear(format!("{}-list", self.id), window, cx);
                let outside = list.clone();
                let slide = px((shown - 1.) * 8.);
                let menu = menu(cx)
                    .id(SharedString::from(format!("{}-menu", self.id)))
                    .role(Role::ListBox)
                    .opacity(shown)
                    .map(|this| match wide {
                        true => this.absolute().top(px(48.) + slide).right_0().w_full(),
                        false => this.relative().top(slide).min_w(px(180.)),
                    })
                    .max_h(px(300.))
                    .overflow_y_scroll()
                    .track_scroll(&list.read(cx).scroll)
                    .on_mouse_down_out(move |_, _, cx| {
                        outside.update(cx, |list, cx| {
                            list.open = false;
                            cx.notify();
                        })
                    })
                    .children(self.options.into_iter().enumerate().map(|(index, option)| {
                        let (list, choose) = (list.clone(), self.on_choose.clone());
                        let give_back = give_back.clone();
                        let selected = index == self.chosen;
                        menu_item((self.id, index), option.clone(), selected, cx)
                            .when(marked == Some(index), |this| this.bg(s.control_hover))
                            .children(dot(index))
                            .child(
                                div()
                                    .flex_1()
                                    .whitespace_nowrap()
                                    .when(wide, |this| this.min_w_0().truncate())
                                    .child(option),
                            )
                            .when(selected, |this| this.child(icon("check", 16., s.text)))
                            .on_click(move |_, window, cx| {
                                list.update(cx, |list, cx| {
                                    list.open = false;
                                    give_back(list, window, cx);
                                    cx.notify();
                                });
                                choose(index, window, cx);
                            })
                            .test_support()
                    }));
                this.child(if wide {
                    deferred(menu).with_priority(1).into_any_element()
                } else {
                    // Opens upwards where the window ends too soon below the button.
                    let inside = anchored()
                        .anchor(Anchor::TopRight)
                        .position_mode(AnchoredPositionMode::Local)
                        .attach(
                            Bounds::new(point(px(0.), px(0.)), size(px(0.), px(34.))),
                            Anchor::BottomRight,
                        )
                        .offset(point(px(0.), px(4.)))
                        .child(menu);
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .child(deferred(inside).with_priority(1))
                        .into_any_element()
                })
            })
    }
}

/// The surface of a floating list.
pub fn menu(cx: &App) -> Div {
    let s = scheme(cx);
    div()
        .occlude()
        .p(px(5.))
        .rounded(px(12.))
        .bg(s.raised)
        .border_1()
        .border_color(s.line)
        .shadow_lg()
}

pub fn menu_item(
    id: impl Into<ElementId>,
    label: SharedString,
    selected: bool,
    cx: &App,
) -> Stateful<Div> {
    let s = scheme(cx);
    div()
        .id(id)
        .role(Role::ListBoxOption)
        .aria_label(label)
        .aria_selected(selected)
        .h(px(34.))
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(px(8.))
        .text_size(px(13.))
        .cursor_pointer()
        .when(selected, |this| this.bg(s.control))
        .hover(move |style| style.bg(s.control_hover))
}

/// A text input that screen readers can call by its name.
pub trait Named: IntoElement {
    fn named(self, name: SharedString) -> Self;
}

impl Named for Input {
    fn named(self, name: SharedString) -> Self {
        self.aria_label(name)
    }
}

impl Named for Textarea {
    fn named(self, name: SharedString) -> Self {
        self.aria_label(name)
    }
}

/// A labelled box around an input.
pub fn field(label: impl Into<SharedString>, focused: bool, input: impl Named, cx: &App) -> Div {
    let s = scheme(cx);
    let label = label.into();
    let input = input.named(label.clone());
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .px(px(12.))
        .pt(px(6.))
        .pb(px(3.))
        .rounded(px(10.))
        .bg(s.control)
        .border_1()
        .border_color(if focused {
            s.text_muted
        } else {
            transparent_black()
        })
        .child(
            div()
                .text_size(px(11.))
                .line_height(px(15.))
                .text_color(s.text_muted)
                .child(label),
        )
        .child(div().mx(px(-8.)).flex_1().min_h_0().child(input))
}

fn text_menu(menu: NativeMenu) -> NativeMenu {
    use gpui_kit::base::input::{Copy, Cut, Paste, SelectAll};
    menu.menu(t("Cut"), Box::new(Cut))
        .menu(t("Copy"), Box::new(Copy))
        .menu(t("Paste"), Box::new(Paste))
        .separator()
        .menu(t("Select all"), Box::new(SelectAll))
}

pub fn input(state: &Entity<InputState>) -> Input {
    Input::new(state)
        .appearance(false)
        .context_menu(|menu, _, _| text_menu(menu))
}

pub fn textarea(state: &Entity<TextareaState>) -> Textarea {
    Textarea::new(state)
        .appearance(false)
        .context_menu(|menu, _, _| text_menu(menu))
}

pub fn panel(cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .min_h_0()
        .rounded(px(14.))
        .bg(scheme(cx).panel)
}

/// Large monospace text, as at the top of a page.
pub fn title(text: impl Into<SharedString>, size: f32) -> Div {
    div()
        .font_family(MONO)
        .font_weight(FontWeight::BOLD)
        .text_size(px(size))
        .line_height(px((size * 1.3).round()))
        .child(text.into())
}

pub fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(17.))
        .line_height(px(24.))
        .font_weight(FontWeight::BOLD)
        .child(text.into())
}

pub fn chip(label: impl Into<SharedString>, strong: bool, cx: &App) -> Div {
    let s = scheme(cx);
    div()
        .flex_none()
        .px(px(9.))
        .py(px(2.))
        .rounded_full()
        .bg(if strong { s.accent } else { s.control })
        .text_color(if strong {
            s.on_accent
        } else {
            s.text_secondary
        })
        .text_size(px(11.5))
        .line_height(px(17.))
        .font_weight(FontWeight::MEDIUM)
        .child(label.into())
}

/// The small name plate of a character.
pub fn name_plate(name: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .flex_none()
        .px(px(8.))
        .py(px(1.))
        .rounded(px(6.))
        .bg(color)
        .text_color(readable_on(color))
        .text_size(px(12.))
        .font_weight(FontWeight::BOLD)
        .child(name.into())
}

pub fn progress_bar(fraction: f32, cx: &App) -> Div {
    let s = scheme(cx);
    div()
        .w_full()
        .h(px(5.))
        .rounded_full()
        .bg(s.control_hover)
        .child(
            div()
                .h_full()
                .rounded_full()
                .bg(s.accent)
                .w(relative(fraction.clamp(0.0, 1.0))),
        )
}

/// Covers the window, inside the shadow that some Linux desktops leave to the app.
pub fn window_overlay(content: impl IntoElement, window: &Window) -> Anchored {
    let insets = window_paddings(window);
    let size = window.viewport_size();
    anchored().position(point(insets.left, insets.top)).child(
        div()
            .w(size.width - insets.left - insets.right)
            .h(size.height - insets.top - insets.bottom)
            .child(content),
    )
}

/// Brings the focus back to something modal if it is anywhere else.
pub fn hold_focus(focus: &FocusHandle, window: &Window) {
    let focus = focus.clone();
    window.on_next_frame(move |window, cx| {
        // It may be gone by now.
        if focus.is_rendered(window) && !focus.contains_focused(window, cx) {
            window.focus(&focus, cx);
        }
    });
}

/// Lets Enter press only what it is on, and not the dialog's main button.
pub fn keep_enter(event: &KeyDownEvent, _: &mut Window, cx: &mut App) {
    if event.keystroke.key == "enter" {
        cx.stop_propagation();
    }
}

/// Scrolls until all of `content` is in view once Tab has brought the focus into it.
pub fn follow_focus(
    id: impl Into<ElementId>,
    content: Div,
    scroll: &ScrollHandle,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let state = window.use_keyed_state(id, cx, |_, cx| (cx.focus_handle(), false));
    let (focus, had_focus) = state.read(cx).clone();
    let has_focus = focus.contains_focused(window, cx);
    if has_focus != had_focus {
        state.update(cx, |state, _| state.1 = has_focus);
    }
    let arrived = has_focus && !had_focus && window.last_input_was_keyboard();
    let scroll = scroll.clone();
    div()
        .track_focus(&focus)
        // Only tells what is inside. A click does not focus it.
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .child(content)
        .when(arrived, |this| {
            this.on_children_prepainted(move |bounds, window, _| {
                const MARGIN: Pixels = px(16.);
                let (Some(item), view) = (bounds.first(), scroll.bounds()) else {
                    return;
                };
                let above = view.top() + MARGIN - item.top();
                let below = item.bottom() + MARGIN - view.bottom();
                let by = if above > px(0.) {
                    above
                } else {
                    -below.max(px(0.)).min(-above)
                };
                let offset = scroll.offset();
                scroll.set_offset(point(offset.x, offset.y + by));
                window.on_next_frame(|window, _| window.refresh());
            })
        })
}

/// Asks something. It keeps the keyboard until it is gone. Enter presses the `Accent`
/// button unless that is `careful`, Escape the last `Ghost` one, which has to close it.
pub fn dialog(
    heading: impl Into<SharedString>,
    width: f32,
    content: impl IntoElement,
    actions: Vec<Button>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let s = scheme(cx);
    let heading = heading.into();
    let shown = appear("dialog-shown", window, cx);
    let radii = window_corner_radii(window, cx);
    let max_height = window.viewport_size().height - px(96.);
    let focus = window.use_keyed_state("dialog-focus", cx, |window, cx| {
        let before = window.focused(cx);
        cx.on_release_in(window, move |_, window, _| {
            // Too early for the focus to be drawn, so wait for the next frame.
            window.on_next_frame(move |window, cx| {
                let taken = window.focused(cx).is_some_and(|f| f.is_rendered(window));
                if let (Some(before), false) = (before, taken) {
                    window.focus(&before, cx);
                }
            });
        })
        .detach();
        cx.focus_handle()
    });
    let focus = focus.read(cx).clone();
    hold_focus(&focus, window);
    let press = |kind| {
        let button = actions.iter().rfind(|button| button.kind == kind)?;
        button.on_click.clone().filter(|_| !button.disabled)
    };
    let careful = actions.iter().any(|button| button.careful);
    let confirm = press(Kind::Accent).filter(|_| !careful);
    let close = press(Kind::Ghost);
    let card = div()
        .id("dialog")
        .role(Role::Dialog)
        .aria_label(heading.clone())
        .w(px(width))
        .max_h(max_height)
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(16.))
        .p(px(22.))
        .rounded(px(18.))
        .bg(s.raised)
        .border_1()
        .border_color(s.line)
        .shadow_lg()
        .text_color(s.text_secondary)
        .text_size(px(13.))
        .line_height(px(19.))
        .child(title(heading, 20.).text_color(s.text))
        .child(content)
        .child(
            div()
                .pt(px(4.))
                .flex()
                .justify_end()
                .gap(px(8.))
                .on_key_down(keep_enter)
                .children(actions),
        )
        .on_key_down(move |event, window, cx| {
            let press = match event.keystroke.key.as_str() {
                "enter" => &confirm,
                "escape" => &close,
                _ => return,
            };
            if let Some(press) = press {
                cx.stop_propagation();
                press(&ClickEvent::default(), window, cx);
            }
        });
    let scrim = div()
        .relative()
        .occlude()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .rounded_tl(radii.top_left)
        .rounded_tr(radii.top_right)
        .rounded_bl(radii.bottom_left)
        .rounded_br(radii.bottom_right)
        .bg(black().opacity(0.6 * shown))
        .child(rise(card, shown).focus_trap("dialog", &focus))
        .child(
            div()
                .id("dialog-top")
                .absolute()
                .top_0()
                .left_0()
                .w_full()
                .child(title_bar()),
        );
    deferred(window_overlay(scrim, window))
        .with_priority(2)
        .into_any_element()
}

/// Shown where content will be once there is some.
pub fn empty_state(name: &'static str, heading: &str, body: &str, cx: &App) -> Div {
    let s = scheme(cx);
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .p(px(32.))
        .child(
            div()
                .size(px(60.))
                .mb(px(8.))
                .rounded(px(14.))
                .flex()
                .items_center()
                .justify_center()
                .bg(s.control)
                .child(icon(name, 28., s.text)),
        )
        .child(
            div()
                .text_size(px(16.))
                .font_weight(FontWeight::BOLD)
                .child(heading.to_string()),
        )
        .child(
            div()
                .max_w(px(440.))
                .text_center()
                .text_size(px(13.))
                .line_height(px(19.))
                .text_color(s.text_muted)
                .child(body.to_string()),
        )
}

/// A profile picture, or the first letter of the name.
pub fn avatar(name: &str, picture: Option<PathBuf>, size: f32, cx: &App) -> Div {
    let s = scheme(cx);
    let circle = div()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .bg(s.accent)
        .text_color(s.on_accent)
        .text_size(px(size * 0.42))
        .line_height(px(size))
        .font_weight(FontWeight::BOLD);
    match (picture, name.trim().chars().next()) {
        (Some(path), _) => circle.child(
            img(path)
                .size_full()
                .rounded_full()
                .object_fit(ObjectFit::Cover),
        ),
        (None, Some(letter)) => circle.child(letter.to_uppercase().to_string()),
        (None, None) => circle.child(icon("person", size * 0.55, s.on_accent)),
    }
}

/// A cover picture with rounded corners, or an icon in its place.
pub fn cover(path: Option<PathBuf>, placeholder: &'static str, radius: f32, cx: &App) -> Div {
    let s = scheme(cx);
    let fallback = move || {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(icon(placeholder, 36., s.text_muted))
            .into_any_element()
    };
    let frame = div().overflow_hidden().rounded(px(radius)).bg(s.control);
    match path.filter(|p| p.is_file()) {
        Some(path) => frame.child(
            img(path)
                .size_full()
                .rounded(px(radius))
                .object_fit(ObjectFit::Cover)
                .with_fallback(fallback),
        ),
        None => frame.child(fallback()),
    }
}
