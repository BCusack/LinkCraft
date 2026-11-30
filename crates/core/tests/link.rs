//! Two cores talking over loopback: pairing, battery, reconnect after restart,
//! pinned-certificate rejection, and unpair.

use std::{
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    time::Duration,
};

use linkcraft_core::{
    Battery, Core, CoreConfig, CoreEvent, NetworkPolicy,
    cert::LocalIdentity,
    packet::{self, Packet},
};
use tokio::sync::broadcast::Receiver;

fn free_port() -> u16 {
    // Bind both TCP and UDP to make sure the port is free for either use.
    loop {
        let udp = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = udp.local_addr().unwrap().port();
        if std::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).is_ok() {
            return port;
        }
    }
}

struct Node {
    core: Core,
    events: Receiver<CoreEvent>,
    udp: u16,
}

async fn start(dir: &Path, name: &str, udp: u16, tcp: u16) -> Node {
    let mut config = CoreConfig::new(dir, name);
    config.udp_port = udp;
    config.tcp_ports = tcp..=tcp;
    config.network = NetworkPolicy::Any;
    let core = Core::start(config).await.unwrap();
    let events = core.subscribe();
    Node { core, events, udp }
}

async fn wait_for(
    events: &mut Receiver<CoreEvent>,
    what: &str,
    pred: impl Fn(&CoreEvent) -> bool,
) -> CoreEvent {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let e = events.recv().await.unwrap();
            if pred(&e) {
                return e;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

/// `a` announces itself to `b`; `b` connects back. Waits until both see the link.
async fn link(a: &mut Node, b: &mut Node) -> (bool, bool) {
    a.core
        .connect_to(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), b.udp))
        .await
        .unwrap();
    let a_id = a.core.device_id().to_string();
    let b_id = b.core.device_id().to_string();
    let ea = wait_for(
        &mut a.events,
        "a connected",
        |e| matches!(e, CoreEvent::DeviceConnected { device_id, .. } if *device_id == b_id),
    )
    .await;
    let eb = wait_for(
        &mut b.events,
        "b connected",
        |e| matches!(e, CoreEvent::DeviceConnected { device_id, .. } if *device_id == a_id),
    )
    .await;
    let paired = |e: CoreEvent| match e {
        CoreEvent::DeviceConnected { paired, .. } => paired,
        _ => unreachable!(),
    };
    (paired(ea), paired(eb))
}

async fn pair(a: &mut Node, b: &mut Node) {
    let b_id = b.core.device_id().to_string();
    let a_id = a.core.device_id().to_string();
    let code = a.core.request_pair(&b_id).await.unwrap();
    let CoreEvent::PairRequested {
        code: b_code, name, ..
    } = wait_for(&mut b.events, "pair request", |e| {
        matches!(e, CoreEvent::PairRequested { .. })
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(code, b_code, "both sides show the same verification code");
    assert_eq!(name, "Alpha PC");
    b.core.accept_pair(&a_id).await.unwrap();
    wait_for(
        &mut a.events,
        "a paired",
        |e| matches!(e, CoreEvent::Paired { device_id } if *device_id == b_id),
    )
    .await;
}

fn battery_packet(charge: i32) -> Packet {
    Packet::new(
        packet::BATTERY,
        &Battery {
            current_charge: charge,
            is_charging: true,
            threshold_event: None,
        },
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn pair_battery_restart_reconnect_and_unpair() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let ports = [free_port(), free_port(), free_port(), free_port()];
    let mut a = start(da.path(), "Alpha PC", ports[0], ports[1]).await;
    let mut b = start(db.path(), "Beta Phone", ports[2], ports[3]).await;
    let (a_id, b_id) = (
        a.core.device_id().to_string(),
        b.core.device_id().to_string(),
    );

    assert_eq!(link(&mut a, &mut b).await, (false, false));

    // Before pairing, non-pair packets are dropped.
    b.core.send_packet(&a_id, battery_packet(50)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(a.core.battery(&b_id), None);

    pair(&mut a, &mut b).await;
    b.core.send_packet(&a_id, battery_packet(76)).await.unwrap();
    let e = wait_for(&mut a.events, "battery", |e| {
        matches!(e, CoreEvent::Battery { .. })
    })
    .await;
    assert_eq!(
        e,
        CoreEvent::Battery {
            device_id: b_id.clone(),
            battery: Battery {
                current_charge: 76,
                is_charging: true,
                threshold_event: None
            }
        }
    );
    assert_eq!(a.core.battery(&b_id).unwrap().current_charge, 76);

    // Restart both: they reconnect already paired, no prompts.
    a.core.stop().await;
    b.core.stop().await;
    let mut a = start(da.path(), "Alpha PC", ports[0], ports[1]).await;
    let mut b = start(db.path(), "Beta Phone", ports[2], ports[3]).await;
    assert_eq!(a.core.device_id(), a_id);
    assert_eq!(link(&mut b, &mut a).await, (true, true));
    let listed = a.core.devices();
    assert!(
        listed
            .iter()
            .any(|d| d.device_id == b_id && d.paired && d.connected)
    );

    // Unpair from A removes trust on both sides.
    a.core.unpair(&b_id).await.unwrap();
    wait_for(
        &mut b.events,
        "b unpaired",
        |e| matches!(e, CoreEvent::Unpaired { device_id } if *device_id == a_id),
    )
    .await;
    assert!(a.core.devices().iter().all(|d| !d.paired));
    assert!(b.core.devices().iter().all(|d| !d.paired));
}

#[tokio::test(flavor = "multi_thread")]
async fn changed_certificate_on_paired_device_is_refused() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let ports = [free_port(), free_port(), free_port(), free_port()];
    let mut a = start(da.path(), "Alpha PC", ports[0], ports[1]).await;
    let mut b = start(db.path(), "Beta Phone", ports[2], ports[3]).await;
    let b_id = b.core.device_id().to_string();
    link(&mut a, &mut b).await;
    pair(&mut a, &mut b).await;
    a.core.stop().await;
    b.core.stop().await;

    // B comes back with the same device ID but a new key.
    LocalIdentity::create_with_id(db.path(), &b_id).unwrap();
    let mut a = start(da.path(), "Alpha PC", ports[0], ports[1]).await;
    let b = start(db.path(), "Beta Phone", ports[2], ports[3]).await;
    assert_eq!(b.core.device_id(), b_id);

    a.core
        .connect_to(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), b.udp))
        .await
        .unwrap();
    wait_for(
        &mut a.events,
        "mismatch",
        |e| matches!(e, CoreEvent::CertificateMismatch { device_id } if *device_id == b_id),
    )
    .await;
    assert!(!a.core.is_connected(&b_id));

    // After unpairing, the new certificate can pair again.
    a.core.unpair(&b_id).await.unwrap();
    let mut b = b;
    assert_eq!(link(&mut a, &mut b).await, (false, true));
}

#[tokio::test(flavor = "multi_thread")]
async fn rejected_pair_request() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut a = start(da.path(), "Alpha PC", free_port(), free_port()).await;
    let mut b = start(db.path(), "Beta Phone", free_port(), free_port()).await;
    let (a_id, b_id) = (
        a.core.device_id().to_string(),
        b.core.device_id().to_string(),
    );
    link(&mut a, &mut b).await;
    a.core.request_pair(&b_id).await.unwrap();
    wait_for(&mut b.events, "pair request", |e| {
        matches!(e, CoreEvent::PairRequested { .. })
    })
    .await;
    b.core.reject_pair(&a_id).await.unwrap();
    wait_for(&mut a.events, "rejected", |e| {
        matches!(e, CoreEvent::PairRejected { .. })
    })
    .await;
    assert!(a.core.devices().iter().all(|d| !d.paired));
}

fn notification(id: &str, title: &str) -> linkcraft_core::Notification {
    linkcraft_core::Notification {
        id: id.into(),
        app_name: Some("Example Chat".into()),
        title: Some(title.into()),
        text: Some("Hello".into()),
        silent: Some(false),
        request_reply_id: Some("00000000-0000-0000-0000-000000000001".into()),
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn notifications_post_update_cancel_and_dismiss() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut a = start(da.path(), "Alpha PC", free_port(), free_port()).await;
    let mut b = start(db.path(), "Beta Phone", free_port(), free_port()).await;
    let (a_id, b_id) = (
        a.core.device_id().to_string(),
        b.core.device_id().to_string(),
    );
    link(&mut a, &mut b).await;
    pair(&mut a, &mut b).await;

    let posted = |id: &'static str| move |e: &CoreEvent| matches!(e, CoreEvent::Notification { notification, .. } if notification.id == id);
    let cancelled = |want: &'static str| move |e: &CoreEvent| matches!(e, CoreEvent::NotificationCancelled { id, .. } if id == want);
    let send = |n: linkcraft_core::Notification| Packet::new(packet::NOTIFICATION, &n);

    // Post two, then update the first in place.
    b.core
        .send_packet(&a_id, send(notification("n1", "First")))
        .await
        .unwrap();
    wait_for(&mut a.events, "n1", posted("n1")).await;
    b.core
        .send_packet(&a_id, send(notification("n2", "Second")))
        .await
        .unwrap();
    wait_for(&mut a.events, "n2", posted("n2")).await;
    b.core
        .send_packet(&a_id, send(notification("n1", "First, edited")))
        .await
        .unwrap();
    wait_for(&mut a.events, "n1 update", posted("n1")).await;
    let open = a.core.notifications(&b_id);
    assert_eq!(open.len(), 2);
    assert_eq!(open[0].title.as_deref(), Some("First, edited"));

    // Closed on the phone.
    let cancel = linkcraft_core::Notification {
        id: "n2".into(),
        is_cancel: Some(true),
        ..Default::default()
    };
    b.core.send_packet(&a_id, send(cancel)).await.unwrap();
    wait_for(&mut a.events, "n2 cancelled", cancelled("n2")).await;
    assert_eq!(a.core.notifications(&b_id).len(), 1);

    // Dismissed on the PC; reply and action packets go out without error.
    a.core
        .reply_notification(&b_id, "00000000-0000-0000-0000-000000000001", "Hi")
        .await
        .unwrap();
    a.core
        .notification_action(&b_id, "n1", "Open")
        .await
        .unwrap();
    a.core.dismiss_notification(&b_id, "n1").await.unwrap();
    wait_for(&mut a.events, "n1 dismissed", cancelled("n1")).await;
    assert!(a.core.notifications(&b_id).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn clipboard_syncs_without_echo_and_newest_wins_on_connect() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let ports = [free_port(), free_port(), free_port(), free_port()];
    let mut a = start(da.path(), "Alpha PC", ports[0], ports[1]).await;
    let mut b = start(db.path(), "Beta Phone", ports[2], ports[3]).await;
    let (a_id, b_id) = (
        a.core.device_id().to_string(),
        b.core.device_id().to_string(),
    );
    link(&mut a, &mut b).await;
    pair(&mut a, &mut b).await;
    let received = |from: String| move |e: &CoreEvent| matches!(e, CoreEvent::ClipboardReceived { device_id } if *device_id == from);

    // A copies; B receives it, and setting the same text on B sends nothing back.
    assert!(a.core.set_clipboard("from A").await.unwrap());
    wait_for(&mut b.events, "b clipboard", received(a_id.clone())).await;
    assert_eq!(b.core.clipboard().as_deref(), Some("from A"));
    assert!(!b.core.set_clipboard("from A").await.unwrap());
    assert!(!a.core.set_clipboard("from A").await.unwrap());

    // Too large is refused.
    assert!(a.core.set_clipboard(&"x".repeat(300 * 1024)).await.is_err());

    // clipboard.connect: an older timestamp is ignored, a newer one wins.
    let connect = |content: &str, timestamp: i64| {
        Packet::new(
            packet::CLIPBOARD_CONNECT,
            &packet::ClipboardConnect {
                content: content.into(),
                timestamp,
            },
        )
    };
    b.core
        .send_packet(&a_id, connect("stale", 1))
        .await
        .unwrap();
    let future = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
        + 60_000;
    b.core
        .send_packet(&a_id, connect("newer", future))
        .await
        .unwrap();
    wait_for(&mut a.events, "a clipboard", received(b_id.clone())).await;
    assert_eq!(a.core.clipboard().as_deref(), Some("newer"));

    // On reconnect, A offers its clipboard and B (older) takes it.
    a.core.stop().await;
    b.core.stop().await;
    let mut a = start(da.path(), "Alpha PC", ports[0], ports[1]).await;
    let mut b = start(db.path(), "Beta Phone", ports[2], ports[3]).await;
    assert!(a.core.set_clipboard("before connect").await.unwrap());
    link(&mut a, &mut b).await;
    wait_for(&mut b.events, "b clipboard on connect", received(a_id)).await;
    assert_eq!(b.core.clipboard().as_deref(), Some("before connect"));
}
