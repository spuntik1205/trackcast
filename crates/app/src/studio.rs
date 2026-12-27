//! Brings a pack in and fingerprints it. Hosting, joining and recording come next;
//! `docs/PROTOCOL.md` has the plan.

use crate::{
    shell::{Go, go, notify, pick},
    store::{Dubbing, Store, store},
    theme::{MONO, scheme},
    ui::{
        Button, IconButton, Kind, chip, cover, empty_state, heading, icon, panel, progress_bar,
        title,
    },
};
use anyhow::{Context as _, Result};
use gpui_kit::{prelude::*, *};
use std::{path::PathBuf, sync::Arc};
use trackcast_core::{
    Progress, hash,
    i18n::{Noun, count, describe, t, tf},
    pack,
    project::now,
};

#[derive(Default)]
pub struct Studio {
    current: Option<Dubbing>,
    checking: Option<(Arc<Progress>, Task<()>)>,
}

impl Studio {
    pub fn open(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.current = None;
        let progress = Arc::new(Progress::default());
        let job = cx.background_spawn({
            let progress = progress.clone();
            let root = store(cx).cover_dir("");
            async move { read_pack(path, root, &progress) }
        });
        let task = cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                this.checking = None;
                match result {
                    Ok(dubbing) => {
                        if let Err(error) = cx.global_mut::<Store>().put_dubbing(dubbing.clone()) {
                            notify(
                                tf("Could not save your dubbings: {}", &[&describe(&error)]),
                                cx,
                            );
                        }
                        this.current = Some(dubbing);
                    }
                    Err(error) => notify(describe(&error), cx),
                }
                cx.notify();
            });
        });
        self.checking = Some((progress, task));
        cx.notify();
    }

    fn details(&self, dubbing: &Dubbing, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let s = scheme(cx);
        let sha256 = dubbing.sha256.clone();
        // An author may have been saved without a name.
        let authors = dubbing.authors.join(", ");
        div()
            .flex()
            .gap(px(20.))
            .p(px(16.))
            .child(
                cover(dubbing.cover.clone(), "mic", 10., cx)
                    .w(px(264.))
                    .h(px(148.))
                    .flex_none(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(title(dubbing.title.clone(), 20.))
                    .when(!authors.is_empty(), |this| {
                        this.child(
                            div()
                                .text_size(px(13.))
                                .text_color(s.text_secondary)
                                .child(tf("By {}", &[&authors])),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(chip(count(dubbing.lines, Noun::Line), true, cx))
                            .children(
                                dubbing
                                    .characters
                                    .iter()
                                    .map(|name| chip(name.clone(), false, cx)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .p(px(10.))
                            .rounded(px(10.))
                            .bg(s.control)
                            .child(icon("verified", 22., s.text))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(s.text_muted)
                                            .child(t("SHA-256 · everyone in a session needs a file with this code")),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO)
                                            .text_size(px(11.5))
                                            .child(sha256.clone()),
                                    ),
                            )
                            .child(
                                Button::new("copy-hash", t("Copy"), Kind::Glass).on_click(
                                    move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            sha256.clone(),
                                        ));
                                        notify(t("Copied"), cx);
                                    },
                                ),
                            ),
                    ),
            )
            .child(
                IconButton::new("close-pack", "close", t("Close pack")).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.current = None;
                        cx.notify();
                    },
                )),
            )
    }

    fn coming(name: &'static str, title: &'static str, body: &'static str, cx: &App) -> Div {
        let s = scheme(cx);
        panel(cx)
            .flex_1()
            .p(px(18.))
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(icon(name, 26., s.text_secondary))
                    .child(chip(t("Coming soon"), false, cx)),
            )
            .child(div().pt(px(6.)).child(heading(title)))
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(19.))
                    .text_color(s.text_muted)
                    .child(body),
            )
    }
}

fn read_pack(path: PathBuf, covers: PathBuf, progress: &Progress) -> Result<Dubbing> {
    anyhow::ensure!(
        path.exists(),
        tf("{} was moved or deleted.", &[&path.display()])
    );
    anyhow::ensure!(
        path.is_file(),
        tf(
            "{} is not a pack file. The studio needs a .tcast or .zip.",
            &[&path.display()]
        )
    );
    let sha256 = hash::sha256_file(&path, progress)
        .with_context(|| tf("Could not read {}", &[&path.display()]))?;
    let (project, _) = pack::inspect(&path, &covers.join(&sha256))?;
    Ok(Dubbing {
        path,
        sha256,
        title: project.title,
        authors: project.authors,
        cover: project.cover,
        lines: project.clips.len(),
        characters: project.characters.into_iter().map(|c| c.name).collect(),
        modified: now(),
    })
}

fn choose(window: &mut Window, cx: &mut App) {
    pick(t("Open dub pack"), false, window, cx, |path, _, cx| {
        go(Go::Dub(path), cx)
    });
}

impl Render for Studio {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = if let Some((progress, _)) = &self.checking {
            window.request_animation_frame();
            div()
                .p(px(48.))
                .flex()
                .flex_col()
                .gap(px(16.))
                .child(t("Checking the pack…"))
                .child(progress_bar(progress.fraction(), cx))
                .into_any_element()
        } else if let Some(dubbing) = self.current.clone() {
            self.details(&dubbing, cx).into_any_element()
        } else {
            empty_state(
                "upload_file",
                t("Bring a dub pack"),
                t("Open a Trackcast pack (.tcast) or a Choicer Voicer pack (.zip), or drop one here. Its SHA-256 code is how a session makes sure everyone has the same file."),
                cx,
            )
            .child(
                div().pt(px(8.)).child(
                    Button::new("import", t("Import pack"), Kind::Accent)
                        .icon("upload_file")
                        .on_click(|_, window, cx| choose(window, cx)),
                ),
            )
            .into_any_element()
        };
        div()
            .id("studio")
            .size_full()
            .overflow_y_scroll()
            .on_drop(|paths: &ExternalPaths, _, cx| {
                if let Some(path) = paths.paths().first() {
                    go(Go::Dub(path.clone()), cx);
                }
            })
            .child(
                div()
                    .p(px(24.))
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(title(t("Studio"), 28.))
                            .when(self.current.is_some(), |this| {
                                this.child(
                                    Button::new("import-other", t("Import another pack"), Kind::Glass)
                                        .icon("upload_file")
                                        .on_click(|_, window, cx| choose(window, cx)),
                                )
                            }),
                    )
                    .child(panel(cx).child(content))
                    .child(
                        div()
                            .flex()
                            .gap(px(14.))
                            .child(Self::coming(
                                "group",
                                t("Host a session"),
                                t("Your computer becomes the server. Friends connect straight to you, and nothing passes through anyone else."),
                                cx,
                            ))
                            .child(Self::coming(
                                "arrow_forward",
                                t("Join a session"),
                                t("Connect to a friend who is hosting. You need the same pack file they have."),
                                cx,
                            )),
                    ),
            )
    }
}
