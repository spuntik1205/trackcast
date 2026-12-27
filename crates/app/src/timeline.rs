//! Timeline geometry and painting. The editor owns the data and handles the mouse.

use crate::theme::{FONT, Scheme, character_color, outline, readable_on, scheme};
use gpui_kit::*;
use std::{cell::Cell, rc::Rc};
use trackcast_core::{Project, media::PEAK_RATE};

pub const ROW: f32 = 36.;
pub const RULER: f32 = 24.;
pub const WAVE: f32 = 44.;
const MAX_PX_PER_SECOND: f64 = 400.;

/// Where a canvas was last painted, for turning mouse positions into times.
pub type Area = Rc<Cell<Bounds<Pixels>>>;

/// Which part of the video is visible.
#[derive(Clone, Copy)]
pub struct Range {
    pub start_ms: f64,
    pub zoom: f64,
    pub duration_ms: f64,
}

impl Range {
    pub fn new(duration_ms: u64) -> Self {
        Self {
            start_ms: 0.,
            zoom: 1.,
            duration_ms: duration_ms.max(1) as f64,
        }
    }

    pub fn px_per_ms(&self, width: Pixels) -> f64 {
        (f64::from(width).max(1.) / self.duration_ms) * self.zoom
    }

    pub fn visible_ms(&self) -> f64 {
        self.duration_ms / self.zoom
    }

    pub fn x(&self, ms: f64, area: Bounds<Pixels>) -> Pixels {
        area.left() + px(((ms - self.start_ms) * self.px_per_ms(area.size.width)) as f32)
    }

    pub fn ms(&self, x: Pixels, area: Bounds<Pixels>) -> f64 {
        let ms = self.start_ms + f64::from(x - area.left()) / self.px_per_ms(area.size.width);
        ms.clamp(0., self.duration_ms)
    }

    pub fn scroll_to(&mut self, start_ms: f64) {
        // Rounding can make the visible part a hair longer than the whole.
        let latest = (self.duration_ms - self.visible_ms()).max(0.);
        self.start_ms = start_ms.clamp(0., latest);
    }

    /// Zooms so that `anchor_ms` stays where it is on screen.
    pub fn zoom_by(&mut self, factor: f64, anchor_ms: f64, width: Pixels) {
        let max = MAX_PX_PER_SECOND / 1000. * self.duration_ms / f64::from(width).max(1.);
        let before = self.zoom;
        self.zoom = (self.zoom * factor).clamp(1., max.max(1.));
        let offset = (anchor_ms - self.start_ms) * before / self.zoom;
        self.scroll_to(anchor_ms - offset);
    }

    pub fn shows(&self, ms: f64) -> bool {
        (self.start_ms..=self.start_ms + self.visible_ms()).contains(&ms)
    }

    /// The page that starts just before `ms`.
    pub fn turned_to(mut self, ms: f64) -> Self {
        self.scroll_to(ms - self.visible_ms() * 0.05);
        self
    }

    /// Part of the way from this range to `to`. Whatever stays in place on screen
    /// between the two also stays in place on the way.
    pub fn towards(self, to: Self, t: f32) -> Self {
        let t = t as f64;
        let zoom = self.zoom * (to.zoom / self.zoom).powf(t);
        let (first, last) = (self.visible_ms(), to.visible_ms());
        let part = if (first - last).abs() < 1. {
            t
        } else {
            (first - self.duration_ms / zoom) / (first - last)
        };
        Self {
            start_ms: self.start_ms + (to.start_ms - self.start_ms) * part,
            zoom,
            ..to
        }
    }
}

fn label(text: String, size: f32, color: Hsla, window: &Window) -> ShapedLine {
    let run = TextRun {
        len: text.len(),
        font: font(FONT),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(text.into(), px(size), &[run], None)
}

fn tick_step(px_per_ms: f64) -> u64 {
    const STEPS: [u64; 11] = [
        500, 1000, 2000, 5000, 10_000, 15_000, 30_000, 60_000, 120_000, 300_000, 600_000,
    ];
    const LONGEST: u64 = 1_800_000;
    STEPS
        .into_iter()
        .find(|step| *step as f64 * px_per_ms >= 70.)
        // A file may claim any length; the number of lines has to stay small.
        .unwrap_or_else(|| LONGEST * (70. / px_per_ms / LONGEST as f64).ceil().max(1.) as u64)
}

fn grid(range: Range, area: Bounds<Pixels>) -> impl Iterator<Item = (u64, Pixels)> {
    let step = tick_step(range.px_per_ms(area.size.width));
    let first = (range.start_ms as u64).div_ceil(step);
    let last = (range.start_ms + range.visible_ms()) as u64 / step;
    (first..=last).map(move |i| (i * step, range.x((i * step) as f64, area)))
}

fn vertical(x: Pixels, area: Bounds<Pixels>, width: f32) -> Bounds<Pixels> {
    Bounds::new(point(x, area.top()), size(px(width), area.size.height))
}

fn playhead(range: Range, ms: u64, area: Bounds<Pixels>, s: &Scheme, window: &mut Window) {
    let x = range.x(ms as f64, area);
    if x >= area.left() && x <= area.right() {
        window.paint_quad(fill(vertical(x - px(1.), area, 2.), s.text));
    }
}

pub fn ruler(range: Range, position_ms: u64, peaks: Rc<Vec<u8>>, area: Area) -> impl IntoElement {
    canvas(
        move |bounds, _, _| area.set(bounds),
        move |bounds, _, window, cx| {
            let s = scheme(cx);
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                for (ms, x) in grid(range, bounds) {
                    let (minutes, seconds) = (ms / 60_000, ms / 1000 % 60);
                    let mut text = format!("{minutes:02}:{seconds:02}");
                    if ms % 1000 != 0 {
                        text.push_str(".5");
                    }
                    window.paint_quad(fill(vertical(x, bounds, 1.), s.line));
                    let line = label(text, 11., s.text_muted, window);
                    let at = point(x + px(4.), bounds.top() + px(4.));
                    let _ = line.paint(at, px(16.), TextAlign::Left, None, window, cx);
                }

                let middle = bounds.top() + px(RULER + WAVE / 2.);
                let step = 2.;
                let loudest = peaks.iter().copied().max().unwrap_or(0).max(16) as f32;
                let columns = (f32::from(bounds.size.width) / step) as usize;
                for column in 0..columns {
                    let left = bounds.left() + px(column as f32 * step);
                    let peak_at = |x| (range.ms(x, bounds) * PEAK_RATE as f64 / 1000.) as usize;
                    let from = peak_at(left);
                    let to = peak_at(left + px(step)).max(from + 1);
                    let Some(part) = peaks.get(from..to.min(peaks.len())) else {
                        break;
                    };
                    let peak = part.iter().copied().max().unwrap_or(0) as f32 / loudest;
                    let height = (peak * (WAVE - 6.)).max(1.);
                    window.paint_quad(fill(
                        Bounds::new(
                            point(left, middle - px(height / 2.)),
                            size(px(step - 0.5), px(height)),
                        ),
                        s.text_muted,
                    ));
                }

                playhead(range, position_ms, bounds, &s, window);
                let x = range.x(position_ms as f64, bounds);
                let handle = Bounds::new(point(x - px(6.), bounds.top()), size(px(12.), px(12.)));
                window.paint_quad(fill(handle, s.text).corner_radii(px(6.)));
            });
        },
    )
    .w_full()
    .h(px(RULER + WAVE))
}

struct Block {
    row: usize,
    start_ms: u64,
    end_ms: u64,
    color: Hsla,
    selected: bool,
    text: Option<String>,
}

pub fn lanes(
    project: &Project,
    selected: Option<u32>,
    range: Range,
    position_ms: u64,
    area: Area,
    cx: &App,
) -> impl IntoElement + use<> {
    let scale = range.px_per_ms(area.get().size.width);
    let end_ms = range.start_ms + range.visible_ms();
    let rows = project.characters.len();
    let blocks: Vec<Block> = project
        .clips
        .iter()
        .filter(|c| c.end_ms as f64 >= range.start_ms && c.start_ms as f64 <= end_ms)
        .filter_map(|clip| {
            let row = project
                .characters
                .iter()
                .position(|c| c.id == clip.character)?;
            // Text only fits once the timeline is zoomed in.
            let is_wide = (clip.end_ms - clip.start_ms) as f64 * scale > 48.;
            Some(Block {
                row,
                start_ms: clip.start_ms,
                end_ms: clip.end_ms,
                color: character_color(&project.characters[row].color, cx),
                selected: selected == Some(clip.id),
                text: is_wide.then(|| clip.text.replace('\n', " ")),
            })
        })
        .collect();
    canvas(
        move |bounds, _, _| area.set(bounds),
        move |bounds, _, window, cx| {
            let s = scheme(cx);
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                for row in 0..rows {
                    let top = bounds.top() + px(ROW * (row + 1) as f32 - 1.);
                    window.paint_quad(fill(
                        Bounds::new(point(bounds.left(), top), size(bounds.size.width, px(1.))),
                        s.line,
                    ));
                }
                for (_, x) in grid(range, bounds) {
                    let line = vertical(x, bounds, 1.);
                    window.paint_quad(fill(line, s.line));
                }
                for block in blocks {
                    let left = range.x(block.start_ms as f64, bounds);
                    let right = range.x(block.end_ms as f64, bounds);
                    let top = bounds.top() + px(ROW * block.row as f32 + 4.);
                    let frame = Bounds::new(
                        point(left, top),
                        size((right - left).max(px(3.)), px(ROW - 9.)),
                    );
                    let radius = px(6.).min(frame.size.width / 2.);
                    let mut quad = fill(frame, block.color).corner_radii(radius);
                    if block.selected {
                        quad = quad.border_widths(px(2.)).border_color(s.text);
                    } else if let Some(line) = outline(block.color, cx) {
                        quad = quad.border_widths(px(1.)).border_color(line);
                    }
                    window.paint_quad(quad);
                    if let Some(text) = block.text {
                        let inner = Bounds::new(
                            frame.origin + point(px(6.), px(0.)),
                            size(frame.size.width - px(12.), frame.size.height),
                        );
                        let line = label(text, 12., readable_on(block.color), window);
                        window.with_content_mask(Some(ContentMask { bounds: inner }), |window| {
                            let at = inner.origin + point(px(0.), px(5.));
                            let _ = line.paint(at, px(16.), TextAlign::Left, None, window, cx);
                        });
                    }
                }
                playhead(range, position_ms, bounds, &s, window);
            });
        },
    )
    .w_full()
    .h(px(ROW * rows as f32))
}

pub fn scrollbar(range: Range, area: Area) -> impl IntoElement {
    canvas(
        move |bounds, _, _| area.set(bounds),
        move |bounds, _, window, cx| {
            let s = scheme(cx);
            let width = f64::from(bounds.size.width);
            let left = range.start_ms / range.duration_ms * width;
            let thumb = Bounds::new(
                bounds.origin + point(px(left as f32), px(3.)),
                size(px((width / range.zoom).max(24.) as f32), px(6.)),
            );
            let color = if range.zoom > 1. {
                s.text_muted
            } else {
                s.control_hover
            };
            window.paint_quad(fill(thumb, color).corner_radii(px(3.)));
        },
    )
    .w_full()
    .h(px(12.))
}

#[cfg(test)]
mod tests {
    // Not a glob: `gpui_kit::test` would replace the standard `#[test]`.
    use super::{MAX_PX_PER_SECOND, Range, grid};
    use gpui_kit::{Bounds, Pixels, point, px, size};

    fn area() -> Bounds<Pixels> {
        Bounds::new(point(px(100.), px(0.)), size(px(1000.), px(100.)))
    }

    #[test]
    fn positions_round_trip() {
        let mut range = Range::new(100_000);
        range.zoom_by(4., 50_000., px(1000.));
        let x = range.x(51_000., area());
        assert!((range.ms(x, area()) - 51_000.).abs() < 1.);
    }

    #[test]
    fn gliding_keeps_the_anchor_still() {
        let from = Range::new(100_000);
        let mut to = from;
        to.zoom_by(5., 40_000., px(1000.));
        let still = from.x(40_000., area());
        for step in 0..=10 {
            let between = from.towards(to, step as f32 / 10.);
            assert!((between.x(40_000., area()) - still).abs() < px(0.5));
        }
        let paged = to.turned_to(80_000.);
        assert!(!to.shows(80_000.) && paged.shows(80_000.));
        assert_eq!(to.towards(paged, 1.).start_ms, paged.start_ms);
    }

    #[test]
    fn scrolling_survives_rounding() {
        let mut range = Range::new(60_000);
        range.zoom = 0.9999999999999999;
        range.scroll_to(500.);
        assert_eq!(range.start_ms, 0.);
    }

    #[test]
    fn long_videos_have_few_lines() {
        for duration in [1, 60_000, 7_200_000, 1 << 50] {
            assert!(grid(Range::new(duration), area()).count() < 30);
        }
    }

    #[test]
    fn zoom_keeps_anchor_and_stays_in_bounds() {
        let mut range = Range::new(100_000);
        let before = range.x(30_000., area());
        range.zoom_by(3., 30_000., px(1000.));
        assert!((range.x(30_000., area()) - before).abs() < px(0.1));
        range.zoom_by(0.0001, 99_000., px(1000.));
        assert_eq!((range.zoom, range.start_ms), (1., 0.));
        range.zoom_by(1e9, 0., px(1000.));
        assert!(range.px_per_ms(px(1000.)) <= MAX_PX_PER_SECOND / 1000. + 1e-9);
    }
}
