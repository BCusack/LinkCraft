//! The running core: discovery, connections, pairing, and the battery and
//! notification plugins.
//!
//! Connection set-up follows the KDE Connect protocol:
//! 1. Each side broadcasts its identity over UDP.
//! 2. The side that receives a broadcast ("A") opens TCP to the sender's
//!    `tcpPort` and sends its identity in plain text.
//! 3. A becomes the TLS server, the other side ("B") the TLS client. Both
//!    present their certificates; see [`crate::tls`] for the checks.
//! 4. Both send their identity again over TLS; it must match step 2.
//! 5. Unpaired links only carry `kdeconnect.pair` packets.

use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    ops::RangeInclusive,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use rustls::pki_types::{CertificateDer, ServerName};
use tokio::{
    io::{AsyncRead, AsyncWrite, BufReader},
    net::{TcpListener, TcpStream, UdpSocket},
    sync::{broadcast, mpsc},
    task::{AbortHandle, JoinHandle},
    time::timeout,
};
use tokio_rustls::{TlsAcceptor, TlsConnector, TlsStream};

use crate::{
    Error, NetworkPolicy, PROTOCOL_VERSION,
    cert::LocalIdentity,
    now_millis, now_secs, os_clipboard,
    packet::{
        self, Battery, BatteryRequest, Clipboard, ClipboardConnect, Identity, Notification,
        NotificationAction, NotificationReply, NotificationRequest, Packet, Pair,
    },
    store::{TrustStore, TrustedDevice},
    tls::{PIN_MISMATCH, PeerVerifier, client_config, server_config, verification_code},
};

/// How long the user has to accept a pairing request (either direction).
const PAIR_TIMEOUT: Duration = Duration::from_secs(30);
/// Largest allowed clock difference on a pairing request (protocol: 30 min).
const PAIR_CLOCK_TOLERANCE_SECS: i64 = 30 * 60;
/// Time allowed for TCP connect + plain identity + TLS + encrypted identity.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Notifications kept per device; the oldest is dropped past this.
const MAX_NOTIFICATIONS: usize = 200;
/// Largest clipboard text we send or accept (packets are capped at 1 MiB).
const MAX_CLIPBOARD_BYTES: usize = 256 * 1024;
/// How often the system clipboard is checked for changes.
const CLIPBOARD_POLL: Duration = Duration::from_millis(200);

/// Packet types LinkCraft accepts and sends; advertised in its identity.
const INCOMING_CAPABILITIES: &[&str] = &[
    packet::BATTERY,
    packet::NOTIFICATION,
    packet::CLIPBOARD,
    packet::CLIPBOARD_CONNECT,
];
const OUTGOING_CAPABILITIES: &[&str] = &[
    packet::BATTERY_REQUEST,
    packet::NOTIFICATION_REQUEST,
    packet::NOTIFICATION_REPLY,
    packet::NOTIFICATION_ACTION,
    packet::CLIPBOARD,
    packet::CLIPBOARD_CONNECT,
];

/// Settings for [`Core::start`].
#[derive(Debug, Clone)]
pub struct CoreConfig {
    /// Holds this device's certificate and the `trusted/` device store.
    pub data_dir: PathBuf,
    /// Name shown on the phone. Cleaned to the protocol's rules.
    pub device_name: String,
    pub udp_port: u16,
    pub tcp_ports: RangeInclusive<u16>,
    pub network: NetworkPolicy,
    /// Opt-in debug packet log: logs full packets (which can contain personal
    /// data) at `debug` level on the `linkcraft::packets` target.
    pub packet_log: bool,
    /// Sync the system clipboard (Windows only): send local changes to paired
    /// devices and write received text into it.
    pub system_clipboard: bool,
}

impl CoreConfig {
    pub fn new(data_dir: impl Into<PathBuf>, device_name: &str) -> Self {
        Self {
            data_dir: data_dir.into(),
            device_name: device_name.to_string(),
            udp_port: crate::DISCOVERY_PORT,
            tcp_ports: crate::TCP_PORT_RANGE,
            network: NetworkPolicy::PrivateOnly,
            packet_log: false,
            system_clipboard: false,
        }
    }

    /// Per-user data folder, e.g. `%APPDATA%\ArtCraft\LinkCraft\data`.
    pub fn default_data_dir() -> Option<PathBuf> {
        directories::ProjectDirs::from("com", "ArtCraft", "LinkCraft")
            .map(|d| d.data_dir().to_path_buf())
    }
}

/// Something the UI or CLI may want to show.
///
/// Only [`CoreEvent::Notification`] carries message content, and its `Debug`
/// output hides it, so events are safe to log with `{:?}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreEvent {
    DeviceConnected {
        device_id: String,
        name: String,
        paired: bool,
    },
    DeviceDisconnected {
        device_id: String,
    },
    /// The phone asked to pair; show `code` and call accept or reject.
    PairRequested {
        device_id: String,
        name: String,
        code: String,
    },
    Paired {
        device_id: String,
    },
    PairRejected {
        device_id: String,
    },
    PairTimedOut {
        device_id: String,
    },
    Unpaired {
        device_id: String,
    },
    /// A paired device presented a different certificate and was refused.
    /// The user must unpair it and pair again.
    CertificateMismatch {
        device_id: String,
    },
    Battery {
        device_id: String,
        battery: Battery,
    },
    /// A notification was posted or updated on the phone. Its `silent` flag
    /// is set for ones that already existed when the phone connected.
    Notification {
        device_id: String,
        notification: Box<Notification>,
    },
    /// A notification was closed, on the phone or through
    /// [`Core::dismiss_notification`].
    NotificationCancelled {
        device_id: String,
        id: String,
    },
    /// The device sent new clipboard text; read it with [`Core::clipboard`].
    /// With `system_clipboard` on, it is already in the system clipboard.
    ClipboardReceived {
        device_id: String,
    },
}

/// The clipboard as LinkCraft last saw it, from either side.
#[derive(Default)]
struct ClipboardState {
    content: Option<String>,
    /// Unix milliseconds when `content` was copied (0 = never).
    timestamp: i64,
}

/// A device for display: paired, connected, or both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceSummary {
    pub device_id: String,
    pub name: String,
    pub connected: bool,
    pub paired: bool,
    pub battery: Option<Battery>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PairState {
    Unpaired,
    RequestedByUs { timestamp: i64 },
    RequestedByPeer { timestamp: i64 },
    Paired,
}

struct Link {
    conn_id: u64,
    identity: Identity,
    cert: CertificateDer<'static>,
    tx: mpsc::Sender<Packet>,
    pair: PairState,
    battery: Option<Battery>,
    /// Open notifications, oldest first.
    notifications: Vec<Notification>,
    task: AbortHandle,
}

impl Link {
    fn name(&self) -> String {
        display_name(&self.identity)
    }
}

struct Shared {
    config: CoreConfig,
    device_name: String,
    me: LocalIdentity,
    trust: TrustStore,
    tcp_port: u16,
    links: Mutex<HashMap<String, Link>>,
    /// Device IDs we are currently opening a connection to.
    connecting: Mutex<HashSet<String>>,
    events: broadcast::Sender<CoreEvent>,
    next_conn_id: AtomicU64,
    clipboard: Mutex<ClipboardState>,
}

/// The running core. Dropping it stops all tasks and closes all links.
pub struct Core {
    shared: Arc<Shared>,
    /// Owned here and by the UDP task only, so stopping those two releases the
    /// port. Handshake and timer tasks never hold it.
    udp: Arc<UdpSocket>,
    tasks: Vec<JoinHandle<()>>,
}

impl Core {
    /// Load or create this device's identity, bind the sockets, broadcast our
    /// identity and start listening.
    pub async fn start(config: CoreConfig) -> Result<Self, Error> {
        let me = LocalIdentity::load_or_create(&config.data_dir)?;
        let trust = TrustStore::open(&config.data_dir.join("trusted"))?;
        let device_name = packet::sanitize_device_name(&config.device_name, "LinkCraft PC");

        let (listener, tcp_port) = bind_tcp(&config.tcp_ports).await?;
        let udp = Arc::new(bind_udp(config.udp_port)?);
        let (events, _) = broadcast::channel(256);

        let shared = Arc::new(Shared {
            config,
            device_name,
            me,
            trust,
            tcp_port,
            links: Mutex::new(HashMap::new()),
            connecting: Mutex::new(HashSet::new()),
            events,
            next_conn_id: AtomicU64::new(1),
            clipboard: Mutex::new(ClipboardState::default()),
        });

        let mut tasks = vec![
            tokio::spawn(accept_loop(Arc::clone(&shared), listener)),
            tokio::spawn(udp_loop(Arc::clone(&shared), Arc::clone(&udp))),
        ];
        if shared.config.system_clipboard {
            tasks.push(tokio::spawn(clipboard_watch(Arc::clone(&shared))));
        }
        let core = Self { shared, udp, tasks };
        core.refresh_discovery().await;
        tracing::info!(device_id = %core.device_id(), tcp_port, "core started");
        Ok(core)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.shared.events.subscribe()
    }

    pub fn device_id(&self) -> &str {
        &self.shared.me.device_id
    }

    pub fn device_name(&self) -> &str {
        &self.shared.device_name
    }

    pub fn tcp_port(&self) -> u16 {
        self.shared.tcp_port
    }

    pub fn data_dir(&self) -> &Path {
        &self.shared.config.data_dir
    }

    /// Broadcast our identity now, e.g. after a network change.
    pub async fn refresh_discovery(&self) {
        let line = self.shared.identity(None).to_line();
        for target in self
            .shared
            .config
            .network
            .broadcast_targets(self.shared.config.udp_port)
        {
            if let Err(e) = self.udp.send_to(&line, target).await {
                tracing::debug!(%target, error = %e, "identity broadcast failed");
            }
        }
    }

    /// Add a device by IP when broadcasts are blocked: send our identity
    /// straight to it, and it connects back to us.
    pub async fn connect_to_ip(&self, ip: IpAddr) -> Result<(), Error> {
        self.connect_to(SocketAddr::new(ip, crate::DISCOVERY_PORT))
            .await
    }

    /// Like [`Core::connect_to_ip`] with an explicit UDP port.
    pub async fn connect_to(&self, addr: SocketAddr) -> Result<(), Error> {
        if !self.shared.config.network.allows(addr.ip()) {
            return Err(Error::Handshake(format!(
                "{} is not a private network address",
                addr.ip()
            )));
        }
        let line = self.shared.identity(None).to_line();
        self.udp.send_to(&line, addr).await?;
        Ok(())
    }

    /// Debug: send any packet to a connected device, paired or not.
    pub async fn send_packet(&self, device_id: &str, packet: Packet) -> Result<(), Error> {
        let tx = self
            .shared
            .links
            .lock()
            .expect("lock")
            .get(device_id)
            .map(|l| l.tx.clone())
            .ok_or_else(|| Error::NotConnected(device_id.into()))?;
        send(&tx, packet).await
    }

    /// Whether a device is connected right now.
    pub fn is_connected(&self, device_id: &str) -> bool {
        self.shared
            .links
            .lock()
            .expect("lock")
            .contains_key(device_id)
    }

    /// Paired and connected devices.
    pub fn devices(&self) -> Vec<DeviceSummary> {
        let links = self.shared.links.lock().expect("lock");
        let mut out: Vec<DeviceSummary> = links
            .iter()
            .map(|(id, l)| DeviceSummary {
                device_id: id.clone(),
                name: l.name(),
                connected: true,
                paired: l.pair == PairState::Paired,
                battery: l.battery,
            })
            .collect();
        for t in self.shared.trust.list() {
            if !links.contains_key(&t.device_id) {
                out.push(DeviceSummary {
                    device_id: t.device_id,
                    name: t.name,
                    connected: false,
                    paired: true,
                    battery: None,
                });
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.device_id.cmp(&b.device_id)));
        out
    }

    /// Latest battery report from a device.
    pub fn battery(&self, device_id: &str) -> Option<Battery> {
        self.shared
            .links
            .lock()
            .expect("lock")
            .get(device_id)
            .and_then(|l| l.battery)
    }

    /// Ask a connected, unpaired device to pair. Returns the verification code
    /// to show; the phone shows the same code.
    pub async fn request_pair(&self, device_id: &str) -> Result<String, Error> {
        let timestamp = now_secs();
        let (tx, code) = {
            let mut links = self.shared.links.lock().expect("lock");
            let link = links
                .get_mut(device_id)
                .ok_or_else(|| Error::NotConnected(device_id.into()))?;
            if link.pair == PairState::Paired {
                return Err(Error::Pairing("already paired".into()));
            }
            let code = verification_code(&self.shared.me.cert, &link.cert, timestamp)?;
            link.pair = PairState::RequestedByUs { timestamp };
            (link.tx.clone(), code)
        };
        send(
            &tx,
            Packet::new(
                packet::PAIR,
                &Pair {
                    pair: true,
                    timestamp: Some(timestamp),
                },
            ),
        )
        .await?;
        spawn_pair_timeout(Arc::clone(&self.shared), device_id.to_string(), timestamp);
        Ok(code)
    }

    /// Accept a pairing request from the phone.
    pub async fn accept_pair(&self, device_id: &str) -> Result<(), Error> {
        let tx = {
            let mut links = self.shared.links.lock().expect("lock");
            let link = links
                .get_mut(device_id)
                .ok_or_else(|| Error::NotConnected(device_id.into()))?;
            if !matches!(link.pair, PairState::RequestedByPeer { .. }) {
                return Err(Error::Pairing("no pending request from this device".into()));
            }
            self.shared.mark_paired(device_id, link)?;
            link.tx.clone()
        };
        send(
            &tx,
            Packet::new(
                packet::PAIR,
                &Pair {
                    pair: true,
                    timestamp: None,
                },
            ),
        )
        .await?;
        self.shared.emit(CoreEvent::Paired {
            device_id: device_id.into(),
        });
        self.shared.greet(&tx).await;
        Ok(())
    }

    /// Refuse a pairing request from the phone.
    pub async fn reject_pair(&self, device_id: &str) -> Result<(), Error> {
        let tx = {
            let mut links = self.shared.links.lock().expect("lock");
            let link = links
                .get_mut(device_id)
                .ok_or_else(|| Error::NotConnected(device_id.into()))?;
            if !matches!(link.pair, PairState::RequestedByPeer { .. }) {
                return Err(Error::Pairing("no pending request from this device".into()));
            }
            link.pair = PairState::Unpaired;
            link.tx.clone()
        };
        send(
            &tx,
            Packet::new(
                packet::PAIR,
                &Pair {
                    pair: false,
                    timestamp: None,
                },
            ),
        )
        .await
    }

    /// Unpair: forget the certificate here and, if the device is connected,
    /// tell it to forget ours.
    pub async fn unpair(&self, device_id: &str) -> Result<(), Error> {
        let was_trusted = self.shared.trust.untrust(device_id)?;
        let tx = {
            let mut links = self.shared.links.lock().expect("lock");
            links.get_mut(device_id).map(|l| {
                l.pair = PairState::Unpaired;
                l.tx.clone()
            })
        };
        if let Some(tx) = &tx {
            send(
                tx,
                Packet::new(
                    packet::PAIR,
                    &Pair {
                        pair: false,
                        timestamp: None,
                    },
                ),
            )
            .await?;
        }
        if was_trusted || tx.is_some() {
            self.shared.emit(CoreEvent::Unpaired {
                device_id: device_id.into(),
            });
        }
        Ok(())
    }

    /// Ask a paired device for its battery level; the answer arrives as
    /// [`CoreEvent::Battery`].
    pub async fn request_battery(&self, device_id: &str) -> Result<(), Error> {
        let tx = self.shared.paired_tx(device_id)?;
        send(&tx, battery_request()).await
    }

    /// Open notifications on a connected device, oldest first.
    pub fn notifications(&self, device_id: &str) -> Vec<Notification> {
        self.shared
            .links
            .lock()
            .expect("lock")
            .get(device_id)
            .map(|l| l.notifications.clone())
            .unwrap_or_default()
    }

    /// Close a notification on the phone (and here).
    pub async fn dismiss_notification(&self, device_id: &str, id: &str) -> Result<(), Error> {
        let tx = self.shared.paired_tx(device_id)?;
        send(
            &tx,
            Packet::new(
                packet::NOTIFICATION_REQUEST,
                &NotificationRequest {
                    cancel: Some(id.into()),
                    request: None,
                },
            ),
        )
        .await?;
        if let Some(l) = self.shared.links.lock().expect("lock").get_mut(device_id) {
            l.notifications.retain(|n| n.id != id);
        }
        self.shared.emit(CoreEvent::NotificationCancelled {
            device_id: device_id.into(),
            id: id.into(),
        });
        Ok(())
    }

    /// Send an inline reply to a notification that has a `request_reply_id`.
    pub async fn reply_notification(
        &self,
        device_id: &str,
        request_reply_id: &str,
        message: &str,
    ) -> Result<(), Error> {
        let tx = self.shared.paired_tx(device_id)?;
        send(
            &tx,
            Packet::new(
                packet::NOTIFICATION_REPLY,
                &NotificationReply {
                    request_reply_id: request_reply_id.into(),
                    message: message.into(),
                },
            ),
        )
        .await
    }

    /// Press one of a notification's actions, e.g. "Mark as read".
    pub async fn notification_action(
        &self,
        device_id: &str,
        id: &str,
        action: &str,
    ) -> Result<(), Error> {
        let tx = self.shared.paired_tx(device_id)?;
        send(
            &tx,
            Packet::new(
                packet::NOTIFICATION_ACTION,
                &NotificationAction {
                    key: id.into(),
                    action: action.into(),
                },
            ),
        )
        .await
    }

    /// Send clipboard text to every connected paired device. Returns false
    /// (and sends nothing) when it matches the last clipboard seen from
    /// either side, which is what stops a received text being echoed back.
    pub async fn set_clipboard(&self, text: &str) -> Result<bool, Error> {
        self.shared.set_clipboard(text).await
    }

    /// The last clipboard text seen from either side.
    pub fn clipboard(&self) -> Option<String> {
        self.shared.clipboard.lock().expect("lock").content.clone()
    }

    /// Stop all tasks, close all links, and wait until the listening sockets
    /// are released (so a new core can bind the same ports straight away).
    pub async fn stop(mut self) {
        self.abort_all();
        for t in std::mem::take(&mut self.tasks) {
            let _ = t.await;
        }
    }

    fn abort_all(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
        for (_, link) in self.shared.links.lock().expect("lock").drain() {
            link.task.abort();
        }
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        self.abort_all();
    }
}

impl Shared {
    fn emit(&self, event: CoreEvent) {
        let _ = self.events.send(event);
    }

    fn identity(&self, target: Option<&Identity>) -> Packet {
        Packet::new(
            packet::IDENTITY,
            &Identity {
                device_id: self.me.device_id.clone(),
                protocol_version: PROTOCOL_VERSION,
                device_name: Some(self.device_name.clone()),
                device_type: Some("desktop".into()),
                incoming_capabilities: INCOMING_CAPABILITIES
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
                outgoing_capabilities: OUTGOING_CAPABILITIES
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
                tcp_port: Some(self.tcp_port),
                target_device_id: target.map(|t| t.device_id.clone()),
                target_protocol_version: target.map(|t| t.protocol_version),
            },
        )
    }

    fn mark_paired(&self, device_id: &str, link: &mut Link) -> Result<(), Error> {
        self.trust
            .trust(TrustedDevice::new(device_id, &link.name(), &link.cert))?;
        link.pair = PairState::Paired;
        Ok(())
    }

    fn paired_tx(&self, device_id: &str) -> Result<mpsc::Sender<Packet>, Error> {
        let links = self.links.lock().expect("lock");
        let link = links
            .get(device_id)
            .ok_or_else(|| Error::NotConnected(device_id.into()))?;
        if link.pair != PairState::Paired {
            return Err(Error::NotPaired(device_id.into()));
        }
        Ok(link.tx.clone())
    }

    fn log_packet(&self, direction: &str, device_id: &str, packet: &Packet) {
        if self.config.packet_log {
            tracing::debug!(
                target: "linkcraft::packets",
                direction,
                device_id,
                packet = %String::from_utf8_lossy(&packet.to_line()).trim_end(),
            );
        }
    }
}

impl Shared {
    /// First packets on a paired link: ask for the battery, and offer our
    /// clipboard so whichever side copied last wins.
    async fn greet(&self, tx: &mpsc::Sender<Packet>) {
        let _ = send(tx, battery_request()).await;
        let clip = {
            let c = self.clipboard.lock().expect("lock");
            c.content.clone().map(|content| ClipboardConnect {
                content,
                timestamp: c.timestamp,
            })
        };
        if let Some(c) = clip {
            let _ = send(tx, Packet::new(packet::CLIPBOARD_CONNECT, &c)).await;
        }
    }

    async fn set_clipboard(&self, text: &str) -> Result<bool, Error> {
        if text.len() > MAX_CLIPBOARD_BYTES {
            return Err(Error::ClipboardTooLarge);
        }
        if text.is_empty() {
            return Ok(false);
        }
        {
            let mut c = self.clipboard.lock().expect("lock");
            if c.content.as_deref() == Some(text) {
                return Ok(false);
            }
            c.content = Some(text.to_string());
            c.timestamp = now_millis();
        }
        let txs: Vec<_> = self
            .links
            .lock()
            .expect("lock")
            .values()
            .filter(|l| l.pair == PairState::Paired)
            .map(|l| l.tx.clone())
            .collect();
        let packet = Packet::new(
            packet::CLIPBOARD,
            &Clipboard {
                content: text.to_string(),
            },
        );
        for tx in txs {
            let _ = send(&tx, packet.clone()).await;
        }
        Ok(true)
    }

    /// Take clipboard text from a device. `timestamp` is set for
    /// `kdeconnect.clipboard.connect`, which only wins if it is newer.
    async fn receive_clipboard(&self, device_id: &str, content: String, timestamp: Option<i64>) {
        if content.is_empty() || content.len() > MAX_CLIPBOARD_BYTES {
            return;
        }
        {
            let mut c = self.clipboard.lock().expect("lock");
            if timestamp.is_some_and(|t| t <= 0 || t <= c.timestamp)
                || c.content.as_deref() == Some(content.as_str())
            {
                return;
            }
            c.content = Some(content.clone());
            c.timestamp = timestamp.unwrap_or_else(now_millis);
        }
        if self.config.system_clipboard {
            let written = tokio::task::spawn_blocking(move || os_clipboard::write_text(&content))
                .await
                .unwrap_or(false);
            if !written {
                tracing::info!(device_id, "could not write the system clipboard");
            }
        }
        self.emit(CoreEvent::ClipboardReceived {
            device_id: device_id.into(),
        });
    }
}

/// Send system clipboard changes to paired devices. Text we wrote ourselves
/// comes back here too, and `set_clipboard` drops it as unchanged.
async fn clipboard_watch(shared: Arc<Shared>) {
    let mut last = os_clipboard::sequence();
    let mut tick = tokio::time::interval(CLIPBOARD_POLL);
    loop {
        tick.tick().await;
        let seq = os_clipboard::sequence();
        if seq == last {
            continue;
        }
        last = seq;
        let Ok(Some(text)) = tokio::task::spawn_blocking(os_clipboard::read_text).await else {
            continue;
        };
        if let Err(e) = shared.set_clipboard(&text).await {
            tracing::info!(error = %e, "clipboard not sent");
        }
    }
}

fn battery_request() -> Packet {
    Packet::new(packet::BATTERY_REQUEST, &BatteryRequest { request: true })
}

async fn send(tx: &mpsc::Sender<Packet>, packet: Packet) -> Result<(), Error> {
    tx.send(packet)
        .await
        .map_err(|_| Error::NotConnected("link closed".into()))
}

fn display_name(identity: &Identity) -> String {
    identity
        .device_name
        .as_deref()
        .map(|n| packet::sanitize_device_name(n, &identity.device_id))
        .unwrap_or_else(|| identity.device_id.clone())
}

async fn bind_tcp(ports: &RangeInclusive<u16>) -> Result<(TcpListener, u16), Error> {
    for port in ports.clone() {
        if let Ok(l) = TcpListener::bind(SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), port)).await
        {
            return Ok((l, port));
        }
    }
    Err(Error::NoFreePort(*ports.start(), *ports.end()))
}

fn bind_udp(port: u16) -> Result<UdpSocket, Error> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    // On Unix, let the stock KDE Connect desktop app share the port. Not on
    // Windows: there SO_REUSEADDR lets any local process bind the same port
    // and take over unicast packets meant for us.
    #[cfg(unix)]
    socket.set_reuse_address(true)?;
    socket.set_broadcast(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), port).into())?;
    Ok(UdpSocket::from_std(socket.into())?)
}

/// Receive identity broadcasts and connect to new devices.
async fn udp_loop(shared: Arc<Shared>, udp: Arc<UdpSocket>) {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let (n, from) = match udp.recv_from(&mut buf).await {
            Ok(r) => r,
            Err(e) => {
                // Windows reports ICMP "port unreachable" from an earlier send
                // as a receive error; it is harmless.
                tracing::trace!(error = %e, "udp receive error");
                continue;
            }
        };
        if !shared.config.network.allows(from.ip()) {
            continue;
        }
        let Ok(packet) = Packet::parse(&buf[..n]) else {
            continue;
        };
        if packet.kind != packet::IDENTITY {
            continue;
        }
        let Ok(identity) = packet.body::<Identity>() else {
            continue;
        };
        if identity.device_id == shared.me.device_id
            || !packet::is_valid_device_id(&identity.device_id)
        {
            continue;
        }
        let Some(port) = identity.tcp_port else {
            continue;
        };
        if shared
            .links
            .lock()
            .expect("lock")
            .contains_key(&identity.device_id)
        {
            continue;
        }
        if !shared
            .connecting
            .lock()
            .expect("lock")
            .insert(identity.device_id.clone())
        {
            continue;
        }
        shared.log_packet("in-udp", &identity.device_id, &packet);
        let shared = Arc::clone(&shared);
        tokio::spawn(async move {
            let id = identity.device_id.clone();
            let addr = SocketAddr::new(from.ip(), port);
            let result = timeout(HANDSHAKE_TIMEOUT, connect_out(&shared, addr, identity)).await;
            shared.connecting.lock().expect("lock").remove(&id);
            match result {
                Ok(Ok(())) => {}
                Ok(Err(e)) => handshake_failed(&shared, &id, &e),
                Err(_) => tracing::info!(device_id = %id, "outgoing handshake timed out"),
            }
        });
    }
}

/// Accept TCP connections from devices that received our broadcast.
async fn accept_loop(shared: Arc<Shared>, listener: TcpListener) {
    loop {
        let (stream, from) = match listener.accept().await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %e, "tcp accept failed");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        if !shared.config.network.allows(from.ip()) {
            continue;
        }
        let shared = Arc::clone(&shared);
        tokio::spawn(async move {
            match timeout(HANDSHAKE_TIMEOUT, accept_in(&shared, stream)).await {
                Ok(Ok(())) => {}
                Ok(Err((id, e))) => {
                    handshake_failed(&shared, id.as_deref().unwrap_or("unknown"), &e)
                }
                Err(_) => tracing::info!(%from, "incoming handshake timed out"),
            }
        });
    }
}

fn handshake_failed(shared: &Shared, device_id: &str, e: &Error) {
    if e.to_string().contains(PIN_MISMATCH) {
        tracing::warn!(
            device_id,
            "refused: certificate differs from the paired one"
        );
        shared.emit(CoreEvent::CertificateMismatch {
            device_id: device_id.into(),
        });
    } else {
        tracing::info!(device_id, error = %e, "handshake failed");
    }
}

/// We received the peer's broadcast: open TCP, send our identity, be the TLS server.
async fn connect_out(shared: &Arc<Shared>, addr: SocketAddr, peer: Identity) -> Result<(), Error> {
    let mut tcp = TcpStream::connect(addr).await?;
    tcp.set_nodelay(true)?;
    packet::write_packet(&mut tcp, &shared.identity(Some(&peer))).await?;
    let verifier = PeerVerifier::new(&peer.device_id, &shared.trust)?;
    let acceptor = TlsAcceptor::from(Arc::new(server_config(&shared.me, verifier)?));
    let tls = acceptor
        .accept(tcp)
        .await
        .map_err(|e| Error::Handshake(e.to_string()))?;
    finish_handshake(shared, TlsStream::Server(tls), peer).await
}

/// The peer received our broadcast and connected: read its identity, be the TLS client.
async fn accept_in(shared: &Arc<Shared>, tcp: TcpStream) -> Result<(), (Option<String>, Error)> {
    tcp.set_nodelay(true).map_err(|e| (None, e.into()))?;
    let mut reader = BufReader::new(tcp);
    let packet = packet::read_packet(&mut reader)
        .await
        .map_err(|e| (None, e))?
        .ok_or_else(|| (None, Error::Handshake("closed before identity".into())))?;
    if packet.kind != packet::IDENTITY {
        return Err((
            None,
            Error::Handshake("first packet was not an identity".into()),
        ));
    }
    let peer: Identity = packet.body().map_err(|e| (None, e))?;
    let id = Some(peer.device_id.clone());
    if !packet::is_valid_device_id(&peer.device_id) || peer.device_id == shared.me.device_id {
        return Err((id, Error::InvalidDeviceId));
    }
    if peer
        .target_device_id
        .as_ref()
        .is_some_and(|t| *t != shared.me.device_id)
    {
        return Err((
            id,
            Error::Handshake("identity was meant for another device".into()),
        ));
    }
    shared.log_packet("in-plain", &peer.device_id, &packet);
    // The peer waits for TLS after its identity, so nothing is left buffered.
    let tcp = reader.into_inner();
    let result = async {
        let verifier = PeerVerifier::new(&peer.device_id, &shared.trust)?;
        let connector = TlsConnector::from(Arc::new(client_config(&shared.me, verifier)?));
        let name =
            ServerName::try_from(peer.device_id.clone()).map_err(|_| Error::InvalidDeviceId)?;
        let tls = connector
            .connect(name, tcp)
            .await
            .map_err(|e| Error::Handshake(e.to_string()))?;
        finish_handshake(shared, TlsStream::Client(tls), peer).await
    }
    .await;
    result.map_err(|e| (id, e))
}

/// Exchange identities over TLS, then register the link and run it.
async fn finish_handshake(
    shared: &Arc<Shared>,
    tls: TlsStream<TcpStream>,
    plain: Identity,
) -> Result<(), Error> {
    let cert = tls
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|c| c.first())
        .map(|c| c.clone().into_owned())
        .ok_or_else(|| Error::Handshake("peer sent no certificate".into()))?;

    let (read_half, mut write_half) = tokio::io::split(tls);
    let mut reader = BufReader::new(read_half);
    packet::write_packet(&mut write_half, &shared.identity(None)).await?;
    let packet = packet::read_packet(&mut reader)
        .await?
        .ok_or_else(|| Error::Handshake("closed before encrypted identity".into()))?;
    if packet.kind != packet::IDENTITY {
        return Err(Error::Handshake("expected encrypted identity".into()));
    }
    let identity: Identity = packet.body()?;
    if identity.device_id != plain.device_id || identity.protocol_version != plain.protocol_version
    {
        return Err(Error::Handshake(
            "identity changed during the handshake".into(),
        ));
    }
    shared.log_packet("in", &identity.device_id, &packet);

    let paired = shared.trust.is_trusted(&identity.device_id);
    let device_id = identity.device_id.clone();
    let name = display_name(&identity);
    let conn_id = shared.next_conn_id.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = mpsc::channel(64);

    // Start the link task paused until it is registered, so it cannot remove
    // itself before it was inserted.
    let (go_tx, go_rx) = tokio::sync::oneshot::channel::<()>();
    let task = {
        let shared = Arc::clone(shared);
        let device_id = device_id.clone();
        tokio::spawn(async move {
            if go_rx.await.is_err() {
                return;
            }
            run_link(&shared, &device_id, reader, write_half, rx).await;
            let removed = {
                let mut links = shared.links.lock().expect("lock");
                if links.get(&device_id).is_some_and(|l| l.conn_id == conn_id) {
                    links.remove(&device_id);
                    true
                } else {
                    false
                }
            };
            if removed {
                tracing::info!(%device_id, "disconnected");
                shared.emit(CoreEvent::DeviceDisconnected { device_id });
            }
        })
    };

    let link = Link {
        conn_id,
        identity,
        cert,
        tx: tx.clone(),
        pair: if paired {
            PairState::Paired
        } else {
            PairState::Unpaired
        },
        battery: None,
        notifications: Vec::new(),
        task: task.abort_handle(),
    };
    // A new connection from a device replaces any older one (e.g. a link that
    // went stale when the phone changed network).
    if let Some(old) = shared
        .links
        .lock()
        .expect("lock")
        .insert(device_id.clone(), link)
    {
        old.task.abort();
    }
    let _ = go_tx.send(());
    tracing::info!(%device_id, paired, "connected");
    shared.emit(CoreEvent::DeviceConnected {
        device_id,
        name,
        paired,
    });
    if paired {
        shared.greet(&tx).await;
    }
    Ok(())
}

/// Pump packets both ways until the connection closes.
async fn run_link<R, W>(
    shared: &Arc<Shared>,
    device_id: &str,
    mut reader: BufReader<R>,
    mut writer: W,
    mut rx: mpsc::Receiver<Packet>,
) where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    loop {
        tokio::select! {
            incoming = packet::read_packet(&mut reader) => match incoming {
                Ok(Some(packet)) => {
                    shared.log_packet("in", device_id, &packet);
                    handle_packet(shared, device_id, packet).await;
                }
                Ok(None) => break,
                Err(Error::InvalidPacket(e)) => {
                    // Skip the bad packet; never log its contents here.
                    tracing::debug!(device_id, error = %e, "skipping unparsable packet");
                }
                Err(e) => {
                    tracing::debug!(device_id, error = %e, "read failed");
                    break;
                }
            },
            outgoing = rx.recv() => match outgoing {
                Some(packet) => {
                    shared.log_packet("out", device_id, &packet);
                    if let Err(e) = packet::write_packet(&mut writer, &packet).await {
                        tracing::debug!(device_id, error = %e, "write failed");
                        break;
                    }
                }
                None => break,
            },
        }
    }
}

async fn handle_packet(shared: &Arc<Shared>, device_id: &str, packet: Packet) {
    if packet.kind == packet::PAIR {
        match packet.body::<Pair>() {
            Ok(pair) => handle_pair(shared, device_id, pair).await,
            Err(e) => tracing::debug!(device_id, error = %e, "bad pair packet"),
        }
        return;
    }
    let paired = shared
        .links
        .lock()
        .expect("lock")
        .get(device_id)
        .is_some_and(|l| l.pair == PairState::Paired);
    if !paired {
        tracing::debug!(device_id, kind = %packet.kind, "dropping packet from unpaired device");
        return;
    }
    match packet.kind.as_str() {
        packet::BATTERY => match packet.body::<Battery>() {
            Ok(battery) => {
                if let Some(l) = shared.links.lock().expect("lock").get_mut(device_id) {
                    l.battery = Some(battery);
                }
                shared.emit(CoreEvent::Battery {
                    device_id: device_id.into(),
                    battery,
                });
            }
            Err(e) => tracing::debug!(device_id, error = %e, "bad battery packet"),
        },
        packet::CLIPBOARD => match packet.body::<Clipboard>() {
            Ok(c) => shared.receive_clipboard(device_id, c.content, None).await,
            Err(e) => tracing::debug!(device_id, error = %e, "bad clipboard packet"),
        },
        packet::CLIPBOARD_CONNECT => match packet.body::<ClipboardConnect>() {
            Ok(c) => {
                shared
                    .receive_clipboard(device_id, c.content, Some(c.timestamp))
                    .await
            }
            Err(e) => tracing::debug!(device_id, error = %e, "bad clipboard packet"),
        },
        packet::NOTIFICATION => match packet.body::<Notification>() {
            Ok(n) => handle_notification(shared, device_id, n),
            Err(e) => tracing::debug!(device_id, error = %e, "bad notification packet"),
        },
        other => tracing::trace!(device_id, kind = other, "unhandled packet type"),
    }
}

/// Track a posted, updated or cancelled notification and tell the UI.
/// The icon payload, if any, is not fetched yet.
fn handle_notification(shared: &Shared, device_id: &str, n: Notification) {
    if n.id.is_empty() {
        return;
    }
    let event = {
        let mut links = shared.links.lock().expect("lock");
        let Some(link) = links.get_mut(device_id) else {
            return;
        };
        if n.is_cancel() {
            link.notifications.retain(|x| x.id != n.id);
            CoreEvent::NotificationCancelled {
                device_id: device_id.into(),
                id: n.id,
            }
        } else {
            match link.notifications.iter_mut().find(|x| x.id == n.id) {
                Some(slot) => *slot = n.clone(),
                None => {
                    link.notifications.push(n.clone());
                    if link.notifications.len() > MAX_NOTIFICATIONS {
                        link.notifications.remove(0);
                    }
                }
            }
            CoreEvent::Notification {
                device_id: device_id.into(),
                notification: Box::new(n),
            }
        }
    };
    shared.emit(event);
}

async fn handle_pair(shared: &Arc<Shared>, device_id: &str, pair: Pair) {
    enum Then {
        Nothing,
        Reply(Pair),
        Emit(CoreEvent),
        PairedReply(Option<Pair>),
        StartTimeout(i64, CoreEvent),
    }

    let (then, tx) = {
        let mut links = shared.links.lock().expect("lock");
        let Some(link) = links.get_mut(device_id) else {
            return;
        };
        let tx = link.tx.clone();
        let then = match (pair.pair, link.pair) {
            // Peer re-sent a request while we consider it paired (it lost its
            // copy of our certificate). TLS already proved its pinned identity.
            (true, PairState::Paired) => Then::Reply(Pair {
                pair: true,
                timestamp: None,
            }),
            (true, PairState::RequestedByUs { .. }) => match shared.mark_paired(device_id, link) {
                Ok(()) => Then::PairedReply(None),
                Err(e) => {
                    tracing::warn!(device_id, error = %e, "could not save paired device");
                    link.pair = PairState::Unpaired;
                    Then::Nothing
                }
            },
            (true, PairState::Unpaired | PairState::RequestedByPeer { .. }) => {
                match pair.timestamp {
                    None => {
                        tracing::info!(device_id, "pair request without timestamp ignored");
                        Then::Nothing
                    }
                    Some(ts) if (now_secs() - ts).abs() > PAIR_CLOCK_TOLERANCE_SECS => {
                        tracing::info!(
                            device_id,
                            "pair request refused: clocks differ by over 30 minutes"
                        );
                        Then::Reply(Pair {
                            pair: false,
                            timestamp: None,
                        })
                    }
                    Some(ts) => match verification_code(&shared.me.cert, &link.cert, ts) {
                        Ok(code) => {
                            link.pair = PairState::RequestedByPeer { timestamp: ts };
                            Then::StartTimeout(
                                ts,
                                CoreEvent::PairRequested {
                                    device_id: device_id.into(),
                                    name: link.name(),
                                    code,
                                },
                            )
                        }
                        Err(e) => {
                            tracing::warn!(device_id, error = %e, "could not compute verification code");
                            Then::Nothing
                        }
                    },
                }
            }
            (false, PairState::Paired) => {
                link.pair = PairState::Unpaired;
                if let Err(e) = shared.trust.untrust(device_id) {
                    tracing::warn!(device_id, error = %e, "could not remove paired device");
                }
                Then::Emit(CoreEvent::Unpaired {
                    device_id: device_id.into(),
                })
            }
            (false, PairState::RequestedByUs { .. } | PairState::RequestedByPeer { .. }) => {
                link.pair = PairState::Unpaired;
                Then::Emit(CoreEvent::PairRejected {
                    device_id: device_id.into(),
                })
            }
            (false, PairState::Unpaired) => Then::Nothing,
        };
        (then, tx)
    };

    match then {
        Then::Nothing => {}
        Then::Reply(p) => {
            let _ = send(&tx, Packet::new(packet::PAIR, &p)).await;
        }
        Then::Emit(e) => shared.emit(e),
        Then::PairedReply(reply) => {
            if let Some(p) = reply {
                let _ = send(&tx, Packet::new(packet::PAIR, &p)).await;
            }
            tracing::info!(device_id, "paired");
            shared.emit(CoreEvent::Paired {
                device_id: device_id.into(),
            });
            shared.greet(&tx).await;
        }
        Then::StartTimeout(ts, event) => {
            shared.emit(event);
            spawn_pair_timeout(Arc::clone(shared), device_id.to_string(), ts);
        }
    }
}

/// Drop a pending request (either direction) that nobody answered in time.
fn spawn_pair_timeout(shared: Arc<Shared>, device_id: String, timestamp: i64) {
    // Hold only a weak reference while sleeping, so a stopped core is freed.
    let weak = Arc::downgrade(&shared);
    drop(shared);
    tokio::spawn(async move {
        tokio::time::sleep(PAIR_TIMEOUT).await;
        let Some(shared) = weak.upgrade() else { return };
        let timed_out = {
            let mut links = shared.links.lock().expect("lock");
            match links.get_mut(&device_id) {
                Some(l)
                    if matches!(l.pair,
                        PairState::RequestedByUs { timestamp: t } | PairState::RequestedByPeer { timestamp: t }
                        if t == timestamp) =>
                {
                    l.pair = PairState::Unpaired;
                    true
                }
                _ => false,
            }
        };
        if timed_out {
            shared.emit(CoreEvent::PairTimedOut { device_id });
        }
    });
}
