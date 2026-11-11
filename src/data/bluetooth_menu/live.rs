//! BlueZ on the system bus (`BluezBackend`): one `GetManagedObjects` per read, the calls of the page, and the pairing agent
//! at `/org/sky_desktop/BluetoothAgent` (capability `DisplayYesNo`, registered as the default agent every time BlueZ appears).

use std::collections::HashMap;
use std::sync::mpsc;

use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

use super::{Answer, BLOCKED, BtAction, BtBus, BtData, BtDevice, BtEvent, BtPrompt, DeviceMethod, ReplyFn, answer_channel};
use crate::log;

const BLUEZ: &str = "org.bluez";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const AGENT_MANAGER: &str = "org.bluez.AgentManager1";
const AGENT_PATH: &str = "/org/sky_desktop/BluetoothAgent";
type Managed = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

pub struct SystemBluez {
    connection: Connection,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn text(props: &HashMap<String, OwnedValue>, key: &str) -> String {
    props.get(key).and_then(|v| v.try_clone().ok()).and_then(|v| String::try_from(v).ok()).unwrap_or_default()
}

fn flag(props: &HashMap<String, OwnedValue>, key: &str) -> bool {
    props.get(key).and_then(|v| v.try_clone().ok()).and_then(|v| bool::try_from(v).ok()).unwrap_or(false)
}

/// Run a privileged helper without a password prompt (`sudo -n`); the error is its stderr.
fn sudo(argv: &[&str]) -> Result<(), String> {
    let out = std::process::Command::new("sudo").arg("-n").args(argv).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).output().map_err(err)?;
    if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
}

impl SystemBluez {
    /// The system bus, socket first (`dbus::connect`), with a method timeout long enough for a pairing (`Pair`: 120 s).
    pub fn connect() -> Result<SystemBluez, String> {
        let address = zbus::Address::system().map_err(err)?;
        Ok(SystemBluez { connection: crate::dbus::connect_with_timeout(&address, std::time::Duration::from_secs(120)).map_err(err)? })
    }

    fn proxy<'a>(&'a self, path: &'a str, interface: &'a str) -> Result<Proxy<'a>, String> {
        Proxy::new(&self.connection, BLUEZ, path, interface).map_err(err)
    }

    fn set(&self, path: &str, interface: &str, property: &str, on: bool) -> Result<(), String> {
        self.proxy(path, PROPERTIES)?.call("Set", &(interface, property, Value::from(on))).map_err(err)
    }
}

/// `_agent_ready`: register the agent and ask for the default role (without it another agent may get the requests).
fn register_agent(connection: &Connection, events: &mpsc::Sender<BtEvent>) {
    let registered = (|| -> Result<(), String> {
        let manager = Proxy::new(connection, BLUEZ, "/org/bluez", AGENT_MANAGER).map_err(err)?;
        let path = ObjectPath::try_from(AGENT_PATH).map_err(err)?;
        let _: () = manager.call("RegisterAgent", &(&path, "DisplayYesNo")).map_err(err)?;
        if let Err(e) = manager.call::<_, _, ()>("RequestDefaultAgent", &(&path,)) {
            log::warn("bluetooth-menu", &[("state", "default-agent-refused"), ("error", &e.to_string())]);
        }
        Ok(())
    })();
    if let Err(e) = &registered {
        log::warn("bluetooth-menu", &[("state", "agent-not-registered"), ("error", e)]);
    }
    let _ = events.send(BtEvent::Agent(registered.is_ok()));
}

struct Agent {
    events: mpsc::Sender<BtEvent>,
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum AgentError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Rejected(String),
    Canceled(String),
}

impl Agent {
    /// Put the question on the menu's line and wait for the user (or for the question to be withdrawn).
    async fn ask(&self, prompt: BtPrompt) -> Result<String, AgentError> {
        let (tx, rx) = answer_channel();
        let reply: ReplyFn = Box::new(move |answer| tx.send(answer));
        if self.events.send(BtEvent::Prompt(prompt, Some(reply))).is_err() {
            return Err(AgentError::Rejected("The menu is gone".into()));
        }
        match rx.await {
            Some(Answer::Accept(text)) => Ok(text),
            Some(Answer::Reject) => Err(AgentError::Rejected("Pairing canceled".into())),
            Some(Answer::Replaced) | None => Err(AgentError::Canceled("Pairing request replaced".into())),
        }
    }

    fn show(&self, prompt: BtPrompt) {
        let _ = self.events.send(BtEvent::Prompt(prompt, None));
    }
}

#[zbus::interface(name = "org.bluez.Agent1")]
impl Agent {
    fn release(&self) {
        let _ = self.events.send(BtEvent::Agent(false));
        let _ = self.events.send(BtEvent::PromptGone);
    }

    fn cancel(&self) {
        let _ = self.events.send(BtEvent::PromptGone);
    }

    async fn request_pin_code(&self, _device: OwnedObjectPath) -> Result<String, AgentError> {
        self.ask(BtPrompt::EnterPin).await
    }

    fn display_pin_code(&self, _device: OwnedObjectPath, pincode: String) {
        self.show(BtPrompt::Pin(pincode));
    }

    async fn request_passkey(&self, _device: OwnedObjectPath) -> Result<u32, AgentError> {
        self.ask(BtPrompt::EnterPasskey).await?.trim().parse().map_err(|_| AgentError::Rejected("Invalid passkey".into()))
    }

    fn display_passkey(&self, _device: OwnedObjectPath, passkey: u32, _entered: u16) {
        self.show(BtPrompt::Passkey(passkey));
    }

    async fn request_confirmation(&self, _device: OwnedObjectPath, passkey: u32) -> Result<(), AgentError> {
        self.ask(BtPrompt::Confirm(passkey)).await.map(|_| ())
    }

    async fn request_authorization(&self, _device: OwnedObjectPath) -> Result<(), AgentError> {
        self.ask(BtPrompt::Allow).await.map(|_| ())
    }

    async fn authorize_service(&self, _device: OwnedObjectPath, _uuid: String) -> Result<(), AgentError> {
        self.ask(BtPrompt::Allow).await.map(|_| ())
    }
}

impl BtBus for SystemBluez {
    fn read(&self) -> BtData {
        let objects: Managed = match self.proxy("/", OBJECT_MANAGER).and_then(|p| p.call("GetManagedObjects", &()).map_err(err)) {
            Ok(objects) => objects,
            Err(_) => return BtData::default(),
        };
        let mut data = BtData { available: true, ..BtData::default() };
        let mut paths: Vec<&OwnedObjectPath> = objects.keys().collect();
        paths.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        for path in paths {
            let interfaces = &objects[path];
            if let (Some(props), None) = (interfaces.get(ADAPTER), &data.adapter) {
                data.adapter = Some(path.to_string());
                data.powered = flag(props, "Powered");
                data.discovering = flag(props, "Discovering");
            }
            if let Some(props) = interfaces.get(DEVICE) {
                let name = ["Alias", "Name", "Address"].into_iter().map(|key| text(props, key)).find(|s| !s.is_empty()).unwrap_or_default();
                let icon = Some(text(props, "Icon")).filter(|s| !s.is_empty()).unwrap_or_else(|| "bluetooth-symbolic".to_string());
                data.devices.push(BtDevice { path: path.to_string(), name, icon, paired: flag(props, "Paired"), connected: flag(props, "Connected") });
            }
        }
        data
    }

    fn action(&self, action: BtAction) -> Result<(), String> {
        match action {
            BtAction::Unblock => sudo(&["rfkill", "unblock", "bluetooth"]).map_err(|_| BLOCKED.to_string()),
            BtAction::StartService => sudo(&["systemctl", "start", "bluetooth"]),
            BtAction::SetPower { adapter, on } => self.set(&adapter, ADAPTER, "Powered", on),
            BtAction::StartDiscovery { adapter } => self.proxy(&adapter, ADAPTER)?.call("StartDiscovery", &()).map_err(err),
            BtAction::StopDiscovery { adapter } => self.proxy(&adapter, ADAPTER)?.call("StopDiscovery", &()).map_err(err),
            BtAction::Device { path, method } => {
                let name = match method {
                    DeviceMethod::Pair => "Pair",
                    DeviceMethod::Connect => "Connect",
                    DeviceMethod::Disconnect => "Disconnect",
                };
                self.proxy(&path, DEVICE)?.call(name, &()).map_err(err)
            }
            BtAction::Trust { path } => self.set(&path, DEVICE, "Trusted", true),
            BtAction::Forget { adapter, path } => {
                let device = ObjectPath::try_from(path.as_str()).map_err(err)?;
                self.proxy(&adapter, ADAPTER)?.call("RemoveDevice", &(&device,)).map_err(err)
            }
        }
    }

    fn subscribe(&self, events: mpsc::Sender<BtEvent>) -> Result<(), String> {
        self.connection.object_server().at(AGENT_PATH, Agent { events: events.clone() }).map_err(err)?;
        register_agent(&self.connection, &events);
        // `Gio.bus_watch_name`: BlueZ appearing registers the agent again, BlueZ vanishing ends an open question
        let owner = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).sender("org.freedesktop.DBus").map_err(err)?.member("NameOwnerChanged").map_err(err)?.arg(0, BLUEZ).map_err(err)?.build();
        let (connection, owner_events) = (self.connection.clone(), events.clone());
        std::thread::spawn(move || {
            let Ok(stream) = MessageIterator::for_match_rule(owner, &connection, Some(8)) else { return };
            for message in stream.flatten() {
                let Ok((_, _, new_owner)) = message.body().deserialize::<(String, String, String)>() else { continue };
                if new_owner.is_empty() {
                    let _ = owner_events.send(BtEvent::Agent(false));
                    let _ = owner_events.send(BtEvent::PromptGone);
                } else {
                    register_agent(&connection, &owner_events);
                }
                if owner_events.send(BtEvent::Changed).is_err() {
                    break;
                }
            }
        });
        let rule = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).sender(BLUEZ).map_err(err)?.build();
        let stream = MessageIterator::for_match_rule(rule, &self.connection, Some(256)).map_err(err)?;
        for message in stream {
            if message.is_err() || events.send(BtEvent::Changed).is_err() {
                break;
            }
        }
        Ok(())
    }
}
