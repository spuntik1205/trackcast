use crate::{
    motion::{appear_nth, hover, rise},
    shell::{Go, Page, go},
    store::{Dubbing, store},
    studio::recordings_in,
    theme::{mix, scheme},
    ui::{
        Button, IconButton, Kind, avatar, cover, dialog, empty_state, follow_focus, heading, panel,
        title,
    },
};
use gpui_kit::{prelude::*, *};
use std::path::PathBuf;
use trackcast_core::{
    Project,
    i18n::{Noun, ago, count, t, tf},
    project::now,
};

pub struct Home {
    projects: Vec<Project>,
    /// Asks before deleting: the title, how many recordings go with it, and what to do.
    deleting: Option<(String, Option<usize>, Go)>,
    scroll: ScrollHandle,
}

/// What a project and a dubbing have in common on this page.
struct Card {
    id: String,
    title: String,
    details: String,
    cover: Option<PathBuf>,
    icon: &'static str,
    remove_label: &'static str,
}

fn details(lines: usize, characters: usize, modified: u64) -> String {
    format!(
        "{} · {} · {}",
        count(lines, Noun::Line),
        count(characters, Noun::Character),
        ago(now().saturating_sub(modified) / 60)
    )
}

fn name(title: &str) -> String {
    match title.is_empty() {
        true => t("Untitled dub").into(),
        false => title.into(),
    }
}

impl Card {
    fn render(
        self,
        index: usize,
        open: impl Fn(&mut App) + 'static,
        remove: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let s = scheme(cx);
        let id = ElementId::from(SharedString::from(self.id.clone()));
        let (hovered, on_hover) = hover(&id, window, cx);
        let shown = appear_nth(format!("{id}-shown"), index, window, cx);
        let card = div()
            .id(id)
            .role(Role::Button)
            .aria_label(self.title.clone())
            .w(px(248.))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(8.))
            .rounded(px(14.))
            .bg(mix(s.panel, s.raised, hovered))
            .border_1()
            .border_color(s.text.opacity(0.22 * hovered))
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(move |style| style.border_color(s.text))
            .on_hover(on_hover)
            .on_click(move |_, _, cx| open(cx))
            .child(
                cover(self.cover, self.icon, 9., cx)
                    .h(px(130.))
                    .w_full()
                    .opacity(1. - 0.15 * hovered),
            )
            .child(
                div()
                    .pl(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(14.))
                                    .line_height(px(20.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(self.title),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .line_height(px(17.))
                                    .text_color(s.text_muted)
                                    .child(self.details),
                            ),
                    )
                    .child(
                        IconButton::new(
                            SharedString::from(format!("remove-{}", self.id)),
                            "delete",
                            self.remove_label,
                        )
                        .size(30.)
                        .on_click(move |event, window, cx| {
                            cx.stop_propagation();
                            remove(event, window, cx)
                        }),
                    ),
            )
            .test_support();
        div()
            .child(card)
            .map(|this| rise(this, shown))
            .into_any_element()
    }
}

impl Home {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            projects: store(cx).projects(),
            deleting: None,
            scroll: ScrollHandle::new(),
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.projects = store(cx).projects();
        cx.notify();
    }

    fn project_card(
        project: &Project,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = project.id.clone();
        let open_id = id.clone();
        let name = name(&project.title);
        let card = Card {
            id: id.clone(),
            title: name.clone(),
            details: details(
                project.clips.len(),
                project.characters.len(),
                project.modified,
            ),
            cover: project.cover.clone(),
            icon: "movie_edit",
            remove_label: t("Delete project"),
        };
        let remove = cx.listener(move |this, _, _, cx| {
            this.deleting = Some((name.clone(), None, Go::Deleted(id.clone())));
            cx.notify();
        });
        let open = move |cx: &mut App| go(Go::Project(open_id.clone()), cx);
        card.render(index, open, remove, window, cx)
    }

    fn dubbing_card(
        dubbing: &Dubbing,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (path, sha256) = (dubbing.path.clone(), dubbing.sha256.clone());
        let card = Card {
            id: sha256.clone(),
            title: name(&dubbing.title),
            details: details(dubbing.lines, dubbing.characters.len(), dubbing.modified),
            cover: dubbing.cover.clone(),
            icon: "mic",
            remove_label: t("Remove from this list"),
        };
        let title = name(&dubbing.title);
        let remove = cx.listener(move |this, _, _, cx| {
            let to = Go::DeletedDub(sha256.clone());
            match recordings_in(&store(cx).dub_dir(&sha256)) {
                0 => go(to, cx),
                count => this.deleting = Some((title.clone(), Some(count), to)),
            }
            cx.notify();
        });
        let open = move |cx: &mut App| go(Go::Dub(path.clone()), cx);
        card.render(index, open, remove, window, cx)
    }

    fn section(
        &self,
        name: &'static str,
        cards: Vec<AnyElement>,
        empty: Div,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let empty = panel(cx).child(empty);
        let mut follow =
            |index, content| follow_focus((name, index), content, &self.scroll, window, cx);
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(heading(name))
            .map(|this| {
                if cards.is_empty() {
                    this.child(follow(0, empty))
                } else {
                    let cards = cards.into_iter().enumerate();
                    let cards = cards.map(|(index, card)| follow(index, div().child(card)));
                    this.child(div().flex().flex_wrap().gap(px(12.)).children(cards))
                }
            })
    }
}

impl Render for Home {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let profile = store(cx).profile.clone();
        let projects = self.projects.clone();
        let projects: Vec<_> = projects
            .iter()
            .enumerate()
            .map(|(index, p)| Self::project_card(p, index, window, cx))
            .collect();
        let dubbings = store(cx).dubbings.clone();
        let dubbings: Vec<_> = dubbings
            .iter()
            .enumerate()
            .map(|(index, d)| Self::dubbing_card(d, index, window, cx))
            .collect();
        let deleting = self.deleting.clone().map(|(name, recordings, to)| {
            let (heading, text) = match recordings {
                None => (
                    t("Delete project?"),
                    tf(
                        "“{}” will be deleted for good. Packs you exported and your original video are kept.",
                        &[&name],
                    ),
                ),
                Some(count) => (
                    t("Delete dubbing?"),
                    tf(
                        "“{}” will be deleted for good, with everything recorded for it. Recorded lines: {}. The pack file and videos you exported are kept.",
                        &[&name, &count],
                    ),
                ),
            };
            let keep = Button::new("keep", t("Cancel"), Kind::Ghost).on_click(cx.listener(
                |this, _, _, cx| {
                    this.deleting = None;
                    cx.notify();
                },
            ));
            let delete = Button::new("delete", t("Delete"), Kind::Accent)
                .icon("delete")
                .careful()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.deleting = None;
                    go(to.clone(), cx);
                }));
            dialog(
                heading,
                420.,
                div().child(text),
                vec![keep, delete],
                window,
                cx,
            )
        });

        div()
            .id("home")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(32.))
                    .p(px(24.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(18.))
                            .child(avatar(&profile.name, profile.picture.clone(), 60., cx))
                            .child(
                                title(tf("Welcome back, {}", &[&profile.name]), 30.)
                                    .min_w_0()
                                    .truncate(),
                            ),
                    )
                    .child(self.section(
                        t("Continue on your work"),
                        projects,
                        empty_state(
                            "movie_edit",
                            t("No projects yet"),
                            t("Turn a video into something people can dub: mark each line, who says it and when."),
                            cx,
                        )
                        .child(
                            div().pt(px(10.)).child(
                                Button::new("to-editor", t("Open the editor"), Kind::Accent)
                                    .on_click(|_, _, cx| go(Go::Page(Page::Editor), cx)),
                            ),
                        ),
                        window,
                        cx,
                    ))
                    .child(self.section(
                        t("Continue your dubbing"),
                        dubbings,
                        empty_state(
                            "mic",
                            t("Nothing to dub yet"),
                            t("Bring a dub pack into the studio and it will show up here."),
                            cx,
                        )
                        .child(
                            div().pt(px(10.)).child(
                                Button::new("to-studio", t("Open the studio"), Kind::Glass)
                                    .on_click(|_, _, cx| go(Go::Page(Page::Studio), cx)),
                            ),
                        ),
                        window,
                        cx,
                    )),
            )
            .children(deleting)
    }
}
