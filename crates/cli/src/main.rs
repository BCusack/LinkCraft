//! LinkCraft debug CLI. Runs the core in-process, without the UI.

use std::{io::Write, net::IpAddr, path::PathBuf, time::Duration};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use linkcraft_core::{Battery, Core, CoreConfig, CoreEvent, Notification};
use tokio::{sync::broadcast::error::RecvError, time::Instant};

#[derive(Parser)]
#[command(name = "linkcraft-cli", version, about = "LinkCraft debug CLI")]
struct Cli {
    /// Data folder (certificate and paired devices). Defaults to the per-user app data folder.
    #[arg(long, global = true, env = "LINKCRAFT_DATA_DIR")]
    data_dir: Option<PathBuf>,

    /// Name shown on the phone. Defaults to the computer name.
    #[arg(long, global = true)]
    name: Option<String>,

    /// Log every packet in full (includes personal data such as notification text).
    #[arg(long, global = true)]
    packet_log: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print versions, this device's ID and the data folder.
    Info,
    /// List paired devices and any found on the network.
    Devices {
        /// Seconds to listen for devices.
        #[arg(long, default_value_t = 3)]
        scan: u64,
    },
    /// Pair with a phone. Run it, then accept on the phone (or start pairing from the phone).
    Pair {
        /// Phone IP, for networks that block broadcasts.
        #[arg(long)]
        ip: Option<IpAddr>,
        /// Only pair with this device ID.
        #[arg(long)]
        device: Option<String>,
        /// Seconds to wait.
        #[arg(long, default_value_t = 60)]
        timeout: u64,
    },
    /// Print a paired phone's battery level.
    Battery {
        /// Phone IP, for networks that block broadcasts.
        #[arg(long)]
        ip: Option<IpAddr>,
        /// Device ID (defaults to the first paired device that connects).
        #[arg(long)]
        device: Option<String>,
        /// Seconds to wait.
        #[arg(long, default_value_t = 30)]
        timeout: u64,
    },
    /// Show phone notifications as they arrive (prints their text). Ctrl+C to stop.
    Notifications {
        #[command(flatten)]
        target: Target,
        /// Seconds to run (default: until Ctrl+C).
        #[arg(long)]
        timeout: Option<u64>,
    },
    /// Reply to a notification, using the reply ID that `notifications` shows.
    Reply {
        reply_id: String,
        message: String,
        #[command(flatten)]
        target: Target,
    },
    /// Close a notification on the phone.
    Dismiss {
        id: String,
        #[command(flatten)]
        target: Target,
    },
    /// Press a notification action, e.g. "Mark as read".
    Action {
        id: String,
        action: String,
        #[command(flatten)]
        target: Target,
    },
    /// Sync the clipboard with the phone (Windows): copies here go to the phone, and text the phone sends lands in the clipboard.
    Clipboard {
        #[command(flatten)]
        target: Target,
        /// Seconds to run (default: until Ctrl+C).
        #[arg(long)]
        timeout: Option<u64>,
    },
    /// Unpair a device here, and on the phone too if it connects in time.
    Unpair {
        device: String,
        /// Seconds to wait for the phone to connect.
        #[arg(long, default_value_t = 5)]
        wait: u64,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    init_logging(cli.packet_log);

    let data_dir = match cli.data_dir {
        Some(d) => d,
        None => {
            CoreConfig::default_data_dir().context("no per-user data folder; pass --data-dir")?
        }
    };
    let name = cli.name.unwrap_or_else(computer_name);

    if let Command::Info = cli.command {
        let id = linkcraft_core::cert::LocalIdentity::load_or_create(&data_dir)?;
        println!("linkcraft-core {}", linkcraft_core::version());
        println!("KDE Connect protocol v{}", linkcraft_core::PROTOCOL_VERSION);
        println!("Device ID: {}", id.device_id);
        println!("Data folder: {}", data_dir.display());
        return Ok(());
    }

    let mut config = CoreConfig::new(&data_dir, &name);
    config.packet_log = cli.packet_log;
    config.system_clipboard = matches!(cli.command, Command::Clipboard { .. });
    let core = Core::start(config).await.context("starting the core")?;
    eprintln!(
        "Running as \"{}\" ({}), TCP port {}",
        core.device_name(),
        core.device_id(),
        core.tcp_port()
    );

    match cli.command {
        Command::Info => unreachable!(),
        Command::Devices { scan } => devices(&core, scan).await,
        Command::Pair {
            ip,
            device,
            timeout,
        } => pair(&core, ip, device, timeout).await,
        Command::Battery {
            ip,
            device,
            timeout,
        } => battery(&core, ip, device, timeout).await,
        Command::Unpair { device, wait } => unpair(&core, &device, wait).await,
        Command::Clipboard { target, timeout } => clipboard(&core, &target, timeout).await,
        Command::Notifications { target, timeout } => notifications(&core, &target, timeout).await,
        Command::Reply {
            reply_id,
            message,
            target,
        } => {
            let device = connect_paired(&core, &target).await?;
            core.reply_notification(&device, &reply_id, &message)
                .await?;
            settle().await;
            println!("Reply sent.");
            Ok(())
        }
        Command::Dismiss { id, target } => {
            let device = connect_paired(&core, &target).await?;
            core.dismiss_notification(&device, &id).await?;
            settle().await;
            println!("Dismissed.");
            Ok(())
        }
        Command::Action { id, action, target } => {
            let device = connect_paired(&core, &target).await?;
            core.notification_action(&device, &id, &action).await?;
            settle().await;
            println!("Action sent.");
            Ok(())
        }
    }
}

/// Which phone to talk to.
#[derive(clap::Args)]
struct Target {
    /// Phone IP, for networks that block broadcasts.
    #[arg(long)]
    ip: Option<IpAddr>,
    /// Device ID (defaults to the first paired device that connects).
    #[arg(long)]
    device: Option<String>,
    /// Seconds to wait for the phone to connect.
    #[arg(long, default_value_t = 30)]
    wait: u64,
}

/// Wait for a paired device to connect; returns its ID.
async fn connect_paired(core: &Core, target: &Target) -> Result<String> {
    let mut events = core.subscribe();
    if let Some(ip) = target.ip {
        core.connect_to_ip(ip).await?;
    }
    let deadline = Instant::now() + Duration::from_secs(target.wait);
    while let Some(event) = next_event(&mut events, deadline).await? {
        match event {
            CoreEvent::DeviceConnected {
                device_id,
                paired: true,
                ..
            } if wanted(&target.device, &device_id) => return Ok(device_id),
            CoreEvent::DeviceConnected {
                device_id,
                name,
                paired: false,
            } if wanted(&target.device, &device_id) => {
                eprintln!(
                    "\"{name}\" connected but is not paired. Run `linkcraft-cli pair` first."
                );
            }
            CoreEvent::CertificateMismatch { device_id } if wanted(&target.device, &device_id) => {
                bail!("{device_id} presented a different certificate; unpair and pair again")
            }
            _ => {}
        }
    }
    bail!(
        "no paired phone connected within {}s. Is it on the same Wi-Fi?",
        target.wait
    )
}

/// Give the link a moment to deliver the last packet before the core stops.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(300)).await;
}

async fn clipboard(core: &Core, target: &Target, timeout: Option<u64>) -> Result<()> {
    let mut events = core.subscribe();
    let device = connect_paired(core, target).await?;
    eprintln!("Connected. Syncing the clipboard (text only; Ctrl+C to stop)…");
    let deadline = Instant::now() + Duration::from_secs(timeout.unwrap_or(u64::MAX / 4));
    while let Some(event) = next_event(&mut events, deadline).await? {
        match event {
            CoreEvent::ClipboardReceived { device_id } if device_id == device => {
                let chars = core.clipboard().map_or(0, |c| c.chars().count());
                println!("Received {chars} characters from the phone.");
            }
            CoreEvent::DeviceDisconnected { device_id } if device_id == device => {
                bail!("the phone disconnected")
            }
            _ => {}
        }
    }
    Ok(())
}

async fn notifications(core: &Core, target: &Target, timeout: Option<u64>) -> Result<()> {
    let mut events = core.subscribe();
    let device = connect_paired(core, target).await?;
    eprintln!("Connected. Waiting for notifications (Ctrl+C to stop)…");
    let deadline = Instant::now() + Duration::from_secs(timeout.unwrap_or(u64::MAX / 4));
    while let Some(event) = next_event(&mut events, deadline).await? {
        match event {
            CoreEvent::Notification {
                device_id,
                notification: n,
            } if device_id == device => println!("{}", notification_text(&n, now_millis())),
            CoreEvent::NotificationCancelled { device_id, id } if device_id == device => {
                println!("closed  {id}");
            }
            CoreEvent::DeviceDisconnected { device_id } if device_id == device => {
                bail!("the phone disconnected")
            }
            _ => {}
        }
    }
    Ok(())
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// One notification as text. New ones show how long they took to arrive
/// (phone clock to PC clock, so it is only as good as the clocks' sync).
fn notification_text(n: &Notification, now_ms: i64) -> String {
    let field = |v: &Option<String>| v.clone().unwrap_or_default();
    let delay = match (
        n.silent,
        n.time.as_deref().and_then(|t| t.parse::<i64>().ok()),
    ) {
        (Some(true), _) => " (already open)".to_string(),
        (_, Some(t)) => format!(" (+{:.1}s)", (now_ms - t) as f64 / 1000.0),
        _ => String::new(),
    };
    let mut out = format!(
        "[{}] {}: {}{delay}\n  id: {}",
        field(&n.app_name),
        field(&n.title),
        field(&n.text),
        n.id
    );
    if let Some(r) = &n.request_reply_id {
        out.push_str(&format!("\n  reply id: {r}"));
    }
    if let Some(a) = n.actions.as_ref().filter(|a| !a.is_empty()) {
        out.push_str(&format!("\n  actions: {}", a.join(", ")));
    }
    out
}

fn init_logging(packet_log: bool) {
    let default = if packet_log {
        "warn,linkcraft::packets=debug"
    } else {
        "warn"
    };
    let filter = tracing_subscriber::EnvFilter::try_from_env("LINKCRAFT_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(default));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
}

fn computer_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "LinkCraft PC".into())
}

/// Receive the next event, or `None` once `deadline` passes.
async fn next_event(
    events: &mut tokio::sync::broadcast::Receiver<CoreEvent>,
    deadline: Instant,
) -> Result<Option<CoreEvent>> {
    loop {
        match tokio::time::timeout_at(deadline, events.recv()).await {
            Err(_) => return Ok(None),
            Ok(Ok(e)) => return Ok(Some(e)),
            Ok(Err(RecvError::Lagged(_))) => continue,
            Ok(Err(RecvError::Closed)) => bail!("core stopped"),
        }
    }
}

fn wanted(filter: &Option<String>, device_id: &str) -> bool {
    filter.as_deref().is_none_or(|d| d == device_id)
}

async fn devices(core: &Core, scan: u64) -> Result<()> {
    tokio::time::sleep(Duration::from_secs(scan)).await;
    let list = core.devices();
    if list.is_empty() {
        println!("No devices found.");
    }
    for d in list {
        let state = match (d.paired, d.connected) {
            (true, true) => "paired, connected",
            (true, false) => "paired, not connected",
            (false, _) => "not paired",
        };
        let battery = d
            .battery
            .map(|b| format!(", {}", battery_text(&b)))
            .unwrap_or_default();
        println!("{}  {}  ({state}{battery})", d.device_id, d.name);
    }
    Ok(())
}

async fn pair(core: &Core, ip: Option<IpAddr>, device: Option<String>, timeout: u64) -> Result<()> {
    let mut events = core.subscribe();
    if let Some(ip) = ip {
        core.connect_to_ip(ip).await?;
    }
    eprintln!("Waiting for a phone… (open KDE Connect on the phone, same Wi-Fi)");
    let deadline = Instant::now() + Duration::from_secs(timeout);
    while let Some(event) = next_event(&mut events, deadline).await? {
        match event {
            CoreEvent::DeviceConnected {
                device_id,
                name,
                paired,
            } if wanted(&device, &device_id) => {
                if paired {
                    println!("Already paired with \"{name}\" ({device_id}).");
                    return Ok(());
                }
                let code = core.request_pair(&device_id).await?;
                println!("Pair request sent to \"{name}\". Accept it on the phone.");
                println!("Check the phone shows this code: {code}");
            }
            CoreEvent::PairRequested {
                device_id,
                name,
                code,
            } if wanted(&device, &device_id) => {
                let question = format!("\"{name}\" wants to pair. Code: {code}. Accept? [y/N] ");
                if ask(question).await? {
                    core.accept_pair(&device_id).await?;
                } else {
                    core.reject_pair(&device_id).await?;
                    bail!("pairing refused");
                }
            }
            CoreEvent::Paired { device_id } if wanted(&device, &device_id) => {
                println!("Paired with {device_id}.");
                return Ok(());
            }
            CoreEvent::PairRejected { device_id } if wanted(&device, &device_id) => {
                bail!("the phone refused pairing")
            }
            CoreEvent::PairTimedOut { device_id } if wanted(&device, &device_id) => {
                bail!("nobody answered the pair request in time")
            }
            CoreEvent::CertificateMismatch { device_id } if wanted(&device, &device_id) => {
                bail!(
                    "{device_id} is paired but presented a different certificate. \
                     Run `linkcraft-cli unpair {device_id}`, unpair on the phone, then pair again."
                )
            }
            _ => {}
        }
    }
    bail!("no phone found within {timeout}s. Check both are on the same private Wi-Fi, or use --ip")
}

async fn battery(
    core: &Core,
    ip: Option<IpAddr>,
    device: Option<String>,
    timeout: u64,
) -> Result<()> {
    let mut events = core.subscribe();
    if let Some(ip) = ip {
        core.connect_to_ip(ip).await?;
    }
    let deadline = Instant::now() + Duration::from_secs(timeout);
    while let Some(event) = next_event(&mut events, deadline).await? {
        match event {
            CoreEvent::Battery { device_id, battery } if wanted(&device, &device_id) => {
                let name = core
                    .devices()
                    .into_iter()
                    .find(|d| d.device_id == device_id)
                    .map_or(device_id, |d| d.name);
                println!("{name}: {}", battery_text(&battery));
                return Ok(());
            }
            CoreEvent::DeviceConnected {
                device_id,
                name,
                paired: false,
            } if wanted(&device, &device_id) => {
                eprintln!(
                    "\"{name}\" connected but is not paired. Run `linkcraft-cli pair` first."
                );
            }
            CoreEvent::CertificateMismatch { device_id } if wanted(&device, &device_id) => {
                bail!("{device_id} presented a different certificate; unpair and pair again")
            }
            _ => {}
        }
    }
    bail!("no battery report within {timeout}s. Is a paired phone on the same Wi-Fi?")
}

async fn unpair(core: &Core, device_id: &str, wait: u64) -> Result<()> {
    let mut events = core.subscribe();
    let deadline = Instant::now() + Duration::from_secs(wait);
    while !core.is_connected(device_id) {
        match next_event(&mut events, deadline).await? {
            Some(_) => {}
            None => break,
        }
    }
    let connected = core.is_connected(device_id);
    core.unpair(device_id).await?;
    if connected {
        // Give the link a moment to deliver the unpair packet.
        tokio::time::sleep(Duration::from_millis(300)).await;
        println!("Unpaired {device_id} here and on the phone.");
    } else {
        println!(
            "Unpaired {device_id} here. The phone was not connected: unpair LinkCraft on the phone too."
        );
    }
    Ok(())
}

fn battery_text(b: &Battery) -> String {
    if b.current_charge < 0 {
        return "no battery".into();
    }
    let charging = if b.is_charging { ", charging" } else { "" };
    let low = if b.threshold_event == Some(1) {
        ", low"
    } else {
        ""
    };
    format!("{}%{charging}{low}", b.current_charge)
}

async fn ask(question: String) -> Result<bool> {
    tokio::task::spawn_blocking(move || {
        print!("{question}");
        std::io::stdout().flush()?;
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        Ok(matches!(line.trim(), "y" | "Y" | "yes"))
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn battery_text_formats() {
        let b = |c, ch, t| Battery {
            current_charge: c,
            is_charging: ch,
            threshold_event: t,
        };
        assert_eq!(battery_text(&b(76, true, None)), "76%, charging");
        assert_eq!(battery_text(&b(14, false, Some(1))), "14%, low");
        assert_eq!(battery_text(&b(-1, false, None)), "no battery");
    }

    #[test]
    fn notification_text_formats() {
        let n = Notification {
            id: "n1".into(),
            app_name: Some("Example Chat".into()),
            title: Some("Test Contact".into()),
            text: Some("Hello".into()),
            time: Some("1000".into()),
            silent: Some(false),
            request_reply_id: Some("r1".into()),
            actions: Some(vec!["Open".into()]),
            ..Default::default()
        };
        assert_eq!(
            notification_text(&n, 1500),
            "[Example Chat] Test Contact: Hello (+0.5s)\n  id: n1\n  reply id: r1\n  actions: Open"
        );
        let old = Notification {
            silent: Some(true),
            request_reply_id: None,
            actions: None,
            ..n
        };
        assert_eq!(
            notification_text(&old, 1500),
            "[Example Chat] Test Contact: Hello (already open)\n  id: n1"
        );
    }
}
