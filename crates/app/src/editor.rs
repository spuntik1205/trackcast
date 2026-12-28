//! Turns a video into a dub pack: who says what, and when.

mod dialogs;
mod view;

use crate::{
    motion::{self, ease_out},
    player::Player,
    shell::{Go, go, notify},
    shortcuts::{self, Shortcut},
    store::store,
    timeline::{Area, ROW, Range},
};
use anyhow::{Context as _, Result};
use dialogs::Dialog;
use gpui_kit::{
    component::input::{InputEvent, InputState, TextareaState},
    prelude::*,
    *,
};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use trackcast_core::{
    Progress, Project,
    i18n::{self, Language, Noun, count, describe, t, tf},
    media, pack,
    project::{MAX_CAPTION_CHARS, MIN_CLIP_MS, new_id},
    subtitles::{self, format_time, parse_time},
};

const UNDO_STEPS: usize = 100;
/// How much one press of a button or key zooms.
const ZOOM_STEP: f64 = 1.5;
/// How close to a clip's edge, in pixels, the mouse resizes instead of moving.
const EDGE: f32 = 6.;

struct Open {
    project: Project,
    dir: PathBuf,
    selected: Option<u32>,
    /// The track that new clips go to.
    character: u32,
    undo: Vec<Project>,
    redo: Vec<Project>,
    /// Typing in one field is one undo step, not one per letter.
    typing: Option<(&'static str, Option<u32>)>,
    range: Range,
    /// Where the timeline is moving from and to, and since when.
    glide: Option<(Range, Range, Instant)>,
    /// Off after scrolling away from the playhead, until it is back in view.
    following: bool,
    /// What the player was made for.
    preview_height: u32,
    peaks: Rc<Vec<u8>>,
    /// Missing when the video was moved or deleted.
    player: Option<Entity<Player>>,
    /// The video could not be opened.
    media_failed: bool,
    /// Starting to load again stops the older attempt.
    loading: Option<Task<()>>,
    unsaved: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Start,
    Middle,
    End,
}

enum Drag {
    Playhead {
        resume: bool,
    },
    Clip {
        clip: u32,
        part: Part,
        from: Point<Pixels>,
        /// How far from the clip's start, or its end for that part, it was taken.
        grabbed_ms: f64,
        moved: bool,
    },
    /// Becomes the end of a new clip once the mouse has moved.
    Create {
        character: u32,
        from: Point<Pixels>,
        start_ms: u64,
    },
    Scrollbar {
        grabbed_ms: f64,
    },
    TimelineHeight,
    SideWidth,
}

struct Job {
    label: SharedString,
    progress: Arc<Progress>,
    _task: Task<()>,
}

pub struct Editor {
    focus: FocusHandle,
    open: Option<Open>,
    job: Option<Job>,
    dialog: Option<Dialog>,
    /// The window closes as soon as the cancelled job has cleaned up.
    closing: bool,
    drag: Option<Drag>,
    near_edge: bool,
    save_task: Option<Task<()>>,
    /// The fields no longer match the selection; fixed on the next draw.
    refill: bool,
    /// The page was opened or a dialog closed, so the shortcuts need the focus on the next draw.
    refocus: bool,
    /// The language the placeholders are in.
    language: Option<Language>,

    title: Entity<InputState>,
    author: Entity<InputState>,
    caption: Entity<TextareaState>,
    start: Entity<InputState>,
    end: Entity<InputState>,

    ruler_area: Area,
    lanes_area: Area,
    scrollbar_area: Area,
    tracks: ScrollHandle,
    timeline_height: Pixels,
    side_width: Pixels,
    _subscriptions: Vec<Subscription>,
}

impl Editor {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut input = |cx: &mut Context<Self>| cx.new(|cx| InputState::new(window, cx));
        let title = input(cx);
        let author = input(cx);
        let start = input(cx);
        let end = input(cx);
        let caption = cx.new(|cx| TextareaState::new(window, cx));
        let changed = |event: &InputEvent| matches!(event, InputEvent::Change);
        let entered =
            |event: &InputEvent| matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. });
        let _subscriptions = vec![
            cx.subscribe(&title, move |this: &mut Self, input, event, cx| {
                if changed(event) {
                    let title = input.read(cx).value().trim().to_string();
                    this.type_into("title", None, cx, |project| project.title = title);
                }
                cx.notify();
            }),
            cx.subscribe(&author, move |this: &mut Self, input, event, cx| {
                if changed(event) {
                    let authors = input.read(cx).value().to_string();
                    this.type_into("author", None, cx, |project| {
                        project.authors = authors
                            .split(',')
                            .map(|a| a.trim().to_string())
                            .filter(|a| !a.is_empty())
                            .collect();
                    });
                }
                cx.notify();
            }),
            cx.subscribe_in(&caption, window, move |this, input, event, window, cx| {
                if changed(event) {
                    let mut text = input.read(cx).value().to_string();
                    let clip = this.open.as_ref().and_then(|o| o.project.clip(o.selected?));
                    // A line from a pack may already be longer. It keeps what it has.
                    let limit = clip.map_or(0, |c| c.text.chars().count());
                    let limit = limit.max(MAX_CAPTION_CHARS);
                    if text.chars().count() > limit {
                        text = text.chars().take(limit).collect();
                        input.update(cx, |input, cx| {
                            let at = input.cursor_position();
                            input.set_value(text.clone(), window, cx);
                            input.set_cursor_position(at, window, cx);
                        });
                    }
                    if let Some(id) = this.open.as_ref().and_then(|open| open.selected) {
                        this.type_into("caption", Some(id), cx, |project| {
                            if let Some(clip) = project.clip_mut(id) {
                                clip.text = text;
                            }
                        });
                    }
                }
                cx.notify();
            }),
            cx.subscribe_in(&start, window, move |this, input, event, window, cx| {
                if entered(event) {
                    let ms = parse_time(&input.read(cx).value());
                    this.set_times(ms, None, window, cx);
                }
                cx.notify();
            }),
            cx.subscribe_in(&end, window, move |this, input, event, window, cx| {
                if entered(event) {
                    let ms = parse_time(&input.read(cx).value());
                    this.set_times(None, ms, window, cx);
                }
                cx.notify();
            }),
        ];
        Self {
            focus: cx.focus_handle(),
            open: None,
            job: None,
            dialog: None,
            closing: false,
            drag: None,
            near_edge: false,
            save_task: None,
            refill: false,
            refocus: false,
            language: None,
            title,
            author,
            caption,
            start,
            end,
            ruler_area: Default::default(),
            lanes_area: Default::default(),
            scrollbar_area: Default::default(),
            tracks: ScrollHandle::new(),
            timeline_height: px(300.),
            side_width: px(410.),
            _subscriptions,
        }
    }

    // Opening

    pub fn open_project(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let already_open = self.open.as_ref().is_some_and(|open| open.project.id == id);
        if already_open || self.is_busy(cx) {
            return;
        }
        let dir = store(cx).project_dir(id);
        match Project::load(&dir) {
            Ok(project) => self.show(project, dir, window, cx),
            Err(error) => notify(describe(&error), cx),
        }
    }

    /// Opens a video as a new project, or a pack of either kind as an editable copy.
    pub fn open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy(cx) {
            return;
        }
        let id = new_id();
        let dir = store(cx).project_dir(&id);
        let author = store(cx).profile.name.clone();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let label = tf("Opening {}…", &[&name]);
        self.run_job(
            label,
            window,
            cx,
            {
                let dir = dir.clone();
                move |progress| {
                    let result = import(&path, &dir, id, author, progress);
                    if result.is_err() {
                        let _ = std::fs::remove_dir_all(&dir);
                    }
                    result
                }
            },
            move |this, project, window, cx| this.show(project, dir, window, cx),
        );
    }

    fn show(
        &mut self,
        mut project: Project,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave(cx);
        project.sort_clips();
        self.open = Some(Open {
            range: Range::new(project.duration_ms),
            glide: None,
            following: true,
            preview_height: 0,
            selected: project.clips.first().map(|c| c.id),
            character: project.characters.first().map_or(0, |c| c.id),
            project,
            dir,
            undo: Vec::new(),
            redo: Vec::new(),
            typing: None,
            peaks: Default::default(),
            player: None,
            media_failed: false,
            loading: None,
            unsaved: false,
        });
        self.dialog = None;
        self.load_media(cx);
        self.fill_inputs(window, cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Prepares the player and the waveform for the open project.
    fn load_media(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        if open.range.duration_ms != open.project.duration_ms.max(1) as f64 {
            open.range = Range::new(open.project.duration_ms);
            open.glide = None;
        }
        let (video, wanted) = (open.project.video.clone(), open.project.audio_track);
        let (id, dir) = (open.project.id.clone(), open.dir.clone());
        let height = store(cx).settings.preview_height;
        open.preview_height = height;
        let at = open
            .player
            .as_ref()
            .map(|p| p.read(cx).position())
            .or(open
                .selected
                .and_then(|id| open.project.clip(id))
                .map(|c| c.start_ms))
            .unwrap_or(0);
        open.player = None;
        open.media_failed = false;
        open.peaks = Default::default();
        open.loading = Some(cx.spawn(async move |this, cx| {
            let info = cx
                .background_spawn({
                    let video = video.clone();
                    async move { media::probe(&video) }
                })
                .await;
            let tracks = info.as_ref().map_or(0, |info| info.audio.len());
            // Another file may have fewer tracks than the one the project was made with.
            let track = if wanted < tracks { wanted } else { 0 };
            let same_project = this.update(cx, |this, cx| {
                let Some(open) = this.open.as_mut().filter(|open| open.project.id == id) else {
                    return false;
                };
                let mut repaired = false;
                match info {
                    Ok(info) => {
                        repaired = open.project.audio_track != track;
                        open.project.audio_track = track;
                        let player = cx.new(|_| Player::new(video.clone(), track, info, height));
                        cx.observe(&player, |_, _, cx| cx.notify()).detach();
                        let _ = player.update(cx, |player, cx| player.seek(at, cx));
                        open.player = Some(player);
                    }
                    Err(error) => {
                        open.media_failed = true;
                        // A missing video is explained where the picture would be.
                        if video.is_file() {
                            notify(describe(&error), cx);
                        }
                    }
                }
                if repaired {
                    this.save_soon(cx);
                }
                cx.notify();
                true
            });
            if tracks == 0 || !matches!(same_project, Ok(true)) {
                return;
            }
            let peaks = cx
                .background_spawn(async move {
                    let cache = dir.join(waveform_name(&video, track));
                    std::fs::read(&cache)
                        .map_err(anyhow::Error::from)
                        .or_else(|_| {
                            let peaks = media::waveform(&video, track)?;
                            let _ = std::fs::write(&cache, &peaks);
                            Ok::<_, anyhow::Error>(peaks)
                        })
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let open = this
                    .open
                    .as_mut()
                    .filter(|open| open.project.id == id && open.project.audio_track == track);
                if let (Some(open), Ok(peaks)) = (open, peaks) {
                    open.peaks = Rc::new(peaks);
                    cx.notify();
                }
            });
        }));
    }

    /// Continues the project with another copy of its video.
    fn replace_video(&mut self, video: PathBuf, cx: &mut Context<Self>) {
        let Some(id) = self.project_id() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let info = cx
                .background_spawn({
                    let video = video.clone();
                    async move { media::probe(&video) }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.project_id() != Some(id) {
                    return;
                }
                match info {
                    Ok(info) => {
                        this.edit(cx, |project| {
                            project.video = video;
                            project.duration_ms = info.duration_ms;
                        });
                        this.load_media(cx);
                    }
                    Err(error) => notify(describe(&error), cx),
                }
            });
        })
        .detach();
    }

    fn project_id(&self) -> Option<String> {
        self.open.as_ref().map(|open| open.project.id.clone())
    }

    fn is_busy(&mut self, cx: &mut Context<Self>) -> bool {
        if self.job.is_some() {
            notify(t("Wait for the current task to finish, or cancel it."), cx);
        }
        self.job.is_some()
    }

    /// Runs slow work off the main thread behind a progress dialog.
    fn run_job<T: Send + 'static>(
        &mut self,
        label: impl Into<SharedString>,
        window: &Window,
        cx: &mut Context<Self>,
        work: impl FnOnce(&Progress) -> Result<T> + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let progress = Arc::new(Progress::default());
        let shared = progress.clone();
        let work = cx.background_spawn(async move { work(&shared) });
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.job = None;
                if this.closing {
                    return window.remove_window();
                }
                match result {
                    Ok(value) => then(this, value, window, cx),
                    Err(error) => notify(describe(&error), cx),
                }
                // The dialog keeps the focus until it is drawn away.
                this.refocus = true;
                cx.notify();
            });
        });
        self.job = Some(Job {
            label: label.into(),
            progress,
            _task: task,
        });
        cx.notify();
    }

    // Saving

    pub fn save_now(&mut self, cx: &mut Context<Self>) {
        self.save_task = None;
        if let Some(open) = self.open.as_mut().filter(|open| open.unsaved) {
            match open.project.save(&open.dir) {
                Ok(()) => open.unsaved = false,
                Err(error) => notify(tf("Could not save: {}", &[&describe(&error)]), cx),
            }
            cx.notify();
        }
    }

    /// Whether the window can close right away. If not, it closes itself soon.
    pub fn may_close(&mut self, cx: &mut Context<Self>) -> bool {
        self.save_now(cx);
        if let Some(job) = &self.job {
            job.progress.cancel();
            self.closing = true;
        }
        self.job.is_none()
    }

    fn save_soon(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.unsaved = true;
        }
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(600))
                .await;
            let _ = this.update(cx, |this, cx| this.save_now(cx));
        }));
        cx.notify();
    }

    /// Called when this page is shown. The introduction shows it without giving it the keyboard.
    pub fn enter(&mut self, usable: bool, cx: &mut Context<Self>) {
        self.refocus = usable && self.open.is_some();
        cx.notify();
        let height = store(cx).settings.preview_height;
        let outdated = |open: &Open| open.player.is_some() && open.preview_height != height;
        if self.open.as_ref().is_some_and(outdated) {
            self.load_media(cx);
        }
    }

    /// Called when another page is shown.
    pub fn leave(&mut self, cx: &mut Context<Self>) {
        self.pause(cx);
        self.save_now(cx);
    }

    /// Closes a project that is about to be deleted, without saving it again.
    pub fn forget(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.open.as_ref().is_some_and(|open| open.project.id == id) {
            self.pause(cx);
            self.save_task = None;
            self.open = None;
        }
    }

    // Changing

    /// Every change goes through here, so every change can be undone and is saved.
    fn edit<R>(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Project) -> R) -> Option<R> {
        let open = self.open.as_mut()?;
        open.typing = None;
        let before = open.project.clone();
        let result = f(&mut open.project);
        open.project.sort_clips();
        if open.project != before {
            open.remember(before);
            self.save_soon(cx);
        }
        Some(result)
    }

    fn type_into(
        &mut self,
        field: &'static str,
        clip: Option<u32>,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Project),
    ) {
        let Some(open) = &mut self.open else {
            return;
        };
        let mut changed = open.project.clone();
        f(&mut changed);
        // Filling a field from the project is not an edit.
        if changed == open.project {
            return;
        }
        if open.typing != Some((field, clip)) {
            open.remember(open.project.clone());
            open.typing = Some((field, clip));
        }
        open.redo.clear();
        open.project = changed;
        self.save_soon(cx);
    }

    /// Changes the project during a drag; the first movement made the undo step.
    fn drag_edit(&mut self, first: bool, cx: &mut Context<Self>, f: impl FnOnce(&mut Project)) {
        let Some(open) = &mut self.open else {
            return;
        };
        if first {
            open.typing = None;
            open.remember(open.project.clone());
        }
        f(&mut open.project);
        self.save_soon(cx);
    }

    fn step(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let (from, to) = if back {
            (&mut open.undo, &mut open.redo)
        } else {
            (&mut open.redo, &mut open.undo)
        };
        let Some(project) = from.pop() else {
            return;
        };
        let media = |project: &Project| (project.audio_track, project.video.clone());
        let before = media(&open.project);
        to.push(std::mem::replace(&mut open.project, project));
        open.typing = None;
        open.selected = open.selected.filter(|id| open.project.clip(*id).is_some());
        if let Some(clip) = open.selected.and_then(|id| open.project.clip(id)) {
            open.character = clip.character;
        } else if open.project.character(open.character).is_none() {
            open.character = open.project.characters.first().map_or(0, |c| c.id);
        }
        if media(&open.project) != before {
            self.load_media(cx);
        }
        self.fill_inputs(window, cx);
        self.save_soon(cx);
    }

    fn fill_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let clip = open.selected.and_then(|id| open.project.clip(id));
        let time = |ms: Option<u64>| ms.map(format_time).unwrap_or_default();
        let values = [
            (&self.title, open.project.title.clone()),
            (&self.author, open.project.authors.join(", ")),
            (&self.start, time(clip.map(|c| c.start_ms))),
            (&self.end, time(clip.map(|c| c.end_ms))),
        ];
        let text = clip.map(|c| c.text.clone()).unwrap_or_default();
        for (input, value) in values {
            if input.read(cx).value() != value {
                input.update(cx, |input, cx| input.set_value(value, window, cx));
            }
        }
        if self.caption.read(cx).value() != text {
            self.caption
                .update(cx, |input, cx| input.set_value(text, window, cx));
        }
    }

    fn select(&mut self, clip: Option<u32>, window: &mut Window, cx: &mut Context<Self>) {
        // Clicking away finishes typing; apply the time fields to the old clip first.
        let times = (
            parse_time(&self.start.read(cx).value()),
            parse_time(&self.end.read(cx).value()),
        );
        self.set_times(times.0, times.1, window, cx);
        let Some(open) = &mut self.open else {
            return;
        };
        open.selected = clip;
        open.typing = None;
        if let Some(clip) = clip.and_then(|id| open.project.clip(id)) {
            open.character = clip.character;
        }
        self.fill_inputs(window, cx);
        cx.notify();
    }

    /// Goes to the line that was just selected, and plays it if the user likes that.
    fn visit(&mut self, start: u64, cx: &mut Context<Self>) {
        if store(cx).settings.play_on_select {
            self.reveal(start, cx);
            self.play_clip(cx);
        } else {
            self.seek(start, cx);
        }
    }

    fn translate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.language.replace(i18n::language()) == Some(i18n::language()) {
            return;
        }
        for (input, text) in [
            (&self.title, t("Untitled dub")),
            (&self.author, t("Your name or group")),
        ] {
            input.update(cx, |input, cx| input.set_placeholder(text, window, cx));
        }
        self.caption.update(cx, |input, cx| {
            input.set_placeholder(t("What is said in this line?"), window, cx)
        });
    }

    /// Scrolls the current character's track into view.
    fn show_track(&self) {
        let row = self.open.as_ref().and_then(|open| {
            let characters = &open.project.characters;
            characters.iter().position(|c| c.id == open.character)
        });
        let top = px(ROW * row.unwrap_or(0) as f32);
        let height = self.tracks.bounds().size.height;
        let offset = self.tracks.offset();
        let y = offset.y.clamp(-top, (height - top - px(ROW)).max(-top));
        self.tracks.set_offset(point(offset.x, y));
    }

    /// Selects the next or previous clip in time and shows it.
    fn select_neighbour(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let clips = &open.project.clips;
        let current = open
            .selected
            .and_then(|id| clips.iter().position(|c| c.id == id));
        let next = match current {
            Some(index) if forward => index + 1,
            Some(index) => index.wrapping_sub(1),
            None => 0,
        };
        if let Some(clip) = clips.get(next) {
            let (id, at) = (clip.id, clip.start_ms);
            self.select(Some(id), window, cx);
            self.show_track();
            self.visit(at, cx);
        }
    }

    /// Applies typed times. What cannot be used is replaced by the clip's real times.
    fn set_times(
        &mut self,
        start: Option<u64>,
        end: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((duration, clip)) = self.open.as_ref().and_then(|open| {
            let clip = open.project.clip(open.selected?)?;
            Some((open.project.duration_ms, clip.clone()))
        }) else {
            return;
        };
        let new_start = start.unwrap_or(clip.start_ms);
        let new_end = end.unwrap_or(clip.end_ms).min(duration.max(clip.end_ms));
        let changed = (new_start, new_end) != (clip.start_ms, clip.end_ms);
        if changed && new_start + MIN_CLIP_MS <= new_end {
            self.edit(cx, |project| {
                if let Some(clip) = project.clip_mut(clip.id) {
                    (clip.start_ms, clip.end_ms) = (new_start, new_end);
                }
            });
        } else if changed {
            notify(t("A line has to last at least 0.1 seconds."), cx);
        }
        self.fill_inputs(window, cx);
    }

    fn add_clip_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let start = self.position(cx);
        let Some(open) = &self.open else {
            return;
        };
        let character = open.character;
        let new_line_ms = store(cx).settings.new_line_seconds as u64 * 1000;
        // Stop before this character's next line, if there is one soon.
        let next = open
            .project
            .clips
            .iter()
            .filter(|c| c.character == character && c.start_ms > start)
            .map(|c| c.start_ms)
            .min()
            .unwrap_or(u64::MAX);
        let end = (start + new_line_ms)
            .min(open.project.duration_ms)
            .min(next.max(start + 500));
        let has_character = open.project.character(character).is_some();
        let id = self.edit(cx, |project| {
            let character = if has_character {
                character
            } else {
                project.add_character(t("Character 1"))
            };
            project.add_clip(
                character,
                start.min(end.saturating_sub(MIN_CLIP_MS)),
                end,
                String::new(),
            )
        });
        self.reveal(start, cx);
        self.select(id, window, cx);
        self.show_track();
        window.focus(&self.caption.focus_handle(cx), cx);
    }

    fn delete_clip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let Some(index) = open
            .selected
            .and_then(|id| open.project.clips.iter().position(|c| c.id == id))
        else {
            return;
        };
        let next = self
            .edit(cx, |project| {
                project.clips.remove(index);
                project
                    .clips
                    .get(index)
                    .or(project.clips.last())
                    .map(|c| c.id)
            })
            .flatten();
        if let Some(open) = &mut self.open {
            open.selected = next;
            if let Some(clip) = next.and_then(|id| open.project.clip(id)) {
                open.character = clip.character;
            }
        }
        self.show_track();
        self.fill_inputs(window, cx);
    }

    fn assign(&mut self, character: u32, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        open.character = character;
        if let Some(id) = open.selected {
            self.edit(cx, |project| {
                if let Some(clip) = project.clip_mut(id) {
                    clip.character = character;
                }
            });
        }
        cx.notify();
    }

    fn next_audio_track(&mut self, cx: &mut Context<Self>) {
        let Some(count) = self.player().map(|p| p.read(cx).info.audio.len()) else {
            return;
        };
        self.edit(cx, |project| {
            project.audio_track = (project.audio_track + 1) % count.max(1)
        });
        self.load_media(cx);
    }

    fn import_subtitles(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let cues = match subtitles::load(path) {
            Ok(cues) => cues,
            Err(error) => return notify(describe(&error), cx),
        };
        let Some(open) = &self.open else {
            return;
        };
        let (character, duration) = (open.character, open.project.duration_ms);
        let mut skipped = 0;
        let added = self.edit(cx, |project| {
            let before = project.clips.len();
            for cue in cues {
                if cue.start_ms + MIN_CLIP_MS > duration {
                    skipped += 1;
                    continue;
                }
                let character = match cue.speaker {
                    Some(name) => project.character_named(&name),
                    None if project.character(character).is_some() => character,
                    None => project.character_named(t("Character 1")),
                };
                let text = cue.text.chars().take(MAX_CAPTION_CHARS).collect();
                project.add_clip(character, cue.start_ms, cue.end_ms.min(duration), text);
            }
            project.clips.len() - before
        });
        let mut message = tf("Added: {}", &[&count(added.unwrap_or(0), Noun::Line)]);
        if skipped > 0 {
            message += &tf(
                ". Left out because they start after the video ends: {}",
                &[&skipped],
            );
        }
        notify(message, cx);
        self.fill_inputs(window, cx);
    }

    // Playing

    fn player(&self) -> Option<&Entity<Player>> {
        self.open.as_ref()?.player.as_ref()
    }

    fn position(&self, cx: &App) -> u64 {
        self.player().map_or(0, |p| p.read(cx).position())
    }

    fn is_playing(&self, cx: &App) -> bool {
        self.player().is_some_and(|p| p.read(cx).is_playing())
    }

    fn pause(&mut self, cx: &mut Context<Self>) {
        if let Some(player) = self.player().cloned() {
            player.update(cx, |player, cx| player.pause(cx));
        }
    }

    fn seek(&mut self, ms: u64, cx: &mut Context<Self>) {
        self.reveal(ms, cx);
        self.follow();
        self.with_player(cx, |player, cx| player.seek(ms, cx));
    }

    fn follow(&mut self) {
        if let Some(open) = &mut self.open {
            open.following = true;
        }
    }

    fn toggle_play(&mut self, cx: &mut Context<Self>) {
        self.follow();
        self.with_player(cx, |player, cx| {
            if player.is_playing() {
                player.pause(cx);
                return Ok(());
            }
            if at_end(player) {
                player.seek(0, cx)?;
            }
            player.play(None, cx)
        });
    }

    fn play_clip(&mut self, cx: &mut Context<Self>) {
        let Some((start, end)) = self.open.as_ref().and_then(|open| {
            let clip = open.project.clip(open.selected?)?;
            Some((clip.start_ms, clip.end_ms))
        }) else {
            return;
        };
        self.follow();
        self.with_player(cx, |player, cx| {
            player.pause(cx);
            player.seek(start, cx)?;
            player.play(Some(end), cx)
        });
    }

    /// Turns the timeline's page if this moment is not on it.
    fn reveal(&mut self, ms: u64, cx: &App) {
        let animated = motion::enabled(cx);
        if let Some(open) = &mut self.open {
            let target = open.target();
            if !target.shows(ms as f64) {
                open.glide_to(target.turned_to(ms as f64), animated);
            }
        }
    }

    fn with_player(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Player, &mut Context<Player>) -> Result<()>,
    ) {
        if let Some(player) = self.player().cloned()
            && let Err(error) = player.update(cx, f)
        {
            notify(tf("Could not play: {}", &[&describe(&error)]), cx);
        }
    }

    // Mouse and keyboard

    /// Whether a text field has the focus.
    fn typing(&self, window: &Window, cx: &App) -> bool {
        let fields = [&self.title, &self.author, &self.start, &self.end];
        fields
            .into_iter()
            .any(|input| input.focus_handle(cx).is_focused(window))
            || self.caption.focus_handle(cx).is_focused(window)
    }

    /// A clicked button gives the focus back, so that the shortcuts keep working.
    /// Runs after the listeners of what was clicked.
    fn on_any_mouse_down(
        &mut self,
        _: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.typing(window, cx) {
            window.focus(&self.focus, cx);
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if key.key == "escape" && self.dialog.is_some() {
            return self.close_dialog(cx);
        }
        let Some(shortcut) = shortcuts::find(key, &store(cx).settings.shortcuts) else {
            return;
        };
        if shortcut == Shortcut::Save && !shortcuts::is_typing(key) {
            return self.save_now(cx);
        }
        // Text fields have their own space, delete, arrows and undo.
        if self.typing(window, cx) || self.dialog.is_some() || self.job.is_some() {
            return;
        }
        // These would take the line away from under the mouse.
        if self.drag.is_some() {
            return;
        }
        // A button reached with Tab is pressed by these.
        let presses = matches!(key.key.as_str(), "space" | "enter") && !key.modifiers.modified();
        if presses && !self.focus.is_focused(window) {
            return;
        }
        match shortcut {
            Shortcut::Play => self.toggle_play(cx),
            Shortcut::PlayLine => self.play_clip(cx),
            Shortcut::Back => self.seek(self.position(cx).saturating_sub(1000), cx),
            Shortcut::Forward => self.seek(self.position(cx) + 1000, cx),
            Shortcut::PreviousLine => self.select_neighbour(false, window, cx),
            Shortcut::NextLine => self.select_neighbour(true, window, cx),
            Shortcut::AddLine => self.add_clip_here(window, cx),
            Shortcut::DeleteLine => self.delete_clip(window, cx),
            Shortcut::Record => return,
            Shortcut::ZoomIn => self.zoom(ZOOM_STEP, cx),
            Shortcut::ZoomOut => self.zoom(1. / ZOOM_STEP, cx),
            Shortcut::ZoomFit => self.zoom(0., cx),
            Shortcut::Undo => self.step(true, window, cx),
            Shortcut::Redo => self.step(false, window, cx),
            Shortcut::Save => self.save_now(cx),
        }
        cx.stop_propagation();
    }

    /// What is under the mouse on the tracks.
    fn hit(&self, at: Point<Pixels>) -> Option<Drag> {
        let open = self.open.as_ref()?;
        let area = self.lanes_area.get();
        let row = (f32::from(at.y - area.top()) / ROW).floor();
        let character = open.project.characters.get(row.max(0.) as usize)?.id;
        let clips = open.project.clips.iter().rev();
        for clip in clips.filter(|c| c.character == character) {
            let left = open.range.x(clip.start_ms as f64, area);
            let right = open.range.x(clip.end_ms as f64, area).max(left + px(3.));
            if at.x < left - px(2.) || at.x > right + px(2.) {
                continue;
            }
            // Short clips keep a middle that can be grabbed.
            let edge = px(EDGE).min((right - left) / 4.);
            let (part, part_ms) = if at.x < left + edge {
                (Part::Start, clip.start_ms)
            } else if at.x > right - edge {
                (Part::End, clip.end_ms)
            } else {
                (Part::Middle, clip.start_ms)
            };
            return Some(Drag::Clip {
                clip: clip.id,
                part,
                from: at,
                grabbed_ms: open.range.ms(at.x, area) - part_ms as f64,
                moved: false,
            });
        }
        Some(Drag::Create {
            character,
            from: at,
            start_ms: open.range.ms(at.x, area) as u64,
        })
    }

    fn on_lanes_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        if let Some(open) = &mut self.open {
            open.glide = None;
        }
        let hit = self.hit(event.position);
        match hit {
            Some(Drag::Clip { clip, .. }) => self.select(Some(clip), window, cx),
            Some(Drag::Create { character, .. }) => {
                if let Some(open) = &mut self.open {
                    open.character = character;
                }
            }
            _ => {}
        }
        self.drag = hit;
        cx.notify();
    }

    fn on_ruler_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        let resume = self.is_playing(cx);
        self.pause(cx);
        self.drag = Some(Drag::Playhead { resume });
        self.scrub(event.position.x, cx);
    }

    fn scrub(&mut self, x: Pixels, cx: &mut Context<Self>) {
        if let Some(open) = &self.open {
            let ms = open.range.ms(x, self.ruler_area.get()) as u64;
            self.with_player(cx, |player, cx| player.seek(ms, cx));
        }
    }

    fn on_scrollbar_down(
        &mut self,
        event: &MouseDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.open else {
            return;
        };
        open.glide = None;
        open.following = false;
        let area = self.scrollbar_area.get();
        let at_ms = f64::from(event.position.x - area.left()) / f64::from(area.size.width)
            * open.range.duration_ms;
        let on_thumb =
            (open.range.start_ms..open.range.start_ms + open.range.visible_ms()).contains(&at_ms);
        if !on_thumb {
            open.range.scroll_to(at_ms - open.range.visible_ms() / 2.);
        }
        self.drag = Some(Drag::Scrollbar {
            grabbed_ms: at_ms - open.range.start_ms,
        });
        cx.notify();
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = event.position;
        let Some(drag) = self.drag.take() else {
            let near_edge = self.lanes_area.get().contains(&at)
                && matches!(self.hit(at), Some(Drag::Clip { part, .. }) if part != Part::Middle);
            if near_edge != self.near_edge {
                self.near_edge = near_edge;
                cx.notify();
            }
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            // The button was released outside the window.
            return self.end_drag(drag, window, cx);
        }
        let Some(open) = &mut self.open else {
            return;
        };
        let duration = open.project.duration_ms;
        let ms = open.range.ms(at.x, self.lanes_area.get());
        self.drag = Some(match drag {
            Drag::Playhead { resume } => {
                self.scrub(at.x, cx);
                Drag::Playhead { resume }
            }
            // A hand is never quite still during a click.
            Drag::Clip {
                from, moved: false, ..
            } if (at - from).magnitude() <= 3. => drag,
            Drag::Clip {
                clip,
                part,
                from,
                grabbed_ms,
                moved,
            } => {
                let ms = (ms - grabbed_ms).max(0.) as u64;
                let row = f32::from(at.y - self.lanes_area.get().top()) / ROW;
                let characters = &open.project.characters;
                let under = characters.get(row.max(0.) as usize).or(characters.last());
                let under = under.map(|c| c.id).filter(|_| part == Part::Middle);
                open.character = under.unwrap_or(open.character);
                self.drag_edit(!moved, cx, |project| {
                    let Some(clip) = project.clip_mut(clip) else {
                        return;
                    };
                    match part {
                        Part::Start => {
                            clip.start_ms = ms.min(clip.end_ms.saturating_sub(MIN_CLIP_MS));
                        }
                        Part::Middle => {
                            let length = clip.end_ms - clip.start_ms;
                            clip.start_ms = ms.min(duration.saturating_sub(length));
                            clip.end_ms = clip.start_ms + length;
                            clip.character = under.unwrap_or(clip.character);
                        }
                        Part::End => {
                            clip.end_ms = ms.min(duration).max(clip.start_ms + MIN_CLIP_MS);
                        }
                    }
                });
                Drag::Clip {
                    clip,
                    part,
                    from,
                    grabbed_ms,
                    moved: true,
                }
            }
            Drag::Create {
                character,
                from,
                start_ms,
            } if at.x - from.x > px(4.) => {
                let start_ms = start_ms.min(duration.saturating_sub(MIN_CLIP_MS));
                let created = self.edit(cx, |project| {
                    project.add_clip(character, start_ms, ms as u64, String::new())
                });
                self.select(created, window, cx);
                match created {
                    Some(clip) => Drag::Clip {
                        clip,
                        part: Part::End,
                        from,
                        grabbed_ms: 0.,
                        moved: true,
                    },
                    None => return,
                }
            }
            Drag::Scrollbar { grabbed_ms } => {
                let area = self.scrollbar_area.get();
                let at_ms = f64::from(at.x - area.left()) / f64::from(area.size.width)
                    * open.range.duration_ms;
                open.range.scroll_to(at_ms - grabbed_ms);
                Drag::Scrollbar { grabbed_ms }
            }
            Drag::TimelineHeight => {
                let height = window.viewport_size().height;
                self.timeline_height = (self.scrollbar_area.get().bottom() - at.y - px(8.))
                    .clamp(px(view::TIMELINE_MIN), height);
                Drag::TimelineHeight
            }
            Drag::SideWidth => {
                let width = window.viewport_size().width;
                self.side_width = (self.ruler_area.get().right() - at.x - px(6.))
                    .clamp(px(view::SIDE_MIN), width);
                Drag::SideWidth
            }
            other => other,
        });
        if matches!(self.drag, Some(Drag::Clip { moved: true, .. })) {
            self.fill_inputs(window, cx);
        }
        cx.notify();
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(drag) = self.drag.take() {
            self.end_drag(drag, window, cx);
        }
    }

    fn end_drag(&mut self, drag: Drag, window: &mut Window, cx: &mut Context<Self>) {
        match drag {
            Drag::Playhead { resume: true } => self.with_player(cx, |player, cx| {
                if at_end(player) {
                    return Ok(());
                }
                player.play(None, cx)
            }),
            // A click without movement goes there.
            Drag::Clip {
                clip, moved: false, ..
            } => {
                let start = self
                    .open
                    .as_ref()
                    .and_then(|open| Some(open.project.clip(clip)?.start_ms));
                if let Some(start) = start {
                    self.visit(start, cx);
                }
            }
            Drag::Create { start_ms, .. } => self.seek(start_ms, cx),
            Drag::Clip { .. } => {
                if let Some(open) = &mut self.open {
                    open.project.sort_clips();
                }
                self.save_soon(cx);
                self.fill_inputs(window, cx);
            }
            _ => {}
        }
        cx.notify();
    }

    fn on_tracks_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.scroll_timeline(event, event.modifiers.secondary(cx), cx);
    }

    /// Here is nothing to scroll up and down, so the wheel zooms without any key.
    fn on_ruler_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let delta = pixels(event.delta);
        let zooms = !event.modifiers.shift && delta.y.abs() > delta.x.abs();
        self.scroll_timeline(event, zooms || event.modifiers.secondary(cx), cx);
    }

    fn scroll_timeline(&mut self, event: &ScrollEvent, zooms: bool, cx: &mut Context<Self>) {
        let delta = pixels(event.delta);
        if zooms {
            let factor = (f64::from(delta.y) / 200.).exp();
            self.zoom_at(event.position.x, factor, cx);
            return cx.stop_propagation();
        }
        let sideways = if event.modifiers.shift && delta.x == px(0.) {
            delta.y
        } else if delta.x.abs() > delta.y.abs() {
            delta.x
        } else {
            px(0.) // Fingers on a touchpad never move quite straight.
        };
        let Some(open) = self.open.as_mut().filter(|_| sideways != px(0.)) else {
            return; // Plain vertical scrolling moves through the tracks.
        };
        open.glide = None;
        open.following = false;
        let width = self.ruler_area.get().size.width;
        let ms = f64::from(sideways) / open.range.px_per_ms(width);
        open.range.scroll_to(open.range.start_ms - ms);
        cx.stop_propagation();
        cx.notify();
    }

    fn on_pinch(&mut self, event: &PinchEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.zoom_at(event.position.x, f64::from(event.delta).exp(), cx);
        cx.stop_propagation();
    }

    /// Zooms around the mouse.
    fn zoom_at(&mut self, x: Pixels, factor: f64, cx: &mut Context<Self>) {
        let area = self.ruler_area.get();
        if let Some(open) = &mut self.open {
            open.glide = None;
            open.following = false;
            let anchor = open.range.ms(x.max(area.left()), area);
            open.range.zoom_by(factor, anchor, area.size.width);
            cx.notify();
        }
    }

    /// Zooms around the playhead. A factor of 0 shows everything.
    fn zoom(&mut self, factor: f64, cx: &mut Context<Self>) {
        let at = self.position(cx) as f64;
        let width = self.ruler_area.get().size.width;
        let animated = motion::enabled(cx);
        if let Some(open) = &mut self.open {
            let mut target = open.target();
            if !target.shows(at) {
                target = target.turned_to(at);
            }
            target.zoom_by(factor, at, width);
            open.glide_to(target, animated);
            cx.notify();
        }
    }

    fn on_drop(&mut self, paths: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = paths.paths().first() else {
            return;
        };
        if is_subtitles(path) && self.open.is_some() {
            self.import_subtitles(path, window, cx);
        } else {
            go(Go::Edit(path.clone()), cx);
        }
    }
}

impl Open {
    /// Where the timeline will be once it stops moving.
    fn target(&self) -> Range {
        self.glide.map_or(self.range, |(_, to, _)| to)
    }

    fn glide_to(&mut self, target: Range, animated: bool) {
        if animated {
            self.glide = Some((self.range, target, Instant::now()));
        } else {
            (self.range, self.glide) = (target, None);
        }
    }

    /// Moves the timeline along. True while there is more to come.
    fn glide(&mut self) -> bool {
        let Some((from, to, since)) = self.glide else {
            return false;
        };
        let passed = since.elapsed().as_secs_f32() / motion::DURATION.as_secs_f32();
        self.range = from.towards(to, ease_out(passed));
        if passed >= 1. {
            (self.range, self.glide) = (to, None);
        }
        self.glide.is_some()
    }

    /// Makes an undo step that goes back to `before`.
    fn remember(&mut self, before: Project) {
        self.redo.clear();
        self.undo.push(before);
        if self.undo.len() > UNDO_STEPS {
            self.undo.remove(0);
        }
    }
}

fn pixels(delta: ScrollDelta) -> Point<Pixels> {
    match delta {
        ScrollDelta::Pixels(delta) => delta,
        ScrollDelta::Lines(lines) => point(px(lines.x * 40.), px(lines.y * 40.)),
    }
}

/// Playing from here would stop at once.
fn at_end(player: &Player) -> bool {
    player.position() + 100 >= player.info.duration_ms
}

/// Names the cached waveform after what it was made from, so that another file never
/// gets it. The 2 stands for how waveforms are made; raise it when that changes.
fn waveform_name(video: &Path, track: usize) -> String {
    let mut hasher = DefaultHasher::new();
    video.hash(&mut hasher);
    if let Ok(file) = video.metadata() {
        (file.len(), file.modified().ok()).hash(&mut hasher);
    }
    format!("waveform2-{track}-{:016x}.bin", hasher.finish())
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| extensions.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

fn is_subtitles(path: &Path) -> bool {
    has_extension(path, &["srt", "vtt", "ass", "ssa"])
}

fn import(
    path: &Path,
    dir: &Path,
    id: String,
    author: String,
    progress: &Progress,
) -> Result<Project> {
    std::fs::create_dir_all(dir)?;
    let mut project = if path.is_dir() || has_extension(path, &["zip", "tcast"]) {
        pack::import(path, dir, progress)?.0
    } else {
        let info = media::probe_for(path, progress)?;
        let title = path.file_stem().unwrap_or_default().to_string_lossy();
        let video = std::path::absolute(path).context(t("The video's location is not valid"))?;
        let mut project = Project::new(title.into_owned(), video, info.duration_ms);
        project.authors = Some(author).filter(|a| !a.is_empty()).into_iter().collect();
        project.add_character(t("Character 1"));
        project
    };
    project.id = id;
    if let Ok(video) = std::path::absolute(&project.video) {
        project.video = video;
    }
    if project.cover.is_none() {
        let cover = dir.join("thumbnail.jpg");
        if media::thumbnail(&project.video, project.duration_ms / 10, &cover, progress).is_ok() {
            project.cover = Some(cover);
        }
    }
    progress.check()?;
    project.save(dir)?;
    Ok(project)
}
