//! Dubbing a pack, alone or in a session with friends.
//! `docs/PROTOCOL.md` describes how sessions work.

mod view;

use crate::{
    microphone::Microphone,
    player::Player,
    shell::{Go, dialog_failed, go, notify, pick},
    shortcuts::{self, Shortcut},
    store::{Dubbing, Store, store},
};
use anyhow::{Context as _, Result};
use gpui_kit::{
    component::input::{InputEvent, InputState},
    prelude::*,
    *,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use trackcast_core::{
    Clip, Progress,
    dub::{Board, Dub, Lock, Output, Person, Sounds, Take, read_aside, read_take},
    hash,
    i18n::{Language, describe, t, tf},
    matching::{self, STEP_MS},
    media,
    net::Network,
    pack,
    project::{now, write_atomic},
    session::{Code, Event, Session, Topic},
    sound::{MAX_TAKE_SECONDS, Voice},
};

/// The film starts this long before the line that is recorded.
const LEAD: u64 = 3000;
/// How much is kept around a line, for those who start early or speak slowly.
const BEFORE: u64 = 300;
const AFTER: u64 = 700;
/// How much of the film is shown before a line.
const AROUND: u64 = 1000;
/// What recordings are stored at. Nearly all devices use it.
const RATE: u32 = 48_000;

struct Open {
    dub: Dub,
    me: Person,
    key: String,
    selected: Option<u32>,
    /// Missing while the video loads, or if it cannot be opened.
    player: Option<Entity<Player>>,
    media_failed: bool,
    sounds: Arc<Sounds>,
    live: Option<Live>,
    recording: Option<Recording>,
    /// The loudness of the original, once it is known.
    peaks: Rc<Vec<u8>>,
    /// The loudness of the selected line's recording, next to which one that is.
    take: Option<(String, Vec<f32>)>,
    /// Pictures of other people, next to the text they were made from.
    faces: HashMap<String, (String, Option<Arc<RenderImage>>)>,
    /// Recordings that gave way to others.
    aside: Vec<Take>,
    _lock: Lock,
}

/// A running session.
struct Live {
    session: Session,
    online: Vec<String>,
    /// For the host: whether friends can find the session yet.
    is_findable: bool,
    /// A guest is in once the first state has come.
    is_in: bool,
    is_lost: bool,
    /// For a guest: how many own recordings the host does not have yet.
    unsent: usize,
    /// Leaves as soon as everything has arrived.
    is_leaving: bool,
    /// What was said already, as once is enough.
    told_finished: bool,
    told_free: bool,
    _events: Task<()>,
}

impl Live {
    fn record(&mut self, take: Take) {
        self.session.record(take);
        // Until the session has counted for itself.
        self.unsent += usize::from(!self.session.is_host);
    }
}

struct Recording {
    clip: Clip,
    microphone: Microphone,
    /// When the film starts to play, which is later for lines at its very beginning.
    plays_at: Instant,
    /// Where in the film the line is spoken towards.
    from_ms: u64,
    is_playing: bool,
    /// When the film was at `from_ms`, as told again and again.
    began: Vec<Instant>,
    /// When the film came to the end of the line.
    ended: Option<Instant>,
}

struct Job {
    label: SharedString,
    progress: Arc<Progress>,
    _task: Task<()>,
}

#[derive(Clone, PartialEq)]
enum Dialog {
    Session,
    /// Give up the recording of this line?
    Remove(u32),
    Export,
}

pub struct Studio {
    focus: FocusHandle,
    open: Option<Open>,
    checking: Option<(Arc<Progress>, Task<()>)>,
    job: Option<Job>,
    dialog: Option<Dialog>,
    code: Entity<InputState>,
    network: Network,
    only_mine: bool,
    lines: UniformListScrollHandle,
    refocus: bool,
    language: Option<Language>,
    _typing: Subscription,
}

impl Studio {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let code = cx.new(|cx| InputState::new(window, cx));
        let _typing = cx.subscribe(&code, |this, _, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } => this.join(cx),
            _ => cx.notify(),
        });
        Self {
            focus: cx.focus_handle(),
            open: None,
            checking: None,
            job: None,
            dialog: None,
            code,
            network: Network::Internet,
            only_mine: false,
            lines: UniformListScrollHandle::new(),
            refocus: false,
            language: None,
            _typing,
        }
    }

    /// Opens a pack, unless that would end something that is going on.
    pub fn open(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.open.as_ref().is_some_and(|open| open.live.is_some()) {
            return notify(t("Leave the session before you open another pack."), cx);
        }
        if self.job.is_some() {
            return notify(t("Wait for the current task to finish, or cancel it."), cx);
        }
        self.close(cx);
        let progress = Arc::new(Progress::default());
        let known = store(cx).dubbings.iter().find(|d| d.path == path).cloned();
        let store = store(cx);
        let (covers, dubs) = (store.cover_dir(""), store.dub_dir(""));
        let job = cx.background_spawn({
            let progress = progress.clone();
            async move {
                let before = known.clone();
                let dubbing = match known {
                    // It was unpacked before, so the file itself is not needed any more.
                    Some(known) if !path.exists() && dubs.join(&known.sha256).is_dir() => known,
                    _ => read_pack(path, covers, &progress)?,
                };
                let dir = dubs.join(&dubbing.sha256);
                let lock = Lock::new(&dir)?;
                let is_new = !dir.join("board.json").exists();
                let mut dub = Dub::open(&dubbing.path, &dubbing.sha256, &dir, &progress)?;
                // The file was replaced, such as after a correction in the editor.
                let carried = before
                    .filter(|before| is_new && before.sha256 != dubbing.sha256)
                    .and_then(|before| dub.carry_over(&dubs.join(before.sha256)).ok());
                let info = media::probe_for(&dub.project.video, &progress);
                Ok::<_, anyhow::Error>((dubbing, dub, info, lock, carried))
            }
        });
        let task = cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                this.checking = None;
                match result {
                    Ok((mut dubbing, dub, info, lock, carried)) => {
                        dubbing.modified = now();
                        if let Err(error) = cx.global_mut::<Store>().put_dubbing(dubbing) {
                            notify(
                                tf("Could not save your dubbings: {}", &[&describe(&error)]),
                                cx,
                            );
                        }
                        this.show(dub, info, lock, cx);
                        if let Some((came, stayed @ 1..)) = carried {
                            notify(
                                tf(
                                    "The pack has changed. Recordings taken over: {}. No longer fitting: {}.",
                                    &[&came, &stayed],
                                ),
                                cx,
                            );
                        }
                    }
                    Err(error) => notify(describe(&error), cx),
                }
                cx.notify();
            });
        });
        self.checking = Some((progress, task));
        cx.notify();
    }

    fn show(
        &mut self,
        mut dub: Dub,
        info: Result<media::MediaInfo>,
        lock: Lock,
        cx: &mut Context<Self>,
    ) {
        let (me, key) = match cx.global_mut::<Store>().me() {
            Ok(me) => me,
            Err(error) => return notify(describe(&error), cx),
        };
        dub.board.meet(me.clone());
        let project = &dub.project;
        let first = project.clips.first();
        // Goes on with what is still missing.
        let next = |clip: &&Clip| !dub.board.takes.contains_key(&clip.id);
        let selected = project.clips.iter().find(next).or(first).map(|c| c.id);
        let height = store(cx).settings.preview_height;
        let track = project.audio_track;
        let (player, media_failed) = match info {
            Ok(info) => {
                let track = if track < info.audio.len() { track } else { 0 };
                let player = cx.new(|_| Player::new(project.video.clone(), track, info, height));
                cx.observe(&player, |_, _, cx| cx.notify()).detach();
                (Some(player), false)
            }
            Err(error) => {
                notify(describe(&error), cx);
                (None, true)
            }
        };
        self.open = Some(Open {
            aside: read_aside(&dub.dir),
            _lock: lock,
            dub,
            me,
            key,
            selected,
            player,
            media_failed,
            sounds: Default::default(),
            live: None,
            recording: None,
            faces: Default::default(),
            peaks: Default::default(),
            take: None,
        });
        self.load_peaks(cx);
        self.refocus = true;
        self.board_changed(cx);
        self.select(selected, cx);
    }

    /// Finds out how loud the original is, which takes a while for a long film.
    fn load_peaks(&self, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let Some(player) = &open.player else {
            return;
        };
        if player.read(cx).info.audio.is_empty() {
            return;
        }
        let (video, track) = (open.dub.project.video.clone(), player.read(cx).track);
        let (sha256, cache) = (open.dub.sha256.clone(), open.dub.dir.join("waveform.bin"));
        let work = cx.background_spawn(async move {
            std::fs::read(&cache).or_else(|_| {
                let peaks = media::waveform(&video, track)?;
                let _ = write_atomic(&cache, &peaks);
                Ok::<_, anyhow::Error>(peaks)
            })
        });
        cx.spawn(async move |this, cx| {
            let peaks = work.await;
            let _ = this.update(cx, |this, cx| {
                let open = this.open.as_mut();
                if let (Some(open), Ok(peaks)) = (open.filter(|o| o.dub.sha256 == sha256), peaks) {
                    open.peaks = Rc::new(peaks);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Closes the pack, and leaves its session.
    fn close(&mut self, cx: &mut Context<Self>) {
        self.stop_recording(false, cx);
        self.pause(cx);
        self.dialog = None;
        self.open = None;
        cx.notify();
    }

    /// Lets go of a dub that is about to be deleted.
    pub fn forget(&mut self, sha256: &str, cx: &mut Context<Self>) {
        if self
            .open
            .as_ref()
            .is_some_and(|open| open.dub.sha256 == sha256)
        {
            self.close(cx);
        }
    }

    pub fn enter(&mut self, usable: bool, cx: &mut Context<Self>) {
        self.refocus = usable;
        // The name or picture may have changed. Those in a session keep what they joined with.
        if let Ok((me, _)) = cx.global_mut::<Store>().me()
            && let Some(open) = self.open.as_mut().filter(|open| open.live.is_none())
        {
            open.dub.board.meet(me.clone());
            open.me = me;
        }
        // So may the volume of the original.
        self.set_voices(None, cx);
        cx.notify();
    }

    pub fn leave(&mut self, cx: &mut Context<Self>) {
        self.stop_recording(false, cx);
        self.pause(cx);
    }

    /// Called before the app ends. Returns how long the rest needs to finish.
    pub fn quit(&mut self) -> Duration {
        let exports = self.job.take().map(|job| job.progress.cancel()).is_some();
        let unsent = self.open.take().and_then(|open| Some(open.live?.unsent));
        let rest = match unsent {
            Some(0) => 400,
            // The last recordings go out while the session closes.
            Some(_) => 3000,
            None => 0,
        };
        Duration::from_millis(rest.max(if exports { 1500 } else { 0 }))
    }

    // Lines

    fn clip(&self) -> Option<&Clip> {
        let open = self.open.as_ref()?;
        open.dub.project.clip(open.selected?)
    }

    /// The lines in the list, by their place in the project.
    fn shown_lines(&self) -> Vec<usize> {
        let Some(open) = &self.open else {
            return Vec::new();
        };
        let clips = open.dub.project.clips.iter().enumerate();
        let is_mine = |clip: &Clip| open.dub.board.cast.get(&clip.character) == Some(&open.me.id);
        clips
            .filter(|(_, clip)| !self.only_mine || is_mine(clip))
            .map(|(index, _)| index)
            .collect()
    }

    fn select(&mut self, clip: Option<u32>, cx: &mut Context<Self>) {
        if self.is_recording() {
            return;
        }
        let shown = self.shown_lines();
        let Some(open) = &mut self.open else {
            return;
        };
        open.selected = clip;
        open.learn_take();
        let clips = &open.dub.project.clips;
        if let Some(clip) = clip.and_then(|id| open.dub.project.clip(id)) {
            let at = clip.start_ms;
            let row = shown.iter().position(|index| clips[*index].id == clip.id);
            if let Some(row) = row {
                self.lines.scroll_to_item(row, ScrollStrategy::Center);
            }
            self.with_player(cx, |player, cx| {
                player.pause(cx);
                player.seek(at, cx)
            });
        }
        cx.notify();
    }

    fn select_neighbour(&mut self, forward: bool, cx: &mut Context<Self>) {
        let shown = self.shown_lines();
        let Some(open) = &self.open else {
            return;
        };
        let clips = &open.dub.project.clips;
        let here = clips.iter().position(|c| Some(c.id) == open.selected);
        let here = here.unwrap_or(0);
        let next = if forward {
            shown.iter().find(|index| **index > here)
        } else {
            shown.iter().rfind(|index| **index < here)
        };
        if let Some(index) = next {
            self.select(Some(clips[*index].id), cx);
        }
    }

    // Playing

    fn player(&self) -> Option<&Entity<Player>> {
        self.open.as_ref()?.player.as_ref()
    }

    fn is_playing(&self, cx: &App) -> bool {
        self.player().is_some_and(|p| p.read(cx).is_playing())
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

    fn pause(&mut self, cx: &mut Context<Self>) {
        self.with_player(cx, |player, cx| {
            player.pause(cx);
            Ok(())
        });
    }

    fn toggle_play(&mut self, cx: &mut Context<Self>) {
        self.with_player(cx, |player, cx| {
            if player.is_playing() {
                player.pause(cx);
                return Ok(());
            }
            if player.position() + 100 >= player.info.duration_ms {
                player.seek(0, cx)?;
            }
            player.play(None, cx)
        });
    }

    /// Plays the selected line with whatever is recorded around it.
    fn play_line(&mut self, cx: &mut Context<Self>) {
        let Some((start, end)) = self.clip().map(|c| (c.start_ms, c.end_ms)) else {
            return;
        };
        self.with_player(cx, |player, cx| {
            player.pause(cx);
            player.seek(start.saturating_sub(BEFORE), cx)?;
            player.play(Some(end + AFTER), cx)
        });
    }

    /// What the film is played with from now on.
    fn set_voices(&mut self, without: Option<u32>, cx: &mut Context<Self>) {
        let rest = store(cx).settings.original_percent as f32 / 100.;
        let Some(open) = &self.open else {
            return;
        };
        let (dub, sounds) = (open.dub.clone(), open.sounds.clone());
        let voices = move |rate| dub.mix(&sounds, rate, rest, without);
        if let Some(player) = &open.player {
            player.update(cx, |player, _| player.voices = Some(Arc::new(voices)));
        }
    }

    // Recording

    fn is_recording(&self) -> bool {
        self.open.as_ref().is_some_and(|o| o.recording.is_some())
    }

    /// Who else speaks this line, if it is not free.
    fn taken_by(&self, clip: &Clip) -> Option<&Person> {
        let open = self.open.as_ref()?;
        let speaker = open.dub.board.cast.get(&clip.character)?;
        // Alone, everything can be recorded.
        let is_other = *speaker != open.me.id && open.live.is_some();
        is_other.then(|| open.dub.board.person(speaker)).flatten()
    }

    /// Whether the user may record this line. In a session the character has to be theirs, so
    /// that no two people dub the same one.
    fn may_record(&self, clip: &Clip) -> bool {
        self.open.as_ref().is_some_and(|open| {
            let speaker = open.dub.board.cast.get(&clip.character);
            // Before a guest is in, their own list says nothing about the session.
            let is_theirs = |live: &Live| live.is_in && speaker == Some(&open.me.id);
            open.live.as_ref().is_none_or(is_theirs)
        })
    }

    /// Whether a guest does not know yet who has which character.
    fn is_connecting(&self) -> bool {
        let live = self.open.as_ref().and_then(|open| open.live.as_ref());
        live.is_some_and(|live| !live.is_in)
    }

    /// Whether the character has to be taken before this line can be recorded, and can be.
    fn is_free(&self, clip: &Clip) -> bool {
        self.open.as_ref().is_some_and(|open| {
            open.live.as_ref().is_some_and(|live| live.is_in)
                && !open.dub.board.cast.contains_key(&clip.character)
        })
    }

    fn toggle_recording(&mut self, cx: &mut Context<Self>) {
        if self.is_recording() {
            return self.stop_recording(true, cx);
        }
        let Some(clip) = self.clip().cloned() else {
            return;
        };
        if self.is_connecting() {
            return notify(t("Connecting…"), cx);
        }
        if let Some(person) = self.taken_by(&clip) {
            let name = person.name.clone();
            return notify(tf("{} speaks this character.", &[&name]), cx);
        }
        if self.is_free(&clip) {
            // Whoever is first gets it. The host's answer turns the button into "Record".
            return self.toggle_role(clip.character, cx);
        }
        if !self.may_record(&clip) {
            return;
        }
        if clip.end_ms - clip.start_ms + LEAD + 2000 > MAX_TAKE_SECONDS as u64 * 1000 {
            return notify(t("This line is too long to be recorded in one go."), cx);
        }
        if self.player().is_none() {
            return;
        }
        let microphone = match Microphone::open(store(cx).settings.input_device.as_deref()) {
            Ok(microphone) => microphone,
            Err(error) => return notify(describe(&error), cx),
        };
        self.warn_of_free(cx);
        self.set_voices(Some(clip.id), cx);
        let from_ms = clip.start_ms.saturating_sub(LEAD);
        self.with_player(cx, |player, cx| {
            player.pause(cx);
            player.seek(from_ms, cx)
        });
        let wait = LEAD - (clip.start_ms - from_ms);
        if let Some(open) = &mut self.open {
            open.recording = Some(Recording {
                clip,
                microphone,
                plays_at: Instant::now() + Duration::from_millis(wait),
                from_ms,
                is_playing: false,
                began: Vec::new(),
                ended: None,
            });
        }
        cx.notify();
    }

    /// Called for every frame that is drawn.
    fn advance_recording(&mut self, cx: &mut Context<Self>) {
        // There, time stands still for the pictures.
        if cfg!(test) {
            return;
        }
        let late = store(cx).settings.recording_delay_ms as u64;
        let player = self.player().cloned();
        let Some(recording) = self.open.as_mut().and_then(|open| open.recording.as_mut()) else {
            return;
        };
        if recording.microphone.failed() {
            self.stop_recording(false, cx);
            return notify(t("The microphone was disconnected."), cx);
        }
        if !recording.is_playing {
            if Instant::now() >= recording.plays_at {
                recording.is_playing = true;
                let until = recording.clip.end_ms + AFTER;
                self.with_player(cx, |player, cx| player.play(Some(until), cx));
            }
            return;
        }
        let Some(player) = player else {
            return;
        };
        if let Some((began, start_ms)) = player.read(cx).began() {
            // It starts anew in the middle when the headphones are gone.
            let into = Duration::from_millis(start_ms.saturating_sub(recording.from_ms));
            recording.began.extend(began.checked_sub(into));
        }
        if !player.read(cx).is_playing() {
            // What is spoken to a film that is heard late also ends late.
            let ended = *recording.ended.get_or_insert_with(Instant::now);
            if ended.elapsed() >= Duration::from_millis(late + 50) {
                self.stop_recording(true, cx);
            }
        }
    }

    /// Ends the recording. It is only kept if some of the line was spoken.
    fn stop_recording(&mut self, keep: bool, cx: &mut Context<Self>) {
        let Some(recording) = self.open.as_mut().and_then(|open| open.recording.take()) else {
            return;
        };
        let position = self.player().map_or(0, |p| p.read(cx).position());
        self.pause(cx);
        let clip = &recording.clip;
        if keep && recording.is_playing && position > clip.start_ms + 200 {
            // On hearing the film late, everybody also speaks late.
            let late = store(cx).settings.recording_delay_ms as u64;
            match cut(&recording, position, late) {
                Some((voice, start_ms)) => self.keep(clip.id, start_ms, voice, cx),
                None => notify(
                    t(
                        "Nothing was heard. Check the microphone in the settings, and that Trackcast may use it.",
                    ),
                    cx,
                ),
            }
        }
        self.board_changed(cx);
        let at = recording.clip.start_ms;
        self.with_player(cx, |player, cx| player.seek(at, cx));
        cx.notify();
    }

    fn keep(&mut self, clip: u32, start_ms: u64, voice: Voice, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        match open.dub.record(clip, start_ms, &voice, &open.me.id) {
            Ok(take) => {
                if let Some(live) = &mut open.live {
                    live.record(take);
                }
            }
            Err(error) => notify(
                tf("Could not save the recording: {}", &[&describe(&error)]),
                cx,
            ),
        }
    }

    fn remove_take(&mut self, clip: u32, cx: &mut Context<Self>) {
        self.dialog = None;
        let Some(open) = &mut self.open else {
            return;
        };
        match &open.live {
            Some(live) => live.session.remove(clip),
            None => {
                open.dub.board.takes.remove(&clip);
                self.save(cx);
            }
        }
        self.board_changed(cx);
    }

    /// Whether there is a recording of this line that gave way to another.
    fn is_aside(&self, clip: u32) -> bool {
        let open = self.open.as_ref();
        open.is_some_and(|open| open.aside.iter().any(|take| take.clip == clip))
    }

    /// Chooses the recording again that gave way.
    fn bring_back(&mut self, cx: &mut Context<Self>) {
        let Some(clip) = self.clip().cloned() else {
            return;
        };
        if !self.may_record(&clip) || self.is_recording() {
            return;
        }
        let Some(open) = &mut self.open else {
            return;
        };
        // A guest does not have the only copy of what others recorded.
        let live = open.live.as_ref();
        let keep_all = live.is_none_or(|live| live.session.is_host);
        match open.dub.bring_back(clip.id, keep_all) {
            Ok(take) => {
                if let Some(live) = &mut open.live {
                    live.record(take);
                }
            }
            Err(error) => notify(describe(&error), cx),
        }
        open.aside = read_aside(&open.dub.dir);
        self.board_changed(cx);
    }

    /// Whether the user may delete this line's recording.
    fn may_remove(&self, clip: u32) -> bool {
        self.open.as_ref().is_some_and(|open| {
            let take = open.dub.board.takes.get(&clip);
            let is_boss = open.live.as_ref().is_none_or(|live| live.session.is_host);
            take.is_some_and(|take| is_boss || take.by == open.me.id)
        })
    }

    // Together

    fn save(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &self.open
            && let Err(error) = open.dub.save()
        {
            notify(tf("Could not save: {}", &[&describe(&error)]), cx);
        }
    }

    /// Says once in a session that nobody speaks some characters. That stops nobody.
    fn warn_of_free(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let free = open.free_characters();
        if let Some(live) = open.live.as_mut().filter(|live| !live.told_free)
            && !free.is_empty()
        {
            live.told_free = true;
            notify(tf("Nobody has taken yet: {}", &[&free.join(", ")]), cx);
        }
    }

    /// Takes a character, or gives it back.
    fn toggle_role(&mut self, character: u32, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let recording = open.recording.as_ref();
        if recording.is_some_and(|recording| recording.clip.character == character) {
            return;
        }
        let speaker = open.dub.board.cast.get(&character);
        let is_mine = speaker == Some(&open.me.id);
        if let Some(live) = &open.live {
            // Only the host can say who gets it.
            if live.is_lost || !live.is_in {
                return notify(
                    t("Characters can be changed once you are connected to the host."),
                    cx,
                );
            }
            // Afterwards the host would not take them any more.
            if is_mine && live.unsent > 0 {
                return notify(
                    tf(
                        "Recordings on their way to the host: {}. Give the character back after that.",
                        &[&live.unsent],
                    ),
                    cx,
                );
            }
        }
        match &open.live {
            Some(live) if speaker.is_none() => live.session.claim(character),
            Some(live) if is_mine || live.session.is_host => live.session.release(character),
            Some(_) => {}
            None => {
                if is_mine {
                    open.dub.board.cast.remove(&character);
                } else {
                    open.dub.board.cast.insert(character, open.me.id.clone());
                }
                self.save(cx);
            }
        }
        cx.notify();
    }

    fn host(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        match Session::host(open.topic(), self.network) {
            Ok(session) => self.go_live(session, cx),
            Err(error) => notify(describe(&error), cx),
        }
    }

    fn join(&mut self, cx: &mut Context<Self>) {
        let code = self.code.read(cx).value();
        let Some(open) = &self.open else {
            return;
        };
        match Code::parse(&code) {
            Ok(code) => {
                let session = Session::join(open.topic(), code, self.network);
                self.go_live(session, cx);
            }
            Err(error) => notify(describe(&error), cx),
        }
    }

    fn go_live(&mut self, session: Session, cx: &mut Context<Self>) {
        self.stop_recording(false, cx);
        let events = cx.spawn(async move |this, cx| {
            loop {
                let pause = Duration::from_millis(50);
                cx.background_executor().timer(pause).await;
                if !matches!(this.update(cx, Self::listen), Ok(true)) {
                    return;
                }
            }
        });
        if let Some(open) = &mut self.open {
            let is_in = session.is_host;
            open.live = Some(Live {
                session,
                online: Vec::new(),
                is_findable: false,
                is_in,
                is_lost: false,
                unsent: 0,
                is_leaving: false,
                told_finished: false,
                told_free: false,
                _events: events,
            });
        }
        cx.notify();
    }

    /// Leaves once the host has everything, or at once when asked a second time.
    fn leave_session(&mut self, cx: &mut Context<Self>) {
        self.stop_recording(false, cx);
        if let Some(live) = self.open.as_mut().and_then(|open| open.live.as_mut())
            && live.unsent > 0
            && !live.is_leaving
        {
            live.is_leaving = true;
            return cx.notify();
        }
        self.end_session(cx);
    }

    fn end_session(&mut self, cx: &mut Context<Self>) {
        self.stop_recording(false, cx);
        self.dialog = None;
        self.refocus = true;
        self.session_over(cx);
    }

    fn session_over(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open
            && let Some(live) = open.live.take()
        {
            // The newest state may not have been looked at yet.
            while let Ok(event) = live.session.events.try_recv() {
                if let Event::State { board, .. } = event {
                    open.dub.board = board;
                }
            }
            // What has not arrived will not come any more.
            if let Err(error) = open.dub.drop_missing() {
                notify(tf("Could not save: {}", &[&describe(&error)]), cx);
            }
            self.board_changed(cx);
        }
        cx.notify();
    }

    /// Tells guests that they are done, or takes them out if they wanted to leave.
    fn check_finished(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let is_done = open.is_done();
        let Some(live) = open.live.as_mut() else {
            return;
        };
        let waits = live.is_lost || live.unsent > 0 || open.recording.is_some();
        if live.session.is_host || !live.is_in || waits {
            return;
        }
        if live.is_leaving {
            self.end_session(cx);
            notify(t("You have left. The host has all of your recordings."), cx);
        } else if is_done && !live.told_finished {
            live.told_finished = true;
            notify(
                t("All of your lines are done, and the host has them. You can leave now."),
                cx,
            );
        }
    }

    /// Takes in what the session has to tell. False once it is over.
    fn listen(&mut self, cx: &mut Context<Self>) -> bool {
        let mut board_changed = false;
        let mut aside = 0;
        loop {
            let Some(open) = &mut self.open else {
                return false;
            };
            let Some(live) = &mut open.live else {
                return false;
            };
            let Ok(event) = live.session.events.try_recv() else {
                break;
            };
            match event {
                Event::State { board, online } => {
                    if !live.is_in {
                        self.dialog = None;
                        self.refocus = true;
                    }
                    (live.is_in, live.is_lost) = (true, false);
                    let before = std::mem::replace(&mut live.online, online);
                    let is_new = |id: &&String| **id != open.me.id && !before.contains(id);
                    let names: Vec<String> = live
                        .online
                        .iter()
                        .filter(is_new)
                        .filter_map(|id| Some(board.person(id)?.name.clone()))
                        .collect();
                    open.dub.board = board;
                    board_changed = true;
                    if !names.is_empty() {
                        notify(tf("Here now: {}", &[&names.join(", ")]), cx);
                    }
                }
                Event::Sound => board_changed = true,
                Event::Unsent { count, heard } => {
                    // Otherwise something was recorded since.
                    if heard == live.session.recorded() {
                        live.unsent = count;
                    }
                }
                Event::Aside(count) => {
                    open.aside = read_aside(&open.dub.dir);
                    aside += count;
                }
                Event::Findable(findable) => live.is_findable = findable,
                Event::Unsaved(reason) => notify(tf("Could not save: {}", &[&reason]), cx),
                Event::Lost => {
                    live.is_lost = true;
                    notify(t("The connection was lost. Trying again…"), cx);
                }
                Event::Ended(reason) => {
                    // What was recorded stays, so a recording can go on.
                    self.session_over(cx);
                    if let Some(reason) = reason {
                        notify(reason, cx);
                    }
                    cx.notify();
                    return false;
                }
            }
            cx.notify();
        }
        if board_changed {
            self.board_changed(cx);
        }
        self.check_finished(cx);
        // At the end, because every message replaces the one before.
        if aside > 0 {
            notify(
                tf(
                    "Recordings that gave way to others: {}. The clock button at a line brings them back.",
                    &[&aside],
                ),
                cx,
            );
        }
        self.open.as_ref().is_some_and(|open| open.live.is_some())
    }

    fn board_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.learn_faces();
            open.learn_take();
            let without = open.recording.as_ref().map(|r| r.clip.id);
            self.set_voices(without, cx);
        }
        cx.notify();
    }

    // Exporting

    /// Asks what to export, and shows what is still missing.
    fn ask_to_export(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        if open.dub.board.takes.is_empty() {
            return notify(t("Record at least one line first."), cx);
        }
        self.stop_recording(false, cx);
        self.pause(cx);
        self.dialog = Some(Dialog::Export);
        cx.notify();
    }

    fn export(&mut self, output: Output, window: &mut Window, cx: &mut Context<Self>) {
        self.dialog = None;
        self.refocus = true;
        cx.notify();
        let Some(open) = &self.open else {
            return;
        };
        let folder = store(cx).export_folder();
        let name = crate::store::file_name(&open.dub.project.title, output.extension());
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
            let mut exists = false;
            if target.extension().is_none_or(|e| e != output.extension()) {
                let extension = format!(".{}", output.extension());
                target.as_mut_os_string().push(extension);
                // The file dialog could not have asked about this name.
                exists = target.exists();
            }
            let _ = this.update(cx, |this, cx| {
                if exists {
                    let name = target.display();
                    return notify(tf("{} already exists. Choose another name.", &[&name]), cx);
                }
                this.export_to(output, target, cx)
            });
        })
        .detach();
    }

    fn export_to(&mut self, output: Output, target: PathBuf, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref().filter(|_| self.job.is_none()) else {
            return;
        };
        if target == open.dub.project.video {
            return notify(t("This is the original video. Choose another name."), cx);
        }
        let rest = store(cx).settings.original_percent as f32 / 100.;
        let progress = Arc::new(Progress::default());
        let label = tf("Exporting “{}”…", &[&open.dub.project.title]);
        let work = cx.background_spawn({
            let (dub, target, progress) = (open.dub.clone(), target.clone(), progress.clone());
            async move { dub.export(output, &target, rest, &progress) }
        });
        let _task = cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.job = None;
                this.refocus = true;
                match result {
                    Ok(()) => notify(tf("Saved to {}", &[&target.display()]), cx),
                    Err(error) => notify(describe(&error), cx),
                }
                cx.notify();
            });
        });
        self.job = Some(Job {
            label: label.into(),
            progress,
            _task,
        });
        cx.notify();
    }

    // Keyboard

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if self.open.is_none() || self.dialog.is_some() || self.job.is_some() {
            return;
        }
        if self.is_recording() {
            // Holding a key down is not pressing it again.
            if event.is_held {
                return cx.stop_propagation();
            }
            // Otherwise a focused button would be pressed as well when the key is let go.
            window.focus(&self.focus, cx);
            match key.key.as_str() {
                "escape" => self.stop_recording(false, cx),
                "space" | "enter" => self.stop_recording(true, cx),
                _ if shortcuts::find(key, &store(cx).settings.shortcuts)
                    == Some(Shortcut::Record) =>
                {
                    self.stop_recording(true, cx)
                }
                _ => {}
            }
            return cx.stop_propagation();
        }
        let Some(shortcut) = shortcuts::find(key, &store(cx).settings.shortcuts) else {
            return;
        };
        // A button reached with Tab is pressed by these.
        let presses = matches!(key.key.as_str(), "space" | "enter") && !key.modifiers.modified();
        if presses && !self.focus.is_focused(window) {
            return;
        }
        match shortcut {
            Shortcut::Record if event.is_held => {}
            Shortcut::Record => self.toggle_recording(cx),
            Shortcut::Play => self.toggle_play(cx),
            Shortcut::PlayLine => self.play_line(cx),
            Shortcut::PreviousLine => self.select_neighbour(false, cx),
            Shortcut::NextLine => self.select_neighbour(true, cx),
            Shortcut::DeleteLine => self.ask_to_remove(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn ask_to_remove(&mut self, cx: &mut Context<Self>) {
        let Some(clip) = self.clip().map(|clip| clip.id) else {
            return;
        };
        if self.may_remove(clip) {
            self.dialog = Some(Dialog::Remove(clip));
            cx.notify();
        }
    }
}

impl Open {
    fn topic(&self) -> Topic {
        Topic {
            dir: self.dub.dir.clone(),
            sha256: self.dub.sha256.clone(),
            project: self.dub.project.clone(),
            board: self.dub.board.clone(),
            me: self.me.clone(),
            key: self.key.clone(),
        }
    }

    /// The names of those with lines that nobody speaks.
    fn free_characters(&self) -> Vec<String> {
        let (project, cast) = (&self.dub.project, &self.dub.board.cast);
        let is_free = |who: &&trackcast_core::Character| {
            !cast.contains_key(&who.id) && project.clips.iter().any(|c| c.character == who.id)
        };
        let free = project.characters.iter().filter(is_free);
        free.map(|who| who.name.clone()).collect()
    }

    /// Whether all lines of the user's characters are recorded, and there are any.
    fn is_done(&self) -> bool {
        let Board { cast, takes, .. } = &self.dub.board;
        let clips = self.dub.project.clips.iter();
        let mut mine = clips.filter(|c| cast.get(&c.character) == Some(&self.me.id));
        let first = mine.next();
        first.is_some_and(|first| {
            let is_recorded = |clip: &Clip| takes.contains_key(&clip.id);
            is_recorded(first) && mine.all(is_recorded)
        })
    }

    /// The selected line and what is around it.
    fn shown_range(clip: &Clip) -> (u64, u64) {
        let from = clip.start_ms.saturating_sub(AROUND);
        // On the same steps as the loudness of the original.
        (from - from % STEP_MS, clip.end_ms + AFTER)
    }

    fn learn_take(&mut self) {
        let clip = self.selected.and_then(|id| self.dub.project.clip(id));
        let take = clip.and_then(|clip| Some((clip, self.dub.board.takes.get(&clip.id)?)));
        let Some((clip, take)) = take else {
            self.take = None;
            return;
        };
        if self.take.as_ref().is_none_or(|(id, _)| *id != take.id) {
            // One that has not arrived yet is looked for again when it does.
            let voice = read_take(&self.dub.dir, &take.id).ok();
            let peaks = voice
                .map(|voice| matching::peaks(&voice, take.start_ms, Self::shown_range(clip).0));
            self.take = peaks.map(|peaks| (take.id.clone(), peaks));
        }
    }

    /// The loudness of the original, from 0 to 1, in the steps between two moments.
    fn original(&self, from_ms: u64, to_ms: u64) -> Vec<f32> {
        let steps = (from_ms / STEP_MS) as usize..to_ms.div_ceil(STEP_MS) as usize;
        let peak = |step| self.peaks.get(step).map_or(0., |peak| *peak as f32 / 255.);
        steps.map(peak).collect()
    }

    /// How well a voice follows the line. Its loudness begins where the shown range does.
    fn score(&self, clip: &Clip, voice: &[f32]) -> Option<f32> {
        let (from, _) = Self::shown_range(clip);
        let before = ((clip.start_ms - from) / STEP_MS) as usize;
        let start = from + before as u64 * STEP_MS;
        let original = self.original(start, clip.end_ms);
        matching::score(&original, voice.get(before..)?)
    }

    fn learn_faces(&mut self) {
        let Board { people, .. } = &self.dub.board;
        for person in people {
            let text = person.picture.clone().unwrap_or_default();
            if self
                .faces
                .get(&person.id)
                .is_none_or(|known| known.0 != text)
            {
                let face = person.picture_bytes().and_then(|png| read_face(&png));
                self.faces.insert(person.id.clone(), (text, face));
            }
        }
    }
}

/// Reads a small PNG. It came from somebody else, so it may not claim to be huge.
fn read_face(png: &[u8]) -> Option<Arc<RenderImage>> {
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(png), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(256);
    limits.max_image_height = Some(256);
    reader.limits(limits);
    let mut picture = reader.decode().ok()?.to_rgba8();
    for pixel in picture.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    let frame = image::Frame::new(picture);
    Some(Arc::new(RenderImage::new(vec![frame])))
}

impl Recording {
    /// What was heard while the film was between two moments, and where that begins.
    fn heard(&self, from_ms: u64, to_ms: u64, late: u64) -> Option<(Voice, u64)> {
        let mut began = self.began.clone();
        began.sort();
        let began = *began.get(began.len() / 2)?;
        let from_ms = from_ms.max(self.from_ms);
        let at = |ms: u64| began + Duration::from_millis(ms.saturating_sub(self.from_ms) + late);
        let (voice, starts) = self.microphone.between(at(from_ms), at(to_ms))?;
        // A microphone that needed a moment begins later than wanted.
        let missed = starts.saturating_duration_since(at(from_ms)).as_millis() as u64;
        Some((voice, from_ms + missed))
    }
}

/// The part of the recording that belongs to the line, and where it starts in the film.
fn cut(recording: &Recording, position: u64, late: u64) -> Option<(Voice, u64)> {
    let start = recording.clip.start_ms.saturating_sub(BEFORE);
    let end = (recording.clip.end_ms + AFTER).min(position);
    let (voice, starts) = recording.heard(start, end, late)?;
    if voice.samples.iter().all(|s| s.abs() < 1e-5) {
        return None;
    }
    let voice = Voice {
        samples: voice.resampled(RATE),
        rate: RATE,
    };
    Some((voice, starts))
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

/// How many recordings are kept in this folder of a dub.
pub fn recordings_in(dir: &Path) -> usize {
    let board = std::fs::read(dir.join("board.json")).ok();
    let board = board.and_then(|json| serde_json::from_slice::<Board>(&json).ok());
    board.map_or(0, |board| board.takes.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui_kit` has one of its own, which is made from this one.
    use crate::{shell::Snackbar, theme};
    use core::prelude::v1::test;
    use gpui_kit::{base::Root, test::TestWindowExt};
    use std::process::Command;
    use trackcast_core::{Project, media::Quality};

    /// A pack with two characters who say two lines each.
    fn make_pack(dir: &Path) -> PathBuf {
        let film = dir.join("film.mp4");
        let made = Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-t", "9", "-i"])
            .args(["testsrc2=s=64x36:r=25", "-c:v", "mpeg4"])
            .arg(&film)
            .status()
            .unwrap();
        assert!(made.success());
        let mut project = Project::new("Film".into(), film, 9000);
        let who = [project.add_character("A"), project.add_character("B")];
        for line in 0..4u64 {
            let start = line * 2000;
            let text = format!("Line {line}");
            project.add_clip(who[line as usize % 2], start, start + 1000, text);
        }
        let pack = dir.join("film.tcast");
        pack::export(&project, &pack, Quality::High, &Progress::default()).unwrap();
        pack
    }

    fn voice() -> Voice {
        let samples = (0..RATE).map(|i| (i as f32 * 0.05).sin() * 0.2).collect();
        Voice {
            rate: RATE,
            samples,
        }
    }

    #[gpui_kit::test]
    fn a_pack_is_dubbed_alone_and_with_a_friend(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let pack = make_pack(dir.path());
        cx.update(|cx| {
            gpui_kit::init(cx);
            let mut store = Store::at(dir.path().join("data")).unwrap();
            store.profile.name = "Ann".into();
            store.settings.animations = false;
            cx.set_global(store);
            cx.set_global(Snackbar::default());
            theme::apply(WindowAppearance::Dark, cx);
        });
        let mut content = None;
        let window = cx.open_window(size(px(1200.), px(800.)), |window, cx| {
            let studio = cx.new(|cx| Studio::new(window, cx));
            content = Some(studio.clone());
            Root::new(studio, window, cx)
        });
        let studio = content.unwrap();
        // The tests do not need the internet.
        studio.update(cx, |studio, _| studio.network = Network::Inside);
        let any = window.into();
        studio.update(cx, |studio, cx| studio.open(pack.clone(), cx));
        cx.run_until_parked();

        // Alone: a role, the lines, and a recording that can be deleted again.
        let first = studio.read_with(cx, |studio, _| {
            let open = studio.open.as_ref().expect("the pack did not open");
            assert!(open.player.is_some());
            assert_eq!(open.selected, Some(open.dub.project.clips[0].id));
            open.dub.project.characters[0].id
        });
        let role = ElementId::from(("role", first as usize));
        cx.update_window(any, |_, window, cx| {
            window.render_frame(cx);
            window.click(role.clone(), cx);
            window.click("next-line", cx);
            window.press("down", cx);
            window.click("my-lines", cx);
            window.render_frame(cx);
        })
        .unwrap();
        let line = studio.update(cx, |studio, cx| {
            let open = studio.open.as_ref().unwrap();
            assert_eq!(open.dub.board.cast.get(&first), Some(&open.me.id));
            assert_eq!(studio.shown_lines(), [0, 2]);
            let line = studio.clip().unwrap().clone();
            assert_eq!(line.text, "Line 2");
            studio.keep(line.id, line.start_ms, voice(), cx);
            line.id
        });
        cx.update_window(any, |_, window, cx| {
            window.render_frame(cx);
            window.press("delete", cx);
            window.render_frame(cx);
            window.click("remove-now", cx);
            window.render_frame(cx);
        })
        .unwrap();
        studio.update(cx, |studio, cx| {
            assert!(studio.open.as_ref().unwrap().dub.board.takes.is_empty());
            studio.keep(line, 4000, voice(), cx);
        });

        // Together: a friend with the same pack joins with the invitation.
        cx.update_window(any, |_, window, cx| {
            window.click("session", cx);
            window.render_frame(cx);
            window.click("host", cx);
        })
        .unwrap();
        let wait = |cx: &mut TestAppContext, what: &str, ready: &dyn Fn(&Studio) -> bool| {
            // Working out the key of a session is slow in builds for tests.
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(60) {
                cx.executor().advance_clock(Duration::from_millis(50));
                cx.run_until_parked();
                if studio.read_with(cx, |studio, _| ready(studio)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("{what}");
        };
        let live = |studio: &Studio| {
            let live = studio.open.as_ref()?.live.as_ref()?;
            live.is_findable.then(|| live.session.code.clone())
        };
        wait(cx, "nobody can find it", &|studio| live(studio).is_some());
        let code = studio.read_with(cx, |studio, _| live(studio).unwrap());
        let sha256 = hash::sha256_file(&pack, &Progress::default()).unwrap();
        let progress = Progress::default();
        let mut theirs = Dub::open(&pack, &sha256, &dir.path().join("ben"), &progress).unwrap();
        let key = trackcast_core::session::new_key().unwrap();
        let me = Person {
            id: trackcast_core::session::id_for(&key),
            name: "Ben".into(),
            picture: None,
        };
        let topic = Topic {
            dir: theirs.dir.clone(),
            sha256,
            project: theirs.project.clone(),
            board: theirs.board.clone(),
            me: me.clone(),
            key,
        };
        let ben = Session::join(topic, code, Network::Inside);
        let other = theirs.project.characters[1].id;
        ben.claim(other);
        let their_line = theirs.project.clips[1].clone();
        let take = theirs
            .record(their_line.id, 2000, &voice(), &me.id)
            .unwrap();
        ben.record(take.clone());
        wait(cx, "nothing came from the friend", &|studio| {
            let board = &studio.open.as_ref().unwrap().dub.board;
            board.cast.get(&other) == Some(&me.id) && board.takes.contains_key(&their_line.id)
        });
        // The line belongs to the friend now, so recording it does not even start.
        cx.update_window(any, |_, window, cx| {
            window.press("escape", cx);
            window.click("all-lines", cx);
            studio.update(cx, |studio, cx| {
                studio.select(Some(their_line.id), cx);
                studio.toggle_recording(cx);
                assert!(!studio.is_recording());
                assert_eq!(studio.taken_by(&their_line).unwrap().name, "Ben");
            });
            window.click("session", cx);
            window.render_frame(cx);
            window.click("leave-session", cx);
            window.render_frame(cx);
        })
        .unwrap();
        studio.read_with(cx, |studio, _| {
            let open = studio.open.as_ref().unwrap();
            assert!(open.live.is_none());
            assert_eq!(open.dub.board.takes.len(), 2, "recordings stay afterwards");
        });
        assert!(crate::studio::recordings_in(&theirs.dir) >= 1);
    }

    /// The user is the guest here, and leaves in the middle of sending.
    #[gpui_kit::test]
    fn a_guest_can_leave_when_finished(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let pack = make_pack(dir.path());
        cx.update(|cx| {
            gpui_kit::init(cx);
            let mut store = Store::at(dir.path().join("data")).unwrap();
            store.profile.name = "Ann".into();
            store.settings.animations = false;
            cx.set_global(store);
            cx.set_global(Snackbar::default());
            theme::apply(WindowAppearance::Dark, cx);
        });
        let mut content = None;
        let window = cx.open_window(size(px(1200.), px(800.)), |window, cx| {
            let studio = cx.new(|cx| Studio::new(window, cx));
            content = Some(studio.clone());
            Root::new(studio, window, cx)
        });
        let studio = content.unwrap();
        studio.update(cx, |studio, _| studio.network = Network::Inside);
        let any = window.into();
        studio.update(cx, |studio, cx| studio.open(pack.clone(), cx));
        cx.run_until_parked();

        let sha256 = hash::sha256_file(&pack, &Progress::default()).unwrap();
        let progress = Progress::default();
        let mut ben = Dub::open(&pack, &sha256, &dir.path().join("ben"), &progress).unwrap();
        let key = trackcast_core::session::new_key().unwrap();
        let me = Person {
            id: trackcast_core::session::id_for(&key),
            name: "Ben".into(),
            picture: None,
        };
        let clips = ben.project.clips.clone();
        let his = ben.record(clips[0].id, 0, &voice(), &me.id).unwrap();
        let topic = Topic {
            dir: ben.dir.clone(),
            sha256,
            project: ben.project.clone(),
            board: ben.board.clone(),
            me,
            key,
        };
        let hosting = Session::host(topic, Network::Inside).unwrap();
        // Ann has recorded the same line alone, which must not get lost.
        let quiet = |by: f32| Voice {
            rate: RATE,
            samples: voice().samples.iter().map(|s| s * by).collect(),
        };
        studio.update(cx, |studio, cx| {
            studio.keep(clips[0].id, 0, quiet(0.5), cx);
            studio.board_changed(cx);
        });
        let alone = studio.read_with(cx, |studio, _| {
            let open = studio.open.as_ref().unwrap();
            open.dub.board.takes[&clips[0].id].id.clone()
        });
        cx.update_window(any, |_, window, cx| {
            window.click("session", cx);
            window.render_frame(cx);
            let code = hosting.code.to_string().to_lowercase();
            studio.update(cx, |studio, cx| {
                let input = studio.code.clone();
                input.update(cx, |input, cx| input.set_value(code, window, cx));
            });
            window.render_frame(cx);
            window.click("join", cx);
        })
        .unwrap();
        let wait = |cx: &mut TestAppContext, what: &str, ready: &dyn Fn(&Studio) -> bool| {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(60) {
                cx.executor().advance_clock(Duration::from_millis(50));
                cx.run_until_parked();
                if studio.read_with(cx, |studio, _| ready(studio)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("{what}");
        };
        wait(cx, "did not get in", &|studio| {
            let open = studio.open.as_ref().unwrap();
            open.live.as_ref().is_some_and(|live| live.is_in) && open.aside.len() == 1
        });
        let other = ben.project.characters[1].id;
        studio.update(cx, |studio, cx| {
            let open = studio.open.as_ref().unwrap();
            assert_eq!(open.dub.board.takes[&clips[0].id].id, his.id);
            assert_eq!(open.free_characters().len(), 2);
            assert!(!open.is_done());
            studio.toggle_role(other, cx);
            studio.select(Some(clips[0].id), cx);
            studio.warn_of_free(cx);
        });
        wait(cx, "did not get the role", &|studio| {
            studio.open.as_ref().unwrap().dub.board.cast.len() == 1
        });
        // Nobody has the first character, so the button takes it before it records.
        let first = clips[0].character;
        cx.update_window(any, |_, window, cx| {
            window.render_frame(cx);
            studio.update(cx, |studio, cx| {
                assert!(studio.is_free(&clips[0]) && !studio.may_record(&clips[0]));
                studio.bring_back(cx);
                let open = studio.open.as_ref().unwrap();
                assert_eq!(open.dub.board.takes[&clips[0].id].id, his.id);
            });
            window.click("record", cx);
        })
        .unwrap();
        wait(cx, "did not take it", &|studio| {
            let open = studio.open.as_ref().unwrap();
            open.dub.board.cast.get(&first) == Some(&open.me.id)
        });
        studio.read_with(cx, |studio, _| {
            assert!(!studio.is_recording() && studio.may_record(&clips[0]));
        });
        // The own one from before is chosen again, and then the rest is recorded.
        cx.update_window(any, |_, window, cx| {
            window.render_frame(cx);
            window.click("bring-back", cx);
        })
        .unwrap();
        studio.update(cx, |studio, cx| {
            for (index, clip) in clips[1..].iter().enumerate() {
                let level = 0.6 + index as f32 * 0.1;
                studio.keep(clip.id, clip.start_ms, quiet(level), cx);
            }
            studio.board_changed(cx);
            assert!(studio.open.as_ref().unwrap().is_done());
            // Giving it back now would make the host refuse them.
            studio.toggle_role(first, cx);
            let live = studio.open.as_mut().unwrap().live.as_mut().unwrap();
            live.is_lost = true;
            studio.toggle_role(first, cx);
            // As before the first state.
            let live = studio.open.as_mut().unwrap().live.as_mut().unwrap();
            (live.is_lost, live.is_in) = (false, false);
            assert!(!studio.may_record(&clips[0]) && !studio.is_free(&clips[0]));
            studio.open.as_mut().unwrap().live.as_mut().unwrap().is_in = true;
        });
        wait(cx, "nothing is on its way", &|studio| {
            let live = studio.open.as_ref().unwrap().live.as_ref();
            live.is_some_and(|live| live.unsent > 0 || live.told_finished)
        });
        cx.update_window(any, |_, window, cx| {
            window.click("session", cx);
            window.render_frame(cx);
            window.click("leave-session", cx);
            window.render_frame(cx);
        })
        .unwrap();
        wait(cx, "did not leave", &|studio| {
            studio.open.as_ref().unwrap().live.is_none()
        });
        let end = Instant::now() + Duration::from_secs(20);
        let board = loop {
            let left = end.saturating_duration_since(Instant::now());
            if let Event::State { board, online } = hosting.events.recv_timeout(left).unwrap()
                && online.len() == 1
                && board.takes.len() == 4
            {
                break board;
            }
        };
        assert_eq!(board.takes[&clips[0].id].id, alone);
        assert_eq!(board.cast.len(), 2, "given back too early");
        for take in board.takes.values() {
            read_take(&ben.dir, &take.id).unwrap();
        }
        // Afterwards everything is still here, and can be exported in either way.
        cx.update_window(any, |_, window, cx| {
            window.render_frame(cx);
            window.click("export-dub", cx);
            window.render_frame(cx);
            studio.read_with(cx, |studio, _| {
                assert!(studio.dialog == Some(Dialog::Export));
                assert_eq!(studio.open.as_ref().unwrap().dub.board.takes.len(), 4);
            });
        })
        .unwrap();
        for output in [Output::Sound, Output::Video] {
            let target = dir.path().join(format!("dub.{}", output.extension()));
            studio.update(cx, |studio, cx| {
                studio.export_to(output, target.clone(), cx)
            });
            wait(cx, "was not exported", &|studio| studio.job.is_none());
            assert!(target.metadata().unwrap().len() > 1000, "{output:?}");
        }
    }

    /// Draws the studio into files, to be looked at:
    /// `TRACKCAST_PICTURES=folder TRACKCAST_FILM=film.mp4 cargo test pictures -- --ignored`
    #[test]
    #[ignore = "needs a film and a graphics driver"]
    fn pictures_of_the_studio() {
        use gpui_kit::HeadlessAppContext;
        let folder = PathBuf::from(std::env::var_os("TRACKCAST_PICTURES").unwrap());
        let film = PathBuf::from(std::env::var_os("TRACKCAST_FILM").unwrap());
        let dir = tempfile::tempdir().unwrap();
        let progress = Progress::default();
        let info = media::probe(&film).unwrap();
        let mut project = Project::new("Sintel".into(), film.clone(), info.duration_ms);
        let who = ["Shaman", "Sintel"].map(|name| project.add_character(name));
        for (who, start, end, text) in [
            (
                who[0],
                12_000,
                15_200,
                "What brings you to the land of the gatekeepers?",
            ),
            (who[1], 18_200, 20_600, "I'm searching for someone."),
            (
                who[0],
                28_000,
                29_700,
                "Someone very dear? A kindred spirit?",
            ),
            (who[1], 30_000, 31_800, "A dragon."),
            (
                who[0],
                34_800,
                38_200,
                "A dangerous quest for a lone hunter.",
            ),
        ] {
            project.add_clip(who, start, end, text.into());
        }
        let pack = dir.path().join("film.tcast");
        pack::export(&project, &pack, Quality::High, &progress).unwrap();
        let sound = media::decode_speech(&film, 0, &progress).unwrap();
        // Speaks like the original, a little later and more quietly.
        let speak = |from_ms: u64, to_ms: u64| {
            let at = |ms: u64| (ms * 48) as usize;
            let part = sound[at(from_ms - 60)..at(to_ms - 60)].iter();
            Voice {
                rate: RATE,
                samples: part.map(|s| *s as f32 / 80_000.).collect(),
            }
        };

        let text = gpui_kit::platform::current_platform(true).text_system();
        let mut cx = HeadlessAppContext::with_platform(text, Arc::new(crate::Assets), || {
            gpui_kit::platform::current_headless_renderer()
        });
        cx.allow_parking();
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::load_fonts(cx);
            let mut store = Store::at(dir.path().join("data")).unwrap();
            store.profile.name = "Ann".into();
            store.settings.animations = false;
            cx.set_global(store);
            cx.set_global(Snackbar::default());
            theme::apply(WindowAppearance::Dark, cx);
        });
        let mut content = None;
        let window = cx
            .open_window(size(px(1100.), px(760.)), |window, cx| {
                let studio = cx.new(|cx| Studio::new(window, cx));
                content = Some(studio.clone());
                cx.new(|cx| Root::new(studio, window, cx))
            })
            .unwrap();
        let studio = content.unwrap();
        let picture = |cx: &mut HeadlessAppContext, name: &str| {
            cx.run_until_parked();
            let _ = cx.update_window(window.into(), |_, window, cx| window.render_frame(cx));
            cx.run_until_parked();
            let picture = cx.capture_screenshot(window.into()).unwrap();
            picture.save(folder.join(format!("{name}.png"))).unwrap();
        };
        picture(&mut cx, "landing");
        cx.update(|cx| studio.update(cx, |studio, cx| studio.open(pack.clone(), cx)));
        picture(&mut cx, "opened");
        // Two lines are done, and the fourth is being recorded.
        cx.update(|cx| {
            studio.update(cx, |studio, cx| {
                let open = studio.open.as_ref().unwrap();
                let clips = open.dub.project.clips.clone();
                studio.toggle_role(who[1], cx);
                for clip in &clips[..2] {
                    let from = clip.start_ms - BEFORE;
                    studio.keep(clip.id, from, speak(from, clip.end_ms + AFTER), cx);
                }
                studio.board_changed(cx);
                studio.select(Some(clips[0].id), cx);
            })
        });
        picture(&mut cx, "recorded");
        for (name, position) in [
            ("starting", 29_300),
            ("recording", 31_000),
            ("over", 32_300),
        ] {
            cx.update(|cx| {
                studio.update(cx, |studio, cx| {
                    let open = studio.open.as_mut().unwrap();
                    open.recording = None;
                    let clip = open.dub.project.clips[3].clone();
                    studio.select(Some(clip.id), cx);
                    studio.with_player(cx, |player, cx| player.seek(position, cx));
                    let (now, from_ms) = (Instant::now(), clip.start_ms - LEAD);
                    let voice = speak(from_ms, position);
                    let began = now - Duration::from_millis(position - from_ms);
                    studio.open.as_mut().unwrap().recording = Some(Recording {
                        clip,
                        microphone: Microphone::pretend(voice, began),
                        // Never starts to play by itself here.
                        plays_at: now,
                        from_ms,
                        is_playing: true,
                        began: vec![began],
                        ended: None,
                    });
                })
            });
            picture(&mut cx, name);
        }
        // Dialogs, first alone and then as a host whom a friend has left.
        let show = |cx: &mut HeadlessAppContext, dialog: Dialog| {
            cx.update(|cx| {
                studio.update(cx, |studio, cx| {
                    studio.open.as_mut().unwrap().recording = None;
                    studio.dialog = Some(dialog);
                    cx.notify();
                })
            })
        };
        show(&mut cx, Dialog::Export);
        picture(&mut cx, "export");
        cx.update(|cx| {
            studio.update(cx, |studio, cx| {
                studio.network = Network::Inside;
                studio.host(cx);
                let ben = Person {
                    id: "12".repeat(16),
                    name: "Ben".into(),
                    picture: None,
                };
                let open = studio.open.as_mut().unwrap();
                let me = open.me.id.clone();
                open.dub.board.meet(ben.clone());
                open.dub.board.cast.clear();
                open.dub.board.cast.insert(who[0], ben.id);
                let clip = open.dub.project.clips[0].id;
                let mut take = open.dub.board.takes[&clip].clone();
                take.id = "0".repeat(64);
                open.aside = vec![take];
                let live = open.live.as_mut().unwrap();
                (live.online, live.is_findable) = (vec![me], true);
            })
        });
        show(&mut cx, Dialog::Session);
        picture(&mut cx, "host");
        cx.update(|cx| {
            studio.update(cx, |studio, cx| {
                studio.dialog = None;
                let clip = studio.open.as_ref().unwrap().dub.project.clips[3].id;
                studio.select(Some(clip), cx);
            })
        });
        picture(&mut cx, "free");
        cx.update(|cx| {
            studio.update(cx, |studio, cx| {
                let open = studio.open.as_mut().unwrap();
                let live = open.live.as_mut().unwrap();
                live.session.is_host = false;
                live.unsent = 2;
                live.is_leaving = true;
                cx.notify();
            })
        });
        picture(&mut cx, "leaving");
        cx.update(|cx| {
            studio.update(cx, |studio, cx| {
                studio.dialog = None;
                let clip = studio.open.as_ref().unwrap().dub.project.clips[0].id;
                studio.open.as_mut().unwrap().live = None;
                studio.select(Some(clip), cx);
            })
        });
        picture(&mut cx, "aside");
    }
}
