//! The settings for the user's own colours, with a small colour picker.

use crate::{
    store::{ThemeColors, change_settings, store},
    theme::scheme,
    timeline::Area,
    ui::input,
};
use gpui_kit::{
    component::input::{InputEvent, InputState},
    prelude::*,
    *,
};
use trackcast_core::{i18n::t, pack::parse_color};

const SQUARE_HEIGHT: f32 = 150.;
const BAR_HEIGHT: f32 = 16.;
const WIDTH: f32 = 260.;

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Background,
    Accent,
    Text,
}

impl Part {
    const ALL: [Part; 3] = [Part::Background, Part::Accent, Part::Text];

    fn texts(self) -> (&'static str, &'static str) {
        match self {
            Part::Background => (
                t("Background color"),
                t("Pages and panels get shades of it"),
            ),
            Part::Accent => (
                t("Accent color"),
                t("Main buttons and whatever is switched on"),
            ),
            Part::Text => (
                t("Text color"),
                t("Black or white is used where this could not be read"),
            ),
        }
    }

    fn of(self, colors: &mut ThemeColors) -> &mut String {
        match self {
            Part::Background => &mut colors.background,
            Part::Accent => &mut colors.accent,
            Part::Text => &mut colors.text,
        }
    }
}

/// Hue, saturation and value, each from 0 to 1. Kept while picking, because black and
/// gray have no hue to go back to.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Hsv(f32, f32, f32);

impl Hsv {
    fn from_hex(hex: &str) -> Self {
        let color = rgb(parse_color(hex).unwrap_or(0));
        let (r, g, b) = (color.r, color.g, color.b);
        let (most, least) = (r.max(g).max(b), r.min(g).min(b));
        let range = most - least;
        let hue = if range == 0. {
            0.
        } else if most == r {
            ((g - b) / range).rem_euclid(6.)
        } else if most == g {
            (b - r) / range + 2.
        } else {
            (r - g) / range + 4.
        };
        let saturation = if most == 0. { 0. } else { range / most };
        Self(hue / 6., saturation, most)
    }

    fn color(self) -> Rgba {
        let Self(hue, saturation, value) = self;
        let part = |shift: f32| {
            let k = (shift + hue * 6.).rem_euclid(6.);
            value * (1. - saturation * k.min(4. - k).clamp(0., 1.))
        };
        Rgba {
            r: part(5.),
            g: part(3.),
            b: part(1.),
            a: 1.,
        }
    }

    fn hex(self) -> String {
        let color = self.color();
        let byte = |v: f32| (v * 255.).round() as u8;
        format!(
            "#{:02X}{:02X}{:02X}",
            byte(color.r),
            byte(color.g),
            byte(color.b)
        )
    }
}

/// Which part of the picker the mouse holds.
#[derive(Clone, Copy, PartialEq)]
enum Held {
    Square,
    Bar,
}

pub struct ColorSettings {
    fields: [Entity<InputState>; 3],
    /// The colour whose picker is open.
    open: Option<(Part, Hsv)>,
    held: Option<Held>,
    square: Area,
    bar: Area,
    _subscriptions: Vec<Subscription>,
}

/// The six digits of a colour, with or without the `#`.
pub fn typed_color(text: &str) -> Option<String> {
    let digits = text.trim().trim_start_matches('#');
    let is_color = digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit());
    is_color.then(|| format!("#{}", digits.to_uppercase()))
}

impl ColorSettings {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut colors = store(cx).settings.theme_colors.clone();
        let fields = Part::ALL.map(|part| {
            let color = part.of(&mut colors).clone();
            cx.new(|cx| InputState::new(window, cx).default_value(color))
        });
        let _subscriptions = Part::ALL
            .into_iter()
            .zip(&fields)
            .map(|(part, field)| {
                cx.subscribe_in(field, window, move |this, field, event, window, cx| {
                    match event {
                        InputEvent::Change => {
                            let typed = typed_color(&field.read(cx).value());
                            if let Some(color) = typed.filter(|c| *c != Self::current(part, cx)) {
                                Self::save(part, color, cx);
                            }
                        }
                        // What is no colour gives way to the one in use.
                        InputEvent::Blur => this.fill_fields(window, cx),
                        _ => {}
                    }
                    cx.notify();
                })
            })
            .collect();
        Self {
            fields,
            open: None,
            held: None,
            square: Area::default(),
            bar: Area::default(),
            _subscriptions,
        }
    }

    fn current(part: Part, cx: &App) -> String {
        part.of(&mut store(cx).settings.theme_colors.clone())
            .clone()
    }

    fn save(part: Part, color: String, cx: &mut App) {
        change_settings(cx, |settings| *part.of(&mut settings.theme_colors) = color);
    }

    fn fill_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for (part, field) in Part::ALL.into_iter().zip(&self.fields) {
            let color = Self::current(part, cx);
            if field.read(cx).value() != color.as_str() {
                field.update(cx, |field, cx| field.set_value(color, window, cx));
            }
        }
    }

    fn toggle(&mut self, part: Part, cx: &mut Context<Self>) {
        self.held = None;
        self.open = match self.open {
            Some((open, _)) if open == part => None,
            _ => Some((part, Hsv::from_hex(&Self::current(part, cx)))),
        };
        cx.notify();
    }

    fn pick(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let (Some((part, hsv)), Some(held)) = (self.open, self.held) else {
            return;
        };
        let share = |at: Pixels, start: Pixels, length: Pixels| {
            (f32::from(at - start) / f32::from(length).max(1.)).clamp(0., 1.)
        };
        let Hsv(hue, saturation, value) = hsv;
        let hsv = match held {
            Held::Square => {
                let area = self.square.get();
                let x = share(at.x, area.left(), area.size.width);
                let y = share(at.y, area.top(), area.size.height);
                Hsv(hue, x, 1. - y)
            }
            Held::Bar => {
                let area = self.bar.get();
                // The end of the bar is the same red as its start.
                let x = share(at.x, area.left(), area.size.width).min(0.999);
                Hsv(x, saturation, value)
            }
        };
        self.open = Some((part, hsv));
        if hsv.hex() != Self::current(part, cx) {
            Self::save(part, hsv.hex(), cx);
        }
        self.fill_fields(window, cx);
        cx.notify();
    }

    fn row(&self, part: Part, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let s = scheme(cx);
        let (name, description) = part.texts();
        let index = part as usize;
        let field = &self.fields[index];
        let is_open = self.open.is_some_and(|(open, _)| open == part);
        let focused = field.focus_handle(cx).is_focused(window);
        let color: Hsla = rgb(parse_color(&Self::current(part, cx)).unwrap_or(0)).into();
        let swatch = div()
            .id(("theme-color", index))
            .role(Role::Button)
            .aria_label(name)
            .aria_expanded(is_open)
            .size(px(34.))
            .flex_none()
            .rounded_full()
            .bg(color)
            .border_2()
            .border_color(if is_open { s.text } else { s.control_hover })
            .hover(move |style| style.border_color(s.text_muted))
            .focus_visible(move |style| style.border_color(s.text))
            .cursor_pointer()
            .tab_index(0)
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(part, cx)))
            .test_support();
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .min_h(px(40.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(px(14.)).line_height(px(20.)).child(name))
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(s.text_muted)
                            .child(description),
                    ),
            )
            .child(
                div()
                    .w(px(110.))
                    .px(px(4.))
                    .rounded(px(10.))
                    .bg(s.control)
                    .border_1()
                    .border_color(if focused {
                        s.text_muted
                    } else {
                        transparent_black()
                    })
                    .child(input(field).aria_label(name)),
            )
            .child(swatch)
    }

    fn picker(&self, hsv: Hsv, cx: &mut Context<Self>) -> Div {
        let hold = |held: Held| {
            cx.listener(move |this: &mut Self, event: &MouseDownEvent, window, cx| {
                this.held = Some(held);
                this.pick(event.position, window, cx);
            })
        };
        div()
            .self_end()
            .w(px(WIDTH))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .id("color-square")
                    .cursor_crosshair()
                    .on_mouse_down(MouseButton::Left, hold(Held::Square))
                    .child(square(hsv, self.square.clone()))
                    .test_support(),
            )
            .child(
                div()
                    .id("color-bar")
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, hold(Held::Bar))
                    .child(bar(hsv, self.bar.clone()))
                    .test_support(),
            )
            .child(self.follow_mouse(cx))
    }

    /// Dragging goes on outside of the picker.
    fn follow_mouse(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        let is_held = self.held.is_some();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                if !is_held {
                    return;
                }
                let moved = this.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let _ = moved.update(cx, |this, cx| {
                        if event.pressed_button == Some(MouseButton::Left) {
                            this.pick(event.position, window, cx);
                        } else {
                            this.held = None;
                        }
                    });
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = this.update(cx, |this, _| this.held = None);
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }
}

fn fade(angle: f32, from: Hsla, to: Hsla) -> Background {
    linear_gradient(
        angle,
        linear_color_stop(from, 0.),
        linear_color_stop(to, 1.),
    )
}

/// The mark on the chosen colour. It can be seen on all of them.
fn mark(at: Point<Pixels>, color: Hsla, window: &mut Window) {
    let circle = |radius: f32, color: Hsla| {
        let corner = at - point(px(radius), px(radius));
        fill(
            Bounds::new(corner, size(px(radius * 2.), px(radius * 2.))),
            color,
        )
        .corner_radii(px(radius))
    };
    window.paint_quad(circle(9., black()));
    window.paint_quad(circle(8., white()));
    window.paint_quad(circle(6., color));
}

fn square(hsv: Hsv, area: Area) -> impl IntoElement {
    canvas(
        move |bounds, _, _| area.set(bounds),
        move |bounds, _, window, _| {
            let radius = px(10.);
            let pure = Hsla::from(Hsv(hsv.0, 1., 1.).color());
            for shade in [
                fade(90., white(), pure),
                fade(180., black().opacity(0.), black()),
            ] {
                window.paint_quad(fill(bounds, shade).corner_radii(radius));
            }
            let at =
                bounds.origin + point(bounds.size.width * hsv.1, bounds.size.height * (1. - hsv.2));
            mark(at, hsv.color().into(), window);
        },
    )
    .w_full()
    .h(px(SQUARE_HEIGHT))
}

fn bar(hsv: Hsv, area: Area) -> impl IntoElement {
    canvas(
        move |bounds, _, _| area.set(bounds),
        move |bounds, _, window, _| {
            let part = bounds.size.width / 6.;
            let hue = |index: usize| Hsla::from(Hsv(index as f32 / 6., 1., 1.).color());
            for index in 0..6 {
                let left = bounds.left() + part * index as f32;
                let piece = Bounds::new(
                    point(left, bounds.top()),
                    size(part + px(0.5), bounds.size.height),
                );
                let radius = |is_end: bool| if is_end { px(BAR_HEIGHT / 2.) } else { px(0.) };
                let (first, last) = (radius(index == 0), radius(index == 5));
                window.paint_quad(
                    fill(piece, fade(90., hue(index), hue(index + 1))).corner_radii(Corners {
                        top_left: first,
                        bottom_left: first,
                        top_right: last,
                        bottom_right: last,
                    }),
                );
            }
            let at = point(
                bounds.left() + bounds.size.width * hsv.0,
                bounds.top() + bounds.size.height / 2.,
            );
            mark(at, Hsv(hsv.0, 1., 1.).color().into(), window);
        },
    )
    .w_full()
    .h(px(BAR_HEIGHT))
}

impl Render for ColorSettings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Resetting the settings or another running copy of the app may have changed them.
        let is_typing = |field: &Entity<InputState>| field.focus_handle(cx).is_focused(window);
        if !self.fields.iter().any(is_typing) {
            self.fill_fields(window, cx);
        }
        if let Some((part, hsv)) = self.open {
            let current = Self::current(part, cx);
            if hsv.hex() != current {
                self.open = Some((part, Hsv::from_hex(&current)));
            }
        }
        let mut rows = Vec::new();
        for part in Part::ALL {
            rows.push(self.row(part, window, cx));
            if let Some((_, hsv)) = self.open.filter(|(open, _)| *open == part) {
                rows.push(self.picker(hsv, cx));
            }
        }
        div().flex().flex_col().gap(px(12.)).children(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::{Hsv, typed_color};

    #[test]
    fn colors_survive_the_picker() {
        for hex in [
            "#000000", "#FFFFFF", "#7FB4FF", "#FF0000", "#12AB34", "#808080", "#C03AE1",
        ] {
            assert_eq!(Hsv::from_hex(hex).hex(), hex);
        }
    }

    #[test]
    fn typed_colors() {
        assert_eq!(typed_color(" 7fb4ff ").as_deref(), Some("#7FB4FF"));
        assert_eq!(typed_color("#7fb4ff").as_deref(), Some("#7FB4FF"));
        for wrong in ["", "#7fb4f", "#7fb4fff", "#+12345", "červená"] {
            assert_eq!(typed_color(wrong), None);
        }
    }
}
