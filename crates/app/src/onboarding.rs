//! First start: who you are, then a walk along the navigation rail.

use crate::{
    motion::{animate, appear, rise},
    settings::{choose_picture, clean_name, limit_name},
    shell::{Go, Page, go, notify, title_bar},
    store::{Store, store},
    theme::scheme,
    ui::{Button, Kind, avatar, field, hold_focus, input, title},
};
use gpui_kit::{
    component::{
        FocusTrapElement,
        input::{InputEvent, InputState},
        window_corner_radii,
    },
    prelude::*,
    *,
};
use trackcast_core::i18n::{describe, t, tf};

const TOUR: [Page; 4] = Page::ALL;

fn explain(page: Page) -> &'static str {
    match page {
        Page::Home => {
            t("Your projects and your dubbings wait here, so you can pick up where you left off.")
        }
        Page::Editor => t(
            "Turn a video into a dub pack. Drag on the timeline to mark a line, choose who says it and type what they say.",
        ),
        Page::Studio => t(
            "Bring a pack, choose who you are and record your lines. Friends with the same file can join you, with one of you as the server.",
        ),
        Page::Settings => t("Your name, language, theme, sound and more. There are no accounts."),
    }
}

pub struct Onboarding {
    name: Entity<InputState>,
    /// `None` until the profile is filled in, then the stop on the tour.
    stop: Option<usize>,
    /// Keeps the keyboard away from the page behind.
    focus: FocusHandle,
    _changes: Subscription,
}

impl Onboarding {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let current = store(cx).profile.name.clone();
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t("What should people call you?"))
                .default_value(current)
        });
        window.focus(&name.focus_handle(cx), cx);
        let _changes = cx.subscribe_in(&name, window, |this, name, event, window, cx| {
            limit_name(name, window, cx);
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.start_tour(cx);
            }
            cx.notify();
        });
        Self {
            name,
            stop: None,
            focus: cx.focus_handle(),
            _changes,
        }
    }

    fn start_tour(&mut self, cx: &mut Context<Self>) {
        let name = clean_name(&self.name.read(cx).value());
        if name.is_empty() {
            return;
        }
        cx.global_mut::<Store>().profile.name = name;
        self.show(0, cx);
    }

    fn show(&mut self, stop: usize, cx: &mut Context<Self>) {
        if let Some(page) = TOUR.get(stop) {
            self.stop = Some(stop);
            go(Go::Page(*page), cx);
        } else {
            self.finish(cx);
        }
        cx.notify();
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        let store = cx.global_mut::<Store>();
        store.profile.onboarded = true;
        if let Err(error) = store.save_profile() {
            notify(
                tf("Could not save your profile: {}", &[&describe(&error)]),
                cx,
            );
        }
        go(Go::Welcomed, cx);
    }

    fn profile(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let s = scheme(cx);
        let name = clean_name(&self.name.read(cx).value());
        let focused = self.name.focus_handle(cx).is_focused(window);
        let shown = appear("welcome-shown", window, cx);
        let radii = window_corner_radii(window, cx);
        let card = div()
            .w(px(520.))
            .p(px(28.))
            .flex()
            .flex_col()
            .gap(px(18.))
            .rounded(px(18.))
            .bg(s.panel)
            .border_1()
            .border_color(s.line)
            .child(title(t("Welcome to Trackcast"), 26.))
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .text_color(s.text_secondary)
                    .child(t("Make dubs, alone or with friends. First, choose a name and a picture. They stay on this computer.")),
            )
            .child(div().h(px(1.)).bg(s.line))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(18.))
                    .child(avatar(&name, store(cx).profile.picture.clone(), 84., cx))
                    .child(
                        Button::new("picture", t("Choose picture"), Kind::Glass)
                            .icon("add_a_photo")
                            .on_click(|_, window, cx| choose_picture(window, cx)),
                    ),
            )
            .child(field(t("Name"), focused, input(&self.name), cx))
            .child(
                div().flex().justify_end().child(
                    Button::new("continue", t("Continue"), Kind::Accent)
                        .disabled(name.is_empty())
                        .on_click(cx.listener(|this, _, _, cx| this.start_tour(cx))),
                ),
            );
        div()
            .size_full()
            .rounded_tl(radii.top_left)
            .rounded_tr(radii.top_right)
            .rounded_bl(radii.bottom_left)
            .rounded_br(radii.bottom_right)
            .bg(s.base)
            .flex()
            .flex_col()
            // The window can be moved and closed during the introduction too.
            .child(div().id("welcome-top").child(title_bar()))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(rise(card, shown)),
            )
    }

    fn tour(&self, stop: usize, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let s = scheme(cx);
        let page = TOUR[stop];
        let last = stop + 1 == TOUR.len();
        let shown = appear("tour-shown", window, cx);
        // Glides along the sidebar from one item to the next.
        let place = animate("tour-place", stop as f32, window, cx);
        let sidebar = if store(cx).settings.sidebar_collapsed {
            60.
        } else {
            200.
        };
        let card = div()
            .absolute()
            .left(px(sidebar + 12.))
            .top(px(58. + 42. * place))
            .w(px(360.))
            .p(px(20.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .rounded(px(18.))
            .shadow_lg()
            .bg(s.raised)
            .border_1()
            .border_color(s.line)
            .opacity(shown)
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(s.text_muted)
                    .child(tf("{} of {}", &[&(stop + 1), &TOUR.len()])),
            )
            .child(title(page.name(), 20.))
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .text_color(s.text_secondary)
                    .child(explain(page)),
            )
            .child(
                div()
                    .pt(px(6.))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .when(!last, |this| {
                        this.child(
                            Button::new("skip", t("Skip"), Kind::Ghost)
                                .on_click(cx.listener(|this, _, _, cx| this.finish(cx))),
                        )
                    })
                    .child(
                        Button::new(
                            "next-stop",
                            if last { t("Get started") } else { t("Next") },
                            Kind::Accent,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.show(stop + 1, cx))),
                    ),
            );
        div()
            .size_full()
            // Leaves the sidebar clear: its selected item is what is being explained.
            .child(
                div()
                    .absolute()
                    .left(px(sidebar))
                    .top(px(38.))
                    .right(px(8.))
                    .bottom(px(8.))
                    .rounded(px(18.))
                    .bg(black().opacity(0.55 * shown)),
            )
            // The window's own title bar is covered.
            .child(
                div()
                    .id("tour-top")
                    .absolute()
                    .top_0()
                    .left(px(sidebar))
                    .right_0()
                    .child(title_bar()),
            )
            .child(card)
    }
}

impl Render for Onboarding {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.stop {
            None => self.profile(window, cx),
            Some(stop) => self.tour(stop, window, cx),
        };
        hold_focus(&self.focus, window);
        deferred(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .child(content)
                .focus_trap("welcome", &self.focus),
        )
        .with_priority(1)
    }
}
