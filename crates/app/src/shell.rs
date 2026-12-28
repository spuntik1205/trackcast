//! The window: a sidebar, the current page on a rounded sheet, and what floats above.

use crate::{
    editor::Editor,
    home::Home,
    motion::{animate, appear, hover, rise},
    onboarding::Onboarding,
    settings::SettingsPage,
    store::{Store, change_settings, store},
    studio::Studio,
    theme::{self, FONT, mix, readable_on, scheme},
    ui::{IconButton, Tooltip, avatar, icon},
};
use gpui_kit::{
    component::{TitleBar, window_corner_radii},
    prelude::*,
    *,
};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, time::Duration};
use trackcast_core::{
    i18n::{describe, t, tf},
    media,
};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Page {
    Home,
    Editor,
    Studio,
    Settings,
}

impl Page {
    pub const ALL: [Page; 4] = [Page::Home, Page::Editor, Page::Studio, Page::Settings];

    pub fn name(self) -> &'static str {
        match self {
            Page::Home => t("Home"),
            Page::Editor => t("Editor"),
            Page::Studio => t("Studio"),
            Page::Settings => t("Settings"),
        }
    }

    fn icon(self, selected: bool) -> &'static str {
        match (self, selected) {
            (Page::Home, false) => "home",
            (Page::Home, true) => "home_fill",
            (Page::Editor, false) => "movie_edit",
            (Page::Editor, true) => "movie_edit_fill",
            (Page::Studio, false) => "mic",
            (Page::Studio, true) => "mic_fill",
            (Page::Settings, false) => "settings",
            (Page::Settings, true) => "settings_fill",
        }
    }
}

#[derive(Clone)]
pub enum Go {
    Page(Page),
    /// A project in the library.
    Project(String),
    /// Any video or pack, to be edited.
    Edit(PathBuf),
    /// A pack, to be dubbed.
    Dub(PathBuf),
    /// Home, after deleting this project.
    Deleted(String),
    /// Home, after deleting the dubbing of this pack.
    DeletedDub(String),
    /// The part of the settings with the keyboard shortcuts.
    Shortcuts,
    Tutorial,
    /// Ends the tutorial.
    Welcomed,
    /// Closes the window, once a running task has cleaned up.
    Close,
}

struct Nav(WeakEntity<Shell>, AnyWindowHandle);
impl Global for Nav {}

/// Switches pages from anywhere, once the current event has been handled.
pub fn go(to: Go, cx: &mut App) {
    cx.defer(move |cx| {
        let Some(nav) = cx.try_global::<Nav>() else {
            return;
        };
        let (shell, window) = (nav.0.clone(), nav.1);
        let _ = window.update(cx, |_, window, cx| {
            shell.update(cx, |shell, cx| shell.go(to, window, cx))
        });
    });
}

#[derive(Default)]
pub struct Snackbar {
    message: Option<SharedString>,
    shown: usize,
}
impl Global for Snackbar {}

/// Shows a short message at the bottom of the window.
pub fn notify(message: impl Into<SharedString>, cx: &mut App) {
    let bar = cx.global_mut::<Snackbar>();
    bar.message = Some(message.into());
    bar.shown += 1;
    let shown = bar.shown;
    cx.refresh_windows();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_secs(6)).await;
        cx.update(|cx| {
            let bar = cx.global_mut::<Snackbar>();
            if bar.shown == shown {
                bar.message = None;
                cx.refresh_windows();
            }
        });
    })
    .detach();
}

/// Opens the system's file dialog and passes on what was chosen.
pub fn pick(
    prompt: &'static str,
    folders: bool,
    window: &Window,
    cx: &mut App,
    then: impl FnOnce(PathBuf, &mut Window, &mut App) + 'static,
) {
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: !folders,
        directories: folders,
        multiple: false,
        prompt: Some(prompt.into()),
    });
    window
        .spawn(cx, async move |cx| match picked.await {
            Ok(Ok(Some(paths))) => {
                if let Some(path) = paths.into_iter().next() {
                    let _ = cx.update(|window, cx| then(path, window, cx));
                }
            }
            Ok(Err(error)) => {
                let _ = cx.update(|_, cx| dialog_failed(&error, cx));
            }
            _ => {}
        })
        .detach();
}

pub fn dialog_failed(error: &anyhow::Error, cx: &mut App) {
    notify(
        tf(
            "The file dialog could not be opened: {}",
            &[&describe(error)],
        ),
        cx,
    );
}

/// The strip above the page, to move and close the window by. Whatever covers the window
/// needs one of its own.
pub fn title_bar() -> TitleBar {
    TitleBar::new()
        .on_close_window(|_, _, cx| go(Go::Close, cx))
        .h(px(38.))
        .bg(transparent_black())
}

/// Clicking this leaves the focus where it is, so that the editor's shortcuts go on working.
fn keep_focus(content: Div) -> Div {
    content.capture_any_mouse_down(|_, window, _| window.prevent_default())
}

pub struct Shell {
    page: Page,
    /// Counts page changes, so that each one is animated.
    visits: usize,
    home: Entity<Home>,
    editor: Entity<Editor>,
    studio: Entity<Studio>,
    settings: Entity<SettingsPage>,
    onboarding: Option<Entity<Onboarding>>,
    /// A file to open after the introduction.
    pending: Option<PathBuf>,
    _appearance: Subscription,
}

/// The logo that can be seen on the sidebar.
fn logo(cx: &App) -> &'static str {
    if readable_on(scheme(cx).base) == black() {
        "logo-dark.png"
    } else {
        "logo.png"
    }
}

impl Shell {
    pub fn new(file: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.set_global(Nav(cx.weak_entity(), window.window_handle()));
        theme::apply(window.appearance(), cx);
        let onboarding =
            (!store(cx).profile.onboarded).then(|| cx.new(|cx| Onboarding::new(window, cx)));
        let pending = match (file, &onboarding) {
            (Some(file), None) => {
                go(Go::Edit(file), cx);
                None
            }
            (file, _) => file,
        };
        cx.spawn(async move |_, cx| {
            let ffmpeg = cx.background_spawn(async { media::ffmpeg_info() }).await;
            if ffmpeg.is_none() {
                cx.update(|cx| {
                    notify(
                        t("FFmpeg was not found. Install it and restart Trackcast to work with videos."),
                        cx,
                    )
                });
            }
        })
        .detach();
        let editor = cx.new(|cx| Editor::new(window, cx));
        let weak = editor.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            weak.update(cx, |editor, cx| editor.may_close(cx))
                .unwrap_or(true)
        });
        let studio = cx.new(|cx| Studio::new(window, cx));
        // Closing the window lets go of the pages, so this holds on to them until the end.
        let pages = (editor.clone(), studio.clone());
        App::on_app_quit(cx, move |cx| {
            let (editor, studio) = &pages;
            if !editor.update(cx, |editor, cx| editor.may_close(cx)) {
                // Quit from outside, with no window to wait in: the task needs a moment
                // to stop ffmpeg and remove what it has written.
                std::thread::sleep(Duration::from_millis(1500));
            }
            std::thread::sleep(studio.update(cx, |studio, _| studio.quit()));
            async {}
        })
        .detach();
        let page = match onboarding {
            Some(_) => Page::Home,
            None => store(cx).settings.start_page,
        };
        Self {
            page,
            visits: 0,
            home: cx.new(Home::new),
            studio,
            settings: cx.new(|cx| SettingsPage::new(window, cx)),
            editor,
            onboarding,
            pending,
            _appearance: cx.observe_window_appearance(window, |_, window, cx| {
                theme::apply(window.appearance(), cx)
            }),
        }
    }

    fn go(&mut self, to: Go, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.update(cx, |s, _| s.stop_recording());
        let page = match to {
            Go::Page(page) => page,
            Go::Project(id) => {
                self.editor
                    .update(cx, |e, cx| e.open_project(&id, window, cx));
                Page::Editor
            }
            Go::Edit(path) => {
                self.editor
                    .update(cx, |e, cx| e.open_path(path, window, cx));
                Page::Editor
            }
            Go::Dub(path) => {
                self.studio.update(cx, |s, cx| s.open(path, cx));
                Page::Studio
            }
            Go::Deleted(id) => {
                self.editor.update(cx, |editor, cx| editor.forget(&id, cx));
                if let Err(error) = store(cx).delete_project(&id) {
                    notify(
                        tf("Could not delete the project: {}", &[&describe(&error)]),
                        cx,
                    );
                }
                Page::Home
            }
            Go::DeletedDub(sha256) => {
                self.studio.update(cx, |s, cx| s.forget(&sha256, cx));
                if let Err(error) = cx.global_mut::<Store>().remove_dubbing(&sha256) {
                    notify(
                        tf("Could not update the list: {}", &[&describe(&error)]),
                        cx,
                    );
                }
                Page::Home
            }
            Go::Shortcuts => {
                self.settings.update(cx, |s, _| s.show_shortcuts());
                Page::Settings
            }
            Go::Tutorial => {
                self.onboarding = Some(cx.new(|cx| Onboarding::new(window, cx)));
                Page::Home
            }
            Go::Welcomed => {
                self.onboarding = None;
                if let Some(file) = self.pending.take() {
                    go(Go::Edit(file), cx);
                }
                Page::Home
            }
            Go::Close => {
                if self.editor.update(cx, |editor, cx| editor.may_close(cx)) {
                    window.remove_window();
                }
                return;
            }
        };
        let usable = self.onboarding.is_none();
        match page {
            Page::Editor => self
                .editor
                .update(cx, |editor, cx| editor.enter(usable, cx)),
            _ => self.editor.update(cx, |editor, cx| editor.leave(cx)),
        }
        match page {
            Page::Studio => self
                .studio
                .update(cx, |studio, cx| studio.enter(usable, cx)),
            _ => self.studio.update(cx, |studio, cx| studio.leave(cx)),
        }
        match page {
            Page::Home => self.home.update(cx, |home, cx| home.reload(cx)),
            Page::Settings => self.settings.update(cx, |s, cx| s.reload(window, cx)),
            _ => {}
        }
        if page != self.page {
            self.page = page;
            self.visits += 1;
        }
        cx.notify();
    }

    fn sidebar(&self, window: &mut Window, cx: &mut App) -> impl IntoElement + use<> {
        const ITEM: f32 = 40.;
        const GAP: f32 = 2.;
        let s = scheme(cx);
        let collapsed = store(cx).settings.sidebar_collapsed;
        let open = animate("sidebar-open", if collapsed { 0. } else { 1. }, window, cx);
        let selected = Page::ALL.iter().position(|p| *p == self.page).unwrap_or(0);
        let marker = animate("sidebar-marker", selected as f32, window, cx);
        let label = move |text: SharedString| {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .opacity(open)
                .child(text)
        };
        let mut items = Vec::new();
        for (index, page) in Page::ALL.into_iter().enumerate() {
            let id = ElementId::from(("page", index));
            let (hovered, on_hover) = hover(&id, window, cx);
            let is_selected = index == selected;
            let color = if is_selected {
                s.text
            } else {
                mix(s.text_secondary, s.text, hovered)
            };
            items.push(
                div()
                    .id(id)
                    .role(Role::Tab)
                    .aria_label(page.name())
                    .aria_selected(is_selected)
                    .relative()
                    .h(px(ITEM))
                    .pl(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(13.))
                    .rounded(px(12.))
                    .bg(s.control.opacity(0.5 * hovered))
                    .border_1()
                    .border_color(transparent_black())
                    .focus_visible(move |style| style.border_color(s.text))
                    .cursor_pointer()
                    .tab_index(0)
                    .text_size(px(13.5))
                    .text_color(color)
                    .when(is_selected, |this| this.font_weight(FontWeight::MEDIUM))
                    .child(icon(page.icon(is_selected), 20., color))
                    .child(label(page.name().into()))
                    .when(collapsed, |this| {
                        this.tooltip(move |_, cx| cx.new(|_| Tooltip(page.name().into())).into())
                    })
                    .on_hover(on_hover)
                    .on_click(move |_, _, cx| go(Go::Page(page), cx))
                    .test_support(),
            );
        }
        let profile = store(cx).profile.clone();
        let radii = window_corner_radii(window, cx);
        div()
            .w(px(60. + 140. * open))
            .h_full()
            .flex_none()
            .overflow_hidden()
            .flex()
            .flex_col()
            .px(px(8.))
            .pb(px(12.))
            .child(
                div().id("sidebar-top").mx(px(-8.)).child(
                    TitleBar::new()
                        .window_controls(false)
                        .h(px(if cfg!(target_os = "macos") { 84. } else { 64. }))
                        .when(cfg!(target_os = "macos"), |this| this.pt(px(28.)))
                        .pl(px(20.))
                        .rounded_tl(radii.top_left)
                        .bg(s.base)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(12.))
                                .when(cfg!(has_logo), |this| {
                                    this.child(img(logo(cx)).size(px(26.)).flex_none())
                                })
                                .child(
                                    div()
                                        .whitespace_nowrap()
                                        .opacity(open)
                                        .text_size(px(18.))
                                        .font_weight(FontWeight::BOLD)
                                        .child("Trackcast"),
                                ),
                        ),
                ),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .gap(px(GAP))
                    .child(
                        div()
                            .absolute()
                            .top(px(marker * (ITEM + GAP)))
                            .left_0()
                            .w_full()
                            .h(px(ITEM))
                            .rounded(px(12.))
                            .bg(s.control),
                    )
                    .children(items),
            )
            .child(div().flex_1())
            .child(
                keep_focus(div().pl(px(5.)).pb(px(10.))).child(
                    IconButton::new(
                        "collapse",
                        if collapsed {
                            "chevron_right"
                        } else {
                            "chevron_left"
                        },
                        if collapsed {
                            t("Expand sidebar")
                        } else {
                            t("Collapse sidebar")
                        },
                    )
                    .on_click(|_, _, cx| {
                        change_settings(cx, |s| s.sidebar_collapsed = !s.sidebar_collapsed)
                    }),
                ),
            )
            .child(
                div()
                    .id("sidebar-profile")
                    .pl(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(11.))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .child(avatar(&profile.name, profile.picture, 32., cx))
                    .child(label(profile.name.into()))
                    .on_click(|_, _, cx| go(Go::Page(Page::Settings), cx)),
            )
    }

    fn snackbar(&self, window: &mut Window, cx: &mut App) -> Option<impl IntoElement + use<>> {
        let s = scheme(cx);
        let bar = cx.global::<Snackbar>();
        let (message, shown) = (bar.message.clone()?, bar.shown);
        let amount = appear(("snackbar-shown", shown), window, cx);
        let card = div()
            .id("snackbar")
            .role(Role::Status)
            .aria_label(message.clone())
            .occlude()
            .max_w(px(640.))
            .min_h(px(44.))
            .pl(px(16.))
            .pr(px(5.))
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded(px(12.))
            .shadow_lg()
            .bg(s.raised)
            .border_1()
            .border_color(s.line)
            .text_size(px(13.))
            .line_height(px(19.))
            .child(div().min_w_0().py(px(10.)).child(message))
            .child(keep_focus(div()).child(
                IconButton::new("dismiss", "close", t("Dismiss")).on_click(|_, _, cx| {
                    cx.global_mut::<Snackbar>().message = None;
                    cx.refresh_windows();
                }),
            ));
        Some(
            deferred(
                div()
                    .absolute()
                    .bottom(px(28.))
                    .left_0()
                    .w_full()
                    .flex()
                    .justify_center()
                    .child(rise(card, amount)),
            )
            .with_priority(3),
        )
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = scheme(cx);
        let page: AnyView = match self.page {
            Page::Home => self.home.clone().into(),
            Page::Editor => self.editor.clone().into(),
            Page::Studio => self.studio.clone().into(),
            Page::Settings => self.settings.clone().into(),
        };
        let shown = appear(("page-shown", self.visits), window, cx);
        let radii = window_corner_radii(window, cx);
        div()
            .relative()
            .size_full()
            .flex()
            .rounded_tl(radii.top_left)
            .rounded_tr(radii.top_right)
            .rounded_bl(radii.bottom_left)
            .rounded_br(radii.bottom_right)
            .bg(s.base)
            .text_color(s.text)
            .font_family(FONT)
            .child(self.sidebar(window, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(div().id("window-top").child(title_bar()))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .mr(px(8.))
                            .mb(px(8.))
                            .rounded(px(18.))
                            .overflow_hidden()
                            .bg(s.sheet)
                            .child(rise(div().size_full().child(page), shown)),
                    ),
            )
            .children(self.onboarding.clone())
            .children(self.snackbar(window, cx))
    }
}
