//! Dubbing together: one participant is the server, and the others connect to them.
//! `docs/PROTOCOL.md` describes every message.
//!
//! Everything here runs in its own threads. The app sends commands and reads events.

use crate::{
    Project,
    dub::{Board, Person, Take, put_aside, read_take, receive_take, save_board, take_path},
    i18n::t,
    net::{self, Line, Network},
    project::now,
    sound::MAX_TAKE_SECONDS,
};
use anyhow::{Result, anyhow, bail};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use iroh::{Endpoint, EndpointId, SecretKey, Watcher as _};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel},
    },
    thread,
    time::{Duration, Instant},
};

pub const VERSION: u32 = 2;
const MAX_GUESTS: usize = 32;
/// 16 bits at 192 kHz, and some room for the header.
const MAX_MESSAGE: usize = (MAX_TAKE_SECONDS as usize * 192_000 * 2) + (1 << 16);
/// Before somebody has shown that they know the code.
const MAX_GREETING: usize = 1 << 18;
/// How long the host may take to answer somebody who has found them.
const ANSWER: Duration = Duration::from_secs(30);
/// How long all of joining may take, whatever it is that hangs.
const JOINING: Duration = Duration::from_secs(60);

/// Why the host did not let somebody in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    DifferentPack,
    WrongCode,
    Version,
    Full,
    #[serde(other)]
    Other,
}

impl Reason {
    pub fn text(self) -> &'static str {
        match self {
            Reason::DifferentPack => {
                t("The host has a different pack file. Ask them for theirs and open it first.")
            }
            Reason::WrongCode => t("This code is not valid any more. Ask for the new one."),
            Reason::Version => t("The host has another version of Trackcast."),
            Reason::Full => t("The session is full."),
            Reason::Other => t("The host did not let you in."),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Text {
    Hello {
        version: u32,
        secret: String,
        sha256: String,
        /// Only for the host. The person's id is made from it, so nobody can pose as another.
        key: String,
        person: Person,
    },
    Rejected {
        reason: Reason,
    },
    /// The first one says that the guest is in.
    State {
        board: Board,
        online: Vec<String>,
    },
    Claim {
        character: u32,
    },
    Release {
        character: u32,
    },
    Remove {
        clip: u32,
    },
    /// Asks for the sound of these recordings.
    Need {
        takes: Vec<String>,
    },
    /// The host did not take this recording.
    Refused {
        take: String,
    },
    /// The host has ended the session.
    Bye,
}

/// What travels over a connection.
#[derive(Clone, Debug)]
enum Packet {
    Text(Text),
    /// A recording and its WAV file.
    Sound(Take, Arc<Vec<u8>>),
}

impl Packet {
    /// The first byte tells what follows.
    fn to_bytes(&self) -> Result<Vec<u8>> {
        Ok(match self {
            Packet::Text(text) => {
                let mut bytes = vec![0];
                serde_json::to_writer(&mut bytes, text)?;
                bytes
            }
            Packet::Sound(take, wav) => {
                let header = serde_json::to_vec(take)?;
                let mut bytes = Vec::with_capacity(5 + header.len() + wav.len());
                bytes.push(1);
                bytes.extend((header.len() as u32).to_le_bytes());
                bytes.extend(header);
                bytes.extend(wav.iter());
                bytes
            }
        })
    }

    /// `None` for what this version does not know.
    fn from_bytes(bytes: &[u8]) -> Option<Self> {
        match bytes.split_first()? {
            (0, text) => serde_json::from_slice(text).ok().map(Packet::Text),
            (1, bytes) => {
                let (length, rest) = bytes.split_first_chunk::<4>()?;
                let length = u32::from_le_bytes(*length) as usize;
                let header = rest.get(..length.min(4096))?;
                let take = serde_json::from_slice(header).ok()?;
                Some(Packet::Sound(take, Arc::new(rest.get(length..)?.to_vec())))
            }
            _ => None,
        }
    }
}

/// The short code that friends type in. The host's key is made from it, so whoever knows
/// the code can find the host, and nobody else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Code([u8; Code::LENGTH]);

impl Code {
    const LENGTH: usize = 9;
    /// Without letters that look like a digit or like each other.
    const LETTERS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

    fn new() -> Result<Self> {
        let mut random = [0; Self::LENGTH];
        getrandom::fill(&mut random).map_err(|error| anyhow!("{error}"))?;
        Ok(Self(random.map(|byte| Self::LETTERS[byte as usize % 32])))
    }

    /// Takes it however it was typed or pasted.
    pub fn parse(text: &str) -> Result<Self> {
        let letters = text
            .chars()
            .filter(|c| !c.is_whitespace() && !"-–—_.".contains(*c));
        let letters = letters.map(|c| match c.to_ascii_uppercase() {
            'O' => b'0',
            'I' | 'L' => b'1',
            c => u8::try_from(c).unwrap_or(b'?'),
        });
        let letters: Vec<u8> = letters.collect();
        let is_known = letters.iter().all(|c| Self::LETTERS.contains(c));
        match letters.try_into() {
            Ok(code) if is_known => Ok(Self(code)),
            _ => bail!(t("A session code looks like K7P-4XQ-92T.")),
        }
    }

    /// Takes a moment on purpose: trying out all codes would take ages.
    fn keys(&self) -> Keys {
        let mut keys = [0; 64];
        let salt = b"trackcast session 2";
        pbkdf2::pbkdf2_hmac::<Sha256>(&self.0, salt, 600_000, &mut keys);
        let (host, secret) = keys.split_first_chunk::<32>().expect("it is longer");
        Keys {
            host: SecretKey::from_bytes(host),
            secret: URL_SAFE_NO_PAD.encode(secret),
        }
    }
}

impl std::fmt::Display for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let parts: Vec<_> = self.0.chunks(3).map(String::from_utf8_lossy).collect();
        write!(f, "{}", parts.join("-"))
    }
}

struct Keys {
    host: SecretKey,
    /// Shows that a guest knows the code, and not only where the host is.
    secret: String,
}

#[derive(Clone, Debug)]
pub enum Event {
    /// Something changed. `online` has the ids of who is here.
    State { board: Board, online: Vec<String> },
    /// The sound of a recording has arrived.
    Sound,
    /// For a guest: how many own recordings the host does not have yet. At 0 they may leave.
    /// `heard` is how many calls of `Session::record` this already counts.
    Unsent { count: usize, heard: u64 },
    /// Own recordings gave way to those of others, and can be brought back.
    Aside(usize),
    /// Whether friends can find this session, for the host.
    Findable(bool),
    /// Something could not be saved on this computer. The session goes on.
    Unsaved(String),
    /// The connection is gone, and being made again.
    Lost,
    /// It is over, with a reason unless it was meant to end.
    Ended(Option<String>),
}

enum Command {
    Claim(u32),
    Release(u32),
    Remove(u32),
    Record(Take),
    Leave,
}

/// A running session. Dropping it leaves, and for the host that ends it for all.
pub struct Session {
    pub is_host: bool,
    pub code: Code,
    commands: Sender<Input>,
    pub events: Receiver<Event>,
    recorded: AtomicU64,
    stop: Arc<AtomicBool>,
}

/// What a session is about.
pub struct Topic {
    pub dir: PathBuf,
    pub sha256: String,
    pub project: Project,
    pub board: Board,
    pub me: Person,
    /// Belongs to the id of `me`, see `id_for`.
    pub key: String,
}

/// The public id of whoever has this key.
pub fn id_for(key: &str) -> String {
    crate::hash::hex(&Sha256::digest(key)[..16])
}

/// A key nobody can guess.
pub fn new_key() -> Result<String> {
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(|error| anyhow!("{error}"))?;
    Ok(URL_SAFE_NO_PAD.encode(key))
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.commands.send(Input::Mine(Command::Leave));
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Session {
    pub fn claim(&self, character: u32) {
        let _ = self.commands.send(Input::Mine(Command::Claim(character)));
    }

    /// Gives a character back. The host can do that for everyone.
    pub fn release(&self, character: u32) {
        let _ = self.commands.send(Input::Mine(Command::Release(character)));
    }

    /// Shares a recording that is already stored in the dub's folder.
    pub fn record(&self, take: Take) {
        self.recorded.fetch_add(1, Ordering::Relaxed);
        let _ = self.commands.send(Input::Mine(Command::Record(take)));
    }

    /// How often `record` was called.
    pub fn recorded(&self) -> u64 {
        self.recorded.load(Ordering::Relaxed)
    }

    pub fn remove(&self, clip: u32) {
        let _ = self.commands.send(Input::Mine(Command::Remove(clip)));
    }

    pub fn host(topic: Topic, network: Network) -> Result<Self> {
        let code = Code::new()?;
        let (commands, inputs) = channel();
        let (sender, events) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let gate = Gate {
            dir: topic.dir.clone(),
            sha256: topic.sha256.clone(),
            hub: commands.clone(),
            stop: stop.clone(),
            guests: Arc::new(AtomicU64::new(0)),
        };
        let (asked, told) = (code.clone(), sender.clone());
        thread::spawn(move || {
            if let Err(error) = gate.open(&asked, network, &told) {
                let _ = told.send(Event::Ended(Some(crate::i18n::describe(&error))));
            }
        });
        let hub = Hub {
            online: vec![topic.me.id.clone()],
            topic,
            guests: HashMap::new(),
            removed: HashMap::new(),
            events: sender,
        };
        let ended = stop.clone();
        thread::spawn(move || {
            hub.run(inputs);
            ended.store(true, Ordering::Relaxed);
        });
        Ok(Self {
            is_host: true,
            code,
            commands,
            events,
            recorded: AtomicU64::new(0),
            stop,
        })
    }

    pub fn join(topic: Topic, code: Code, network: Network) -> Self {
        let (commands, inputs) = channel();
        let (sender, events) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (stopped, asked) = (stop.clone(), code.clone());
        let (late, told) = (sender.clone(), stop.clone());
        let (joined, joining) = channel();
        thread::spawn(move || {
            // Says so even if the system does not come back from something.
            if joining.recv_timeout(JOINING) == Err(RecvTimeoutError::Timeout) {
                told.store(true, Ordering::Relaxed);
                let reason = t("Joining took too long. Restart Trackcast and try again.");
                let _ = late.send(Event::Ended(Some(reason.to_string())));
            }
        });
        thread::spawn(move || {
            let mut guest = Guest::new(topic, sender);
            guest.joined = Some(joined);
            guest.run(&asked.keys(), network, &inputs, &stopped);
        });
        Self {
            is_host: false,
            code,
            commands,
            events,
            recorded: AtomicU64::new(0),
            stop,
        }
    }
}

async fn tell_whether_findable(endpoint: Endpoint, network: Network, events: Sender<Event>) {
    let mut relays = endpoint.home_relay_status();
    let mut told = None;
    loop {
        let is_connected = relays.get().iter().any(|relay| relay.is_connected());
        let findable = is_connected || network == Network::Inside;
        if told.replace(findable) != Some(findable)
            && events.send(Event::Findable(findable)).is_err()
        {
            return;
        }
        if relays.updated().await.is_err() {
            return;
        }
    }
}

// The host

enum Input {
    /// From the app that hosts, or that is a guest.
    Mine(Command),
    Joined(u64, Person, Sender<Reply>),
    From(u64, Packet),
    Left(u64),
}

/// From the host to one guest.
enum Reply {
    Text(Text),
    /// The sound of this recording, which is only read when it is its turn.
    Sound(Take),
}

/// Lets in who has the code and the same pack.
#[derive(Clone)]
struct Gate {
    dir: PathBuf,
    sha256: String,
    hub: Sender<Input>,
    stop: Arc<AtomicBool>,
    /// Counts connections, also those that are not in yet.
    guests: Arc<AtomicU64>,
}

impl Gate {
    fn open(self, code: &Code, network: Network, events: &Sender<Event>) -> Result<()> {
        let keys = code.keys();
        let endpoint = net::open(network, Some(keys.host))?;
        let telling = tell_whether_findable(endpoint.clone(), network, events.clone());
        let closed = endpoint.closed();
        net::spawn(async move {
            // It holds on to the endpoint, which would stay open otherwise.
            let _ = closed.run_until(telling).await;
        });
        self.run(endpoint, keys.secret.into());
        Ok(())
    }

    fn run(self, endpoint: Endpoint, secret: Arc<str>) {
        let mut next = 1;
        loop {
            let pause = Duration::from_millis(100);
            let incoming =
                net::wait(async { tokio::time::timeout(pause, endpoint.accept()).await });
            if self.stop.load(Ordering::Relaxed) {
                break;
            }
            let incoming = match incoming {
                Ok(Some(incoming)) => incoming,
                Ok(None) => break,
                Err(_) => continue,
            };
            // A few more than may get in, so that they can be told.
            if self.guests.load(Ordering::Relaxed) as usize >= MAX_GUESTS + 8 {
                incoming.refuse();
                continue;
            }
            self.guests.fetch_add(1, Ordering::Relaxed);
            let (gate, id, secret) = (self.clone(), next, secret.clone());
            next += 1;
            thread::spawn(move || {
                if let Some(line) = net::wait(Line::accept(incoming, MAX_GREETING)) {
                    // Somebody leaving is nothing to report.
                    let _ = gate.serve(line, id, &secret);
                }
                let _ = gate.hub.send(Input::Left(id));
                gate.guests.fetch_sub(1, Ordering::Relaxed);
            });
        }
        // Lets everyone hear that it is over.
        let end = Instant::now() + Duration::from_secs(4);
        while self.guests.load(Ordering::Relaxed) > 0 && Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
        }
        net::wait(endpoint.close());
    }

    fn serve(&self, mut line: Line, id: u64, known: &str) -> Result<()> {
        let greeting = line.receive_within(Duration::from_secs(8))?;
        let Some(Packet::Text(Text::Hello {
            version,
            secret,
            sha256,
            key,
            mut person,
        })) = Packet::from_bytes(&greeting)
        else {
            bail!("no greeting");
        };
        // Comparing the digests says nothing about how much of a guess was right.
        let known = Sha256::digest(known);
        let reason = if Sha256::digest(secret) != known {
            Some(Reason::WrongCode)
        } else if version != VERSION {
            Some(Reason::Version)
        } else if sha256 != self.sha256 {
            Some(Reason::DifferentPack)
        } else if self.guests.load(Ordering::Relaxed) as usize > MAX_GUESTS {
            Some(Reason::Full)
        } else {
            None
        };
        person.id = id_for(&key);
        let person = person.cleaned();
        let (None, Some(person)) = (reason, person) else {
            let reason = reason.unwrap_or(Reason::Other);
            line.send(Packet::Text(Text::Rejected { reason }).to_bytes()?)?;
            line.close();
            return Ok(());
        };
        line.set_limit(MAX_MESSAGE);
        let (sender, outgoing) = channel();
        self.hub.send(Input::Joined(id, person, sender))?;
        // What waits until there is room, so that nothing piles up for a slow connection.
        let (mut state, mut sounds) = (None, VecDeque::<Take>::new());
        // The pictures that this guest has.
        let mut pictures = HashMap::new();
        loop {
            loop {
                match outgoing.try_recv() {
                    // Only the newest one counts.
                    Ok(Reply::Text(text @ Text::State { .. })) => state = Some(text),
                    Ok(Reply::Text(text)) => line.send(Packet::Text(text).to_bytes()?)?,
                    Ok(Reply::Sound(take)) => {
                        if sounds.iter().all(|other| other.id != take.id) {
                            sounds.push_back(take);
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        line.close();
                        return Ok(());
                    }
                }
            }
            if line.is_idle() {
                if let Some(mut text) = state.take() {
                    if let Text::State { board, .. } = &mut text {
                        leave_out_known(&mut board.people, &mut pictures);
                    }
                    line.send(Packet::Text(text).to_bytes()?)?;
                } else if let Some(take) = sounds.pop_front()
                    && let Ok(wav) = std::fs::read(take_path(&self.dir, &take.id))
                {
                    line.send(Packet::Sound(take, Arc::new(wav)).to_bytes()?)?;
                }
            }
            let message = line.receive()?;
            if let Some(packet) = message.and_then(|bytes| Packet::from_bytes(&bytes)) {
                self.hub.send(Input::From(id, packet))?;
            }
        }
    }
}

/// Pictures are large, so each is only sent once. An empty one says that there is none.
fn leave_out_known(people: &mut [Person], pictures: &mut HashMap<String, String>) {
    for person in people {
        let picture = person.picture.take().unwrap_or_default();
        if pictures.get(&person.id) != Some(&picture) {
            pictures.insert(person.id.clone(), picture.clone());
            person.picture = Some(picture);
        }
    }
}

/// Puts the pictures back that were left out.
fn fill_in_known(people: &mut [Person], pictures: &mut HashMap<String, String>) {
    for person in people {
        if let Some(picture) = person.picture.take() {
            pictures.insert(person.id.clone(), picture);
        }
        let known = pictures.get(&person.id).filter(|known| !known.is_empty());
        person.picture = known.cloned();
    }
}

/// Decides what is true, and tells everyone.
struct Hub {
    topic: Topic,
    online: Vec<String>,
    guests: HashMap<u64, (String, Sender<Reply>)>,
    /// Deleted recordings and their times, which returning guests may still have.
    removed: HashMap<String, u64>,
    events: Sender<Event>,
}

impl Hub {
    fn run(mut self, inputs: Receiver<Input>) {
        self.topic.board.meet(self.topic.me.clone());
        self.publish();
        while let Ok(input) = inputs.recv() {
            let changed = match input {
                Input::Mine(Command::Leave) => {
                    for (_, guest) in self.guests.values() {
                        let _ = guest.send(Reply::Text(Text::Bye));
                    }
                    break;
                }
                Input::Mine(command) => self.obey(command),
                Input::Joined(id, person, guest) => self.welcome(id, person, guest),
                Input::From(id, packet) => self.listen(id, packet),
                Input::Left(id) => self.guests.remove(&id).is_some(),
            };
            if changed {
                self.publish();
            }
        }
        // Dropping the senders closes the connections.
        let _ = self.events.send(Event::Ended(None));
    }

    fn obey(&mut self, command: Command) -> bool {
        let Topic {
            board,
            project,
            dir,
            me,
            ..
        } = &mut self.topic;
        match command {
            Command::Claim(character) => board.claim(project, character, &me.id),
            Command::Release(character) => board.cast.remove(&character).is_some(),
            Command::Remove(clip) => {
                let gone = board.takes.remove(&clip);
                let is_gone = gone.is_some();
                self.removed.extend(gone.map(|take| (take.id, take.at)));
                is_gone
            }
            Command::Record(take) => {
                let clip = project.clip(take.clip);
                let speaker = clip.and_then(|clip| board.cast.get(&clip.character));
                if speaker == Some(&me.id) || board.accepts(project, &take) {
                    board.takes.insert(take.clip, take);
                } else if put_aside(dir, vec![take]).is_ok() {
                    // Somebody else got the character in the meantime.
                    let _ = self.events.send(Event::Aside(1));
                }
                // The app showed it as chosen until now.
                true
            }
            Command::Leave => false,
        }
    }

    fn welcome(&mut self, id: u64, person: Person, guest: Sender<Reply>) -> bool {
        if person.id == self.topic.me.id {
            // The same person cannot be here twice, such as with a copied data folder.
            let reason = Reason::Other;
            let _ = guest.send(Reply::Text(Text::Rejected { reason }));
            return false;
        }
        // They came back before the old connection was noticed to be gone.
        self.guests.retain(|_, (known, _)| *known != person.id);
        self.guests.insert(id, (person.id.clone(), guest));
        self.topic.board.meet(person);
        true
    }

    fn listen(&mut self, id: u64, packet: Packet) -> bool {
        let Some((person, guest)) = self.guests.get(&id) else {
            return false;
        };
        let Topic {
            board,
            project,
            dir,
            me,
            ..
        } = &mut self.topic;
        match packet {
            Packet::Text(Text::Claim { character }) => board.claim(project, character, person),
            Packet::Text(Text::Release { character }) => {
                let is_theirs = board.cast.get(&character) == Some(person);
                is_theirs && board.cast.remove(&character).is_some()
            }
            Packet::Text(Text::Remove { clip }) => {
                let is_theirs = board
                    .takes
                    .get(&clip)
                    .is_some_and(|take| take.by == *person);
                let gone = is_theirs.then(|| board.takes.remove(&clip)).flatten();
                let is_gone = gone.is_some();
                self.removed.extend(gone.map(|take| (take.id, take.at)));
                is_gone
            }
            Packet::Text(Text::Need { takes }) => {
                let takes: HashSet<String> = takes.into_iter().collect();
                for take in board.takes.values().filter(|take| takes.contains(&take.id)) {
                    let _ = guest.send(Reply::Sound(take.clone()));
                }
                false
            }
            Packet::Sound(mut take, wav) => {
                take.by = person.clone();
                // A clock that is far ahead would win over everything recorded later.
                let there = board.takes.get(&take.clip);
                if there.is_some_and(|there| there.id == take.id && there.at >= take.at) {
                    // It is here already, which the state tells them.
                    return true;
                }
                // Except to replace one that is itself from the future.
                let latest = there.map_or(0, |there| there.at + 1);
                take.at = take.at.min((now() + 3600).max(latest));
                let is_new = self.removed.get(&take.id).is_none_or(|at| *at < take.at);
                let is_fine = is_new && take.is_sensible(project) && board.accepts(project, &take);
                if is_fine && receive_take(dir, &take.id, &wav).is_ok() {
                    let before = board.takes.insert(take.clip, take);
                    // The host's own work is not lost when a friend speaks the line again.
                    if let Some(own) = before.filter(|before| before.by == me.id)
                        && put_aside(dir, vec![own]).is_ok()
                    {
                        let _ = self.events.send(Event::Aside(1));
                    }
                    let _ = self.events.send(Event::Sound);
                    return true;
                }
                let _ = guest.send(Reply::Text(Text::Refused { take: take.id }));
                // They showed it as chosen until now.
                true
            }
            Packet::Text(_) => false,
        }
    }

    fn publish(&mut self) {
        self.online = vec![self.topic.me.id.clone()];
        self.online
            .extend(self.guests.values().map(|(person, _)| person.clone()));
        self.online.sort();
        // Whoever left without a trace is forgotten.
        let board = &mut self.topic.board;
        let (cast, takes, online) = (&board.cast, &board.takes, &self.online);
        board.people.retain(|person| {
            online.contains(&person.id)
                || cast.values().any(|id| *id == person.id)
                || takes.values().any(|take| take.by == person.id)
        });
        let (board, online) = (self.topic.board.clone(), self.online.clone());
        if let Err(error) = save_board(&self.topic.dir, &board) {
            eprintln!("Could not save the session: {error:#}");
        }
        for (_, guest) in self.guests.values() {
            let _ = guest.send(Reply::Text(Text::State {
                board: board.clone(),
                online: online.clone(),
            }));
        }
        let _ = self.events.send(Event::State { board, online });
    }
}

// The guest

struct Guest {
    topic: Topic,
    events: Sender<Event>,
    /// Newest own recordings, to be shared again after a lost connection.
    mine: BTreeMap<u32, Take>,
    /// Those that the host has taken over.
    confirmed: HashSet<String>,
    /// Those from before it was known what the others have. They only fill gaps.
    early: HashSet<String>,
    /// What waits to be sent.
    outbox: VecDeque<Take>,
    /// What was done while the connection was gone.
    later: Vec<Later>,
    asked: HashSet<String>,
    pictures: HashMap<String, String>,
    unsent: Option<usize>,
    /// How many recordings the app has told of.
    heard: u64,
    was_in: bool,
    /// Told, or dropped, once joining is over.
    joined: Option<Sender<()>>,
    told_unsaved: bool,
}

enum Later {
    Claim(u32),
    Release(u32),
    /// Only this very recording.
    Remove(u32, String),
}

/// How a connection ended.
enum End {
    Lost(anyhow::Error),
    Over(Option<String>),
}

impl<E: Into<anyhow::Error>> From<E> for End {
    fn from(error: E) -> Self {
        End::Lost(error.into())
    }
}

impl Guest {
    fn new(topic: Topic, events: Sender<Event>) -> Self {
        let own = topic.board.takes.iter();
        let own = own.filter(|(_, take)| take.by == topic.me.id);
        let mine: BTreeMap<_, _> = own.map(|(clip, take)| (*clip, take.clone())).collect();
        Self {
            early: mine.values().map(|take| take.id.clone()).collect(),
            outbox: VecDeque::new(),
            later: Vec::new(),
            pictures: HashMap::new(),
            unsent: None,
            heard: 0,
            topic,
            events,
            mine,
            confirmed: HashSet::new(),
            asked: HashSet::new(),
            was_in: false,
            joined: None,
            told_unsaved: false,
        }
    }

    fn run(&mut self, keys: &Keys, network: Network, inputs: &Receiver<Input>, stop: &AtomicBool) {
        let endpoint = match net::open(network, None) {
            Ok(endpoint) => endpoint,
            Err(error) => return self.end(Some(crate::i18n::describe(&error))),
        };
        let reason = self.keep_in(&endpoint, keys, inputs, stop);
        // Closing can take a while, and nobody has to wait for it.
        self.end(reason);
        net::wait(endpoint.close());
    }

    fn end(&mut self, reason: Option<String>) {
        self.joined = None;
        let _ = self.events.send(Event::Ended(reason));
    }

    /// The session goes on in memory, but the user has to know.
    fn check_saved(&mut self, saved: Result<()>) {
        if let Err(error) = saved
            && !std::mem::replace(&mut self.told_unsaved, true)
        {
            let reason = crate::i18n::describe(&error);
            let _ = self.events.send(Event::Unsaved(reason));
        }
    }

    /// Joins, and joins again whenever the connection is lost.
    fn keep_in(
        &mut self,
        endpoint: &Endpoint,
        keys: &Keys,
        inputs: &Receiver<Input>,
        stop: &AtomicBool,
    ) -> Option<String> {
        const TRIES: usize = 20;
        let host: EndpointId = keys.host.public();
        let mut tries = 0;
        loop {
            let started = Instant::now();
            let error = match Line::connect(endpoint, host, MAX_MESSAGE, stop)
                .map_err(End::Lost)
                .and_then(|line| self.stay(line, &keys.secret, inputs))
            {
                Ok(()) => return None,
                Err(End::Over(reason)) => return reason,
                Err(End::Lost(error)) => error,
            };
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            // Only somebody who was in comes back on their own.
            if !self.was_in {
                return Some(crate::i18n::describe(&error));
            }
            if started.elapsed() > Duration::from_secs(30) {
                tries = 0;
            }
            tries += 1;
            if tries > TRIES {
                return Some(t("The connection to the host was lost.").to_string());
            }
            eprintln!("The connection to the host was lost: {error:#}");
            let _ = self.events.send(Event::Lost);
            let again = Instant::now() + Duration::from_secs(3);
            loop {
                match inputs.recv_timeout(again.saturating_duration_since(Instant::now())) {
                    Ok(Input::Mine(Command::Leave)) | Err(RecvTimeoutError::Disconnected) => {
                        return None;
                    }
                    Ok(Input::Mine(command)) => {
                        let removed = self.note(&command);
                        self.tell_unsent();
                        self.later.extend(match command {
                            Command::Claim(character) => Some(Later::Claim(character)),
                            Command::Release(character) => Some(Later::Release(character)),
                            Command::Remove(clip) => removed.map(|id| Later::Remove(clip, id)),
                            Command::Record(_) | Command::Leave => None,
                        });
                    }
                    Ok(_) => {}
                    Err(RecvTimeoutError::Timeout) => break,
                }
            }
        }
    }

    /// Returns the recording that is given up.
    fn note(&mut self, command: &Command) -> Option<String> {
        match command {
            Command::Record(take) => {
                self.heard += 1;
                self.unsent = None;
                match self.was_in {
                    true => self.early.remove(&take.id),
                    false => self.early.insert(take.id.clone()),
                };
                // One that was brought back is new again.
                self.confirmed.remove(&take.id);
                self.mine.insert(take.clip, take.clone());
                None
            }
            Command::Remove(clip) => {
                self.outbox.retain(|take| take.clip != *clip);
                self.mine.remove(clip).map(|take| take.id)
            }
            _ => None,
        }
    }

    /// Whether the host should get this one, going by what they have.
    fn fits(&self, board: &Board, take: &Take) -> bool {
        board.accepts(&self.topic.project, take)
            && (!self.early.contains(&take.id) || board.is_gap_or_own(take))
            && !self.confirmed.contains(&take.id)
    }

    fn stay(&mut self, mut line: Line, secret: &str, inputs: &Receiver<Input>) -> Result<(), End> {
        line.send(
            Packet::Text(Text::Hello {
                version: VERSION,
                secret: secret.to_string(),
                sha256: self.topic.sha256.clone(),
                key: self.topic.key.clone(),
                person: self.topic.me.clone(),
            })
            .to_bytes()?,
        )?;
        self.asked.clear();
        self.outbox.clear();
        let mut is_in = false;
        let asked = Instant::now();
        loop {
            if !self.was_in && asked.elapsed() > ANSWER {
                return Err(End::Over(Some(
                    t("The host was found but does not answer. Ask them to start a new session.")
                        .to_string(),
                )));
            }
            match inputs.try_recv() {
                Ok(Input::Mine(Command::Leave)) | Err(TryRecvError::Disconnected) => {
                    // The last recordings still go out, if the connection is fast enough.
                    for take in std::mem::take(&mut self.outbox) {
                        if let Ok(sound) = self.sound(take) {
                            line.send(sound.to_bytes()?)?;
                        }
                    }
                    line.close();
                    return Ok(());
                }
                Ok(Input::Mine(command)) => {
                    self.note(&command);
                    let text = match command {
                        Command::Claim(character) => Text::Claim { character },
                        Command::Release(character) => Text::Release { character },
                        Command::Remove(clip) => Text::Remove { clip },
                        Command::Record(take) => {
                            // Before the first state, `mine` is enough.
                            if is_in {
                                self.outbox.retain(|other| other.clip != take.clip);
                                self.outbox.push_back(take);
                            }
                            continue;
                        }
                        Command::Leave => continue,
                    };
                    line.send(Packet::Text(text).to_bytes()?)?;
                }
                _ => {}
            }
            if line.is_idle()
                && let Some(take) = self.outbox.pop_front()
            {
                let clip = take.clip;
                match self.sound(take) {
                    Ok(sound) => line.send(sound.to_bytes()?)?,
                    // Its file is gone or damaged, so there is nothing to share.
                    Err(_) => _ = self.mine.remove(&clip),
                }
            }
            if is_in {
                self.tell_unsent();
            }
            let message = line.receive()?;
            match message.and_then(|bytes| Packet::from_bytes(&bytes)) {
                Some(Packet::Text(Text::Rejected { reason })) => {
                    return Err(End::Over(Some(reason.text().to_string())));
                }
                Some(Packet::Text(Text::Bye)) => {
                    return Err(End::Over(Some(
                        t("The host has ended the session.").to_string(),
                    )));
                }
                Some(Packet::Text(Text::State { mut board, online })) => {
                    fill_in_known(&mut board.people, &mut self.pictures);
                    board.fit(&self.topic.project);
                    if !is_in {
                        (is_in, self.was_in) = (true, true);
                        self.joined = None;
                        for later in std::mem::take(&mut self.later) {
                            let text = match later {
                                Later::Claim(character) => Text::Claim { character },
                                Later::Release(character) => Text::Release { character },
                                Later::Remove(clip, id) => {
                                    if board.takes.get(&clip).is_none_or(|there| there.id != id) {
                                        continue;
                                    }
                                    board.takes.remove(&clip);
                                    Text::Remove { clip }
                                }
                            };
                            line.send(Packet::Text(text).to_bytes()?)?;
                        }
                        // What was recorded alone or while the connection was gone.
                        let mine = self.mine.values();
                        self.outbox = mine
                            .filter(|take| self.fits(&board, take))
                            .cloned()
                            .collect();
                    }
                    self.settle(&mut board);
                    let missing = |take: &&Take| {
                        !take_path(&self.topic.dir, &take.id).is_file()
                            && !self.asked.contains(&take.id)
                    };
                    let takes = board.takes.values().filter(missing);
                    let takes: Vec<String> = takes.map(|take| take.id.clone()).collect();
                    if !takes.is_empty() {
                        self.asked.extend(takes.iter().cloned());
                        line.send(Packet::Text(Text::Need { takes }).to_bytes()?)?;
                    }
                    // This is no fault of the connection, so joining again would not help.
                    self.check_saved(save_board(&self.topic.dir, &board));
                    self.tell_unsent();
                    let _ = self.events.send(Event::State { board, online });
                }
                Some(Packet::Text(Text::Refused { take: id })) => {
                    let is_it = |take: &&Take| take.id == id && !self.confirmed.contains(&id);
                    let take = self.mine.values().find(is_it).cloned();
                    if let Some(take) = take.and_then(|take| self.mine.remove(&take.clip)) {
                        self.put_aside(vec![take]);
                    }
                }
                // Only what was asked for.
                Some(Packet::Sound(take, wav)) if self.asked.contains(&take.id) => {
                    let received = receive_take(&self.topic.dir, &take.id, &wav);
                    if received.is_ok() {
                        let _ = self.events.send(Event::Sound);
                    }
                    self.check_saved(received);
                }
                _ => {}
            }
        }
    }

    /// Keeps own recordings on the board that the host cannot know of yet, and puts those
    /// aside that gave way to others.
    fn settle(&mut self, board: &mut Board) {
        let mut aside = Vec::new();
        for (clip, take) in std::mem::take(&mut self.mine) {
            let there = board.takes.get(&clip);
            if there.is_some_and(|there| there.id == take.id) {
                self.confirmed.insert(take.id.clone());
            } else if self.fits(board, &take) {
                board.takes.insert(clip, take.clone());
            } else {
                self.outbox.retain(|other| other.id != take.id);
                aside.push(take);
                continue;
            }
            self.mine.insert(clip, take);
        }
        self.put_aside(aside);
    }

    fn put_aside(&self, takes: Vec<Take>) {
        let count = takes.len();
        if count > 0 && put_aside(&self.topic.dir, takes).is_ok() {
            let _ = self.events.send(Event::Aside(count));
        }
    }

    fn tell_unsent(&mut self) {
        let is_unsent = |take: &&Take| !self.confirmed.contains(&take.id);
        let count = self.mine.values().filter(is_unsent).count();
        if self.unsent.replace(count) != Some(count) {
            let heard = self.heard;
            let _ = self.events.send(Event::Unsent { count, heard });
        }
    }

    fn sound(&self, take: Take) -> Result<Packet> {
        // Checks that the file is whole before others get it.
        read_take(&self.topic.dir, &take.id)?;
        let wav = std::fs::read(take_path(&self.topic.dir, &take.id))?;
        Ok(Packet::Sound(take, Arc::new(wav)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{dub::Dub, sound::Voice};

    fn project() -> Project {
        let mut project = Project::new("Film".into(), "film.mp4".into(), 60_000);
        let (a, b) = (project.add_character("A"), project.add_character("B"));
        for i in 0..20 {
            let start = i * 2000;
            project.add_clip(
                if i % 2 == 0 { a } else { b },
                start,
                start + 1500,
                String::new(),
            );
        }
        project
    }

    struct User {
        dub: Dub,
        key: String,
        me: Person,
        _dir: tempfile::TempDir,
    }

    impl User {
        fn new(name: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir(dir.path().join("takes")).unwrap();
            let key = new_key().unwrap();
            let me = Person {
                id: id_for(&key),
                name: name.into(),
                picture: None,
            };
            let dub = Dub {
                dir: dir.path().into(),
                sha256: "0".repeat(64),
                project: project(),
                board: Board::default(),
            };
            Self {
                dub,
                key,
                me,
                _dir: dir,
            }
        }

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

        fn say(&mut self, line: usize, level: f32, seconds: usize) -> Take {
            let samples = (0..48_000 * seconds).map(|i| ((i * i) as f32 * 1e-4).sin() * level);
            let voice = Voice {
                rate: 48_000,
                samples: samples.collect(),
            };
            let clip = self.dub.project.clips[line].clone();
            self.dub
                .record(clip.id, clip.start_ms, &voice, &self.me.id)
                .unwrap()
        }

        fn has(&self, take: &Take) -> bool {
            read_take(&self.dub.dir, &take.id).is_ok()
        }
    }

    fn host(user: &User) -> (Session, Code) {
        let session = Session::host(user.topic(), Network::Inside).unwrap();
        // As a friend would type it.
        let typed = session.code.to_string().to_lowercase().replace('-', " ");
        (session, Code::parse(&typed).unwrap())
    }

    fn join(topic: Topic, code: &Code) -> Session {
        Session::join(topic, code.clone(), Network::Inside)
    }

    /// Waits for a state that fits.
    fn until(session: &Session, what: &str, fits: impl Fn(&Board, &[String]) -> bool) -> Board {
        let end = Instant::now() + Duration::from_secs(20);
        while let Ok(event) = session
            .events
            .recv_timeout(end.saturating_duration_since(Instant::now()))
        {
            match event {
                Event::State { board, online } if fits(&board, &online) => return board,
                Event::Ended(reason) => panic!("{what}: ended, {reason:?}"),
                _ => {}
            }
        }
        panic!("{what}: never happened");
    }

    fn ending(session: &Session) -> Option<String> {
        loop {
            if let Event::Ended(reason) = session
                .events
                .recv_timeout(Duration::from_secs(20))
                .unwrap()
            {
                return reason;
            }
        }
    }

    fn eventually(what: &str, check: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !check() {
            assert!(Instant::now() < end, "{what}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn everyone_gets_every_recording() {
        let (mut ann, mut ben, mut eve) = (User::new("Ann"), User::new("Ben"), User::new("Eve"));
        // Recorded alone, before the session.
        let before = ann.say(0, 0.5, 1);
        let alone = ben.say(1, 0.4, 1);
        let (hosting, code) = host(&ann);
        let ben_in = join(ben.topic(), &code);
        until(&ben_in, "both here", |board, online| {
            online.len() == 2 && board.takes.len() == 2
        });
        let eve_in = join(eve.topic(), &code);
        until(&eve_in, "all here", |_, online| online.len() == 3);
        eventually("old recordings", || {
            ann.has(&alone) && ben.has(&before) && eve.has(&before) && eve.has(&alone)
        });

        // Roles: the first one gets it, and others cannot give it away or record it.
        let (a, b) = (
            ann.dub.project.characters[0].id,
            ann.dub.project.characters[1].id,
        );
        ben_in.claim(b);
        until(&eve_in, "claimed", |board, _| {
            board.cast.get(&b) == Some(&ben.me.id)
        });
        eve_in.claim(b);
        eve_in.release(b);
        eve_in.record(eve.say(3, 0.3, 1));
        eve_in.claim(a);
        let board = until(&hosting, "second role", |board, _| {
            board.cast.contains_key(&a)
        });
        assert_eq!((&board.cast[&a], &board.cast[&b]), (&eve.me.id, &ben.me.id));
        assert!(!board.takes.contains_key(&eve.dub.project.clips[3].id));

        // A better try replaces the old one for everyone.
        let better = ben.say(1, 0.6, 1);
        ben_in.record(better.clone());
        let is_there = |board: &Board, _: &[String]| board.takes.get(&better.clip) == Some(&better);
        until(&hosting, "replaced", is_there);
        until(&eve_in, "replaced for others", is_there);
        eventually("the new sound", || eve.has(&better) && ann.has(&better));

        // What the host removes does not come back.
        hosting.remove(better.clip);
        until(&ben_in, "removed", |board, _| {
            !board.takes.contains_key(&better.clip)
        });
        drop(eve_in);
        until(&hosting, "somebody left", |board, online| {
            online.len() == 2 && !board.takes.contains_key(&better.clip)
        });
        drop(hosting);
        assert_eq!(
            ending(&ben_in).as_deref(),
            Some("The host has ended the session.")
        );
    }

    /// Waits for an event that fits.
    fn hear(session: &Session, what: &str, fits: impl Fn(&Event) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match session.events.recv_timeout(left) {
                Ok(event) if fits(&event) => return,
                Ok(_) => {}
                Err(_) => panic!("{what}: never happened"),
            }
        }
    }

    #[test]
    fn joining_replaces_nothing_and_loses_nothing() {
        let (mut ann, mut ben) = (User::new("Ann"), User::new("Ben"));
        let hers = ann.say(0, 0.5, 1);
        let (his, only_his) = (ben.say(0, 0.4, 1), ben.say(2, 0.3, 1));
        let taken = ben.say(1, 0.2, 1);
        // He recorded later, but she had it first and has also taken the other character.
        let b = ann.dub.project.characters[1].id;
        ann.dub.board.cast.insert(b, ann.me.id.clone());
        let mut topic = ben.topic();
        topic.board.takes.get_mut(&his.clip).unwrap().at += 100;
        let (hosting, code) = host(&ann);
        let ben_in = join(topic, &code);
        let board = until(&hosting, "his line", |board, _| {
            board.takes.contains_key(&only_his.clip)
        });
        assert_eq!(board.takes[&hers.clip], hers);
        assert_eq!(board.takes.len(), 2);
        hear(&ben_in, "aside", |event| matches!(event, Event::Aside(2)));
        let board = until(&ben_in, "the same for him", |board, _| {
            board.takes.len() == 2
        });
        assert_eq!(board.takes[&hers.clip], hers);
        let aside: Vec<_> = crate::dub::read_aside(&ben.dub.dir);
        assert!(ben.has(&his) && ben.has(&taken) && aside.len() == 2);

        // He can still choose his own once the character is his, and then she keeps hers aside.
        ben.dub.board = board;
        let a = ben.dub.project.characters[0].id;
        ben_in.claim(a);
        until(&ben_in, "his character", |board, _| {
            board.cast.get(&a) == Some(&ben.me.id)
        });
        let again = ben.dub.bring_back(his.clip, false).unwrap();
        ben_in.record(again.clone());
        until(&hosting, "brought back", |board, _| {
            board.takes[&his.clip].id == his.id
        });
        until(&ben_in, "for both", |board, _| {
            board.takes[&his.clip] == again
        });
        let aside = crate::dub::read_aside(&ann.dub.dir);
        assert_eq!(aside, [hers]);
    }

    #[test]
    fn a_guest_gets_in_even_if_nothing_can_be_saved() {
        let mut ann = User::new("Ann");
        ann.say(0, 0.5, 1);
        let (_hosting, code) = host(&ann);
        let mut topic = User::new("Ben").topic();
        // A folder that does not exist fails on every system.
        topic.dir = topic.dir.join("gone");
        let ben_in = join(topic, &code);
        let mut unsaved = 0;
        loop {
            match ben_in.events.recv_timeout(Duration::from_secs(20)).unwrap() {
                Event::Unsaved(_) => unsaved += 1,
                Event::State { board, .. } => {
                    assert_eq!(board.takes.len(), 1);
                    break;
                }
                Event::Unsent { .. } => {}
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(unsaved, 1);
        while let Ok(event) = ben_in.events.recv_timeout(Duration::from_secs(4)) {
            assert!(matches!(event, Event::Unsent { .. }), "{event:?}");
        }
    }

    #[test]
    fn a_host_who_says_nothing_is_given_up() {
        let code = Code::new().unwrap();
        let silent = net::open(Network::Inside, Some(code.keys().host)).unwrap();
        let (stop, stopped) = channel::<()>();
        let host = thread::spawn(move || {
            let incoming = net::wait(silent.accept()).unwrap();
            let line = net::wait(Line::accept(incoming, MAX_GREETING));
            let _ = stopped.recv();
            drop(line);
        });
        let ben_in = join(User::new("Ben").topic(), &code);
        let started = Instant::now();
        let reason = loop {
            let event = ben_in.events.recv_timeout(JOINING).unwrap();
            if let Event::Ended(reason) = event {
                break reason.unwrap();
            }
        };
        assert!(reason.contains("does not answer"), "{reason}");
        assert!(started.elapsed() < ANSWER + Duration::from_secs(15));
        drop(stop);
        host.join().unwrap();
    }

    #[test]
    fn only_one_person_dubs_a_character() {
        let (mut ann, mut ben) = (User::new("Ann"), User::new("Ben"));
        let mut eve = User::new("Eve");
        let (hosting, code) = host(&ann);
        let (ben_in, eve_in) = (join(ben.topic(), &code), join(eve.topic(), &code));
        until(&hosting, "all here", |_, online| online.len() == 3);
        let a = ann.dub.project.characters[0].id;
        // Nobody has the character. The first recording stays, whoever comes later.
        let first = ben.say(0, 0.3, 1);
        ben_in.record(first.clone());
        until(&eve_in, "the first", |board, _| {
            board.takes.get(&first.clip) == Some(&first)
        });
        let mut second = eve.say(0, 0.4, 1);
        second.at = first.at + 50;
        eve_in.record(second);
        hear(&eve_in, "hers aside", |event| {
            matches!(event, Event::Aside(1))
        });
        let mut third = ann.say(0, 0.5, 1);
        third.at = first.at + 90;
        hosting.record(third.clone());
        hear(&hosting, "the host's aside", |event| {
            matches!(event, Event::Aside(1))
        });
        let board = until(&hosting, "still the first", |_, _| true);
        assert_eq!(board.takes[&first.clip], first);
        assert_eq!(crate::dub::read_aside(&ann.dub.dir), [third]);

        // Both want it at the same moment, and one of them gets it.
        ben_in.claim(a);
        eve_in.claim(a);
        let taken = |board: &Board, _: &[String]| board.cast.contains_key(&a);
        let owner = until(&hosting, "taken", taken).cast[&a].clone();
        for session in [&ben_in, &eve_in] {
            assert_eq!(until(session, "taken", taken).cast[&a], owner);
        }
        let (winner, wins, loser, loses) = match owner == ben.me.id {
            true => (&mut ben, &ben_in, &mut eve, &eve_in),
            false => (&mut eve, &eve_in, &mut ben, &ben_in),
        };
        let mut unwanted = loser.say(4, 0.6, 1);
        unwanted.at += 100;
        loses.record(unwanted.clone());
        hear(loses, "too late", |event| matches!(event, Event::Aside(1)));
        let mut better = winner.say(0, 0.7, 1);
        better.at = first.at + 10;
        wins.record(better.clone());
        let board = until(&hosting, "the speaker's own", |board, _| {
            board.takes[&first.clip] == better
        });
        assert!(!board.takes.contains_key(&unwanted.clip));
    }

    #[test]
    fn guests_can_leave_when_they_are_finished() {
        let (ann, mut ben, eve) = (User::new("Ann"), User::new("Ben"), User::new("Eve"));
        let (hosting, code) = host(&ann);
        let ben_in = join(ben.topic(), &code);
        until(&ben_in, "in", |_, online| online.len() == 2);
        let b = ben.dub.project.characters[1].id;
        ben_in.claim(b);
        let first = ben.say(1, 0.3, 30);
        ben_in.record(first.clone());
        hear(&ben_in, "sending", |event| {
            matches!(event, Event::Unsent { count: 1, .. })
        });
        hear(&ben_in, "sent", |event| {
            matches!(event, Event::Unsent { count: 0, .. })
        });
        assert!(ann.has(&first), "said to be there too early");
        // Somebody in a hurry does not lose the last line either.
        let last = ben.say(3, 0.4, 20);
        ben_in.record(last.clone());
        drop(ben_in);
        let board = until(&hosting, "gone, with everything here", |board, online| {
            online.len() == 1 && board.takes.len() == 2
        });
        assert!(ann.has(&last));
        assert_eq!(board.cast[&b], ben.me.id);
        assert!(board.person(&ben.me.id).is_some());
        // The host goes on, others come later, and he can come back for the rest.
        let eve_in = join(eve.topic(), &code);
        eventually("all of it", || eve.has(&first) && eve.has(&last));
        let mut eve = eve;
        let hers = eve.say(0, 0.2, 1);
        eve_in.record(hers.clone());
        hear(&eve_in, "sent", |event| {
            matches!(event, Event::Unsent { count: 0, .. })
        });
        drop(eve_in);
        ben.dub.board = board;
        let _back = join(ben.topic(), &code);
        eventually("the rest", || ben.has(&hers));
    }

    #[test]
    fn what_happens_without_a_connection_counts_afterwards() {
        let (ann, mut ben) = (User::new("Ann"), User::new("Ben"));
        let (hosting, code) = host(&ann);
        let ben_in = join(ben.topic(), &code);
        until(&ben_in, "in", |_, online| online.len() == 2);
        let takes: Vec<_> = [0, 1, 3]
            .map(|line| ben.say(line, 0.1 * (line + 1) as f32, 1))
            .into();
        for take in &takes {
            ben_in.record(take.clone());
        }
        until(&hosting, "all there", |board, _| board.takes.len() == 3);
        until(&ben_in, "all there", |board, _| board.takes.len() == 3);
        hear(&ben_in, "sent", |event| {
            matches!(event, Event::Unsent { count: 0, .. })
        });
        // The host's side drops the connection of its first guest.
        hosting.commands.send(Input::Left(1)).unwrap();
        hear(&ben_in, "lost", |event| matches!(event, Event::Lost));
        hosting.remove(takes[0].clip);
        ben_in.remove(takes[1].clip);
        let b = ben.dub.project.characters[1].id;
        ben_in.claim(b);
        let meanwhile = ben.say(5, 0.7, 1);
        ben_in.record(meanwhile.clone());
        hear(&ben_in, "not said to be sent", |event| {
            matches!(event, Event::Unsent { count: 1, heard: 4 })
        });
        let right = |board: &Board, online: &[String]| {
            let lines: Vec<u32> = board.takes.keys().copied().collect();
            online.len() == 2
                && lines == [takes[2].clip, meanwhile.clip]
                && board.cast.get(&b) == Some(&ben.me.id)
        };
        until(&hosting, "back", right);
        until(&ben_in, "back for him", right);
        assert!(ann.has(&meanwhile));
    }

    #[test]
    fn coming_back_counts_what_was_done_alone() {
        let (mut ann, mut ben) = (User::new("Ann"), User::new("Ben"));
        // Recorded when the clock was wrong.
        let ahead = ann.say(4, 0.7, 1);
        let there = ann.dub.board.takes.get_mut(&ahead.clip).unwrap();
        there.at += 7200;
        let late = there.at;
        let (hosting, code) = host(&ann);
        let ben_in = join(ben.topic(), &code);
        until(&ben_in, "in", |_, online| online.len() == 2);
        // Only then he may replace what she recorded.
        let a = ben.dub.project.characters[0].id;
        ben_in.claim(a);
        let board = until(&ben_in, "his character", |board, _| {
            board.cast.contains_key(&a)
        });
        let (first, unwanted) = (ben.say(0, 0.3, 1), ben.say(2, 0.4, 1));
        ben_in.record(first.clone());
        ben_in.record(unwanted.clone());
        ben.dub.board.takes.extend(board.takes);
        let again = ben.say(4, 0.5, 1);
        assert!(again.at > late);
        ben_in.record(again.clone());
        hear(&ben_in, "all sent", |event| {
            matches!(event, Event::Unsent { count: 0, heard: 3 })
        });
        drop(ben_in);
        until(&hosting, "he has left", |board, online| {
            online.len() == 1 && board.takes[&again.clip].id == again.id
        });
        hosting.remove(unwanted.clip);
        // Alone, he does one of them better.
        let better = ben.say(0, 0.6, 1);
        let back = join(ben.topic(), &code);
        hear(&back, "refused", |event| matches!(event, Event::Aside(1)));
        hear(&back, "all sent", |event| {
            matches!(event, Event::Unsent { count: 0, .. })
        });
        let right = |board: &Board, online: &[String]| {
            online.len() == 2 && board.takes.len() == 2 && board.takes[&better.clip].id == better.id
        };
        until(&hosting, "the better one", right);
        until(&back, "for him too", right);
        let aside = crate::dub::read_aside(&ben.dub.dir);
        assert_eq!(aside.len(), 1);
        assert_eq!(aside[0].id, unwanted.id);
    }

    #[test]
    fn asking_again_and_again_does_not_pile_up() {
        let mut ann = User::new("Ann");
        let takes: Vec<_> = (0..4).map(|line| ann.say(line, 0.3, 20)).collect();
        let (_hosting, code) = host(&ann);
        let endpoint = net::open(Network::Inside, None).unwrap();
        let (keys, stop) = (code.keys(), AtomicBool::new(false));
        let mut line = Line::connect(&endpoint, keys.host.public(), MAX_MESSAGE, &stop).unwrap();
        let ben = User::new("Ben");
        let hello = Text::Hello {
            version: VERSION,
            secret: keys.secret,
            sha256: ben.dub.sha256.clone(),
            key: ben.key.clone(),
            person: ben.me.clone(),
        };
        line.send(Packet::Text(hello).to_bytes().unwrap()).unwrap();
        line.receive_within(Duration::from_secs(10)).unwrap();
        for _ in 0..100 {
            let takes = takes.iter().map(|take| take.id.clone()).collect();
            let need = Packet::Text(Text::Need { takes });
            line.send(need.to_bytes().unwrap()).unwrap();
        }
        thread::sleep(Duration::from_secs(2));
        let mut sounds = 0;
        while line.receive_within(Duration::from_secs(1)).is_ok() {
            sounds += 1;
        }
        assert!((4..=12).contains(&sounds), "{sounds}");
    }

    #[test]
    fn pictures_travel_once() {
        let person = |id: &str, picture: Option<&str>| Person {
            id: id.into(),
            name: id.into(),
            picture: picture.map(Into::into),
        };
        let (mut sent, mut known) = (HashMap::new(), HashMap::new());
        let mut travel = |people: &[Person]| {
            let mut people = people.to_vec();
            leave_out_known(&mut people, &mut sent);
            let pictures = people.iter().filter(|person| person.picture.is_some());
            let count = pictures.count();
            fill_in_known(&mut people, &mut known);
            (count, people)
        };
        let both = [person("a", Some("A")), person("b", None)];
        assert_eq!(travel(&both), (2, both.to_vec()));
        assert_eq!(travel(&both), (0, both.to_vec()));
        let changed = [person("a", None), person("b", Some("B"))];
        assert_eq!(travel(&changed), (2, changed.to_vec()));
        assert_eq!(travel(&changed), (0, changed.to_vec()));
    }

    #[test]
    fn both_can_send_a_lot_at_once() {
        let (mut ann, mut ben) = (User::new("Ann"), User::new("Ben"));
        let from_ann: Vec<_> = (0..10)
            .map(|i| ann.say(i, 0.05 * (i + 1) as f32, 30))
            .collect();
        let from_ben: Vec<_> = (10..20)
            .map(|i| ben.say(i, 0.04 * (i + 1) as f32, 30))
            .collect();
        let (_hosting, code) = host(&ann);
        let _ben_in = join(ben.topic(), &code);
        eventually("everything arrives", || {
            from_ann.iter().all(|take| ben.has(take)) && from_ben.iter().all(|take| ann.has(take))
        });
    }

    #[test]
    fn strangers_and_other_packs_stay_out() {
        let ann = User::new("Ann");
        let (_hosting, code) = host(&ann);
        let try_with = |change: &dyn Fn(&mut Topic)| {
            let mut topic = User::new("Ben").topic();
            change(&mut topic);
            ending(&join(topic, &code)).unwrap()
        };
        let other = |topic: &mut Topic| topic.sha256 = "1".repeat(64);
        assert_eq!(try_with(&other), Reason::DifferentPack.text());
        // Somebody who only knows where the host is, but not the code.
        let mut keys = code.keys();
        keys.secret = "guess".into();
        let (_commands, inputs) = channel();
        let (sender, told) = channel();
        let mut stranger = Guest::new(User::new("Eve").topic(), sender);
        stranger.run(&keys, Network::Inside, &inputs, &AtomicBool::new(false));
        let Ok(Event::Ended(reason)) = told.recv() else {
            panic!("not told why");
        };
        assert_eq!(reason.as_deref(), Some(Reason::WrongCode.text()));
        // An id is worth nothing without its key.
        let id = ann.me.id.clone();
        let ben = User::new("Ben");
        let mut topic = ben.topic();
        topic.me.id = id;
        let _in = join(topic, &code);
        until(&_hosting, "under the own id", |_, online| {
            online.contains(&ben.me.id) && online.len() == 2
        });
    }

    #[test]
    fn codes_can_be_typed_in_any_way() {
        let code = Code(*b"K7P4XQ01T");
        assert_eq!(code.to_string(), "K7P-4XQ-01T");
        for typed in ["K7P-4XQ-01T", " k7p4xqoit\n", "k7p 4xq oLt", "K7P–4XQ–01T"] {
            assert_eq!(Code::parse(typed).unwrap(), code, "{typed}");
        }
        for wrong in ["", "K7P-4XQ-01", "K7P-4XQ-01TT", "K7P-4XQ-01U", "žluťoučký"] {
            assert!(Code::parse(wrong).is_err(), "{wrong}");
        }
        assert_ne!(Code::new().unwrap(), Code::new().unwrap());
        // Every version and every other app has to come to the same keys.
        let keys = code.keys();
        assert_eq!(keys.host.public(), code.keys().host.public());
        assert_ne!(keys.secret, Code(*b"K7P4XQ01V").keys().secret);
    }

    #[test]
    fn nonsense_from_strangers_does_not_hurt() {
        let ann = User::new("Ann");
        let (hosting, code) = host(&ann);
        let stranger = net::open(Network::Inside, None).unwrap();
        let find = || {
            let stop = AtomicBool::new(false);
            Line::connect(&stranger, code.keys().host.public(), 1000, &stop).unwrap()
        };
        for noise in [
            vec![],
            vec![0],
            vec![9; 5000],
            b"\x00{\"type\":\"bye\"}".to_vec(),
        ] {
            find().send(noise).unwrap();
        }
        // Too long for somebody who has not said the code.
        let mut line = find();
        line.send(vec![0; MAX_GREETING + 1]).unwrap();
        assert!(line.receive_within(Duration::from_secs(10)).is_err());
        let ben = User::new("Ben");
        let _in = join(ben.topic(), &code);
        until(&hosting, "still works", |_, online| online.len() == 2);
    }

    /// Really meets through the public servers: `cargo test -p trackcast-core -- --ignored`
    #[test]
    #[ignore = "needs the internet"]
    fn friends_find_each_other_on_the_internet() {
        let mut ann = User::new("Ann");
        let take = ann.say(0, 0.5, 20);
        let started = Instant::now();
        let hosting = Session::host(ann.topic(), Network::Internet).unwrap();
        while !matches!(hosting.events.recv().unwrap(), Event::Findable(true)) {}
        eprintln!("findable after {:?}", started.elapsed());
        let ben = User::new("Ben");
        let started = Instant::now();
        let ben_in = Session::join(ben.topic(), hosting.code.clone(), Network::Internet);
        until(&ben_in, "both here", |_, online| online.len() == 2);
        eprintln!("joined after {:?}", started.elapsed());
        eventually("the recording", || ben.has(&take));
        eprintln!("recording there after {:?}", started.elapsed());
        drop(hosting);
        assert_eq!(
            ending(&ben_in).as_deref(),
            Some("The host has ended the session.")
        );
    }
}
