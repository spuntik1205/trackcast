//! Finds a way from one computer to another, as online games do.
//!
//! Both sides keep in touch with a small public server, the relay. Through it they learn
//! each other's addresses and send at the same moment, which makes both routers let the
//! answers in ("hole punching"). Nobody has to change anything in a router. Where that does
//! not work, the relay passes everything on. It is encrypted for the other side, so the
//! relay cannot read it. A public directory tells which relay somebody is at.

use crate::i18n::t;
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey, TransportAddr,
    address_lookup::{MemoryLookup, PkarrPublisher, PkarrResolver},
    endpoint::{Connection, Incoming, QuicTransportConfig, RecvStream, SendStream, presets},
};
use std::{
    future::Future,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use tokio::{
    runtime::Runtime,
    sync::mpsc::{Receiver, UnboundedSender, channel, error::TryRecvError, unbounded_channel},
    task::JoinHandle,
    time::timeout,
};

/// Changes together with `session::VERSION`.
const PROTOCOL: &[u8] = b"trackcast/2";
/// How long both sides may need to find each other.
const PATIENCE: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(15);

/// Who can be found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Network {
    #[default]
    Internet,
    /// Only within this program, for tests.
    Inside,
}

/// Where those are who can only be found within this program.
static INSIDE: LazyLock<MemoryLookup> = LazyLock::new(MemoryLookup::new);

static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("the system gives no threads")
});

pub(crate) fn wait<F: Future>(future: F) -> F::Output {
    RUNTIME.block_on(future)
}

pub(crate) fn spawn(future: impl Future<Output = ()> + Send + 'static) {
    RUNTIME.spawn(future);
}

/// Opens this computer's end. Without a key nobody can find it, which is right for guests.
pub(crate) fn open(network: Network, key: Option<SecretKey>) -> Result<Endpoint> {
    let limits = QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(1u32.into())
        .max_concurrent_uni_streams(0u32.into())
        .build();
    let is_host = key.is_some();
    let mut builder = Endpoint::builder(presets::Minimal)
        .alpns(vec![PROTOCOL.to_vec()])
        .transport_config(limits)
        .secret_key(key.unwrap_or_else(SecretKey::generate));
    builder = match network {
        Network::Internet => builder
            .relay_mode(RelayMode::Default)
            .address_lookup(PkarrResolver::n0_dns()),
        Network::Inside => builder
            .relay_mode(RelayMode::Disabled)
            .address_lookup(INSIDE.clone()),
    };
    if is_host && network == Network::Internet {
        builder = builder.address_lookup(PkarrPublisher::n0_dns());
    }
    let endpoint = wait(builder.bind())
        .map_err(|error| anyhow!("{error}"))
        .context(t("The session could not be opened on this computer"))?;
    if is_host && network == Network::Inside {
        let ports = endpoint.bound_sockets().into_iter();
        let ports = ports.filter(|socket| socket.is_ipv4());
        let ways = ports.map(|s| TransportAddr::Ip(([127, 0, 0, 1], s.port()).into()));
        INSIDE.add_endpoint_info(EndpointAddr::from_parts(endpoint.id(), ways));
    }
    Ok(endpoint)
}

/// Messages to and from another computer. Its network runs by itself in the background.
pub(crate) struct Line {
    outgoing: UnboundedSender<Vec<u8>>,
    incoming: Receiver<Vec<u8>>,
    /// The longest message that is taken.
    limit: Arc<AtomicUsize>,
    /// How many messages have not been sent yet.
    waiting: Arc<AtomicUsize>,
    sending: JoinHandle<()>,
}

impl Line {
    fn new(connection: Connection, send: SendStream, receive: RecvStream, limit: usize) -> Self {
        let limit = Arc::new(AtomicUsize::new(limit));
        let (outgoing, messages) = unbounded_channel();
        let (arrived, incoming) = channel(4);
        RUNTIME.spawn(read(receive, arrived, limit.clone()));
        let waiting = Arc::new(AtomicUsize::new(0));
        let sending = RUNTIME.spawn(write(connection, send, messages, waiting.clone()));
        Self {
            outgoing,
            incoming,
            limit,
            waiting,
            sending,
        }
    }

    /// Called by whoever joins.
    pub(crate) fn connect(
        endpoint: &Endpoint,
        host: EndpointId,
        limit: usize,
        stop: &AtomicBool,
    ) -> Result<Self> {
        // A host who has only just started may not be in the directory yet.
        let find = async {
            loop {
                if let Ok(connection) = endpoint.connect(host, PROTOCOL).await
                    && let Ok((send, receive)) = connection.open_bi().await
                {
                    return Self::new(connection, send, receive, limit);
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        };
        let given_up = async {
            while !stop.load(Ordering::Relaxed) {
                tokio::time::sleep(POLL * 4).await;
            }
        };
        let line = wait(async {
            tokio::select! {
                line = timeout(PATIENCE, find) => line.ok(),
                () = given_up => None,
            }
        });
        line.context(t(
            "No session was found with this code. Check the code, and that the session is still open and both of you are online.",
        ))
    }

    /// Called by the host for everyone who comes.
    pub(crate) async fn accept(incoming: Incoming, limit: usize) -> Option<Self> {
        let greet = async {
            let connection = incoming.await.ok()?;
            let (send, receive) = connection.accept_bi().await.ok()?;
            Some(Self::new(connection, send, receive, limit))
        };
        timeout(PATIENCE, greet).await.ok().flatten()
    }

    pub(crate) fn set_limit(&self, limit: usize) {
        self.limit.store(limit, Ordering::Relaxed);
    }

    /// Never waits, so two that send a lot at the same time do not block each other.
    pub(crate) fn send(&self, message: Vec<u8>) -> Result<()> {
        self.waiting.fetch_add(1, Ordering::Relaxed);
        let sent = self.outgoing.send(message);
        sent.map_err(|_| anyhow!(t("The connection to the host was lost.")))
    }

    /// Whether everything was sent. Large things wait for this, so that they do not pile up.
    pub(crate) fn is_idle(&self) -> bool {
        self.waiting.load(Ordering::Relaxed) == 0
    }

    /// The next message, or `None` if there is none at the moment.
    pub(crate) fn receive(&mut self) -> Result<Option<Vec<u8>>> {
        match self.incoming.try_recv() {
            Ok(message) => Ok(Some(message)),
            Err(TryRecvError::Empty) => {
                thread::sleep(POLL);
                Ok(None)
            }
            Err(TryRecvError::Disconnected) => {
                bail!(t("The connection to the host was lost."))
            }
        }
    }

    pub(crate) fn receive_within(&mut self, patience: Duration) -> Result<Vec<u8>> {
        let end = Instant::now() + patience;
        loop {
            if let Some(message) = self.receive()? {
                return Ok(message);
            }
            ensure!(Instant::now() < end, "nothing was said");
        }
    }

    /// Ends the connection once everything has arrived on the other side.
    pub(crate) fn close(self) {
        drop(self.outgoing);
        let _ = wait(async { timeout(Duration::from_secs(4), self.sending).await });
    }
}

/// Each message comes after its length, as four bytes with the lowest first.
async fn read(
    mut receive: RecvStream,
    arrived: tokio::sync::mpsc::Sender<Vec<u8>>,
    limit: Arc<AtomicUsize>,
) {
    let mut length = [0; 4];
    while receive.read_exact(&mut length).await.is_ok() {
        let length = u32::from_le_bytes(length) as usize;
        if length > limit.load(Ordering::Relaxed) {
            return;
        }
        // Grows with what really comes, whatever length was claimed.
        let mut message = Vec::new();
        while message.len() < length {
            let left = (length - message.len()).min(1 << 16);
            match receive.read_chunk(left).await {
                Ok(Some(chunk)) => message.extend_from_slice(&chunk),
                _ => return,
            }
        }
        if arrived.send(message).await.is_err() {
            return;
        }
    }
}

async fn write(
    connection: Connection,
    mut send: SendStream,
    mut messages: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    waiting: Arc<AtomicUsize>,
) {
    let lost = connection.closed();
    tokio::pin!(lost);
    loop {
        let message = tokio::select! {
            message = messages.recv() => message,
            _ = &mut lost => return,
        };
        let Some(message) = message else {
            break;
        };
        let length = (message.len() as u32).to_le_bytes();
        if send.write_all(&length).await.is_err() || send.write_all(&message).await.is_err() {
            return;
        }
        waiting.fetch_sub(1, Ordering::Relaxed);
    }
    let _ = send.finish();
    // Closing at once would drop what is still on its way.
    let _ = timeout(Duration::from_secs(3), send.stopped()).await;
    connection.close(0u32.into(), b"");
}
