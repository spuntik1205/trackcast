use crate::{
    colors::ColorSettings,
    microphone::input_devices,
    motion::{appear_nth, rise},
    player::output_devices,
    shell::{Go, Page, go, notify, pick},
    shortcuts::{self, Shortcut},
    store::{LanguageChoice, Settings, Store, ThemeChoice, change_settings, store},
    theme::scheme,
    ui::{
        Button, IconButton, Kind, Select, Toggle, avatar, follow_focus, heading, input, panel,
        title,
    },
};
use gpui_kit::{
    component::{
        input::{InputEvent, InputState},
        slider::{Slider, SliderEvent, SliderState},
    },
    prelude::*,
    *,
};
use std::path::{Path, PathBuf};
use trackcast_core::{
    i18n::{Noun, count, describe, percent, t, tf},
    media::{self, Ffmpeg, Quality},
    pack::PackKind,
};

/// Which of the sections has the shortcuts.
const SHORTCUTS: usize = 5;
const MAX_NAME_CHARS: usize = 32;
const LINE_SECONDS: [u32; 6] = [1, 2, 3, 4, 5, 8];
const PREVIEW_HEIGHTS: [u32; 4] = [360, 540, 720, 1080];

pub struct SettingsPage {
    name: Entity<InputState>,
    volume: Entity<SliderState>,
    devices: Vec<String>,
    microphones: Vec<String>,
    /// `None` while checking, then what was found.
    ffmpeg: Option<Option<Ffmpeg>>,
    data_mb: Option<u64>,
    colors: Entity<ColorSettings>,
    scroll: ScrollHandle,
    /// The shortcut that waits for its new keys, and what listens for them.
    recording: Option<(Shortcut, Subscription)>,
    /// Listens until the recorded key is released.
    held_key: Option<Subscription>,
    /// Scroll to the shortcuts once they are drawn.
    show_shortcuts: bool,
    _subscriptions: Vec<Subscription>,
}

pub fn clean_name(name: &str) -> String {
    name.trim().chars().take(MAX_NAME_CHARS).collect()
}

/// Cuts off what would not be saved, so that nobody misses it later.
pub fn limit_name(input: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    let typed = input.read(cx).value();
    if typed.chars().count() > MAX_NAME_CHARS {
        let cut: String = typed.chars().take(MAX_NAME_CHARS).collect();
        input.update(cx, |input, cx| {
            let at = input.cursor_position();
            input.set_value(cut, window, cx);
            input.set_cursor_position(at, window, cx);
        });
    }
}

/// Lets the user choose a profile picture and stores it.
pub fn choose_picture(window: &mut Window, cx: &mut App) {
    pick(t("Choose picture"), false, window, cx, |path, _, cx| {
        set_picture(Some(path), cx)
    });
}

pub fn set_picture(path: Option<PathBuf>, cx: &mut App) {
    let imported = path
        .map(|path| store(cx).import_picture(&path))
        .transpose()
        .and_then(|picture| {
            let store = cx.global_mut::<Store>();
            store.set_picture(picture);
            store.save_profile()
        });
    if let Err(error) = imported {
        notify(describe(&error), cx);
    }
    cx.refresh_windows();
}

/// Changes the keys of a shortcut and tells which others have lost theirs.
fn change_shortcut(cx: &mut App, change: impl FnOnce(&mut shortcuts::Chosen) -> Vec<Shortcut>) {
    let mut lost = Vec::new();
    change_settings(cx, |settings| lost = change(&mut settings.shortcuts));
    if !lost.is_empty() {
        let names: Vec<_> = lost.iter().map(|shortcut| shortcut.name()).collect();
        let message = tf("These keys no longer do this: {}", &[&names.join(", ")]);
        notify(message, cx);
    }
}

fn folder_size(folder: &Path) -> u64 {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    entries
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => folder_size(&entry.path()),
            Ok(kind) if kind.is_file() => entry.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

impl SettingsPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let current = store(cx).profile.name.clone();
        let name = cx.new(|cx| InputState::new(window, cx).default_value(current));
        let loudness = store(cx).settings.volume * 100.;
        let volume = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(100.)
                .step(1.)
                .default_value(loudness)
        });
        let _subscriptions = vec![
            cx.subscribe_in(&name, window, |_, input, event: &InputEvent, window, cx| {
                limit_name(input, window, cx);
                let name = clean_name(&input.read(cx).value());
                if matches!(event, InputEvent::Change) && !name.is_empty() {
                    let store = cx.global_mut::<Store>();
                    store.profile.name = name;
                    if let Err(error) = store.save_profile() {
                        notify(tf("Could not save your name: {}", &[&describe(&error)]), cx);
                    }
                    cx.refresh_windows();
                }
                cx.notify();
            }),
            cx.subscribe(&volume, |_, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(value) = event {
                    let volume = value.start() / 100.;
                    change_settings(cx, |s| s.volume = volume);
                }
            }),
        ];
        let shown_first = store(cx).settings.start_page == Page::Settings;
        let mut page = Self {
            name,
            volume,
            devices: Vec::new(),
            microphones: Vec::new(),
            ffmpeg: None,
            data_mb: None,
            colors: cx.new(|cx| ColorSettings::new(window, cx)),
            scroll: ScrollHandle::new(),
            recording: None,
            held_key: None,
            show_shortcuts: false,
            _subscriptions,
        };
        // Looking for sound devices takes a moment, so only do it when needed.
        if shown_first {
            page.reload(window, cx);
        }
        page
    }

    /// Called whenever the page is shown.
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = store(cx).profile.name.clone();
        self.name
            .update(cx, |input, cx| input.set_value(current, window, cx));
        let volume = store(cx).settings.volume * 100.;
        self.volume
            .update(cx, |slider, cx| slider.set_value(volume, window, cx));
        let root = store(cx).root().to_path_buf();
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move {
                    (
                        output_devices(),
                        media::ffmpeg_info(),
                        folder_size(&root),
                        input_devices(),
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.devices = found.0;
                this.microphones = found.3;
                this.ffmpeg = Some(found.1);
                this.data_mb = Some(found.2.div_ceil(1_000_000));
                cx.notify();
            });
        })
        .detach();
    }

    fn row(
        name: &'static str,
        description: impl Into<SharedString>,
        control: impl IntoElement,
        cx: &App,
    ) -> Div {
        let s = scheme(cx);
        div()
            .flex()
            .items_center()
            .gap(px(20.))
            .min_h(px(40.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(px(14.)).line_height(px(20.)).child(name))
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(s.text_muted)
                            .child(description.into()),
                    ),
            )
            .child(control)
    }

    fn toggle(
        id: &'static str,
        name: &'static str,
        description: &'static str,
        on: bool,
        change: fn(&mut Settings, bool),
        cx: &App,
    ) -> Div {
        let toggle = Toggle::new(id, name, on, move |on, _, cx| {
            change_settings(cx, |settings| change(settings, on))
        });
        Self::row(name, description, toggle, cx)
    }

    /// Chooses one of the sound devices, or whatever the system uses.
    fn device(
        id: &'static str,
        name: &'static str,
        found: &[String],
        wanted: &Option<String>,
        change: fn(&mut Settings, Option<String>),
    ) -> Select {
        let mut devices = vec![None];
        devices.extend(found.iter().cloned().map(Some));
        // Keep showing a device that is unplugged at the moment.
        if !devices.contains(wanted) {
            devices.push(wanted.clone());
        }
        let chosen = devices.iter().position(|d| d == wanted).unwrap_or(0);
        let labels = devices.iter().map(|device| match device {
            Some(name) => name.clone().into(),
            None => t("System default").into(),
        });
        let labels = labels.collect();
        Select::new(id, name, labels, chosen, move |index, _, cx| {
            let device = devices[index].clone();
            change_settings(cx, |settings| change(settings, device));
        })
    }

    /// A row that chooses one of several values.
    fn choice<T: Copy + PartialEq + 'static>(
        id: &'static str,
        name: &'static str,
        description: &'static str,
        options: Vec<(T, String)>,
        current: T,
        change: fn(&mut Settings, T),
        cx: &App,
    ) -> Div {
        let chosen = options
            .iter()
            .position(|(value, _)| *value == current)
            .unwrap_or(0);
        let (values, labels): (Vec<T>, Vec<SharedString>) = options
            .into_iter()
            .map(|(value, label)| (value, label.into()))
            .unzip();
        let select = Select::new(id, name, labels, chosen, move |index, _, cx| {
            change_settings(cx, |settings| change(settings, values[index]));
        });
        Self::row(name, description, select, cx)
    }

    fn profile(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let s = scheme(cx);
        let profile = store(cx).profile.clone();
        let focused = self.name.focus_handle(cx).is_focused(window);
        let is_empty = clean_name(&self.name.read(cx).value()).is_empty();
        let hint = if is_empty {
            t("Enter a name. Until then, your previous one is kept.")
        } else {
            t("People you dub with see it")
        };
        let has_picture = profile.picture.is_some();
        let picture = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(avatar(&profile.name, profile.picture, 44., cx))
            .child(
                Button::new("picture", t("Change picture"), Kind::Glass)
                    .icon("add_a_photo")
                    .on_click(|_, window, cx| choose_picture(window, cx)),
            )
            .when(has_picture, |this| {
                this.child(
                    IconButton::new("no-picture", "delete", t("Remove"))
                        .on_click(|_, _, cx| set_picture(None, cx)),
                )
            });
        let name = div()
            .w(px(260.))
            .px(px(4.))
            .rounded(px(10.))
            .bg(s.control)
            .border_1()
            .border_color(if focused {
                s.text_muted
            } else {
                transparent_black()
            })
            .child(input(&self.name).aria_label(t("Your name")));
        panel(cx)
            .child(Self::row(t("Your name"), hint, name, cx))
            .child(Self::row(
                t("Picture"),
                t("Friends in a session see it"),
                picture,
                cx,
            ))
    }

    fn general(settings: &Settings, cx: &App) -> Div {
        let languages = vec![
            (LanguageChoice::System, t("Same as the system").to_string()),
            (LanguageChoice::English, "English".into()),
            (LanguageChoice::Czech, "Čeština".into()),
        ];
        let pages = Page::ALL.map(|page| (page, page.name().to_string()));
        panel(cx)
            .child(Self::choice(
                "language",
                t("Language"),
                t("Language of the app"),
                languages,
                settings.language,
                |s, value| s.language = value,
                cx,
            ))
            .child(Self::choice(
                "start-page",
                t("Page on start"),
                t("What opens first when you start Trackcast"),
                pages.to_vec(),
                settings.start_page,
                |s, value| s.start_page = value,
                cx,
            ))
    }

    fn look(&self, settings: &Settings, cx: &App) -> Div {
        let themes = vec![
            (ThemeChoice::Black, t("Black").to_string()),
            (ThemeChoice::White, t("White").to_string()),
            (ThemeChoice::System, t("Same as the system").to_string()),
            (ThemeChoice::Custom, t("Own colors").to_string()),
        ];
        panel(cx)
            .child(Self::choice(
                "theme",
                t("Theme"),
                t("Black, white or your own colors"),
                themes,
                settings.theme,
                |s, value| s.theme = value,
                cx,
            ))
            .when(settings.theme == ThemeChoice::Custom, |this| {
                this.child(self.colors.clone())
            })
            .child(Self::toggle(
                "animations",
                t("Animations"),
                t("Smooth transitions between pages and controls"),
                settings.animations,
                |s, on| s.animations = on,
                cx,
            ))
            .child(Self::toggle(
                "colored-characters",
                t("Colored characters"),
                t("Tell tracks apart by color instead of shades of gray"),
                settings.colored_characters,
                |s, on| s.colored_characters = on,
                cx,
            ))
    }

    fn audio(&self, settings: &Settings, cx: &App) -> Div {
        let output = Self::device(
            "output-device",
            t("Output device"),
            &self.devices,
            &settings.output_device,
            |s, device| s.output_device = device,
        );
        let microphone = Self::device(
            "input-device",
            t("Microphone"),
            &self.microphones,
            &settings.input_device,
            |s, device| s.input_device = device,
        );
        let volume = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .w(px(180.))
                    .child(Slider::new(&self.volume).accessibility_label(t("Volume"))),
            )
            .child(
                div()
                    .w(px(40.))
                    .text_size(px(13.))
                    .text_right()
                    .child(percent(settings.volume as f64)),
            );
        panel(cx)
            .child(Self::row(
                t("Output device"),
                t("Where sound is played"),
                output,
                cx,
            ))
            .child(Self::row(t("Volume"), t("Volume of the video"), volume, cx))
            .child(Self::row(
                t("Microphone"),
                t("What the studio records with"),
                microphone,
                cx,
            ))
            .child(Self::choice(
                "original",
                t("Original under your lines"),
                t("How much of the video's own sound is left where a line was recorded"),
                [0, 10, 20, 35, 50, 100]
                    .map(|p| (p, percent(p as f64 / 100.)))
                    .to_vec(),
                settings.original_percent,
                |s, value| s.original_percent = value,
                cx,
            ))
            .child(Self::choice(
                "recording-delay",
                t("Recordings come late by"),
                t("Raise it if your voice is behind the picture, as with wireless headphones"),
                [0, 25, 50, 75, 100, 150, 200, 250, 300]
                    .map(|ms| (ms, format!("{ms} ms")))
                    .to_vec(),
                settings.recording_delay_ms,
                |s, value| s.recording_delay_ms = value,
                cx,
            ))
    }

    fn editor(settings: &Settings, cx: &App) -> Div {
        panel(cx)
            .child(Self::choice(
                "preview",
                t("Preview quality"),
                t("Lower it if the video stutters. Exports are not affected."),
                PREVIEW_HEIGHTS.map(|h| (h, format!("{h}p"))).to_vec(),
                settings.preview_height,
                |s, value| s.preview_height = value,
                cx,
            ))
            .child(Self::choice(
                "new-line",
                t("Length of new lines"),
                t("Used by “Add line here”"),
                LINE_SECONDS
                    .map(|n| (n, count(n as usize, Noun::Second)))
                    .to_vec(),
                settings.new_line_seconds,
                |s, value| s.new_line_seconds = value,
                cx,
            ))
            .child(Self::toggle(
                "subtitles-on-video",
                t("Subtitles on the video"),
                t("Show who is speaking and what they say"),
                settings.subtitles,
                |s, on| s.subtitles = on,
                cx,
            ))
            .child(Self::toggle(
                "follow",
                t("Follow playback"),
                t("Keep the playhead in view on the timeline"),
                settings.follow_playback,
                |s, on| s.follow_playback = on,
                cx,
            ))
            .child(Self::toggle(
                "play-on-select",
                t("Play lines when selected"),
                t("Hear a line as soon as you click it or move to it"),
                settings.play_on_select,
                |s, on| s.play_on_select = on,
                cx,
            ))
    }

    /// Called when any page is shown.
    pub fn stop_recording(&mut self) {
        (self.recording, self.held_key) = (None, None);
    }

    pub fn show_shortcuts(&mut self) {
        self.show_shortcuts = true;
    }

    /// Takes the next keys that are pressed, before anything else sees them.
    fn record(&mut self, shortcut: Shortcut, cx: &mut Context<Self>) {
        let page = cx.weak_entity();
        let mut finished: Option<String> = None;
        let listener = cx.intercept_keystrokes(move |event, _, cx| {
            let pressed = event.keystroke.clone();
            if let Some(key) = &finished {
                // While the key is still held, it repeats. That must not press the button.
                if *key == pressed.key {
                    cx.stop_propagation();
                } else {
                    let _ = page.update(cx, |page, _| page.held_key = None);
                }
                return;
            }
            if shortcuts::is_usable(&pressed) {
                let keys = vec![shortcuts::written(&pressed)];
                change_shortcut(cx, |chosen| shortcut.assign(keys, chosen));
            } else if !matches!(pressed.key.as_str(), "tab" | "escape") {
                return;
            }
            cx.stop_propagation();
            finished = Some(pressed.key);
            let _ = page.update(cx, |page, cx| {
                page.held_key = page.recording.take().map(|(_, listener)| listener);
                cx.notify();
            });
        });
        self.held_key = None;
        self.recording = Some((shortcut, listener));
        cx.notify();
    }

    fn shortcuts(&self, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let s = scheme(cx);
        let recorded = self.recording.as_ref().map(|(shortcut, _)| *shortcut);
        let rows = Shortcut::ALL
            .into_iter()
            .enumerate()
            .map(|(index, shortcut)| {
                let recording = recorded == Some(shortcut);
                let keys = shortcut.label(&settings.shortcuts);
                let label = match (recording, keys.is_empty()) {
                    (true, _) => t("Press the new keys…").to_string(),
                    (false, true) => t("Not set").into(),
                    (false, false) => keys,
                };
                let kind = if recording { Kind::Accent } else { Kind::Glass };
                let button = Button::new(("shortcut", index), label.clone(), kind)
                    .spoken(format!("{}: {label}", shortcut.name()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if recording {
                            this.recording = None;
                            cx.notify();
                        } else {
                            this.record(shortcut, cx);
                        }
                    }));
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_h(px(36.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(14.))
                            .child(shortcut.name()),
                    )
                    .when(shortcut.is_changed(&settings.shortcuts), |this| {
                        let label = t("Back to the original keys");
                        this.child(
                            IconButton::new(("shortcut-reset", index), "undo", label).on_click(
                                move |_, _, cx| {
                                    change_shortcut(cx, |chosen| shortcut.reset(chosen))
                                },
                            ),
                        )
                    })
                    .child(
                        div()
                            .when(recording, |this| {
                                this.on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                    this.recording = None;
                                    cx.notify();
                                }))
                            })
                            .child(button),
                    )
            });
        let rows: Vec<Div> = rows.collect();
        panel(cx)
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(s.text_muted)
                    .child(t("They work in the editor. Click the keys to change them, or press Escape to leave them as they are.")),
            )
            .children(rows)
    }

    fn export(settings: &Settings, cx: &App) -> Div {
        let formats = vec![
            (
                PackKind::Trackcast,
                t("Trackcast pack (.tcast)").to_string(),
            ),
            (
                PackKind::ChoicerVoicer,
                t("Choicer Voicer pack (.zip)").to_string(),
            ),
        ];
        let qualities = vec![
            (Quality::Small, t("Smaller file").to_string()),
            (Quality::Balanced, t("Balanced").to_string()),
            (Quality::High, t("Best quality").to_string()),
        ];
        let folder = store(cx).export_folder();
        let choose = Button::new("export-folder", t("Choose folder"), Kind::Glass)
            .icon("folder_open")
            .on_click(|_, window, cx| {
                pick(t("Choose folder"), true, window, cx, |path, _, cx| {
                    change_settings(cx, |settings| settings.export_folder = Some(path))
                })
            });
        panel(cx)
            .child(Self::choice(
                "format",
                t("Format"),
                t("Selected first when you export"),
                formats,
                settings.export_format,
                |s, value| s.export_format = value,
                cx,
            ))
            .child(Self::choice(
                "quality",
                t("Video quality"),
                t("For .tcast packs. Most H.264 videos are copied without losing picture quality."),
                qualities,
                settings.export_quality,
                |s, value| s.export_quality = value,
                cx,
            ))
            .child(Self::row(
                t("Export folder"),
                folder.display().to_string(),
                choose,
                cx,
            ))
    }

    fn app(&self, cx: &App) -> Div {
        let s = scheme(cx);
        let ffmpeg = match &self.ffmpeg {
            None => t("Checking…").to_string(),
            Some(None) => t("Not found. Videos will not work.").into(),
            Some(Some(found)) if found.theora => {
                tf("Version {}, ready for both pack formats", &[&found.version])
            }
            Some(Some(found)) => tf(
                "Version {}, without Theora: it cannot make Choicer Voicer packs",
                &[&found.version],
            ),
        };
        let ffmpeg_icon = match &self.ffmpeg {
            Some(Some(found)) if found.theora => "check",
            None => "schedule",
            _ => "error",
        };
        let data = match self.data_mb {
            Some(size) => tf("Projects and settings, {} MB", &[&size]),
            None => t("Checking…").into(),
        };
        panel(cx)
            .child(Self::row(
                t("Your data"),
                data,
                Button::new("open-data", t("Open folder"), Kind::Glass)
                    .icon("folder")
                    .on_click(|_, _, cx| {
                        let root = store(cx).root().to_path_buf();
                        cx.open_with_system(&root);
                    }),
                cx,
            ))
            .child(Self::row(
                "FFmpeg",
                ffmpeg,
                crate::ui::icon(ffmpeg_icon, 22., s.text),
                cx,
            ))
            .child(Self::row(
                t("Tutorial"),
                t("See the introduction again"),
                Button::new("tutorial", t("Show"), Kind::Glass)
                    .on_click(|_, _, cx| go(Go::Tutorial, cx)),
                cx,
            ))
            .child(Self::row(
                t("Reset settings"),
                t("Back to how they were at first. Your name, picture and projects are kept."),
                Button::new("reset", t("Reset"), Kind::Glass)
                    .icon("refresh")
                    .on_click(|_, _, cx| {
                        change_settings(cx, |settings| *settings = Settings::default());
                        go(Go::Page(Page::Settings), cx);
                    }),
                cx,
            ))
            .child(Self::row(
                "Trackcast",
                tf("Version {}", &[&env!("CARGO_PKG_VERSION")]),
                Button::new("source", t("Source code"), Kind::Glass)
                    .icon("open_in_new")
                    .on_click(|_, _, cx| cx.open_url(env!("CARGO_PKG_REPOSITORY"))),
                cx,
            ))
    }
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = store(cx).settings.clone();
        // Another running copy of the app may have changed it.
        let volume = settings.volume * 100.;
        if (self.volume.read(cx).value().start() - volume).abs() > 0.5 {
            self.volume
                .update(cx, |slider, cx| slider.set_value(volume, window, cx));
        }
        let sections = [
            (t("Profile"), self.profile(window, cx)),
            (t("General"), Self::general(&settings, cx)),
            (t("Appearance"), self.look(&settings, cx)),
            (t("Audio"), self.audio(&settings, cx)),
            (t("Editor"), Self::editor(&settings, cx)),
            (t("Keyboard shortcuts"), self.shortcuts(&settings, cx)),
            (t("Exports"), Self::export(&settings, cx)),
            (t("Data and app"), self.app(cx)),
        ];
        let show_shortcuts = std::mem::take(&mut self.show_shortcuts);
        let mut content = Vec::new();
        for (index, (name, rows)) in sections.into_iter().enumerate() {
            let shown = appear_nth(("section", index), index, window, cx);
            let section = div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(heading(name))
                .child(rows.p(px(16.)).gap(px(12.)))
                .when(show_shortcuts && index == SHORTCUTS, |this| {
                    let scroll = self.scroll.clone();
                    this.on_children_prepainted(move |bounds, window, _| {
                        let Some(first) = bounds.first() else {
                            return;
                        };
                        let offset = scroll.offset();
                        let by = scroll.bounds().top() + px(16.) - first.top();
                        scroll.set_offset(point(offset.x, offset.y + by));
                        window.on_next_frame(|window, _| window.refresh());
                    })
                });
            let section = follow_focus(("section-focus", index), section, &self.scroll, window, cx);
            content.push(rise(section, shown));
        }
        div()
            .id("settings")
            .on_key_up(cx.listener(|this, _, _, _| this.held_key = None))
            .on_any_mouse_down(cx.listener(|this, _, _, _| this.held_key = None))
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_drop(|paths: &ExternalPaths, _, cx| {
                if let Some(path) = paths.paths().first() {
                    set_picture(Some(path.clone()), cx);
                }
            })
            .child(
                div()
                    .max_w(px(860.))
                    .mx_auto()
                    .p(px(24.))
                    .flex()
                    .flex_col()
                    .gap(px(26.))
                    .child(title(t("Settings"), 28.))
                    .children(content),
            )
    }
}
