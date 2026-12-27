//! The editor's dialogs: exporting, characters and running tasks.

use super::Editor;
use crate::{
    shell::{Go, dialog_failed, go, notify},
    store::store,
    theme::{character_color, readable_on, scheme},
    ui::{Button, Kind, chip, dialog, field, icon, input, keep_enter, progress_bar},
};
use gpui_kit::{
    component::input::{InputEvent, InputState},
    prelude::*,
    *,
};
use trackcast_core::{
    i18n::{t, tf},
    legacy, pack,
    pack::PackKind,
    project::PALETTE,
};

pub enum Dialog {
    Character {
        /// `None` while making a new one.
        id: Option<u32>,
        name: Entity<InputState>,
        color: String,
        _enter: Subscription,
    },
    Export {
        kind: PackKind,
        /// Continue in the studio with the exported file.
        to_studio: bool,
    },
}

const MAX_CHARACTER_NAME: usize = 60;

impl Editor {
    pub(super) fn edit_character(
        &mut self,
        id: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &self.open else {
            return;
        };
        let (current, color) = match id.and_then(|id| open.project.character(id)) {
            Some(character) => (character.name.clone(), character.color.clone()),
            None => (String::new(), open.project.next_color().to_string()),
        };
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t("Who is speaking?"))
                .default_value(current)
        });
        window.focus(&name.focus_handle(cx), cx);
        let _enter = cx.subscribe_in(&name, window, |this, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.save_character(cx);
            }
            cx.notify();
        });
        self.dialog = Some(Dialog::Character {
            id,
            name,
            color,
            _enter,
        });
        cx.notify();
    }

    fn save_character(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Character {
            id, name, color, ..
        }) = &self.dialog
        else {
            return;
        };
        let (id, color) = (*id, color.clone());
        let name = name.read(cx).value();
        let name: String = name.trim().chars().take(MAX_CHARACTER_NAME).collect();
        if name.is_empty() {
            return;
        }
        let saved = self.edit(cx, |project| {
            let id = id.unwrap_or_else(|| project.add_character(&name));
            if let Some(character) = project.characters.iter_mut().find(|c| c.id == id) {
                (character.name, character.color) = (name, color);
            }
            id
        });
        if let (Some(open), Some(saved)) = (&mut self.open, saved)
            && id.is_none()
        {
            open.character = saved;
        }
        self.close_dialog(cx);
    }

    fn delete_character(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.edit(cx, |project| project.remove_character(id));
        if let Some(open) = &mut self.open {
            open.selected = open
                .selected
                .filter(|clip| open.project.clip(*clip).is_some());
            if open.character == id {
                open.character = open.project.characters.first().map_or(0, |c| c.id);
            }
        }
        self.fill_inputs(window, cx);
        self.close_dialog(cx);
        notify(
            t("Character deleted. Undo brings it back with its lines."),
            cx,
        );
    }

    pub(super) fn close_dialog(&mut self, cx: &mut Context<Self>) {
        self.dialog = None;
        self.refocus = true;
        cx.notify();
    }

    pub(super) fn start_export(&mut self, to_studio: bool, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let project = &open.project;
        let untold = project.clips.iter().find(|c| c.text.trim().is_empty());
        let problem = if project.title.is_empty() {
            Some(t("Give the dub a title first."))
        } else if project.clips.is_empty() {
            Some(t("Add at least one line first."))
        } else if untold.is_some() {
            Some(t("This line has no text yet. Every line needs some."))
        } else if !project.video.is_file() {
            Some(t("The video is missing, so it cannot be exported."))
        } else if open.media_failed {
            Some(t(
                "The video could not be opened, so it cannot be exported.",
            ))
        } else if open.player.is_none() {
            Some(t("The video is not ready, so it cannot be exported yet."))
        } else {
            None
        };
        if let Some(problem) = problem {
            if let (Some(clip), false) = (untold.cloned(), project.title.is_empty())
                && let Some(open) = &mut self.open
            {
                open.selected = Some(clip.id);
                open.character = clip.character;
                self.show_track();
                self.seek(clip.start_ms, cx);
                self.refill = true;
            }
            return notify(problem, cx);
        }
        self.pause(cx);
        self.dialog = Some(Dialog::Export {
            // The studio is Trackcast's own, so it gets the better format.
            kind: if to_studio {
                PackKind::Trackcast
            } else {
                store(cx).settings.export_format
            },
            to_studio,
        });
        cx.notify();
    }

    fn export(
        &mut self,
        kind: PackKind,
        to_studio: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &self.open else {
            return;
        };
        let project = open.project.clone();
        self.close_dialog(cx);
        let extension = match kind {
            PackKind::Trackcast => "tcast",
            PackKind::ChoicerVoicer => "zip",
        };
        let safe: String = project
            .title
            .chars()
            .map(|c| {
                if "/\\:*?\"<>|".contains(c) || c.is_control() {
                    '_'
                } else {
                    c
                }
            })
            .take(80)
            .collect();
        let folder = store(cx).export_folder();
        let quality = store(cx).settings.export_quality;
        let name = format!("{}.{extension}", safe.trim_matches(['.', ' ']));
        let target = cx.prompt_for_new_path(&folder, Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            let mut target = match target.await {
                Ok(Ok(Some(target))) => target,
                Ok(Err(error)) => {
                    let _ = cx.update(|_, cx| dialog_failed(&error, cx));
                    return;
                }
                _ => return,
            };
            if target.extension().is_none_or(|e| e != extension) {
                target.as_mut_os_string().push(format!(".{extension}"));
                // The file dialog could not have asked about this name.
                if target.exists() {
                    let _ = cx.update(|_, cx| {
                        notify(
                            tf(
                                "{} already exists. Choose another name.",
                                &[&target.display()],
                            ),
                            cx,
                        )
                    });
                    return;
                }
            }
            let _ = this.update_in(cx, |this, window, cx| {
                // Something else may have been started while the file dialog was open.
                if this.is_busy(cx) {
                    return;
                }
                let output = target.clone();
                this.run_job(
                    tf("Exporting “{}”…", &[&project.title]),
                    window,
                    cx,
                    move |progress| match kind {
                        PackKind::Trackcast => pack::export(&project, &output, quality, progress),
                        PackKind::ChoicerVoicer => legacy::export(&project, &output, progress),
                    },
                    move |_, (), _, cx| {
                        notify(tf("Saved to {}", &[&target.display()]), cx);
                        if to_studio {
                            go(Go::Dub(target), cx);
                        }
                    },
                );
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_dialog(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if let Some(job) = &self.job {
            window.request_animation_frame();
            let progress = job.progress.clone();
            return Some(
                dialog(
                    job.label.clone(),
                    480.,
                    progress_bar(job.progress.fraction(), cx),
                    vec![
                        Button::new("cancel-job", t("Cancel"), Kind::Ghost)
                            .on_click(move |_, _, _| progress.cancel()),
                    ],
                    window,
                    cx,
                )
                .into_any_element(),
            );
        }
        let cancel = Button::new("cancel", t("Cancel"), Kind::Ghost)
            .on_click(cx.listener(|this, _, _, cx| this.close_dialog(cx)));
        Some(match self.dialog.as_ref()? {
            Dialog::Character {
                id, name, color, ..
            } => {
                let empty = name.read(cx).value().trim().is_empty();
                let focused = name.focus_handle(cx).is_focused(window);
                let mut actions = vec![];
                if let Some(id) = *id {
                    actions.push(
                        Button::new("delete-character", t("Delete with lines"), Kind::Ghost)
                            .icon("delete")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.delete_character(id, window, cx)
                            })),
                    );
                }
                actions.push(cancel);
                actions.push(
                    Button::new("save-character", t("Save"), Kind::Accent)
                        .disabled(empty)
                        .on_click(cx.listener(|this, _, _, cx| this.save_character(cx))),
                );
                let content = div()
                    .flex()
                    .flex_col()
                    .gap(px(20.))
                    .child(field(t("Name"), focused, input(name), cx))
                    .child(self.swatches(color, cx));
                let title = if id.is_some() {
                    t("Edit character")
                } else {
                    t("New character")
                };
                dialog(title, 480., content, actions, window, cx).into_any_element()
            }
            Dialog::Export { kind, to_studio } => {
                let (kind, to_studio) = (*kind, *to_studio);
                let content = div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .on_key_down(keep_enter)
                    .child(self.format_option(
                        PackKind::Trackcast,
                        kind,
                        t("Trackcast pack (.tcast)"),
                        t("More optimized: one modern video instead of hundreds of separate sound and picture files. Does not work in Choicer Voicer."),
                        cx,
                    ))
                    .child(self.format_option(
                        PackKind::ChoicerVoicer,
                        kind,
                        t("Choicer Voicer pack (.zip)"),
                        t("Less optimized: larger, and it may take longer to export. Works in Choicer Voicer as well as in Trackcast."),
                        cx,
                    ));
                let export =
                    Button::new("export", t("Export"), Kind::Accent).on_click(cx.listener(
                        move |this, _, window, cx| this.export(kind, to_studio, window, cx),
                    ));
                let title = if to_studio {
                    t("Export for the studio")
                } else {
                    t("Export dub pack")
                };
                dialog(title, 560., content, vec![cancel, export], window, cx).into_any_element()
            }
        })
    }

    fn swatches(&self, chosen: &str, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let s = scheme(cx);
        let chosen = chosen.to_string();
        div()
            .flex()
            .gap(px(8.))
            .on_key_down(keep_enter)
            .children(PALETTE.iter().enumerate().map(|(index, hex)| {
                let selected = *hex == chosen;
                div()
                    .id(("swatch", index))
                    .role(Role::RadioButton)
                    .aria_label(tf("Color {}", &[&(index + 1)]))
                    .size(px(34.))
                    .rounded_full()
                    .aria_toggled(selected.into())
                    .tab_index(0)
                    // A click leaves the keyboard in the name field.
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .cursor_pointer()
                    .bg(character_color(hex, cx))
                    .border_2()
                    .border_color(if selected {
                        s.text
                    } else {
                        transparent_black()
                    })
                    .focus_visible(move |style| style.border_color(s.text_muted))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(selected, |this| {
                        this.child(icon("check", 18., readable_on(character_color(hex, cx))))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(Dialog::Character { color, .. }) = &mut this.dialog {
                            *color = hex.to_string();
                        }
                        cx.notify();
                    }))
            }))
    }

    fn format_option(
        &self,
        option: PackKind,
        chosen: PackKind,
        title: &'static str,
        body: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let s = scheme(cx);
        let selected = option == chosen;
        let ring = if selected { s.text } else { s.text_muted };
        div()
            .id(title)
            .role(Role::RadioButton)
            .aria_label(title)
            .aria_toggled(selected.into())
            .tab_index(0)
            .cursor_pointer()
            .flex()
            .gap(px(16.))
            .p(px(16.))
            .rounded(px(12.))
            .border_1()
            .border_color(if selected { s.text } else { s.line })
            .focus_visible(move |style| style.border_color(s.text).border_2())
            .bg(if selected {
                s.control
            } else {
                transparent_black()
            })
            .child(
                div()
                    .mt(px(2.))
                    .size(px(20.))
                    .flex_none()
                    .rounded_full()
                    .border_2()
                    .border_color(ring)
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(selected, |this| {
                        this.child(div().size(px(10.)).rounded_full().bg(ring))
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .text_size(px(16.))
                            .line_height(px(24.))
                            .text_color(s.text)
                            .child(title)
                            .when(option == PackKind::Trackcast, |this| {
                                this.child(chip(t("Recommended"), true, cx))
                            }),
                    )
                    .child(body),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(Dialog::Export { kind, .. }) = &mut this.dialog {
                    *kind = option;
                }
                cx.notify();
            }))
            .test_support()
    }
}
