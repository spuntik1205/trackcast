//! How the editor looks.

use super::{Drag, Editor, Open, ZOOM_STEP};
use crate::{
    shell::{Go, go, pick},
    shortcuts::{Shortcut, command_key},
    store::store,
    theme::{FONT, character_color, outline, scheme},
    timeline::{self, ROW, RULER, WAVE},
    ui::{
        Button, IconButton, Kind, Select, empty_state, field, icon, input, name_plate, panel,
        textarea, title,
    },
};
use gpui_kit::{
    component::input::{IndentInline, OutdentInline},
    prelude::*,
    *,
};
use trackcast_core::{
    i18n::{Noun, count, decimal, percent, t, tf},
    project::MAX_CAPTION_CHARS,
    subtitles::format_time,
};

const HEADER_WIDTH: f32 = 196.;
/// The timeline and the form give way down to these sizes when the window is small.
pub(super) const TIMELINE_MIN: f32 = 160.;
pub(super) const SIDE_MIN: f32 = 330.;
const FORM_MIN: f32 = 342.;

/// Whether buttons may have both an icon and a name.
fn is_roomy(window: &Window) -> bool {
    window.viewport_size().width >= px(1100.)
}

fn new_project(window: &mut Window, cx: &mut App) {
    pick(t("Choose video"), false, window, cx, |path, _, cx| {
        go(Go::Edit(path), cx)
    });
}

fn open_pack(window: &mut Window, cx: &mut App) {
    pick(t("Open dub pack"), false, window, cx, |path, _, cx| {
        go(Go::Edit(path), cx)
    });
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.refill) {
            self.fill_inputs(window, cx);
        }
        if std::mem::take(&mut self.refocus) && self.dialog.is_none() && self.job.is_none() {
            window.focus(&self.focus, cx);
        }
        if let Some(player) = self.player().cloned()
            && player.read(cx).is_playing()
        {
            player.update(cx, |player, cx| player.tick(window, cx));
            if store(cx).settings.follow_playback && self.drag.is_none() {
                let at = player.read(cx).position();
                let shown = |open: &Open| open.target().shows(at as f64);
                if self.open.as_ref().is_some_and(shown) {
                    self.follow();
                } else if self.open.as_ref().is_some_and(|open| open.following) {
                    self.reveal(at, cx);
                }
            }
            window.request_animation_frame();
        }
        self.translate(window, cx);
        if self.open.as_mut().is_some_and(Open::glide) {
            window.request_animation_frame();
        }
        let content = match &self.open {
            Some(open) => self.workspace(open, window, cx).into_any_element(),
            None => self.landing(cx).into_any_element(),
        };
        div()
            .id("editor")
            .track_focus(&self.focus)
            .size_full()
            .on_key_down(cx.listener(Self::on_key))
            .on_any_mouse_down(cx.listener(Self::on_any_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_drop(cx.listener(Self::on_drop))
            .child(content)
            .children(self.render_dialog(window, cx))
    }
}

impl Editor {
    fn landing(&self, cx: &App) -> impl IntoElement {
        div()
            .size_full()
            .p(px(24.))
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(title(t("Editor"), 28.))
            .child(
                panel(cx).flex_1().items_center().justify_center().child(
                    empty_state(
                        "movie_edit",
                        t("Start a dub"),
                        t("Choose a video to start from scratch, or open a pack to keep editing it. You can also drop a file here."),
                        cx,
                    )
                    .child(
                        div()
                            .pt(px(8.))
                            .flex()
                            .gap(px(8.))
                            .child(
                                Button::new("open-pack", t("Open pack"), Kind::Glass)
                                    .icon("folder_open")
                                    .on_click(|_, window, cx| open_pack(window, cx)),
                            )
                            .child(
                                Button::new("new-project", t("New project"), Kind::Accent)
                                    .icon("add")
                                    .on_click(|_, window, cx| new_project(window, cx)),
                            ),
                    ),
                ),
            )
    }

    fn workspace(&self, open: &Open, window: &mut Window, cx: &mut Context<Self>) -> Div {
        div()
            .size_full()
            .flex()
            .flex_col()
            .px(px(12.))
            .pb(px(12.))
            .child(self.top_bar(open, window, cx))
            .child(
                div()
                    .flex_1()
                    .min_h(px(FORM_MIN))
                    .flex()
                    .child(self.video_pane(open, window, cx))
                    .child(
                        div()
                            .id("side-handle")
                            .w(px(16.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_ew_resize()
                            .child(self.handle(px(4.), px(48.), cx))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, _| this.drag = Some(Drag::SideWidth)),
                            ),
                    )
                    .child(self.line_pane(open, window, cx)),
            )
            .child(
                div()
                    .id("timeline-handle")
                    .h(px(16.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_ns_resize()
                    .child(self.handle(px(48.), px(4.), cx))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, _| this.drag = Some(Drag::TimelineHeight)),
                    ),
            )
            .child(self.timeline_pane(open, cx))
    }

    fn handle(&self, width: Pixels, height: Pixels, cx: &App) -> Div {
        div()
            .w(width)
            .h(height)
            .rounded_full()
            .bg(scheme(cx).control_hover)
    }

    fn top_bar(&self, open: &Open, window: &Window, cx: &mut Context<Self>) -> Div {
        let s = scheme(cx);
        let roomy = is_roomy(window);
        div()
            .h(px(64.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pl(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(12.))
                    .text_color(s.text_muted)
                    .child(icon(
                        if open.unsaved { "save" } else { "check" },
                        16.,
                        s.text_muted,
                    ))
                    .child(div().min_w_0().truncate().child(if open.unsaved {
                        t("Saving…")
                    } else {
                        t("Saved on this computer")
                    })),
            )
            .child(
                Button::new("new-project", t("New project"), Kind::Ghost)
                    .when(roomy, |this| this.icon("add"))
                    .on_click(|_, window, cx| new_project(window, cx)),
            )
            .child(
                Button::new("open-pack", t("Open pack"), Kind::Ghost)
                    .when(roomy, |this| this.icon("folder_open"))
                    .on_click(|_, window, cx| open_pack(window, cx)),
            )
            .child(
                Button::new("subtitles", t("Import subtitles"), Kind::Ghost)
                    .when(roomy, |this| this.icon("subtitles"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        let id = this.project_id();
                        let this = cx.weak_entity();
                        pick(
                            t("Import subtitles"),
                            false,
                            window,
                            cx,
                            move |path, window, cx| {
                                let _ = this.update(cx, |this, cx| {
                                    // Another project may have been opened meanwhile.
                                    if this.project_id() == id {
                                        this.import_subtitles(&path, window, cx)
                                    }
                                });
                            },
                        );
                    })),
            )
            .child(
                Button::new("export-pack", t("Export"), Kind::Glass)
                    .icon("download")
                    .on_click(cx.listener(|this, _, _, cx| this.start_export(false, cx))),
            )
            .child(
                div().pl(px(4.)).child(
                    Button::new("use-in-studio", t("Use in studio"), Kind::Accent)
                        .icon("mic")
                        .on_click(cx.listener(|this, _, _, cx| this.start_export(true, cx))),
                ),
            )
    }

    fn video_pane(&self, open: &Open, window: &Window, cx: &mut Context<Self>) -> Div {
        let s = scheme(cx);
        let position = self.position(cx);
        let playing = self.is_playing(cx);
        let tracks = self
            .player()
            .map(|p| p.read(cx).info.audio.clone())
            .unwrap_or_default();
        let subtitles = store(cx).settings.subtitles;
        let clip = open.project.clip_at(position).filter(|_| subtitles);
        let caption = clip.and_then(|clip| {
            let who = open.project.character(clip.character)?;
            Some((
                who.name.clone(),
                character_color(&who.color, cx),
                clip.text.clone(),
            ))
        });
        let screen = match &open.player {
            Some(player) => div()
                .size_full()
                .children(player.read(cx).frame.clone().map(|frame| {
                    // In the layout's flow it would take the video's own proportions and be cut off.
                    img(frame)
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(ObjectFit::Contain)
                })),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .when(open.media_failed, |this| {
                    let path = open.project.video.display();
                    let (heading, body) = if open.project.video.is_file() {
                        (t("The video could not be opened"), path.to_string())
                    } else {
                        let body = tf("It used to be at {}", &[&path]);
                        (t("The video is missing"), body)
                    };
                    this.bg(s.panel)
                        .child(empty_state("error", heading, &body, cx).child(
                            Button::new("locate", t("Find video"), Kind::Glass).on_click(
                                cx.listener(|this, _, window, cx| {
                                    let id = this.project_id();
                                    let this = cx.weak_entity();
                                    pick(t("Find video"), false, window, cx, move |path, _, cx| {
                                        let _ = this.update(cx, |this, cx| {
                                            if this.project_id() == id {
                                                this.replace_video(path, cx);
                                            }
                                        });
                                    });
                                }),
                            ),
                        ))
                }),
        };
        panel(cx)
            .flex_1()
            .min_w(px(360.))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .bg(black())
                    .rounded_t(px(14.))
                    .overflow_hidden()
                    .child(screen)
                    // Rounds the pane's top corners over the picture, wherever that ends.
                    .child(
                        div()
                            .absolute()
                            .top(px(-14.))
                            .left(px(-14.))
                            .right(px(-14.))
                            .bottom(px(-28.))
                            .rounded(px(28.))
                            .border(px(14.))
                            .border_color(s.sheet),
                    )
                    .when_some(caption, |this, (name, tint, text)| {
                        this.child(
                            div()
                                .absolute()
                                .bottom(px(20.))
                                .left_0()
                                .w_full()
                                .px(px(24.))
                                .flex()
                                .justify_center()
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(10.))
                                        .px(px(10.))
                                        .py(px(6.))
                                        .rounded(px(8.))
                                        .bg(black().opacity(0.75))
                                        .text_color(white())
                                        .child(name_plate(name, tint))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .line_clamp(4)
                                                .text_ellipsis()
                                                .child(text),
                                        ),
                                ),
                        )
                    }),
            )
            .child(
                div()
                    .h(px(56.))
                    .flex_none()
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        IconButton::new(
                            "play",
                            if playing { "pause" } else { "play_arrow" },
                            if playing { t("Pause") } else { t("Play") },
                        )
                        .kind(Kind::Accent)
                        .shortcut(Shortcut::Play)
                        .disabled(open.player.is_none())
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_play(cx))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .text_size(px(14.))
                            // Wide enough for any moment, so that nothing moves while playing.
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(if open.project.duration_ms < 3_600_000 {
                                        76.
                                    } else {
                                        92.
                                    }))
                                    .child(format_time(position)),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(s.text_muted)
                                    .child(format!("/ {}", format_time(open.project.duration_ms))),
                            ),
                    )
                    .when(tracks.len() > 1, |this| {
                        let name = tracks.get(open.project.audio_track);
                        let name: String =
                            name.into_iter().flat_map(|n| n.chars()).take(24).collect();
                        let label = tf("Audio: {}", &[&name]);
                        let next = cx.listener(|this, _, _, cx| this.next_audio_track(cx));
                        if is_roomy(window) {
                            let button = Button::new("audio-track", label, Kind::Ghost);
                            this.child(button.icon("volume_up").on_click(next))
                        } else {
                            let button = IconButton::new("audio-track", "volume_up", label);
                            this.child(button.on_click(next))
                        }
                    })
                    .child(
                        Button::new("add-line", t("Add line here"), Kind::Glass)
                            .icon("add")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.add_clip_here(window, cx)),
                            ),
                    ),
            )
    }

    fn line_pane(&self, open: &Open, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let s = scheme(cx);
        let focused = |input: FocusHandle| input.is_focused(window);
        let index = open
            .selected
            .and_then(|id| open.project.clips.iter().position(|c| c.id == id));
        let total = open.project.clips.len();
        let title = focused(self.title.focus_handle(cx));
        let author = focused(self.author.focus_handle(cx));
        panel(cx)
            .w(self.side_width)
            .min_w(px(SIDE_MIN))
            .p(px(16.))
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .child(
                        field(t("Title"), title, input(&self.title), cx)
                            .flex_1(),
                    )
                    .child(
                        field(t("Author"), author, input(&self.author), cx)
                            .w(px(150.)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_end()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(24.))
                                    .line_height(px(32.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(index.map_or("–".into(), |i| (i + 1).to_string())),
                            )
                            .child(
                                div()
                                    .pb(px(3.))
                                    .text_size(px(14.))
                                    .text_color(s.text_muted)
                                    .child(format!("/ {total}")),
                            ),
                    )
                    .child(
                        IconButton::new("previous", "chevron_left", t("Previous line"))
                            .shortcut(Shortcut::PreviousLine)
                            .disabled(index.is_none_or(|i| i == 0))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.select_neighbour(false, window, cx)
                            })),
                    )
                    .child(
                        IconButton::new("next", "chevron_right", t("Next line"))
                            .shortcut(Shortcut::NextLine)
                            .disabled(total == 0 || index == Some(total.wrapping_sub(1)))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.select_neighbour(true, window, cx)
                            })),
                    )
                    .child(
                        IconButton::new("delete-line", "delete", t("Delete line"))
                            .shortcut(Shortcut::DeleteLine)
                            .disabled(index.is_none())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.delete_clip(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("play-line", t("Play line"), Kind::Glass)
                            .icon("volume_up")
                            .disabled(index.is_none() || open.player.is_none())
                            .on_click(cx.listener(|this, _, _, cx| this.play_clip(cx))),
                    ),
            )
            .map(|this| match index {
                Some(index) => self.line_form(this, open, index, window, cx),
                None => this.child(
                    empty_state(
                        "subtitles",
                        t("No line selected"),
                        t("Click a line on the timeline, or drag across an empty part of a track to make one."),
                        cx,
                    )
                    .flex_1(),
                ),
            })
    }

    fn line_form(
        &self,
        pane: Div,
        open: &Open,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let s = scheme(cx);
        let clip = &open.project.clips[index];
        let caption = self.caption.focus_handle(cx).is_focused(window);
        let start = self.start.focus_handle(cx).is_focused(window);
        let end = self.end.focus_handle(cx).is_focused(window);
        let length = clip.text.chars().count();
        pane.child(self.character_picker(open, clip.character, cx))
            .child(
                field(
                    t("Text"),
                    caption,
                    textarea(&self.caption).h(relative(1.)),
                    cx,
                )
                // Otherwise Tab would write spaces and never leave.
                .capture_action(|_: &IndentInline, window, cx| {
                    cx.stop_propagation();
                    window.focus_next(cx);
                })
                .capture_action(|_: &OutdentInline, window, cx| {
                    cx.stop_propagation();
                    window.focus_prev(cx);
                })
                .flex_1()
                .min_h(px(50.))
                .overflow_hidden(),
            )
            .child(
                div()
                    .mt(px(-8.))
                    .px(px(12.))
                    .flex()
                    .justify_between()
                    .text_size(px(12.))
                    .text_color(s.text_muted)
                    .child(format!(
                        "{} s",
                        decimal(clip.end_ms.saturating_sub(clip.start_ms) as f64 / 1000.)
                    ))
                    .child(format!("{length}/{MAX_CAPTION_CHARS}")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(field(t("Start"), start, input(&self.start), cx).flex_1())
                    .child(
                        IconButton::new("start-here", "my_location", t("Start at the playhead"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                let at = this.position(cx);
                                this.set_times(Some(at), None, window, cx);
                            })),
                    )
                    .child(field(t("End"), end, input(&self.end), cx).flex_1())
                    .child(
                        IconButton::new("end-here", "my_location", t("End at the playhead"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                let at = this.position(cx);
                                this.set_times(None, Some(at), window, cx);
                            })),
                    ),
            )
    }

    fn character_picker(&self, open: &Open, chosen: u32, cx: &Context<Self>) -> Select {
        let characters = &open.project.characters;
        let chosen = characters.iter().position(|c| c.id == chosen);
        let names = characters.iter().map(|c| c.name.clone().into()).collect();
        let dots = characters.iter().map(|c| character_color(&c.color, cx));
        let ids: Vec<u32> = characters.iter().map(|c| c.id).collect();
        let assign = cx.listener(move |this, index: &usize, _, cx| this.assign(ids[*index], cx));
        Select::new(
            "character",
            t("Character"),
            names,
            chosen.unwrap_or(characters.len()),
            move |index, window, cx| assign(&index, window, cx),
        )
        .dots(dots.collect())
        .focus_after(&self.focus)
    }

    fn timeline_pane(&self, open: &Open, cx: &mut Context<Self>) -> Div {
        let s = scheme(cx);
        let position = self.position(cx);
        let headers = open.project.characters.iter().map(|character| {
            let id = character.id;
            let active = id == open.character;
            div()
                .id(("track", id as usize))
                .h(px(ROW))
                .pl(px(12.))
                .pr(px(4.))
                .flex()
                .items_center()
                .gap(px(8.))
                .border_b_1()
                .border_color(s.line)
                .cursor_pointer()
                .when(active, |this| this.bg(s.control_hover).text_color(s.text))
                .child(
                    div()
                        .size(px(16.))
                        .flex_none()
                        .rounded_full()
                        .bg(character_color(&character.color, cx))
                        .when_some(
                            outline(character_color(&character.color, cx), cx),
                            |this, line| this.border_1().border_color(line),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(14.))
                        .child(character.name.clone()),
                )
                .child(
                    IconButton::new(("edit-track", id as usize), "edit", t("Edit character"))
                        .size(28.)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.edit_character(Some(id), window, cx)
                        })),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(open) = &mut this.open {
                        open.character = id;
                    }
                    cx.notify();
                }))
        });
        panel(cx)
            .h(self.timeline_height)
            .min_h(px(TIMELINE_MIN))
            .on_pinch(cx.listener(Self::on_pinch))
            .on_scroll(cx.listener(Self::on_tracks_scroll))
            .child(
                div()
                    .h(px(44.))
                    .flex_none()
                    .pl(px(16.))
                    .pr(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(t("Timeline")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .pl(px(12.))
                            .text_size(px(12.))
                            .text_color(s.text_muted)
                            .child(format!(
                                "{} · {} · {}",
                                count(open.project.clips.len(), Noun::Line),
                                count(open.project.characters.len(), Noun::Character),
                                t("Drag on an empty track to add a line")
                            )),
                    )
                    .child(
                        IconButton::new("undo", "undo", t("Undo"))
                            .shortcut(Shortcut::Undo)
                            .size(36.)
                            .disabled(open.undo.is_empty())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.step(true, window, cx)),
                            ),
                    )
                    .child(
                        IconButton::new("redo", "redo", t("Redo"))
                            .shortcut(Shortcut::Redo)
                            .size(36.)
                            .disabled(open.redo.is_empty())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.step(false, window, cx)),
                            ),
                    )
                    .child(
                        IconButton::new("zoom-out", "zoom_out", t("Zoom out"))
                            .shortcut(Shortcut::ZoomOut)
                            .size(36.)
                            .disabled(open.range.zoom <= 1.)
                            .on_click(cx.listener(|this, _, _, cx| this.zoom(1. / ZOOM_STEP, cx))),
                    )
                    .child(
                        div()
                            .min_w(px(52.))
                            .flex_none()
                            .whitespace_nowrap()
                            .text_center()
                            .text_size(px(12.))
                            .child(percent(open.range.zoom)),
                    )
                    .child(
                        IconButton::new("zoom-in", "zoom_in", t("Zoom in"))
                            .shortcut(Shortcut::ZoomIn)
                            .size(36.)
                            .on_click(cx.listener(|this, _, _, cx| this.zoom(ZOOM_STEP, cx))),
                    )
                    .child(
                        IconButton::new("zoom-fit", "fit_width", t("Show the whole timeline"))
                            .shortcut(Shortcut::ZoomFit)
                            .size(36.)
                            .disabled(open.range.zoom <= 1.)
                            .on_click(cx.listener(|this, _, _, cx| this.zoom(0., cx))),
                    )
                    .child(
                        IconButton::new("shortcuts", "keyboard", t("Keyboard shortcuts"))
                            .size(36.)
                            .tooltip(|_, cx| cx.new(|_| ShortcutList).into())
                            .on_click(|_, _, cx| go(Go::Shortcuts, cx)),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .child(
                        div()
                            .w(px(HEADER_WIDTH))
                            .h(px(RULER + WAVE))
                            .flex_none()
                            .px(px(16.))
                            .flex()
                            .items_center()
                            .text_size(px(12.))
                            .text_color(s.text_muted)
                            .child(t("Original audio")),
                    )
                    .child(
                        div()
                            .id("ruler")
                            .flex_1()
                            .min_w_0()
                            .bg(s.raised)
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_ruler_down))
                            .on_scroll(cx.listener(Self::on_ruler_scroll))
                            .child(timeline::ruler(
                                open.range,
                                position,
                                open.peaks.clone(),
                                self.ruler_area.clone(),
                            )),
                    ),
            )
            .child(
                div()
                    .id("tracks")
                    .track_scroll(&self.tracks)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .id("tracks-content")
                            // The empty part below the tracks zooms as well.
                            .min_h_full()
                            .on_scroll(cx.listener(Self::on_tracks_scroll))
                            .flex()
                            .items_start()
                            .child(
                                div()
                                    .w(px(HEADER_WIDTH))
                                    .flex_none()
                                    .children(headers)
                                    .child(
                                        div().py(px(6.)).pl(px(4.)).child(
                                            Button::new(
                                                "new-character",
                                                t("New character"),
                                                Kind::Ghost,
                                            )
                                            .icon("add")
                                            .on_click(
                                                cx.listener(|this, _, window, cx| {
                                                    this.edit_character(None, window, cx)
                                                }),
                                            ),
                                        ),
                                    ),
                            )
                            .child(
                                div()
                                    .id("lanes")
                                    .flex_1()
                                    .min_w_0()
                                    .when(self.near_edge, |this| this.cursor_ew_resize())
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(Self::on_lanes_down),
                                    )
                                    .child(timeline::lanes(
                                        &open.project,
                                        open.selected,
                                        open.range,
                                        position,
                                        self.lanes_area.clone(),
                                        cx,
                                    )),
                            ),
                    ),
            )
            .child(
                div()
                    .id("scrollbar")
                    .flex_none()
                    .pl(px(HEADER_WIDTH))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_scrollbar_down))
                    .child(timeline::scrollbar(open.range, self.scrollbar_area.clone())),
            )
    }
}

/// The tooltip that lists all shortcuts.
struct ShortcutList;

impl Render for ShortcutList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = scheme(cx);
        let chosen = &store(cx).settings.shortcuts;
        let row = |name: &'static str, keys: String| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(20.))
                .h(px(24.))
                .child(name)
                .child(
                    div()
                        .text_color(if keys.is_empty() {
                            s.text_muted
                        } else {
                            s.text
                        })
                        .child(match keys.is_empty() {
                            true => t("Not set").to_string(),
                            false => keys,
                        }),
                )
        };
        let half = Shortcut::ALL.len().div_ceil(2);
        let columns = Shortcut::ALL.chunks(half).map(|shortcuts| {
            let rows = shortcuts.iter().map(|s| row(s.name(), s.label(chosen)));
            div().flex().flex_col().children(rows)
        });
        div()
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .rounded(px(12.))
            .bg(s.raised)
            .border_1()
            .border_color(s.line)
            .shadow_lg()
            .font_family(FONT)
            .text_size(px(12.))
            .text_color(s.text_secondary)
            .whitespace_nowrap()
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(s.text)
                    .child(t("Keyboard shortcuts")),
            )
            .child(div().flex().gap(px(32.)).children(columns))
            .child(
                div()
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(s.line)
                    .flex()
                    .flex_col()
                    .child(row(
                        t("Zoom at the mouse"),
                        tf(
                            "{} + mouse wheel, or just the wheel over the times",
                            &[&command_key()],
                        ),
                    ))
                    .child(row(
                        t("Move along the timeline"),
                        t("Shift + mouse wheel").into(),
                    )),
            )
            .child(
                div()
                    .text_color(s.text_muted)
                    .child(t("Click the button to change the keys")),
            )
    }
}
