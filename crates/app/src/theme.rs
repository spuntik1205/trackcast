//! Black and white, unless the user has chosen colours. Otherwise only the characters'
//! tracks have any.

use crate::store::{ThemeChoice, ThemeColors, store};
use gpui_kit::{component::Theme, *};
use trackcast_core::{pack::parse_color, project::PALETTE};

pub const FONT: &str = "Noto Sans";
/// For titles.
pub const MONO: &str = "JetBrains Mono";
/// Corner radius of the window itself, where the app draws it.
pub const WINDOW_RADIUS: f32 = 16.;

#[derive(Clone, Copy)]
pub struct Scheme {
    /// Behind everything.
    pub base: Hsla,
    /// The page.
    pub sheet: Hsla,
    /// Groups on the page.
    pub panel: Hsla,
    /// Menus, dialogs and messages, above the page.
    pub raised: Hsla,
    pub control: Hsla,
    pub control_hover: Hsla,
    pub line: Hsla,
    pub text: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    /// The main action and whatever is switched on.
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub on_accent: Hsla,
}

impl Global for Scheme {}

fn gray(level: u8) -> Hsla {
    hsla(0., 0., level as f32 / 255., 1.)
}

fn on_black() -> Scheme {
    Scheme {
        base: black(),
        sheet: gray(16),
        panel: gray(25),
        raised: gray(34),
        control: white().opacity(0.09),
        control_hover: white().opacity(0.17),
        line: white().opacity(0.09),
        text: white(),
        text_secondary: white().opacity(0.72),
        text_muted: white().opacity(0.56),
        accent: white(),
        accent_hover: gray(218),
        on_accent: black(),
    }
}

fn on_white() -> Scheme {
    Scheme {
        base: white(),
        sheet: gray(243),
        panel: white(),
        raised: white(),
        control: black().opacity(0.07),
        control_hover: black().opacity(0.14),
        line: black().opacity(0.11),
        text: black(),
        text_secondary: black().opacity(0.74),
        text_muted: black().opacity(0.60),
        accent: black(),
        accent_hover: gray(52),
        on_accent: white(),
    }
}

/// Makes a whole scheme from the user's colours. Whatever could not be seen is replaced.
fn custom(colors: &ThemeColors) -> Scheme {
    let color = |hex: &str, other: u32| Hsla::from(rgb(parse_color(hex).unwrap_or(other)));
    let base = color(&colors.background, 0);
    let plain = readable_on(base);
    // Towards the text, as in the black theme. Colours in the middle have no contrast to
    // spare for that, so they go the other way.
    let towards = if contrast(mix(base, plain, 0.135), plain) >= 4.5 {
        plain
    } else {
        readable_on(plain)
    };
    let step = |amount: f32| mix(base, towards, amount);
    let raised = step(0.135);
    let wanted = color(&colors.text, 0xFFFFFF);
    let is_clear = |behind| contrast(wanted, behind) >= 4.5;
    let text = if is_clear(base) && is_clear(raised) {
        wanted
    } else {
        plain
    };
    let panel = step(0.098);
    let wanted = color(&colors.accent, 0xFFFFFF);
    let accent = if contrast(wanted, panel) >= 1.5 {
        wanted
    } else {
        text
    };
    Scheme {
        base,
        sheet: step(0.063),
        panel,
        raised,
        control: text.opacity(0.09),
        control_hover: text.opacity(0.17),
        line: text.opacity(0.11),
        text,
        text_secondary: text.opacity(0.78),
        text_muted: text.opacity(0.64),
        accent,
        accent_hover: mix(accent, base, 0.15),
        on_accent: readable_on(accent),
    }
}

/// From 1, the same, to 21, black on white.
fn contrast(a: Hsla, b: Hsla) -> f32 {
    let light = |color: Hsla| {
        let c = Rgba::from(color);
        let linear = |v: f32| match v <= 0.04045 {
            true => v / 12.92,
            false => ((v + 0.055) / 1.055).powf(2.4),
        };
        0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b) + 0.05
    };
    let (a, b) = (light(a), light(b));
    a.max(b) / a.min(b)
}

pub fn scheme(cx: &App) -> Scheme {
    *cx.global::<Scheme>()
}

pub fn mix(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let (a, b) = (Rgba::from(a), Rgba::from(b));
    let at = |a: f32, b: f32| a + (b - a) * t;
    Rgba {
        r: at(a.r, b.r),
        g: at(a.g, b.g),
        b: at(a.b, b.b),
        a: at(a.a, b.a),
    }
    .into()
}

/// Black or white, whichever can be read better on `background`.
pub fn readable_on(background: Hsla) -> Hsla {
    if contrast(background, black()) > contrast(background, white()) {
        black()
    } else {
        white()
    }
}

/// A character's colour, or a shade of gray if colours are switched off.
pub fn character_color(hex: &str, cx: &App) -> Hsla {
    let color: Hsla = rgb(parse_color(hex).unwrap_or(0x999999)).into();
    if store(cx).settings.colored_characters {
        color
    } else {
        gray_for(hex, color)
    }
}

/// For what would hardly be seen on a panel in the user's colours.
pub fn outline(color: Hsla, cx: &App) -> Option<Hsla> {
    let s = scheme(cx);
    is_faint(color, &s).then_some(s.text_muted)
}

fn is_faint(color: Hsla, s: &Scheme) -> bool {
    contrast(color, s.panel) < 1.4
}

/// Our own colours are spread evenly, with neighbours far apart. Others go by hue.
/// All differ from the selected row they may be on, in both themes.
fn gray_for(hex: &str, color: Hsla) -> Hsla {
    let place = PALETTE.iter().position(|p| p.eq_ignore_ascii_case(hex));
    let last = (PALETTE.len() - 1) as f32;
    let level = place.map_or(color.h, |i| (i * 3 % PALETTE.len()) as f32 / last);
    hsla(0., 0., 0.38 + level * 0.36, 1.)
}

pub fn apply(appearance: WindowAppearance, cx: &mut App) {
    let settings = &store(cx).settings;
    let s = match (settings.theme, appearance) {
        (ThemeChoice::Custom, _) => custom(&settings.theme_colors),
        (ThemeChoice::White, _)
        | (ThemeChoice::System, WindowAppearance::Light | WindowAppearance::VibrantLight) => {
            on_white()
        }
        _ => on_black(),
    };
    let is_light = readable_on(s.base) == black();
    cx.set_global(s);
    // Text inputs, sliders and window buttons come from gpui-component.
    let mode = if is_light {
        WindowAppearance::Light
    } else {
        WindowAppearance::Dark
    };
    Theme::change(mode, None, cx);
    Theme::update(cx, |theme| {
        theme.font_family = FONT.into();
        theme.font_size = px(16.);
        theme.window_radius = px(WINDOW_RADIUS);
        theme.focus_ring = false;
        let colors = &mut theme.colors;
        colors.background = s.base;
        colors.foreground = s.text;
        colors.muted_foreground = s.text_muted;
        colors.primary = s.accent;
        colors.primary_foreground = s.on_accent;
        colors.caret = s.text;
        colors.selection = s.text.opacity(0.25);
        colors.popover = s.raised;
        colors.popover_foreground = s.text;
        colors.accent = s.control;
        colors.accent_foreground = s.text;
        colors.secondary_foreground = s.text;
        colors.secondary_hover = s.control;
        colors.secondary_active = s.control_hover;
        colors.danger = s.control_hover;
        colors.danger_active = s.control;
        colors.danger_foreground = s.text;
        colors.border = s.line;
        colors.window_border = s.line;
        colors.input = s.line;
        colors.ring = s.text;
        colors.slider_bar = s.accent;
        colors.slider_thumb = s.accent;
        colors.title_bar = s.base;
        colors.title_bar_border = transparent_black();
        colors.scrollbar_thumb = s.text.opacity(0.22);
        colors.scrollbar_thumb_hover = s.text.opacity(0.4);
    });
    cx.refresh_windows();
}

#[cfg(test)]
mod tests {
    use super::{
        Hsla, PALETTE, ThemeColors, contrast, custom, gray_for, is_faint, mix, on_black, on_white,
        parse_color, readable_on, rgb,
    };

    #[test]
    fn any_colors_can_be_read() {
        let steps = ["00", "40", "80", "C0", "FF"];
        let mut all = Vec::new();
        for r in steps {
            for g in steps {
                all.extend(steps.map(|b| format!("#{r}{g}{b}")));
            }
        }
        for background in &all {
            for other in &all {
                let s = custom(&ThemeColors {
                    background: background.clone(),
                    accent: other.clone(),
                    text: other.clone(),
                });
                for behind in [s.base, s.sheet, s.panel, s.raised] {
                    assert!(contrast(s.text, behind) >= 4., "{other} on {background}");
                    let muted = mix(behind, s.text.opacity(1.), 0.64);
                    assert!(contrast(muted, behind) >= 2.2, "{other} on {background}");
                }
                assert!(
                    contrast(s.accent, s.panel) >= 1.5,
                    "{other} on {background}"
                );
                assert!(contrast(s.accent, s.on_accent) >= 4., "{other}");
            }
        }
        let broken = ThemeColors {
            background: "red".into(),
            accent: String::new(),
            text: "#12".into(),
        };
        assert_eq!(custom(&broken).base, rgb(0).into());
    }

    #[test]
    fn names_can_be_read_on_every_character() {
        let mut grays = Vec::new();
        for hex in PALETTE {
            let color: Hsla = rgb(parse_color(hex).unwrap()).into();
            let gray = gray_for(hex, color);
            for s in [on_black(), on_white()] {
                assert!(!is_faint(color, &s) && !is_faint(gray, &s), "{hex}");
            }
            assert!(contrast(color, readable_on(color)) >= 4.5, "{hex}");
            assert!(contrast(gray, readable_on(gray)) >= 4.5, "gray for {hex}");
            // Rows that are selected: `control_hover` on `panel`, in black and in white.
            for row in [64., 219.] {
                assert!((gray.l - row / 255.).abs() > 0.1, "row under {hex}");
            }
            grays.push(gray.l);
        }
        grays.sort_by(f32::total_cmp);
        assert!(grays.windows(2).all(|pair| pair[1] - pair[0] > 0.039));
    }
}
