//! Dubbing together: one participant is the server, and the others connect to them.
//! `docs/PROTOCOL.md` describes every message.
//!
//! Everything here runs in its own threads. The app sends commands and reads events.

use crate::{
    Project,
    dub::{Board, Person, Take, read_take, receive_take, save_board, take_path},
    i18n::t,
    project::now,
    sound::MAX_TAKE_SECONDS,
};
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rustls::{
    ClientConfig, ClientConnection, ConnectionCommon, DigitallySignedStruct, ServerConfig,
    ServerConnection, SideData, SignatureScheme, StreamOwned,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, ring, verify_tls12_signature, verify_tls13_signature},
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{ErrorKind, Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream},
    ops::{Deref, DerefMut},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel},
    },
    thread,
    time::{Duration, Instant},
};
use tungstenite::{Message, WebSocket, protocol::WebSocketConfig};

pub const VERSION: u32 = 1;
/// Tried first, so that a port forwarded by hand goes on working.
pub const PORT: u16 = 47_110;
const INVITE: &str = "trackcast1-";
const MAX_GUESTS: usize = 32;
const MAX_ADDRESSES: usize = 12;
/// 16 bits at 192 kHz, and some room for the header.
const MAX_MESSAGE: usize = (MAX_TAKE_SECONDS as usize * 192_000 * 2) + (1 << 16);
/// Before somebody has shown the invitation's secret.
const MAX_GREETING: usize = 1 << 18;
const POLL: Duration = Duration::from_millis(15);
const PING: Duration = Duration::from_secs(8);
const SILENCE: Duration = Duration::from_secs(30);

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
            Reason::WrongCode => t("This invitation is no longer valid. Ask for a new one."),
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
    fn to_message(&self) -> Result<Message> {
        Ok(match self {
            Packet::Text(text) => Message::text(serde_json::to_string(text)?),
            Packet::Sound(take, wav) => {
                let header = serde_json::to_vec(take)?;
                let mut bytes = Vec::with_capacity(4 + header.len() + wav.len());
                bytes.extend((header.len() as u32).to_le_bytes());
                bytes.extend(header);
                bytes.extend(wav.iter());
                Message::binary(bytes)
            }
        })
    }

    /// `None` for what this version does not know.
    fn from_message(message: &Message) -> Option<Self> {
        match message {
            Message::Text(text) => serde_json::from_str(text).ok().map(Packet::Text),
            Message::Binary(bytes) => {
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

/// How to reach a host, and how to know that it is them.
#[derive(Clone, Debug, PartialEq)]
pub struct Invite {
    secret: [u8; 16],
    /// SHA-256 of the host's certificate.
    fingerprint: [u8; 32],
    addresses: Vec<SocketAddr>,
}

impl Invite {
    pub fn code(&self) -> String {
        let mut bytes = Vec::new();
        bytes.extend(self.secret);
        bytes.extend(self.fingerprint);
        for address in &self.addresses {
            match address.ip() {
                IpAddr::V4(ip) => {
                    bytes.push(4);
                    bytes.extend(ip.octets());
                }
                IpAddr::V6(ip) => {
                    bytes.push(6);
                    bytes.extend(ip.octets());
                }
            }
            bytes.extend(address.port().to_be_bytes());
        }
        format!("{INVITE}{}", URL_SAFE_NO_PAD.encode(bytes))
    }

    /// Finds the code in whatever was pasted.
    pub fn parse(text: &str) -> Result<Self> {
        let wrong = || {
            anyhow!(t(
                "This is not an invitation. Ask the host to copy it again."
            ))
        };
        let start = text.find(INVITE).ok_or_else(wrong)? + INVITE.len();
        let is_code = |c: &char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
        let code: String = text[start..].chars().take_while(is_code).collect();
        let bytes = URL_SAFE_NO_PAD.decode(code).map_err(|_| wrong())?;
        let mut rest = bytes.as_slice();
        let mut take = |count: usize| {
            let (part, after) = rest
                .split_at_checked(count)
                .filter(|(p, _)| p.len() == count)?;
            rest = after;
            Some(part)
        };
        let secret = take(16).ok_or_else(wrong)?.try_into()?;
        let fingerprint = take(32).ok_or_else(wrong)?.try_into()?;
        let mut addresses = Vec::new();
        while let Some(kind) = take(1) {
            let ip = match kind[0] {
                4 => IpAddr::from(<[u8; 4]>::try_from(take(4).ok_or_else(wrong)?)?),
                6 => IpAddr::from(<[u8; 16]>::try_from(take(16).ok_or_else(wrong)?)?),
                _ => return Err(wrong()),
            };
            let port = take(2).ok_or_else(wrong)?;
            addresses.push(SocketAddr::new(ip, u16::from_be_bytes([port[0], port[1]])));
        }
        ensure!(
            (1..=MAX_ADDRESSES).contains(&addresses.len()),
            t("This is not an invitation. Ask the host to copy it again.")
        );
        Ok(Self {
            secret,
            fingerprint,
            addresses,
        })
    }
}

/// Whether friends outside of the host's own network can get in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// The router is being asked.
    Asking,
    /// The router lets them through.
    Internet,
    /// Only the same network or a VPN, unless a port is forwarded by hand.
    Nearby,
}

#[derive(Clone, Debug)]
pub enum Event {
    /// Something changed. `online` has the ids of who is here.
    State { board: Board, online: Vec<String> },
    /// The sound of a recording has arrived.
    Sound,
    /// How to get in, for the host to pass on.
    Invite { code: String, reach: Reach },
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

pub struct HostOptions {
    /// Asks the router to let friends in from the internet.
    pub internet: bool,
    pub port: u16,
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

    pub fn host(topic: Topic, options: HostOptions) -> Result<Self> {
        let listener = listen(options.port)
            .or_else(|_| listen(0))
            .context(t("The session could not be opened on this computer"))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();

        let certificate = rcgen::generate_simple_self_signed(vec!["trackcast".to_string()])?;
        let der = certificate.cert.der().clone();
        let key = PrivatePkcs8KeyDer::from(certificate.signing_key.serialize_der());
        let mut secret = [0; 16];
        getrandom::fill(&mut secret).map_err(|error| anyhow!("{error}"))?;
        let invite = Invite {
            secret,
            fingerprint: Sha256::digest(&der).into(),
            addresses: own_addresses(port),
        };
        let tls = ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![der], PrivateKeyDer::from(key))?;

        let (commands, inputs) = channel();
        let (sender, events) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let reach = match options.internet {
            true => Reach::Asking,
            false => Reach::Nearby,
        };
        let code = invite.code();
        let _ = sender.send(Event::Invite { code, reach });
        if options.internet {
            let (stop, sender, invite) = (stop.clone(), sender.clone(), invite.clone());
            thread::spawn(move || open_router(invite, port, &sender, &stop));
        }
        let gate = Gate {
            tls: Arc::new(tls),
            secret: invite.secret,
            sha256: topic.sha256.clone(),
            hub: commands.clone(),
            stop: stop.clone(),
            guests: Arc::new(AtomicU64::new(0)),
        };
        thread::spawn(move || gate.run(listener));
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
            commands,
            events,
            stop,
        })
    }

    pub fn join(topic: Topic, invite: Invite) -> Self {
        let (commands, inputs) = channel();
        let (sender, events) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        thread::spawn(move || {
            let mut guest = Guest::new(topic, sender);
            let reason = guest.run(&invite, &inputs, &stopped);
            let _ = guest.events.send(Event::Ended(reason));
        });
        Self {
            is_host: false,
            commands,
            events,
            stop,
        }
    }
}

/// Takes connections over IPv4 and IPv6.
fn listen(port: u16) -> Result<TcpListener> {
    use socket2::{Domain, Socket, Type};
    let open = |domain, address: SocketAddr| -> Result<TcpListener> {
        let socket = Socket::new(domain, Type::STREAM, None)?;
        if domain == Domain::IPV6 {
            // Windows would leave IPv4 out.
            socket.set_only_v6(false)?;
        }
        // On Windows this would let two programs have the same port.
        #[cfg(unix)]
        socket.set_reuse_address(true)?;
        socket.bind(&address.into())?;
        socket.listen(32)?;
        Ok(socket.into())
    };
    open(Domain::IPV6, (Ipv6Addr::UNSPECIFIED, port).into())
        .or_else(|_| open(Domain::IPV4, (Ipv4Addr::UNSPECIFIED, port).into()))
}

/// Where this computer can be reached: its own network, VPNs, and IPv6.
fn own_addresses(port: u16) -> Vec<SocketAddr> {
    let mut addresses: Vec<IpAddr> = if_addrs::get_if_addrs()
        .into_iter()
        .flatten()
        .map(|interface| interface.ip())
        .filter(|ip| match ip {
            IpAddr::V4(ip) => !ip.is_loopback() && !ip.is_link_local(),
            // Global ones and private networks. Link-local ones mean nothing elsewhere.
            IpAddr::V6(ip) => {
                matches!(ip.segments()[0] >> 12, 2 | 3 | 0xf) && !ip.is_unicast_link_local()
            }
        })
        .collect();
    addresses.sort_by_key(|ip| ip.is_ipv6());
    addresses.truncate(MAX_ADDRESSES - 2);
    addresses.push(Ipv4Addr::LOCALHOST.into());
    let addresses = addresses.into_iter();
    addresses.map(|ip| SocketAddr::new(ip, port)).collect()
}

/// Asks the router to pass the port on, and takes that back in the end.
fn open_router(mut invite: Invite, port: u16, events: &Sender<Event>, stop: &AtomicBool) {
    const LEASE: Duration = Duration::from_secs(2 * 3600);
    let ask = || -> Result<_> {
        let options = igd_next::SearchOptions {
            timeout: Some(Duration::from_secs(4)),
            ..Default::default()
        };
        let gateway = igd_next::search_gateway(options)?;
        // The address that this computer has towards the router.
        let probe = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        probe.connect(gateway.addr)?;
        let local = SocketAddr::new(probe.local_addr()?.ip(), port);
        let outside = gateway.get_external_ip()?;
        let is_public = match outside {
            // The provider may have a router of its own in front.
            IpAddr::V4(ip) => {
                let shared = ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64;
                !ip.is_private() && !shared && !ip.is_unspecified()
            }
            IpAddr::V6(_) => true,
        };
        ensure!(is_public, "the router has no public address");
        let lease = LEASE.as_secs() as u32;
        let protocol = igd_next::PortMappingProtocol::TCP;
        gateway.add_port(protocol, port, local, lease, "Trackcast")?;
        Ok((gateway, local, SocketAddr::new(outside, port)))
    };
    match ask() {
        Ok((gateway, local, outside)) => {
            let protocol = igd_next::PortMappingProtocol::TCP;
            invite.addresses.insert(0, outside);
            let (code, reach) = (invite.code(), Reach::Internet);
            let _ = events.send(Event::Invite { code, reach });
            let mut renewed = Instant::now();
            while !stop.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(200));
                if renewed.elapsed() > LEASE / 2 {
                    let lease = LEASE.as_secs() as u32;
                    let _ = gateway.add_port(protocol, port, local, lease, "Trackcast");
                    renewed = Instant::now();
                }
            }
            let _ = gateway.remove_port(protocol, port);
        }
        Err(error) => {
            eprintln!("The router did not open the port: {error:#}");
            let (code, reach) = (invite.code(), Reach::Nearby);
            let _ = events.send(Event::Invite { code, reach });
        }
    }
}

// Connections

/// The same cryptography on every platform. It needs no extra build tools.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(ring::default_provider())
}

/// A connection that takes everything it is given at once, and sends it from another thread.
/// Otherwise two that send a recording at the same time would wait for each other.
struct Pipe {
    socket: TcpStream,
    outgoing: Sender<Vec<u8>>,
    heard: Arc<AtomicU64>,
    started: Instant,
}

impl Pipe {
    fn new(socket: TcpStream) -> Result<Self> {
        // Some systems hand on that the listener does not wait.
        socket.set_nonblocking(false)?;
        socket.set_nodelay(true)?;
        socket.set_read_timeout(Some(Duration::from_secs(8)))?;
        socket.set_write_timeout(Some(SILENCE))?;
        let (outgoing, chunks) = channel::<Vec<u8>>();
        let mut writer = socket.try_clone()?;
        thread::spawn(move || {
            for chunk in chunks {
                if writer.write_all(&chunk).is_err() {
                    let _ = writer.shutdown(Shutdown::Both);
                    return;
                }
            }
            let _ = writer.shutdown(Shutdown::Write);
        });
        Ok(Self {
            socket,
            outgoing,
            heard: Arc::default(),
            started: Instant::now(),
        })
    }

    fn silence(&self) -> Duration {
        let heard = Duration::from_millis(self.heard.load(Ordering::Relaxed));
        self.started.elapsed().saturating_sub(heard)
    }
}

impl Read for Pipe {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = self.socket.read(buffer)?;
        let now = self.started.elapsed().as_millis() as u64;
        self.heard.store(now, Ordering::Relaxed);
        Ok(read)
    }
}

impl Write for Pipe {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let sent = self.outgoing.send(bytes.to_vec());
        sent.map_err(|_| std::io::Error::from(ErrorKind::BrokenPipe))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// One end of a WebSocket.
struct Line<C> {
    socket: WebSocket<StreamOwned<C, Pipe>>,
    pinged: Instant,
}

fn limits(message: usize) -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(message))
        .max_frame_size(Some(message))
}

fn is_waiting(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

impl<C, D> Line<C>
where
    C: DerefMut + Deref<Target = ConnectionCommon<D>>,
    D: SideData,
{
    fn new(socket: WebSocket<StreamOwned<C, Pipe>>) -> Self {
        Self {
            socket,
            pinged: Instant::now(),
        }
    }

    /// From now on, only looks whether something has arrived.
    fn hurry(&mut self) -> Result<()> {
        let pipe = &self.socket.get_ref().sock;
        Ok(pipe.socket.set_read_timeout(Some(POLL))?)
    }

    fn send(&mut self, packet: &Packet) -> Result<()> {
        Ok(self.socket.send(packet.to_message()?)?)
    }

    /// The next packet, or `None` if there is none at the moment.
    fn receive(&mut self) -> Result<Option<Packet>> {
        if self.pinged.elapsed() > PING {
            self.pinged = Instant::now();
            self.socket.send(Message::Ping(Default::default()))?;
        }
        let silence = self.socket.get_ref().sock.silence();
        ensure!(silence < SILENCE, t("The connection to the host was lost."));
        match self.socket.read() {
            Ok(Message::Close(_)) => bail!(t("The connection to the host was lost.")),
            Ok(message) => Ok(Packet::from_message(&message)),
            Err(tungstenite::Error::Io(error)) if is_waiting(&error) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn close(&mut self) {
        let _ = self.socket.close(None);
        let _ = self.socket.flush();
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

/// Lets in who has the invitation and the same pack.
#[derive(Clone)]
struct Gate {
    tls: Arc<ServerConfig>,
    secret: [u8; 16],
    sha256: String,
    hub: Sender<Input>,
    stop: Arc<AtomicBool>,
    /// Counts connections, also those that are not in yet.
    guests: Arc<AtomicU64>,
}

impl Gate {
    fn run(self, listener: TcpListener) {
        let mut next = 1;
        while !self.stop.load(Ordering::Relaxed) {
            let Ok((stream, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(50));
                continue;
            };
            let (gate, id) = (self.clone(), next);
            next += 1;
            // A few more than may get in, so that they can be told.
            if gate.guests.fetch_add(1, Ordering::Relaxed) as usize >= MAX_GUESTS + 8 {
                gate.guests.fetch_sub(1, Ordering::Relaxed);
                continue;
            }
            thread::spawn(move || {
                if let Err(error) = gate.serve(stream, id) {
                    eprintln!("A connection ended: {error:#}");
                }
                let _ = gate.hub.send(Input::Left(id));
                gate.guests.fetch_sub(1, Ordering::Relaxed);
            });
        }
    }

    fn serve(&self, stream: TcpStream, id: u64) -> Result<()> {
        let connection = ServerConnection::new(self.tls.clone())?;
        let stream = StreamOwned::new(connection, Pipe::new(stream)?);
        let socket = tungstenite::accept_with_config(stream, Some(limits(MAX_GREETING)))
            .map_err(|_| anyhow!("no handshake"))?;
        let mut line = Line::new(socket);
        let Some(Packet::Text(Text::Hello {
            version,
            secret,
            sha256,
            key,
            mut person,
        })) = line.receive()?
        else {
            bail!("no greeting");
        };
        // Comparing the digests says nothing about how much of a guess was right.
        let known = Sha256::digest(URL_SAFE_NO_PAD.encode(self.secret));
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
        if let Some(reason) = reason.or(person.is_none().then_some(Reason::Other)) {
            line.send(&Packet::Text(Text::Rejected { reason }))?;
            line.close();
            return Ok(());
        }
        line.socket
            .set_config(|config| *config = limits(MAX_MESSAGE));
        line.hurry()?;
        let (sender, outgoing) = channel();
        self.hub.send(Input::Joined(id, person.unwrap(), sender))?;
        loop {
            loop {
                match outgoing.try_recv() {
                    Ok(packet) => line.send(&packet)?,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        line.close();
                        return Ok(());
                    }
                }
            }
            if let Some(packet) = line.receive()? {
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

/// Accepts exactly the certificate that the invitation names.
#[derive(Debug)]
struct Pinned {
    fingerprint: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        certificate: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if Sha256::digest(certificate).as_slice() == self.fingerprint {
            return Ok(ServerCertVerified::assertion());
        }
        Err(rustls::Error::General(
            "not the host of the invitation".into(),
        ))
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls12_signature(message, certificate, signature, algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls13_signature(message, certificate, signature, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

type Secure = ClientConnection;

/// Tries all addresses of the host at once and takes the first that works.
fn connect(invite: &Invite) -> Result<Line<Secure>> {
    let provider = provider();
    let tls = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned {
            fingerprint: invite.fingerprint,
            provider,
        }))
        .with_no_client_auth();
    let tls = Arc::new(tls);
    let (sender, lines) = channel();
    for address in invite.addresses.clone() {
        let (tls, sender) = (tls.clone(), sender.clone());
        thread::spawn(move || {
            let attempt = || -> Result<_> {
                let stream = TcpStream::connect_timeout(&address, Duration::from_secs(6))?;
                let name = ServerName::try_from("trackcast")?;
                let stream =
                    StreamOwned::new(ClientConnection::new(tls, name)?, Pipe::new(stream)?);
                let limits = Some(limits(MAX_MESSAGE));
                let (socket, _) =
                    tungstenite::client::client_with_config("ws://trackcast/", stream, limits)
                        .map_err(|error| anyhow!("{error}"))?;
                Ok(Line::new(socket))
            };
            if let Ok(line) = attempt() {
                let _ = sender.send(line);
            }
        });
    }
    drop(sender);
    lines.recv().map_err(|_| {
        anyhow!(t("The host could not be reached. They have to be in a session, and reachable from your network."))
    })
}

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
        invite: &Invite,
        inputs: &Receiver<Input>,
        stop: &AtomicBool,
    ) -> Option<String> {
        const TRIES: usize = 20;
        let mut tries = 0;
        loop {
            let started = Instant::now();
            let error = match connect(invite)
                .map_err(End::Lost)
                .and_then(|line| self.stay(line, invite, inputs))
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
            if started.elapsed() > SILENCE {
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

    fn stay(
        &mut self,
        mut line: Line<Secure>,
        invite: &Invite,
        inputs: &Receiver<Input>,
    ) -> Result<(), End> {
        line.send(&Packet::Text(Text::Hello {
            version: VERSION,
            secret: URL_SAFE_NO_PAD.encode(invite.secret),
            sha256: self.topic.sha256.clone(),
            key: self.topic.key.clone(),
            person: self.topic.me.clone(),
        }))?;
        line.hurry()?;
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
                    line.send(&packet)?;
                }
                _ => {}
            }
            match line.receive()? {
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
                                line.send(&self.sound(take)?)?;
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
                        line.send(&Packet::Text(Text::Need { takes }))?;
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

    const NEARBY: HostOptions = HostOptions {
        internet: false,
        port: 0,
    };

    fn host(user: &User) -> (Session, Invite) {
        let session = Session::host(user.topic(), NEARBY).unwrap();
        let Ok(Event::Invite {
            code,
            reach: Reach::Nearby,
        }) = session.events.recv()
        else {
            panic!("no invitation");
        };
        (
            session,
            Invite::parse(&format!("Join me: {code} !")).unwrap(),
        )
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
        let (hosting, invite) = host(&ann);
        let ben_in = Session::join(ben.topic(), invite.clone());
        until(&ben_in, "both here", |board, online| {
            online.len() == 2 && board.takes.len() == 2
        });
        let eve_in = Session::join(eve.topic(), invite);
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
        let (_hosting, invite) = host(&ann);
        let _ben_in = Session::join(ben.topic(), invite);
        eventually("everything arrives", || {
            from_ann.iter().all(|take| ben.has(take)) && from_ben.iter().all(|take| ann.has(take))
        });
    }

    #[test]
    fn strangers_and_other_packs_stay_out() {
        let ann = User::new("Ann");
        let (_hosting, invite) = host(&ann);
        let try_with = |invite: Invite, change: &dyn Fn(&mut Topic)| {
            let mut topic = User::new("Ben").topic();
            change(&mut topic);
            ending(&Session::join(topic, invite)).unwrap()
        };
        let mut wrong = invite.clone();
        wrong.secret[0] ^= 1;
        assert_eq!(try_with(wrong, &|_| {}), Reason::WrongCode.text());
        let other = |topic: &mut Topic| topic.sha256 = "1".repeat(64);
        assert_eq!(
            try_with(invite.clone(), &other),
            Reason::DifferentPack.text()
        );
        // Somebody else answers at that address.
        let mut false_host = invite.clone();
        false_host.fingerprint[0] ^= 1;
        assert!(try_with(false_host, &|_| {}).contains("could not be reached"));
        // An id is worth nothing without its key.
        let id = ann.me.id.clone();
        let ben = User::new("Ben");
        let mut topic = ben.topic();
        topic.me.id = id;
        let _in = Session::join(topic, invite);
        until(&_hosting, "under the own id", |_, online| {
            online.contains(&ben.me.id) && online.len() == 2
        });
    }

    #[test]
    fn invitations_survive_chats_and_nonsense_does_not_pass() {
        let invite = Invite {
            secret: [7; 16],
            fingerprint: [9; 32],
            addresses: vec![
                "1.2.3.4:5".parse().unwrap(),
                "[2001:db8::1]:47110".parse().unwrap(),
            ],
        };
        let code = invite.code();
        assert_eq!(Invite::parse(&format!("  “{code}”\n")).unwrap(), invite);
        for length in 0..code.len() {
            if let Ok(shorter) = Invite::parse(&code[..length]) {
                assert_eq!(shorter.addresses.len(), 1, "only cut between addresses");
            }
        }
        assert!(Invite::parse("trackcast1-Žluťoučký").is_err());
    }

    #[test]
    fn garbage_on_the_port_does_not_hurt() {
        let ann = User::new("Ann");
        let (hosting, invite) = host(&ann);
        for noise in [&b"GET / HTTP/1.1\r\n\r\n"[..], &[0xff; 5000], b""] {
            let address = invite.addresses.last().unwrap();
            let mut stream = TcpStream::connect(address).unwrap();
            let _ = stream.write_all(noise);
        }
        let ben = User::new("Ben");
        let _in = Session::join(ben.topic(), invite);
        until(&hosting, "still works", |_, online| online.len() == 2);
    }
}
