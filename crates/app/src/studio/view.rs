//! What the studio looks like.

use super::{Dialog, LEAD, Live, Open, Studio, choose};
use crate::{
    motion::{animate, hover},
    shell::{Go, go, notify},
    shortcuts::Shortcut,
    store::store,
    theme::{MONO, character_color, mix, scheme},
    ui::{
        Button, IconButton, Kind, Tooltip, avatar, chip, dialog, empty_state, field, heading, icon,
        input, name_plate, panel, progress_bar, title,
    },
};
use gpui_kit::{prelude::*, *};
use std::time::Instant;
use trackcast_core::{
    Clip,
    dub::{Output, Person},
    i18n::{self, t, tf},
    matching::{self, STEP_MS},
    subtitles::format_time,
};

const LINE: f32 = 58.;
/// What records is red in every studio. Nothing else in the app is.
const RED: u32 = 0xE5484D;

impl Render for Studio {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.language.replace(i18n::language()) != Some(i18n::language()) {
            self.code.update(cx, |input, cx| {
                input.set_placeholder(t("Such as K7P-4XQ-92T"), window, cx)
            });
        }
        if std::mem::take(&mut self.refocus) && self.dialog.is_none() && self.job.is_none() {
            window.focus(&self.focus, cx);
        }
        if let Some(player) = self.player().cloned()
            && player.read(cx).is_playing()
        {
            player.update(cx, |player, cx| player.tick(window, cx));
            window.request_animation_frame();
        }
        if self.is_recording() {
            self.advance_recording(cx);
            window.request_animation_frame();
        }
        let content = if let Some((progress, _)) = &self.checking {
            window.request_animation_frame();
            let checking = panel(cx)
                .p(px(48.))
                .gap(px(16.))
                .child(t("Opening the pack…"))
                .child(progress_bar(progress.fraction(), cx));
            div().p(px(24.)).child(checking).into_any_element()
        } else if self.open.is_some() {
            self.workspace(window, cx).into_any_element()
        } else {
            self.landing(cx).into_any_element()
        };
        div()
            .id("studio")
            .track_focus(&self.focus)
            .size_full()
            .on_key_down(cx.listener(Self::on_key))
            .on_any_mouse_down(cx.listener(|this, _, window, cx| {
                // The shortcuts go on working after a click on a button.
                if this.dialog.is_none() {
                    window.focus(&this.focus, cx);
                }
            }))
            .on_drop(|paths: &ExternalPaths, _, cx| {
                if let Some(path) = paths.paths().first() {
                    go(Go::Dub(path.clone()), cx);
                }
            })
            .child(content)
            .children(self.render_dialog(window, cx))
    }
}

impl Studio {
    fn landing(&self, cx: &App) -> impl IntoElement + use<> {
        let s = scheme(cx);
        let step = |name, title: &'static str, body: &'static str| {
            panel(cx)
                .flex_1()
                .p(px(18.))
                .gap(px(6.))
                .child(icon(name, 26., s.text_secondary))
                .child(div().pt(px(6.)).child(heading(title)))
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(19.))
                        .text_color(s.text_muted)
                        .child(body),
                )
        };
        let start = empty_state(
            "upload_file",
            t("Bring a dub pack"),
            t("Open a Trackcast pack (.tcast) or a Choicer Voicer pack (.zip), or drop one here."),
            cx,
        )
        .child(
            div().pt(px(8.)).child(
                Button::new("import", t("Import pack"), Kind::Accent)
                    .icon("upload_file")
                    .on_click(|_, window, cx| choose(window, cx)),
            ),
        );
        div().id("studio-landing").size_full().overflow_y_scroll().child(
            div()
                .p(px(24.))
                .flex()
                .flex_col()
                .gap(px(14.))
                .child(title(t("Studio"), 28.))
                .child(panel(cx).child(start))
                .child(
                    div()
                        .flex()
                        .gap(px(14.))
                        .child(step(
                            "person",
                            t("Choose who you are"),
                            t("Take one character, or all of them."),
                        ))
                        .child(step(
                            "mic",
                            t("Record your lines"),
                            t("The film plays, counts you in and listens. Try again as often as you like."),
                        ))
                        .child(step(
                            "group",
                            t("Dub together"),
                            t("One of you starts a session and gets a short code. The others type it in, and you are connected."),
                        )),
                ),
        )
    }

    fn workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let bar = self.top_bar(cx);
        let screen = self.screen(cx);
        let line = self.line_pane(window, cx);
        let side = self.side(window, cx);
        div()
            .size_full()
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .children(bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .children(screen)
                            .children(line),
                    )
                    .children(side),
            )
    }

    fn face(open: &Open, person: &Person, size: f32, cx: &App) -> Div {
        match open.faces.get(&person.id) {
            Some((_, Some(face))) => div().size(px(size)).flex_none().child(
                img(face.clone())
                    .size_full()
                    .rounded_full()
                    .object_fit(ObjectFit::Cover),
            ),
            _ => avatar(&person.name, None, size, cx),
        }
    }

    fn top_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let s = scheme(cx);
        let open = self.open.as_ref()?;
        let (project, board) = (&open.dub.project, &open.dub.board);
        let name = match project.title.is_empty() {
            true => t("Untitled dub").to_string(),
            false => project.title.clone(),
        };
        let recorded = tf(
            "{} of {} recorded",
            &[&board.takes.len(), &project.clips.len()],
        );
        let live = open.live.as_ref();
        let online = live.map(|live| live.online.clone()).unwrap_or_default();
        let faces = online.iter().filter_map(|id| board.person(id)).take(6);
        let faces = faces.enumerate().map(|(index, person)| {
            // They overlap a little, each with a rim in the colour behind them.
            div()
                .when(index > 0, |this| this.ml(px(-8.)))
                .p(px(2.))
                .rounded_full()
                .bg(s.sheet)
                .child(Self::face(open, person, 28., cx))
        });
        let label = match live {
            None => t("Dub together"),
            Some(Live { is_lost: true, .. }) => t("Reconnecting…"),
            Some(Live { is_in: false, .. }) => t("Connecting…"),
            Some(_) => t("In a session"),
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(
                    IconButton::new("close-pack", "chevron_left", t("Close pack")).on_click(
                        cx.listener(|this, _, _, cx| {
                            if this.open.as_ref().is_some_and(|open| open.live.is_some()) {
                                return notify(t("Leave the session first."), cx);
                            }
                            this.close(cx);
                        }),
                    ),
                )
                .child(title(name, 20.).min_w_0().truncate())
                .child(chip(recorded, false, cx))
                .child(div().flex_1())
                .child(div().flex().children(faces))
                .child(
                    Button::new("session", label, Kind::Glass)
                        .icon("group")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pause(cx);
                            this.stop_recording(false, cx);
                            this.dialog = Some(Dialog::Session);
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("export-dub", t("Export"), Kind::Accent)
                        .icon("download")
                        .on_click(cx.listener(|this, _, _, cx| this.ask_to_export(cx))),
                ),
        )
    }

    fn screen(&self, cx: &App) -> Option<Div> {
        let s = scheme(cx);
        let open = self.open.as_ref()?;
        let position = open.player.as_ref().map_or(0, |p| p.read(cx).position());
        let frame = open.player.as_ref().and_then(|p| p.read(cx).frame.clone());
        let recording = open.recording.as_ref();
        // Counted from what is left until the line begins.
        let left = recording.and_then(|recording| {
            let waits = recording.plays_at.saturating_duration_since(Instant::now());
            let film = recording
                .clip
                .start_ms
                .saturating_sub(match recording.is_playing {
                    true => position.max(recording.from_ms),
                    false => recording.from_ms,
                });
            let left = (film + waits.as_millis() as u64).min(LEAD);
            (left > 0).then(|| left.div_ceil(LEAD / 3))
        });
        let speaks = recording.is_some() && left.is_none();
        let project = &open.dub.project;
        let shown = match recording {
            Some(recording) => Some(&recording.clip),
            None => project
                .clip_at(position)
                .filter(|_| store(cx).settings.subtitles),
        };
        let caption = shown.and_then(|clip| {
            let who = project.character(clip.character)?;
            let tint = character_color(&who.color, cx);
            Some((who.name.clone(), tint, clip.text.clone()))
        });
        Some(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .bg(black())
                .rounded(px(14.))
                .overflow_hidden()
                .children(frame.map(|frame| {
                    img(frame)
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(ObjectFit::Contain)
                }))
                .when(open.media_failed, |this| {
                    let path = project.video.display().to_string();
                    let heading = t("The video could not be opened");
                    this.child(
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(s.panel)
                            .child(empty_state("error", heading, &path, cx)),
                    )
                })
                // Rounds the corners over the picture, wherever that ends.
                .child(
                    div()
                        .absolute()
                        .inset(px(-14.))
                        .rounded(px(28.))
                        .border(px(14.))
                        .border_color(s.sheet),
                )
                .when(recording.is_some(), |this| {
                    let light = if speaks { 1. } else { 0.35 };
                    this.child(
                        div()
                            .absolute()
                            .top(px(16.))
                            .left(px(16.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(11.))
                            .py(px(5.))
                            .rounded_full()
                            .bg(black().opacity(0.75))
                            .text_color(white())
                            .text_size(px(12.5))
                            .font_weight(FontWeight::BOLD)
                            .child(dot(9., Hsla::from(rgb(RED)).opacity(light)))
                            .child(if speaks {
                                t("Recording")
                            } else {
                                t("Get ready")
                            }),
                    )
                })
                .children(left.map(|left| {
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .size(px(120.))
                                .rounded_full()
                                .bg(black().opacity(0.6))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(white())
                                .child(title(left.to_string(), 64.)),
                        )
                }))
                .children(caption.map(|(name, tint, text)| {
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
                                .px(px(12.))
                                .py(px(7.))
                                .rounded(px(10.))
                                .bg(black().opacity(0.75))
                                .text_color(white())
                                .child(name_plate(name, tint))
                                .child(div().min_w_0().line_clamp(4).text_ellipsis().child(text)),
                        )
                })),
        )
    }

    fn line_pane(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<Div> {
        let s = scheme(cx);
        let open = self.open.as_ref()?;
        let recording = open.recording.as_ref();
        let playing = self.is_playing(cx) && recording.is_none();
        let clip = self.clip();
        let project = &open.dub.project;
        let board = &open.dub.board;
        let who = clip.and_then(|clip| project.character(clip.character));
        let take = clip.and_then(|clip| board.takes.get(&clip.id));
        let taken = clip.and_then(|clip| self.taken_by(clip));
        let state = match (taken, take.and_then(|take| board.person(&take.by))) {
            _ if self.is_connecting() => t("Connecting…").to_string(),
            (Some(person), None) => tf("{} speaks this character.", &[&person.name]),
            // Otherwise it would not be clear why it cannot be recorded.
            (Some(person), Some(by)) if person.id != by.id => format!(
                "{} · {}",
                tf("Recorded by {}", &[&by.name]),
                tf("{} speaks this character.", &[&person.name])
            ),
            (_, Some(person)) => tf("Recorded by {}", &[&person.name]),
            (None, None) if take.is_some() => t("Recorded").to_string(),
            _ if clip.is_some_and(|clip| self.is_free(clip)) => {
                t("Take this character to record its lines.").to_string()
            }
            _ => t("Not recorded yet").to_string(),
        };
        let times =
            clip.map(|c| format!("{} – {}", format_time(c.start_ms), format_time(c.end_ms)));
        let position = open.player.as_ref().map_or(0, |p| p.read(cx).position());
        let late = store(cx).settings.recording_delay_ms as u64;
        let spoken = match (clip, recording) {
            (Some(clip), Some(recording)) => {
                let from = Open::shown_range(clip).0;
                let heard = recording.heard(from, position, late);
                heard.map(|(voice, start)| matching::peaks(&voice, start, from))
            }
            _ => open.take.as_ref().map(|(_, peaks)| peaks.clone()),
        };
        let spoken = spoken.unwrap_or_default();
        let score = clip.and_then(|clip| open.score(clip, &spoken));
        let strip = clip.map(|clip| {
            let (from, to) = Open::shown_range(clip);
            Strip {
                original: open.original(from, to),
                voice: spoken,
                line: (clip.start_ms - from, clip.end_ms - from),
                length: to - from,
                position: (from..=to).contains(&position).then(|| position - from),
                color: who.map_or(s.text, |who| character_color(&who.color, cx)),
            }
        });
        // Always one decimal, so that nothing jumps while it runs.
        let seconds = |ms: u64| {
            let text = format!("{:.1}", ms.div_ceil(100) as f64 / 10.);
            match i18n::language() {
                i18n::Language::Czech => text.replace('.', ","),
                i18n::Language::English => text,
            }
        };
        let countdown = recording.map(|recording| {
            let (start, end) = (recording.clip.start_ms, recording.clip.end_ms);
            let waits = recording
                .plays_at
                .saturating_duration_since(Instant::now())
                .as_millis() as u64;
            let position = position.max(recording.from_ms);
            if position < start {
                tf("Starts in {} s", &[&seconds(start - position + waits)])
            } else if position < end {
                tf("{} s left", &[&seconds(end - position)])
            } else {
                t("The line is over").to_string()
            }
        });
        let text = clip.map(|clip| clip.text.clone()).unwrap_or_default();
        let is_aside = clip.is_some_and(|clip| self.is_aside(clip.id));
        let may_record = clip.is_some_and(|clip| self.may_record(clip));
        let may_remove = clip.is_some_and(|clip| self.may_remove(clip.id));
        let busy = recording.is_some();
        Some(
            panel(cx)
                .flex_none()
                .p(px(16.))
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .children(who.map(|who| {
                            name_plate(who.name.clone(), character_color(&who.color, cx))
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.5))
                                .text_color(s.text_muted)
                                .when(busy, |this| {
                                    this.text_size(px(15.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(s.text)
                                })
                                .child(countdown.unwrap_or(state)),
                        )
                        .children(times.map(|times| {
                            div()
                                .flex_none()
                                .text_size(px(12.5))
                                .text_color(s.text_muted)
                                .child(times)
                        })),
                )
                .child(
                    div()
                        .h(px(54.))
                        .line_clamp(2)
                        .text_ellipsis()
                        .text_size(px(19.))
                        .line_height(px(27.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(text),
                )
                .children(strip.map(Strip::draw))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(self.record_button(window, cx))
                        .child(
                            Button::new("play-line", t("Play line"), Kind::Glass)
                                .icon("play_arrow")
                                .disabled(busy || open.player.is_none())
                                .on_click(cx.listener(|this, _, _, cx| this.play_line(cx))),
                        )
                        .child(
                            IconButton::new(
                                "play-all",
                                if playing { "pause" } else { "movie_edit" },
                                if playing {
                                    t("Pause")
                                } else {
                                    t("Play the film")
                                },
                            )
                            .shortcut(Shortcut::Play)
                            .disabled(busy || open.player.is_none())
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_play(cx))),
                        )
                        .child(div().flex_1())
                        .children(score.map(|score| {
                            div()
                                .id("match")
                                .px(px(4.))
                                .text_size(px(15.))
                                .font_weight(FontWeight::BOLD)
                                .child(tf("{} match", &[&i18n::percent(score as f64)]))
                                .tooltip(|_, cx| {
                                    let text =
                                        t("How well the timing and loudness follow the original");
                                    cx.new(|_| Tooltip(text.into())).into()
                                })
                        }))
                        .when(is_aside, |this| {
                            this.child(
                                IconButton::new(
                                    "bring-back",
                                    "schedule",
                                    t("Use the other recording"),
                                )
                                .disabled(busy || !may_record)
                                .on_click(cx.listener(|this, _, _, cx| this.bring_back(cx))),
                            )
                        })
                        .child(
                            IconButton::new("remove-take", "delete", t("Delete recording"))
                                .shortcut(Shortcut::DeleteLine)
                                .disabled(busy || !may_remove)
                                .on_click(cx.listener(|this, _, _, cx| this.ask_to_remove(cx))),
                        )
                        .child(
                            IconButton::new("previous-line", "chevron_left", t("Previous line"))
                                .shortcut(Shortcut::PreviousLine)
                                .disabled(busy)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.select_neighbour(false, cx)),
                                ),
                        )
                        .child(
                            IconButton::new("next-line", "chevron_right", t("Next line"))
                                .shortcut(Shortcut::NextLine)
                                .disabled(busy)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.select_neighbour(true, cx)),
                                ),
                        ),
                ),
        )
    }

    fn record_button(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let s = scheme(cx);
        let busy = self.is_recording();
        let is_free = !busy && self.clip().is_some_and(|clip| self.is_free(clip));
        let may_record = self.clip().is_some_and(|clip| self.may_record(clip));
        let disabled = !busy && !is_free && (!may_record || self.player().is_none());
        let id = ElementId::from("record");
        let (amount, on_hover) = hover(&id, window, cx);
        let on = animate("record-on", if busy { 1. } else { 0. }, window, cx);
        let red = Hsla::from(rgb(RED));
        let label = match (busy, is_free) {
            (true, _) => t("Stop"),
            (_, true) => t("Take character"),
            _ => t("Record"),
        };
        let back = mix(mix(s.accent, s.accent_hover, amount), red, on);
        let front = mix(s.on_accent, white(), on);
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label)
            .h(px(40.))
            .px(px(18.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(9.))
            .rounded_full()
            .bg(back)
            .text_color(front)
            .text_size(px(14.))
            .font_weight(FontWeight::BOLD)
            .children(match (busy, is_free) {
                (true, _) => Some(icon("stop", 20., front).into_any_element()),
                (_, true) => None,
                _ => Some(dot(11., red).into_any_element()),
            })
            .child(label)
            .on_hover(on_hover)
            .map(|this| match disabled {
                true => this.opacity(0.38),
                false => this
                    .cursor_pointer()
                    .tab_index(0)
                    .focus_visible(move |style| {
                        let halo = BoxShadow::new(px(0.), px(0.), s.text.opacity(0.45));
                        style.shadow(vec![halo.spread_radius(px(3.))])
                    })
                    .active(|style| style.opacity(0.7))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_recording(cx))),
            })
            .test_support()
    }

    fn side(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<Div> {
        let open = self.open.as_ref()?;
        let characters = &open.dub.project.characters;
        let roles: Vec<_> = characters
            .iter()
            .map(|character| self.role(open, character, window, cx))
            .collect();
        let shown = self.shown_lines();
        let count = shown.len();
        let filter = |id: &'static str, label, mine: bool| {
            let kind = match self.only_mine == mine {
                true => Kind::Glass,
                false => Kind::Ghost,
            };
            Button::new(id, label, kind).on_click(cx.listener(move |this, _, _, cx| {
                this.only_mine = mine;
                cx.notify();
            }))
        };
        let s = scheme(cx);
        let rows = cx.processor(
            move |this: &mut Self, range: std::ops::Range<usize>, window, cx| {
                let indices: Vec<usize> = shown.get(range).unwrap_or_default().to_vec();
                let rows = indices.into_iter();
                rows.filter_map(|index| this.line(index, window, cx))
                    .collect()
            },
        );
        Some(
            div()
                .w(px(330.))
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(
                    panel(cx)
                        .flex_none()
                        .max_h(relative(0.42))
                        .p(px(8.))
                        .child(
                            div()
                                .px(px(8.))
                                .pt(px(4.))
                                .pb(px(6.))
                                .child(heading(t("Characters"))),
                        )
                        .child(
                            div()
                                .id("roles")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .children(roles),
                        ),
                )
                .child(
                    panel(cx)
                        .flex_1()
                        .p(px(8.))
                        .child(
                            div()
                                .px(px(8.))
                                .pb(px(6.))
                                .flex()
                                .items_center()
                                .child(heading(t("Lines")).flex_1())
                                .child(filter("all-lines", t("All"), false))
                                .child(filter("my-lines", t("Mine"), true)),
                        )
                        .map(|this| match count {
                            0 => this.child(
                                div()
                                    .p(px(8.))
                                    .text_size(px(13.))
                                    .text_color(s.text_muted)
                                    .child(t("Take a character, and its lines show up here.")),
                            ),
                            _ => this.child(
                                uniform_list("studio-lines", count, rows)
                                    .flex_1()
                                    .min_h_0()
                                    .track_scroll(&self.lines),
                            ),
                        }),
                ),
        )
    }

    fn role(
        &self,
        open: &Open,
        character: &trackcast_core::Character,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let s = scheme(cx);
        let id = character.id;
        let key = ElementId::from(("role", id as usize));
        let (amount, on_hover) = hover(&key, window, cx);
        let board = &open.dub.board;
        let clips = open.dub.project.clips.iter();
        let clips = clips.filter(|clip| clip.character == id);
        let (mut all, mut done) = (0, 0);
        for clip in clips {
            all += 1;
            done += usize::from(board.takes.contains_key(&clip.id));
        }
        let speaker = board.cast.get(&id);
        let is_mine = speaker == Some(&open.me.id);
        let is_boss = open.live.as_ref().is_none_or(|live| live.session.is_host);
        let action = match speaker {
            None => Some(t("Take")),
            Some(_) if is_mine => Some(t("Give back")),
            Some(_) if open.live.is_none() => Some(t("Take over")),
            Some(_) if is_boss => Some(t("Set free")),
            Some(_) => None,
        };
        let person = speaker.and_then(|id| board.person(id));
        let label = match action {
            Some(action) => format!("{action}: {}", character.name),
            None => character.name.clone(),
        };
        div()
            .id(key)
            .role(Role::Button)
            .aria_label(label)
            .h(px(46.))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(px(10.))
            .bg(s.control.opacity(s.control.a * amount))
            .border_1()
            .border_color(transparent_black())
            .child(dot(12., character_color(&character.color, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.5))
                            .line_height(px(18.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(character.name.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.5))
                            .line_height(px(16.))
                            .text_color(s.text_muted)
                            .child(match person {
                                Some(person) => format!("{} · {done}/{all}", person.name),
                                None => format!("{} · {done}/{all}", t("Free")),
                            }),
                    ),
            )
            .children(person.map(|person| Self::face(open, person, 26., cx)))
            .when_some(action, |this, action| {
                this.child(
                    div()
                        .text_size(px(12.))
                        .text_color(mix(s.text_muted, s.text, amount))
                        .child(action),
                )
                .cursor_pointer()
                .tab_index(0)
                .focus_visible(move |style| style.border_color(s.text))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_role(id, cx)))
            })
            .on_hover(on_hover)
            .test_support()
    }

    fn line(
        &self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let s = scheme(cx);
        let open = self.open.as_ref()?;
        let project = &open.dub.project;
        let clip: &Clip = project.clips.get(index)?;
        let who = project.character(clip.character);
        let id = clip.id;
        let key = ElementId::from(("studio-line", id as usize));
        let (amount, on_hover) = hover(&key, window, cx);
        let selected = open.selected == Some(id);
        let board = &open.dub.board;
        let is_recorded = board.takes.contains_key(&id);
        let by = board.takes.get(&id).and_then(|take| board.person(&take.by));
        let color = who.map_or(s.text_muted, |who| character_color(&who.color, cx));
        let dimmed = self.taken_by(clip).is_some() && !is_recorded;
        let back = match selected {
            true => s.control_hover,
            false => s.control.opacity(s.control.a * amount),
        };
        Some(
            div().h(px(LINE)).w_full().pb(px(2.)).child(
                div()
                    .id(key)
                    .role(Role::ListBoxOption)
                    .aria_label(clip.text.clone())
                    .aria_selected(selected)
                    .size_full()
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .rounded(px(10.))
                    .bg(back)
                    .cursor_pointer()
                    .when(dimmed, |this| this.opacity(0.5))
                    .child(
                        div()
                            .w(px(4.))
                            .h(px(34.))
                            .flex_none()
                            .rounded_full()
                            .bg(color),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .line_height(px(16.))
                                    .text_color(s.text_muted)
                                    .child(format!(
                                        "{} · {}",
                                        format_time(clip.start_ms),
                                        who.map_or("", |who| who.name.as_str())
                                    )),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.5))
                                    .line_height(px(19.))
                                    .child(clip.text.replace('\n', " ")),
                            ),
                    )
                    .children(by.map(|person| Self::face(open, person, 22., cx)))
                    .when(is_recorded, |this| this.child(icon("check", 18., s.text)))
                    .on_hover(on_hover)
                    .on_click(cx.listener(move |this, _, _, cx| this.select(Some(id), cx)))
                    .test_support(),
            ),
        )
    }

    fn render_dialog(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(job) = &self.job {
            window.request_animation_frame();
            let progress = job.progress.clone();
            let cancel = Button::new("cancel-job", t("Cancel"), Kind::Ghost)
                .on_click(move |_, _, _| progress.cancel());
            let bar = progress_bar(job.progress.fraction(), cx);
            return Some(dialog(
                job.label.clone(),
                480.,
                bar,
                vec![cancel],
                window,
                cx,
            ));
        }
        let close = |label| {
            Button::new("close-dialog", label, Kind::Ghost).on_click(cx.listener(
                |this, _, _, cx| {
                    this.dialog = None;
                    this.refocus = true;
                    cx.notify();
                },
            ))
        };
        match self.dialog.clone()? {
            Dialog::Remove(clip) => {
                let remove = Button::new("remove-now", t("Delete"), Kind::Accent)
                    .icon("delete")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.refocus = true;
                        this.remove_take(clip, cx)
                    }));
                let text = t("The original will be heard again until somebody records this line.");
                Some(dialog(
                    t("Delete this recording?"),
                    420.,
                    div().child(text),
                    vec![close(t("Cancel")), remove],
                    window,
                    cx,
                ))
            }
            Dialog::Export => {
                let open = self.open.as_ref()?;
                let sound = Button::new("export-sound", t("Only the sound"), Kind::Glass)
                    .icon("music_note")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.export(Output::Sound, window, cx)),
                    );
                let video = Button::new("export-video", t("Whole video"), Kind::Accent)
                    .icon("download")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.export(Output::Video, window, cx)),
                    );
                let missing = open.dub.project.clips.len() - open.dub.board.takes.len();
                let missing = (missing > 0).then(|| {
                    tf(
                        "Lines that are not recorded yet: {}. The original will be heard there.",
                        &[&missing],
                    )
                });
                let free = open.free_characters();
                let free = (missing.is_some() && !free.is_empty())
                    .then(|| tf("Nobody has taken yet: {}", &[&free.join(", ")]));
                let content = div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(t(
                        "Save the film with your voices, or only everything that is heard in it.",
                    ))
                    .children(missing.map(|text| hint(text, cx)))
                    .children(free.map(|text| hint(text, cx)));
                let actions = vec![close(t("Cancel")), sound, video];
                Some(dialog(t("Export"), 480., content, actions, window, cx))
            }
            Dialog::Session => {
                let open = self.open.as_ref()?;
                match &open.live {
                    None => Some(self.start_dialog(open, close(t("Cancel")), window, cx)),
                    Some(live) => {
                        let label = match live.session.is_host {
                            true => t("End session"),
                            false if live.is_leaving => t("Leave without waiting"),
                            false => t("Leave session"),
                        };
                        let leave = Button::new("leave-session", label, Kind::Glass)
                            .on_click(cx.listener(|this, _, _, cx| this.leave_session(cx)));
                        let content = self.live_details(open, live, cx);
                        let actions = vec![leave, close(t("Close"))];
                        let heading = match live.is_in {
                            true => t("In a session"),
                            false => t("Connecting…"),
                        };
                        Some(dialog(heading, 520., content, actions, window, cx))
                    }
                }
            }
        }
    }

    /// To host or to join.
    fn start_dialog(
        &self,
        open: &Open,
        cancel: Button,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let s = scheme(cx);
        let part = |heading_text: &'static str, body: &'static str| {
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .p(px(14.))
                .rounded(px(12.))
                .bg(s.control)
                .child(heading(heading_text).text_color(s.text))
                .child(body)
        };
        let host = part(
            t("Host a session"),
            t("You get a short code for your friends. Nothing has to be set up."),
        )
        .child(
            div().pt(px(4.)).flex().child(
                Button::new("host", t("Start a session"), Kind::Glass)
                    .icon("group")
                    .on_click(cx.listener(|this, _, _, cx| this.host(cx))),
            ),
        );
        let focused = self.code.focus_handle(cx).is_focused(window);
        let is_empty = self.code.read(cx).value().trim().is_empty();
        let join = part(
            t("Join a session"),
            t("Type in the code of a friend. You need the same pack file they have."),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(field(t("Session code"), focused, input(&self.code), cx).flex_1())
                .child(
                    Button::new("join", t("Join"), Kind::Accent)
                        .disabled(is_empty)
                        .on_click(cx.listener(|this, _, _, cx| this.join(cx))),
                ),
        );
        let content = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(host)
            .child(join)
            .child(self.pack_code(open, cx));
        dialog(t("Dub together"), 520., content, vec![cancel], window, cx)
    }

    /// Lets friends compare whether they have the same file.
    fn pack_code(&self, open: &Open, cx: &App) -> Div {
        let s = scheme(cx);
        let sha256 = open.dub.sha256.clone();
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(icon("verified", 20., s.text_muted))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(11.5))
                    .text_color(s.text_muted)
                    .child(t(
                        "SHA-256 · everyone in a session needs a file with this code",
                    ))
                    .child(
                        div()
                            .truncate()
                            .font_family(MONO)
                            .text_size(px(11.))
                            .child(sha256.clone()),
                    ),
            )
            .child(copy_button("copy-hash", sha256, Kind::Ghost))
    }

    fn live_details(&self, open: &Open, live: &Live, cx: &App) -> Div {
        let s = scheme(cx);
        let is_here = |id: &String| live.online.contains(id);
        // Those who are here first, and then whoever has left something behind.
        let (here, away): (Vec<_>, Vec<_>) = {
            let people = open.dub.board.people.iter();
            people.partition(|person| is_here(&person.id))
        };
        let people = here.into_iter().chain(away).map(|person| {
            let is_me = person.id == open.me.id;
            let is_away = !is_here(&person.id);
            div()
                .h(px(38.))
                .flex()
                .items_center()
                .gap(px(10.))
                .when(is_away, |this| this.opacity(0.6))
                .child(Self::face(open, person, 28., cx))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(s.text)
                        .text_size(px(13.5))
                        .child(person.name.clone()),
                )
                .when(is_me, |this| this.child(chip(t("You"), false, cx)))
                .when(is_away, |this| {
                    this.child(chip(t("Not here now"), false, cx))
                })
        });
        let about_leaving = if live.session.is_host {
            t("Friends can leave as soon as they are finished, and you keep their recordings. Only you have to stay.").to_string()
        } else if !live.is_in {
            t("Connecting…").to_string()
        } else if live.is_leaving {
            tf(
                "Leaving as soon as the host has your last recordings: {}",
                &[&live.unsent],
            )
        } else if live.unsent > 0 {
            tf("Recordings on their way to the host: {}", &[&live.unsent])
        } else {
            t("The host has everything you recorded, so you can leave whenever you are finished. With the same code you can come back for the lines of the others.").to_string()
        };
        let free = open.free_characters();
        let free = (live.is_in && !free.is_empty())
            .then(|| tf("Nobody has taken yet: {}", &[&free.join(", ")]));
        let code = live.session.code.to_string();
        let code = live.session.is_host.then(|| {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(10.))
                .p(px(18.))
                .rounded(px(12.))
                .bg(s.control)
                .child(t("Tell your friends this code"))
                .child(title(code.clone(), 38.).text_color(s.text))
                .child(copy_button("copy-code", code, Kind::Accent))
                .child(div().text_size(px(12.)).text_color(s.text_muted).child(
                    match live.is_findable {
                        true => {
                            t("They can join from anywhere, for as long as the session is open.")
                        }
                        false => t("Connecting to the internet…"),
                    },
                ))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .children(code)
            .child(
                div()
                    .id("people")
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .children(people),
            )
            .children(free.map(|text| hint(text, cx)))
            .child(div().text_size(px(13.)).child(about_leaving))
            .child(self.pack_code(open, cx))
    }
}

/// Something to know, which does not stop anybody.
fn hint(text: String, cx: &App) -> Div {
    let s = scheme(cx);
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(12.))
        .py(px(9.))
        .rounded(px(10.))
        .bg(s.control)
        .text_size(px(13.))
        .text_color(s.text)
        .child(icon("info", 18., s.text_secondary))
        .child(div().flex_1().min_w_0().child(text))
}

/// The original above and the voice below, so that they can be compared while speaking.
/// All times count from the left edge.
struct Strip {
    original: Vec<f32>,
    voice: Vec<f32>,
    line: (u64, u64),
    length: u64,
    position: Option<u64>,
    color: Hsla,
}

impl Strip {
    fn draw(self) -> impl IntoElement {
        const HEIGHT: f32 = 64.;
        let paint = move |bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
            let s = scheme(cx);
            let width = f32::from(bounds.size.width);
            let x = |ms: u64| px(width * ms as f32 / self.length.max(1) as f32);
            let block = |left: Pixels, right: Pixels, top: f32, height: f32| {
                let corner = bounds.origin + point(left, px(top));
                Bounds::new(corner, size(right - left, px(height)))
            };
            let (start, end) = (x(self.line.0), x(self.line.1));
            window.paint_quad(fill(block(start, end, 0., HEIGHT), s.control).corner_radii(px(8.)));
            let half = HEIGHT / 2.;
            // The voice is measured by its own loudest moment, but noise stays small.
            let draw = |peaks: &[f32], least: f32, up: bool, inside: Hsla, window: &mut Window| {
                let loudest = peaks.iter().copied().fold(least, f32::max);
                for (step, peak) in peaks.iter().enumerate() {
                    let at = step as u64 * STEP_MS;
                    if at >= self.length {
                        break;
                    }
                    let is_line = (self.line.0..self.line.1).contains(&at);
                    let color = inside.opacity(if is_line { 1. } else { 0.35 });
                    let height = (peak / loudest * (half - 5.)).max(1.);
                    let top = if up { half - 1. - height } else { half + 1. };
                    let (left, right) = (x(at), x(at + STEP_MS));
                    let gap = ((right - left) * 0.25).min(px(1.));
                    window.paint_quad(fill(block(left, right - gap, top, height), color));
                }
            };
            draw(&self.original, 0.05, true, s.text_muted, window);
            draw(&self.voice, 0.05, false, self.color, window);
            // Where to begin and where to stop.
            for edge in [start, end] {
                window.paint_quad(fill(
                    block(edge - px(1.), edge + px(1.), 0., HEIGHT),
                    s.text,
                ));
            }
            if let Some(position) = self.position {
                let at = x(position);
                let line = block(at - px(1.), at + px(1.), 0., HEIGHT);
                window.paint_quad(fill(line, rgb(RED)));
            }
        };
        canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| paint(bounds, window, cx),
        )
        .w_full()
        .h(px(HEIGHT))
    }
}

fn dot(size: f32, color: Hsla) -> Div {
    div().size(px(size)).flex_none().rounded_full().bg(color)
}

fn copy_button(id: &'static str, text: String, kind: Kind) -> Button {
    Button::new(id, t("Copy"), kind).on_click(move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        notify(t("Copied"), cx);
    })
}
