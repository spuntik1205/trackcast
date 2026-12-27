//! Small transitions. All of them are over in a fifth of a second, and all of them
//! stop when animations are off here or in the system's accessibility settings.

use crate::store::store;
use gpui_kit::*;
use std::time::{Duration, Instant};

pub const DURATION: Duration = Duration::from_millis(220);

struct Tween {
    from: f32,
    to: f32,
    start: Instant,
}

impl Tween {
    fn progress(&self) -> f32 {
        let passed = self.start.elapsed().as_secs_f32();
        (passed / DURATION.as_secs_f32()).min(1.)
    }

    fn value(&self) -> f32 {
        self.from + (self.to - self.from) * ease_out(self.progress())
    }
}

pub fn ease_out(t: f32) -> f32 {
    1. - (1. - t.clamp(0., 1.)).powi(3)
}

pub fn enabled(cx: &App) -> bool {
    store(cx).settings.animations && !cx.reduce_motion()
}

fn tween(
    key: ElementId,
    first: f32,
    target: f32,
    delay: Duration,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    let state = window.use_keyed_state(key, cx, |_, _| Tween {
        from: first,
        to: target,
        start: Instant::now() + delay,
    });
    if !enabled(cx) {
        state.update(cx, |tween, _| (tween.from, tween.to) = (target, target));
        return target;
    }
    let (value, moving) = state.update(cx, |tween, _| {
        let value = tween.value();
        if tween.to != target {
            *tween = Tween {
                from: value,
                to: target,
                start: Instant::now(),
            };
        }
        (value, tween.from != tween.to && tween.progress() < 1.)
    });
    if moving {
        window.request_animation_frame();
    }
    value
}

/// Follows `target`, moving there smoothly whenever it changes.
pub fn animate(key: impl Into<ElementId>, target: f32, window: &mut Window, cx: &mut App) -> f32 {
    tween(key.into(), target, target, Duration::ZERO, window, cx)
}

/// Goes from 0 to 1 when something with this key is first drawn.
pub fn appear(key: impl Into<ElementId>, window: &mut Window, cx: &mut App) -> f32 {
    tween(key.into(), 0., 1., Duration::ZERO, window, cx)
}

/// Like `appear`, for items of a list that come in one after the other.
pub fn appear_nth(
    key: impl Into<ElementId>,
    index: usize,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    let delay = Duration::from_millis(30 * index.min(10) as u64);
    tween(key.into(), 0., 1., delay, window, cx)
}

/// How much something is hovered, and the listener that keeps track of it.
pub fn hover(
    id: &ElementId,
    window: &mut Window,
    cx: &mut App,
) -> (f32, impl Fn(&bool, &mut Window, &mut App) + 'static) {
    let hovered = window.use_keyed_state(format!("{id}-hovered"), cx, |_, _| false);
    let target = if *hovered.read(cx) { 1. } else { 0. };
    let amount = animate(format!("{id}-hover"), target, window, cx);
    (
        amount,
        move |is_hovered: &bool, _: &mut Window, cx: &mut App| {
            hovered.update(cx, |hovered, cx| {
                *hovered = *is_hovered;
                cx.notify();
            });
        },
    )
}

/// Fades in while rising the last few pixels into place.
pub fn rise<E: Styled>(element: E, amount: f32) -> E {
    element
        .relative()
        .top(px((1. - amount) * 16.))
        .opacity(amount)
}

#[cfg(test)]
mod tests {
    use super::ease_out;

    #[test]
    fn easing_stays_in_range() {
        assert_eq!((ease_out(-1.), ease_out(0.)), (0., 0.));
        assert_eq!((ease_out(1.), ease_out(9.)), (1., 1.));
        assert!(ease_out(0.5) > 0.5);
    }
}
