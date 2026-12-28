//! Dubbing together: one participant is the server, and the others connect to them.
//! `docs/PROTOCOL.md` describes every message.
//!
//! Everything here runs in its own threads. The app sends commands and reads events.

use crate::{
    Project,
    dub::{Board, Person, Take, read_take, receive_take, save_board, take_path},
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
    collections::{BTreeMap, HashMap, HashSet},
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
    /// Whether friends can find this session, for the host.
    Findable(bool),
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
        let _ = self.commands.send(Input::Mine(Command::Record(take)));
    }

    pub fn remove(&self, clip: u32) {
        let _ = self.commands.send(Input::Mine(Command::Remove(clip)));
    }

    pub fn host(topic: Topic, network: Network) -> Result<Self> {
        let code = Code::new()?;
        let keys = code.keys();
        let endpoint = net::open(network, Some(keys.host))?;

        let (commands, inputs) = channel();
        let (sender, events) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        net::spawn(tell_whether_findable(
            endpoint.clone(),
            network,
            sender.clone(),
        ));
        let gate = Gate {
            endpoint,
            secret: keys.secret,
            sha256: topic.sha256.clone(),
            hub: commands.clone(),
            stop: stop.clone(),
            guests: Arc::new(AtomicU64::new(0)),
        };
        thread::spawn(move || gate.run());
        let hub = Hub {
            online: vec![topic.me.id.clone()],
            topic,
            guests: HashMap::new(),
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
            stop,
        })
    }

    pub fn join(topic: Topic, code: Code, network: Network) -> Self {
        let (commands, inputs) = channel();
        let (sender, events) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (stopped, asked) = (stop.clone(), code.clone());
        thread::spawn(move || {
            let mut guest = Guest::new(topic, sender);
            let reason = guest.run(&asked.keys(), network, &inputs, &stopped);
            let _ = guest.events.send(Event::Ended(reason));
        });
        Self {
            is_host: false,
            code,
            commands,
            events,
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
    Joined(u64, Person, Sender<Packet>),
    From(u64, Packet),
    Left(u64),
}

/// Lets in who has the code and the same pack.
#[derive(Clone)]
struct Gate {
    endpoint: Endpoint,
    secret: String,
    sha256: String,
    hub: Sender<Input>,
    stop: Arc<AtomicBool>,
    /// Counts connections, also those that are not in yet.
    guests: Arc<AtomicU64>,
}

impl Gate {
    fn run(self) {
        let mut next = 1;
        loop {
            let pause = Duration::from_millis(100);
            let incoming =
                net::wait(async { tokio::time::timeout(pause, self.endpoint.accept()).await });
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
            let (gate, id) = (self.clone(), next);
            next += 1;
            thread::spawn(move || {
                if let Some(line) = net::wait(Line::accept(incoming, MAX_GREETING)) {
                    // Somebody leaving is nothing to report.
                    let _ = gate.serve(line, id);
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
        net::wait(self.endpoint.close());
    }

    fn serve(&self, mut line: Line, id: u64) -> Result<()> {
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
        let known = Sha256::digest(&self.secret);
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
        loop {
            loop {
                match outgoing.try_recv() {
                    Ok(packet) => line.send(packet.to_bytes()?)?,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        line.close();
                        return Ok(());
                    }
                }
            }
            let message = line.receive()?;
            if let Some(packet) = message.and_then(|bytes| Packet::from_bytes(&bytes)) {
                self.hub.send(Input::From(id, packet))?;
            }
        }
    }
}

/// Decides what is true, and tells everyone.
struct Hub {
    topic: Topic,
    online: Vec<String>,
    guests: HashMap<u64, (String, Sender<Packet>)>,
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
                        let _ = guest.send(Packet::Text(Text::Bye));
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
            board, project, me, ..
        } = &mut self.topic;
        match command {
            Command::Claim(character) => board.claim(project, character, &me.id),
            Command::Release(character) => board.cast.remove(&character).is_some(),
            Command::Remove(clip) => board.takes.remove(&clip).is_some(),
            Command::Record(take) => {
                board.takes.insert(take.clip, take);
                true
            }
            Command::Leave => false,
        }
    }

    fn welcome(&mut self, id: u64, person: Person, guest: Sender<Packet>) -> bool {
        if person.id == self.topic.me.id {
            // The same person cannot be here twice, such as with a copied data folder.
            let reason = Reason::Other;
            let _ = guest.send(Packet::Text(Text::Rejected { reason }));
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
                is_theirs && board.takes.remove(&clip).is_some()
            }
            Packet::Text(Text::Need { takes }) => {
                let takes: HashSet<String> = takes.into_iter().collect();
                for take in board.takes.values().filter(|take| takes.contains(&take.id)) {
                    if let Ok(wav) = std::fs::read(take_path(dir, &take.id)) {
                        let _ = guest.send(Packet::Sound(take.clone(), Arc::new(wav)));
                    }
                }
                false
            }
            Packet::Sound(mut take, wav) => {
                take.by = person.clone();
                // A clock that is far ahead would win over everything recorded later.
                take.at = take.at.min(now() + 3600);
                let is_fine = take.is_sensible(project)
                    && board.may_record(project, take.clip, person)
                    && board.wants(&take);
                if is_fine && receive_take(dir, &take.id, &wav).is_ok() {
                    board.takes.insert(take.clip, take);
                    let _ = self.events.send(Event::Sound);
                    return true;
                }
                false
            }
            Packet::Text(_) => false,
        }
    }

    fn publish(&mut self) {
        self.online = vec![self.topic.me.id.clone()];
        self.online
            .extend(self.guests.values().map(|(person, _)| person.clone()));
        self.online.sort();
        let (board, online) = (self.topic.board.clone(), self.online.clone());
        if let Err(error) = save_board(&self.topic.dir, &board) {
            eprintln!("Could not save the session: {error:#}");
        }
        let state = Packet::Text(Text::State {
            board: board.clone(),
            online: online.clone(),
        });
        for (_, guest) in self.guests.values() {
            let _ = guest.send(state.clone());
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
    asked: HashSet<String>,
    was_in: bool,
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
        let mine = own.map(|(clip, take)| (*clip, take.clone())).collect();
        Self {
            topic,
            events,
            mine,
            confirmed: HashSet::new(),
            asked: HashSet::new(),
            was_in: false,
        }
    }

    fn run(
        &mut self,
        keys: &Keys,
        network: Network,
        inputs: &Receiver<Input>,
        stop: &AtomicBool,
    ) -> Option<String> {
        let endpoint = match net::open(network, None) {
            Ok(endpoint) => endpoint,
            Err(error) => return Some(crate::i18n::describe(&error)),
        };
        let reason = self.keep_in(&endpoint, keys, inputs, stop);
        net::wait(endpoint.close());
        reason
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
                    Ok(Input::Mine(command)) => self.note(&command),
                    Ok(_) => {}
                    Err(RecvTimeoutError::Timeout) => break,
                }
            }
        }
    }

    fn note(&mut self, command: &Command) {
        match command {
            Command::Record(take) => _ = self.mine.insert(take.clip, take.clone()),
            Command::Remove(clip) => _ = self.mine.remove(clip),
            _ => {}
        }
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
        let mut is_in = false;
        loop {
            match inputs.try_recv() {
                Ok(Input::Mine(Command::Leave)) | Err(TryRecvError::Disconnected) => {
                    line.close();
                    return Ok(());
                }
                Ok(Input::Mine(command)) => {
                    self.note(&command);
                    let packet = match command {
                        Command::Claim(character) => Packet::Text(Text::Claim { character }),
                        Command::Release(character) => Packet::Text(Text::Release { character }),
                        Command::Remove(clip) => Packet::Text(Text::Remove { clip }),
                        Command::Record(take) => self.sound(take)?,
                        Command::Leave => continue,
                    };
                    line.send(packet.to_bytes()?)?;
                }
                _ => {}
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
                    board.fit(&self.topic.project);
                    if !is_in {
                        (is_in, self.was_in) = (true, true);
                        // What was recorded alone or while the connection was gone.
                        for take in self.mine.values().cloned().collect::<Vec<_>>() {
                            let may =
                                board.may_record(&self.topic.project, take.clip, &self.topic.me.id);
                            if may && board.wants(&take) {
                                line.send(self.sound(take)?.to_bytes()?)?;
                            }
                        }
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
                    save_board(&self.topic.dir, &board)?;
                    let _ = self.events.send(Event::State { board, online });
                }
                // Only what was asked for.
                Some(Packet::Sound(take, wav))
                    if self.asked.contains(&take.id)
                        && receive_take(&self.topic.dir, &take.id, &wav).is_ok() =>
                {
                    let _ = self.events.send(Event::Sound);
                }
                _ => {}
            }
        }
    }

    /// Keeps own recordings on the board that the host cannot know of yet.
    fn settle(&mut self, board: &mut Board) {
        let (project, me) = (&self.topic.project, &self.topic.me.id);
        self.mine.retain(|clip, take| {
            if board
                .takes
                .get(clip)
                .is_some_and(|there| there.id == take.id)
            {
                self.confirmed.insert(take.id.clone());
                return true;
            }
            // Replaced or removed by somebody, or not wanted at all.
            let is_new = !self.confirmed.contains(&take.id);
            let stays = is_new && board.may_record(project, *clip, me) && board.wants(take);
            if stays {
                board.takes.insert(*clip, take.clone());
            }
            stays
        });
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
        let mut stranger = Guest::new(User::new("Eve").topic(), channel().0);
        let reason = stranger.run(&keys, Network::Inside, &inputs, &AtomicBool::new(false));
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
