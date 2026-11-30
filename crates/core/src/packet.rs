//! KDE Connect packets: the JSON envelope, newline framing, and typed bodies.
//!
//! Implemented from the KDE Connect protocol description
//! (kdeconnect-meta `protocol.md`). Bodies are parsed on demand so unknown
//! packet types pass through without failing the connection.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::Error;

/// Largest packet line we accept. Guards against a peer sending an endless line.
pub const MAX_PACKET_LEN: u64 = 1024 * 1024;

pub const IDENTITY: &str = "kdeconnect.identity";
pub const PAIR: &str = "kdeconnect.pair";
pub const BATTERY: &str = "kdeconnect.battery";
pub const BATTERY_REQUEST: &str = "kdeconnect.battery.request";
pub const NOTIFICATION: &str = "kdeconnect.notification";
pub const NOTIFICATION_REQUEST: &str = "kdeconnect.notification.request";
pub const NOTIFICATION_REPLY: &str = "kdeconnect.notification.reply";
pub const NOTIFICATION_ACTION: &str = "kdeconnect.notification.action";
pub const CLIPBOARD: &str = "kdeconnect.clipboard";
pub const CLIPBOARD_CONNECT: &str = "kdeconnect.clipboard.connect";

/// A packet as sent on the wire: `{"id":…,"type":…,"body":{…}}` plus a newline.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Packet {
    /// Deprecated by the protocol: written for compatibility, never read.
    #[serde(default, skip_deserializing)]
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub body: serde_json::Value,
    #[serde(
        rename = "payloadSize",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub payload_size: Option<i64>,
    #[serde(
        rename = "payloadTransferInfo",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub payload_transfer_info: Option<serde_json::Value>,
}

impl Packet {
    /// Build a packet from a typed body.
    pub fn new<B: Serialize>(kind: &str, body: &B) -> Self {
        Self {
            id: crate::now_millis(),
            kind: kind.to_string(),
            body: serde_json::to_value(body).expect("packet bodies always serialise"),
            payload_size: None,
            payload_transfer_info: None,
        }
    }

    /// Parse the body as `B`.
    pub fn body<B: DeserializeOwned>(&self) -> Result<B, Error> {
        serde_json::from_value(self.body.clone()).map_err(Error::InvalidPacket)
    }

    /// Parse one packet from a line (with or without the trailing newline).
    pub fn parse(line: &[u8]) -> Result<Self, Error> {
        serde_json::from_slice(line).map_err(Error::InvalidPacket)
    }

    /// Serialise to the wire format, including the trailing newline.
    pub fn to_line(&self) -> Vec<u8> {
        let mut out = serde_json::to_vec(self).expect("packets always serialise");
        out.push(b'\n');
        out
    }
}

/// Read one packet. Returns `Ok(None)` at a clean end of stream.
///
/// Blank lines are skipped. Unlike a fixed buffer, a packet split across
/// several reads is reassembled.
pub async fn read_packet<R: AsyncBufRead + Unpin>(reader: &mut R) -> Result<Option<Packet>, Error> {
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = (&mut *reader)
            .take(MAX_PACKET_LEN + 1)
            .read_until(b'\n', &mut line)
            .await?;
        if n == 0 {
            return Ok(None);
        }
        if line.last() != Some(&b'\n') {
            if n as u64 > MAX_PACKET_LEN {
                return Err(Error::PacketTooLarge);
            }
            // EOF in the middle of a packet.
            return Ok(None);
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        return Packet::parse(&line).map(Some);
    }
}

/// Write one packet and flush.
pub async fn write_packet<W: AsyncWrite + Unpin>(
    writer: &mut W,
    packet: &Packet,
) -> Result<(), Error> {
    writer.write_all(&packet.to_line()).await?;
    writer.flush().await?;
    Ok(())
}

/// `kdeconnect.identity` body. The same type covers the UDP broadcast, the
/// plain-text TCP identity, and the identity re-sent after TLS.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub device_id: String,
    pub protocol_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_type: Option<String>,
    #[serde(default)]
    pub incoming_capabilities: Vec<String>,
    #[serde(default)]
    pub outgoing_capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tcp_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_protocol_version: Option<u32>,
}

/// `kdeconnect.pair` body.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Pair {
    pub pair: bool,
    /// Seconds since the Unix epoch. Required on a pairing request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<i64>,
}

/// `kdeconnect.battery` body.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Battery {
    /// 0–100, or -1 for a device without a battery.
    pub current_charge: i32,
    pub is_charging: bool,
    /// 1 when the charge is below the device's own low-battery threshold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold_event: Option<i32>,
}

/// `kdeconnect.battery.request` body (deprecated by the protocol but still
/// answered by the Android app).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct BatteryRequest {
    pub request: bool,
}

/// `kdeconnect.notification` body: a phone notification was posted, updated
/// (same `id`), or closed (`is_cancel`, usually with only `id` set).
///
/// `Debug` hides the title, text and conversation so a stray `{:?}` never
/// logs message content.
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Notification {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_cancel: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_clearable: Option<bool>,
    /// Deprecated by the protocol in favour of `silent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only_once: Option<bool>,
    /// `true` for a notification that already existed (sent on connect),
    /// `false` for one the phone just received.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub silent: Option<bool>,
    /// Unix time in milliseconds, as a string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Group chat name, for conversation notifications.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_name: Option<String>,
    /// MD5 of the app icon; the icon itself comes as a payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<Vec<ConversationMessage>>,
    /// Action names; activate one with a `kdeconnect.notification.action`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actions: Option<Vec<String>>,
    /// Present on notifications that take an inline reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_reply_id: Option<String>,
}

impl Notification {
    pub fn is_cancel(&self) -> bool {
        self.is_cancel == Some(true)
    }

    pub fn can_reply(&self) -> bool {
        self.request_reply_id.is_some()
    }
}

impl std::fmt::Debug for Notification {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Notification")
            .field("id", &self.id)
            .field("app_name", &self.app_name)
            .field("is_cancel", &self.is_cancel)
            .field("silent", &self.silent)
            .field("can_reply", &self.can_reply())
            .field("actions", &self.actions.as_ref().map_or(0, Vec::len))
            .finish_non_exhaustive()
    }
}

/// One message in a conversation notification.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConversationMessage {
    pub sender: String,
    pub content: String,
}

impl std::fmt::Debug for ConversationMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ConversationMessage { .. }")
    }
}

/// `kdeconnect.notification.request` body. We send it with `cancel` to close
/// a notification on the phone. `request` (ask for all) is deprecated: the
/// phone sends its notifications on connect.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotificationRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<bool>,
}

/// `kdeconnect.notification.reply` body: an inline reply to a notification
/// with a `requestReplyId`. `Debug` hides the message.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NotificationReply {
    pub request_reply_id: String,
    pub message: String,
}

impl std::fmt::Debug for NotificationReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotificationReply")
            .field("request_reply_id", &self.request_reply_id)
            .finish_non_exhaustive()
    }
}

/// `kdeconnect.notification.action` body: press one of a notification's actions.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotificationAction {
    /// The notification ID.
    pub key: String,
    pub action: String,
}

/// `kdeconnect.clipboard` body: the sender's clipboard text changed.
/// `Debug` hides the content.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Clipboard {
    pub content: String,
}

impl std::fmt::Debug for Clipboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Clipboard { .. }")
    }
}

/// `kdeconnect.clipboard.connect` body: the sender's clipboard, sent once
/// when a device connects. The receiver ignores it if `timestamp` is 0 or
/// older than its own clipboard. `Debug` hides the content.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClipboardConnect {
    pub content: String,
    /// Unix time in milliseconds when the content was copied.
    pub timestamp: i64,
}

impl std::fmt::Debug for ClipboardConnect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClipboardConnect")
            .field("timestamp", &self.timestamp)
            .finish_non_exhaustive()
    }
}

/// Device IDs: 32–38 characters of `[a-zA-Z0-9_-]`. We accept `-` and `_` but
/// never generate them.
pub fn is_valid_device_id(id: &str) -> bool {
    (32..=38).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Clean a device name per the protocol: drop `"',;:.!?()[]<>`, trim, cap at
/// 32 characters. Falls back to `fallback` if nothing is left.
pub fn sanitize_device_name(name: &str, fallback: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| !"\"',;:.!?()[]<>".contains(*c) && !c.is_control())
        .collect();
    let cleaned: String = cleaned.trim().chars().take(32).collect();
    let cleaned = cleaned.trim().to_string();
    if cleaned.is_empty() {
        fallback.to_string()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(path: &str) -> Vec<u8> {
        let full = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/");
        std::fs::read(format!("{full}{path}")).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    /// Parse a fixture, check its type, and check that re-serialising the
    /// typed body gives back the same JSON body.
    fn roundtrip<B: Serialize + DeserializeOwned>(path: &str, kind: &str) -> B {
        let packet = Packet::parse(&fixture(path)).unwrap();
        assert_eq!(packet.kind, kind);
        let body: B = packet.body().unwrap();
        assert_eq!(serde_json::to_value(&body).unwrap(), packet.body, "{path}");
        let again = Packet::parse(&Packet::new(kind, &body).to_line()).unwrap();
        assert_eq!(again.body, packet.body);
        body
    }

    #[test]
    fn identity_udp() {
        let id: Identity = roundtrip("kdeconnect.identity/android-udp.json", IDENTITY);
        assert_eq!(id.protocol_version, 8);
        assert_eq!(id.tcp_port, Some(1716));
        assert!(is_valid_device_id(&id.device_id));
        assert!(
            id.incoming_capabilities
                .iter()
                .any(|c| c == BATTERY_REQUEST)
        );
    }

    #[test]
    fn identity_pre_tls() {
        let id: Identity = roundtrip("kdeconnect.identity/pre-tls.json", IDENTITY);
        assert_eq!(id.target_protocol_version, Some(8));
        assert!(id.target_device_id.is_some());
    }

    #[test]
    fn pair_request_and_reject() {
        let req: Pair = roundtrip("kdeconnect.pair/request.json", PAIR);
        assert!(req.pair);
        assert!(req.timestamp.is_some());
        let reject: Pair = roundtrip("kdeconnect.pair/reject.json", PAIR);
        assert!(!reject.pair);
        assert_eq!(reject.timestamp, None);
    }

    #[test]
    fn battery() {
        let b: Battery = roundtrip("kdeconnect.battery/charging.json", BATTERY);
        assert_eq!(b.current_charge, 76);
        assert!(b.is_charging);
        let low: Battery = roundtrip("kdeconnect.battery/low.json", BATTERY);
        assert_eq!(low.threshold_event, Some(1));
    }

    #[test]
    fn battery_request() {
        let r: BatteryRequest =
            roundtrip("kdeconnect.battery.request/request.json", BATTERY_REQUEST);
        assert!(r.request);
    }

    #[test]
    fn notification_full() {
        let n: Notification = roundtrip("kdeconnect.notification/full.json", NOTIFICATION);
        assert!(!n.is_cancel());
        assert!(n.can_reply());
        assert_eq!(n.silent, Some(false));
        assert_eq!(n.actions.as_deref().map(<[String]>::len), Some(2));
        assert!(n.payload_hash.is_some());
    }

    #[test]
    fn notification_conversation() {
        let n: Notification = roundtrip("kdeconnect.notification/conversation.json", NOTIFICATION);
        assert_eq!(n.conversation.as_ref().map(Vec::len), Some(2));
        assert!(n.group_name.is_some());
    }

    #[test]
    fn notification_cancel() {
        let n: Notification = roundtrip("kdeconnect.notification/cancel.json", NOTIFICATION);
        assert!(n.is_cancel());
        assert_eq!(n.title, None);
    }

    #[test]
    fn notification_request_cancel() {
        let r: NotificationRequest = roundtrip(
            "kdeconnect.notification.request/cancel.json",
            NOTIFICATION_REQUEST,
        );
        assert!(r.cancel.is_some());
        assert_eq!(r.request, None);
    }

    #[test]
    fn notification_reply() {
        let r: NotificationReply = roundtrip(
            "kdeconnect.notification.reply/reply.json",
            NOTIFICATION_REPLY,
        );
        assert!(!r.message.is_empty());
    }

    #[test]
    fn notification_action() {
        let a: NotificationAction = roundtrip(
            "kdeconnect.notification.action/open.json",
            NOTIFICATION_ACTION,
        );
        assert_eq!(a.action, "Open");
    }

    #[test]
    fn notification_debug_hides_content() {
        let n: Notification = Packet::parse(&fixture("kdeconnect.notification/conversation.json"))
            .unwrap()
            .body()
            .unwrap();
        let shown = format!("{n:?}");
        for secret in [
            n.title.as_deref().unwrap(),
            n.text.as_deref().unwrap(),
            n.ticker.as_deref().unwrap(),
            n.group_name.as_deref().unwrap(),
            &n.conversation.as_ref().unwrap()[0].content,
        ] {
            assert!(!shown.contains(secret), "Debug shows {secret:?}");
        }
        let reply = NotificationReply {
            request_reply_id: "r".into(),
            message: "Secret reply".into(),
        };
        assert!(!format!("{reply:?}").contains("Secret"));
    }

    #[test]
    fn clipboard() {
        let c: Clipboard = roundtrip("kdeconnect.clipboard/text.json", CLIPBOARD);
        assert_eq!(c.content, "Copied text");
        assert!(!format!("{c:?}").contains("Copied"));
    }

    #[test]
    fn clipboard_connect() {
        let c: ClipboardConnect =
            roundtrip("kdeconnect.clipboard.connect/text.json", CLIPBOARD_CONNECT);
        assert_eq!(c.timestamp, 1_764_500_000_000);
        assert!(!format!("{c:?}").contains("Copied"));
    }

    #[test]
    fn id_is_ignored_when_reading() {
        let p =
            Packet::parse(br#"{"id":"1700000000000","type":"kdeconnect.ping","body":{}}"#).unwrap();
        assert_eq!(p.id, 0);
        assert_eq!(p.kind, "kdeconnect.ping");
    }

    #[test]
    fn unknown_fields_and_types_pass_through() {
        let p =
            Packet::parse(br#"{"id":1,"type":"kdeconnect.future","body":{"x":1},"extra":true}"#)
                .unwrap();
        assert_eq!(p.body["x"], 1);
    }

    #[tokio::test]
    async fn reads_packets_split_across_reads_and_skips_blank_lines() {
        let a = Packet::new(
            PAIR,
            &Pair {
                pair: true,
                timestamp: Some(1),
            },
        );
        let b = Packet::new(BATTERY_REQUEST, &BatteryRequest { request: true });
        let mut wire = b"\n".to_vec();
        wire.extend(a.to_line());
        wire.extend(b.to_line());
        // Feed the bytes in 3-byte chunks to force partial reads.
        let (mut client, server) = tokio::io::duplex(3);
        let writer = tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            for chunk in wire.chunks(3) {
                client.write_all(chunk).await.unwrap();
            }
        });
        let mut reader = tokio::io::BufReader::new(server);
        assert_eq!(read_packet(&mut reader).await.unwrap().unwrap().kind, PAIR);
        assert_eq!(
            read_packet(&mut reader).await.unwrap().unwrap().kind,
            BATTERY_REQUEST
        );
        writer.await.unwrap();
        assert!(read_packet(&mut reader).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn rejects_oversized_packets() {
        let big = vec![b'a'; MAX_PACKET_LEN as usize + 10];
        let mut reader = tokio::io::BufReader::new(&big[..]);
        assert!(matches!(
            read_packet(&mut reader).await,
            Err(Error::PacketTooLarge)
        ));
    }

    #[test]
    fn device_ids() {
        assert!(is_valid_device_id("0123456789abcdef0123456789abcdef"));
        assert!(is_valid_device_id("0123456789abcdef_0123456789abcdef"));
        assert!(!is_valid_device_id("short"));
        assert!(!is_valid_device_id("0123456789abcdef0123456789abcde!"));
    }

    #[test]
    fn device_names() {
        assert_eq!(
            sanitize_device_name("Bob's PC (home)", "PC"),
            "Bobs PC home"
        );
        assert_eq!(sanitize_device_name("...", "PC"), "PC");
        assert_eq!(sanitize_device_name(&"x".repeat(40), "PC").len(), 32);
    }
}
