//! BlueZ on the system bus (`BluezBackend`): one `GetManagedObjects` per read, the calls of the page, and the pairing agent
//! at `/org/sky_desktop/BluetoothAgent` (capability `DisplayYesNo`, registered every time BlueZ appears; it serves the pairings
//! the menu starts, the default role stays with bluedevil).

use std::collections::HashMap;
use std::sync::mpsc;

use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

use super::{Answer, BLOCKED, BtAction, BtBus, BtData, BtDevice, BtEvent, BtPrompt, DeviceMethod, ReplyFn, answer_channel, receive};
use crate::log;

const BLUEZ: &str = "org.bluez";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const AGENT_MANAGER: &str = "org.bluez.AgentManager1";
const AGENT_PATH: &str = "/org/sky_desktop/BluetoothAgent";
const ALREADY_EXISTS: &str = "org.bluez.Error.AlreadyExists";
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

fn required_flag(props: &HashMap<String, OwnedValue>, key: &str) -> Result<bool, String> {
    let value = props.get(key).ok_or_else(|| format!("BlueZ adapter has no {key} property"))?;
    bool::try_from(value.try_clone().map_err(err)?).map_err(|error| format!("Invalid BlueZ {key} property: {error}"))
}

fn managed_result(result: Result<Managed, String>) -> Result<Option<Managed>, String> {
    match result {
        Ok(objects) => Ok(Some(objects)),
        Err(error) if error.contains("ServiceUnknown") || error.contains("NameHasNoOwner") => Ok(None),
        Err(error) => Err(error),
    }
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

    /// The same backend on a bus of the tests' own (a fake `org.bluez` on `sky-testbus`).
    #[cfg(test)]
    pub(super) fn on(connection: Connection) -> SystemBluez {
        SystemBluez { connection }
    }

    fn proxy<'a>(&'a self, path: &'a str, interface: &'a str) -> Result<Proxy<'a>, String> {
        Proxy::new(&self.connection, BLUEZ, path, interface).map_err(err)
    }

    fn set(&self, path: &str, interface: &str, property: &str, on: bool) -> Result<(), String> {
        self.proxy(path, PROPERTIES)?.call("Set", &(interface, property, Value::from(on))).map_err(err)
    }
}

/// `_agent_ready`: register the agent for the pairings this menu starts. BlueZ asks the agent of the connection that called
/// `Device1.Pair` (`pair_device`: `agent_get(sender)`; `new_auth`: the bonding's agent); a request the panel did not start (a
/// phone pairing with the laptop, a service authorization) goes to the default agent (`agent_get(NULL)`).
/// The default role is NOT asked for (FIX2, setup-83): it belongs to bluedevil (kded `bluedevil` calls `RequestDefaultAgent`
/// when BlueZ is operational) and bluedevil shows those requests as notifications with accept / reject. Taken by the panel, an
/// incoming request went to a question that is drawn only inside the open menu and, with the menu closed, waited unseen until
/// BlueZ gave up (`REQUEST_TIMEOUT`, 60 s) - the phone saw a refusal. BlueZ still falls back to this agent when no agent took
/// the role (`agent_create`: the first agent registered, or the next one queued once the default leaves).
/// BlueZ keeps one agent for a connection and answers a further registration with `AlreadyExists`: the agent is there, so that is
/// a registration too.
fn register_agent(connection: &Connection, events: &mpsc::Sender<BtEvent>) {
    let registered = (|| -> zbus::Result<()> {
        let manager = Proxy::new(connection, BLUEZ, "/org/bluez", AGENT_MANAGER)?;
        match manager.call("RegisterAgent", &(ObjectPath::try_from(AGENT_PATH)?, "DisplayYesNo")) {
            Err(zbus::Error::MethodError(name, ..)) if name.as_str() == ALREADY_EXISTS => Ok(()),
            answer => answer,
        }
    })();
    if let Err(e) = &registered {
        log::warn("bluetooth-menu", &[("state", "agent-not-registered"), ("error", &err(e))]);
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
    fn read(&self) -> Result<BtData, String> {
        let objects: Managed = match managed_result(self.proxy("/", OBJECT_MANAGER).and_then(|p| p.call("GetManagedObjects", &()).map_err(err)))? {
            Some(objects) => objects,
            None => return Ok(BtData::default()),
        };
        let mut data = BtData { available: true, ..BtData::default() };
        let mut paths: Vec<&OwnedObjectPath> = objects.keys().collect();
        paths.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        for path in paths {
            let interfaces = &objects[path];
            if let (Some(props), None) = (interfaces.get(ADAPTER), &data.adapter) {
                data.adapter = Some(path.to_string());
                data.powered = required_flag(props, "Powered")?;
                data.discovering = flag(props, "Discovering");
            }
            if let Some(props) = interfaces.get(DEVICE) {
                let name = ["Alias", "Name", "Address"].into_iter().map(|key| text(props, key)).find(|s| !s.is_empty()).unwrap_or_default();
                let icon = Some(text(props, "Icon")).filter(|s| !s.is_empty()).unwrap_or_else(|| "bluetooth-symbolic".to_string());
                data.devices.push(BtDevice { path: path.to_string(), name, icon, paired: flag(props, "Paired"), connected: flag(props, "Connected") });
            }
        }
        data.receive = receive::read();
        Ok(data)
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
            BtAction::SetReceive(mode) => receive::write(mode),
        }
    }

    fn subscribe(&self, events: mpsc::Sender<BtEvent>) -> Result<(), String> {
        self.connection.object_server().at(AGENT_PATH, Agent { events: events.clone() }).map_err(err)?;
        // `Gio.bus_watch_name`: BlueZ appearing registers the agent again, BlueZ vanishing ends an open question. The watch is made
        // before the first registration: an owner that comes while that one is on its way is then heard too
        let owner = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).sender("org.freedesktop.DBus").map_err(err)?.member("NameOwnerChanged").map_err(err)?.arg(0, BLUEZ).map_err(err)?.build();
        let owners = MessageIterator::for_match_rule(owner, &self.connection, Some(8)).map_err(err)?;
        register_agent(&self.connection, &events);
        let (connection, owner_events) = (self.connection.clone(), events.clone());
        std::thread::spawn(move || {
            for message in owners.flatten() {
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

#[cfg(test)]
mod bus_tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::Mutex;
    use std::time::Duration;
    use sky_testbus::TestBus;
    use zbus::fdo::{RequestNameFlags, RequestNameReply};

    #[test]
    fn bluez_object_read_errors_are_not_absence() {
        assert!(managed_result(Err("org.bluez.Error.Failed: broken".into())).is_err());
        assert!(managed_result(Err("org.freedesktop.DBus.Error.ServiceUnknown".into())).unwrap().is_none());
    }

    #[test]
    fn invalid_or_missing_bluez_power_is_an_error() {
        let missing = HashMap::new();
        assert!(required_flag(&missing, "Powered").is_err());
        let wrong = HashMap::from([("Powered".into(), OwnedValue::try_from(Value::from("wrong")).unwrap())]);
        assert!(required_flag(&wrong, "Powered").is_err());
    }

    /// A call of BlueZ's `AgentManager1` and the unique name of its caller.
    type Call = (String, String);

    /// BlueZ's `AgentManager1`, faked: each call is told as an event, before it is answered.
    struct FakeManager {
        calls: mpsc::Sender<Call>,
        /// The callers that have an agent here.
        agents: Mutex<HashSet<String>>,
        /// This BlueZ goes while an agent registers: it gives its name up before it answers.
        leaves: bool,
    }

    #[derive(Debug, zbus::DBusError)]
    #[zbus(prefix = "org.bluez.Error")]
    enum ManagerError {
        #[zbus(error)]
        ZBus(zbus::Error),
        AlreadyExists(String),
    }

    #[zbus::interface(name = "org.bluez.AgentManager1")]
    impl FakeManager {
        /// As BlueZ's own (`src/agent.c`, `register_agent`): a caller has one agent, a second registration is refused.
        async fn register_agent(&self, #[zbus(header)] header: zbus::message::Header<'_>, #[zbus(connection)] connection: &zbus::Connection, agent: OwnedObjectPath, capability: String) -> Result<(), ManagerError> {
            let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
            let new = self.agents.lock().unwrap().insert(sender.clone());
            let _ = self.calls.send((format!("RegisterAgent {} {capability}", agent.as_str()), sender));
            if self.leaves {
                connection.release_name(BLUEZ).await?;
            }
            if new { Ok(()) } else { Err(ManagerError::AlreadyExists("Already Exists".into())) }
        }

        fn request_default_agent(&self, #[zbus(header)] header: zbus::message::Header<'_>, agent: OwnedObjectPath) {
            let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
            let _ = self.calls.send((format!("RequestDefaultAgent {}", agent.as_str()), sender));
        }
    }

    /// A connection that serves the fake manager and does not own BlueZ's name yet, with the calls the manager gets.
    fn fake_bluez(address: &zbus::Address, leaves: bool) -> (Connection, mpsc::Receiver<Call>) {
        let bluez = crate::dbus::connect_with_timeout(address, LONG).unwrap();
        let (calls, told) = mpsc::channel();
        bluez.object_server().at("/org/bluez", FakeManager { calls, agents: Mutex::default(), leaves }).unwrap();
        (bluez, told)
    }

    /// A guard against a hang, never the thing waited for: a loaded machine may be this slow (the panel's own connection allows a call
    /// as long).
    const LONG: Duration = Duration::from_secs(120);

    /// The next event of the backend, or the next call of the fake BlueZ. A failure is told at the line that waited, and says whether
    /// the event was late or its sender ended.
    #[track_caller]
    fn next<T>(rx: &mpsc::Receiver<T>) -> T {
        match rx.recv_timeout(LONG) {
            Ok(event) => event,
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("no event came in {LONG:?}"),
            Err(mpsc::RecvTimeoutError::Disconnected) => panic!("the sender of the events ended, no further one can come"),
        }
    }

    /// FIX2 (setup-83): the panel took BlueZ's default-agent role from bluedevil, so a pairing started from a phone went to a
    /// question drawn only inside the open menu. Now it registers its agent (for its own `Pair` calls) and asks for no role; the
    /// pairing it starts still reaches the menu, and the menu's answer reaches BlueZ.
    #[test]
    fn the_agent_is_registered_without_the_default_role_and_still_answers_the_panels_own_pairing() {
        let daemon = TestBus::start();
        let address: zbus::Address = daemon.address().parse().unwrap();
        let (bluez, calls) = fake_bluez(&address, false);
        bluez.request_name(BLUEZ).unwrap();
        let panel = SystemBluez::on(crate::dbus::connect_with_timeout(&address, LONG).unwrap());
        let panel_name = panel.connection.unique_name().unwrap().to_string();
        let (events, rx) = mpsc::channel();
        std::thread::spawn(move || panel.subscribe(events).expect("subscribe"));
        let registered = loop {
            if let BtEvent::Agent(registered) = next(&rx) {
                break registered;
            }
        };
        assert!(registered);
        assert_eq!(calls.try_iter().collect::<Vec<_>>(), vec![(format!("RegisterAgent {AGENT_PATH} DisplayYesNo"), panel_name.clone())]);

        // BlueZ asks the agent of the connection that called `Pair` (`agent_get(sender)`): the panel's
        let asker = bluez.clone();
        let call = std::thread::spawn(move || {
            let agent = Proxy::new(&asker, panel_name.as_str(), AGENT_PATH, "org.bluez.Agent1").unwrap();
            agent.call::<_, _, ()>("RequestConfirmation", &(ObjectPath::try_from("/org/bluez/hci0/dev_00_11_22_33_44_55").unwrap(), 123456u32))
        });
        let reply = loop {
            if let BtEvent::Prompt(BtPrompt::Confirm(123456), Some(reply)) = next(&rx) {
                break reply;
            }
        };
        reply(Answer::Accept(String::new()));
        assert!(call.join().unwrap().is_ok(), "the menu's Confirm did not reach BlueZ");
        assert!(!calls.try_iter().any(|(call, _)| call.starts_with("RequestDefaultAgent")), "the panel asked for the default role");
    }

    /// BlueZ restarts while the panel registers its agent: the name goes to another owner before the first one answers. The panel hears
    /// of it only when it watches the name from before the registration; watched from after it, the BlueZ that runs now had no agent
    /// of the panel and refused every pairing the menu started.
    #[test]
    fn a_bluez_that_takes_the_name_during_the_registration_gets_the_agent_too() {
        let daemon = TestBus::start();
        let address: zbus::Address = daemon.address().parse().unwrap();
        let (first, first_calls) = fake_bluez(&address, true);
        first.request_name(BLUEZ).unwrap();
        let (second, second_calls) = fake_bluez(&address, false);
        // without `DoNotQueue` the caller waits in the bus's queue and owns the name the moment the first gives it up
        assert_eq!(second.request_name_with_flags(BLUEZ, RequestNameFlags::AllowReplacement.into()).unwrap(), RequestNameReply::InQueue);
        let panel = SystemBluez::on(crate::dbus::connect_with_timeout(&address, LONG).unwrap());
        let registration = (format!("RegisterAgent {AGENT_PATH} DisplayYesNo"), panel.connection.unique_name().unwrap().to_string());
        let (events, _rx) = mpsc::channel();
        std::thread::spawn(move || panel.subscribe(events).expect("subscribe"));
        assert_eq!(next(&first_calls), registration);
        assert_eq!(next(&second_calls), registration, "the BlueZ that owns the name now");
    }

    /// A BlueZ that appears between the watch of its name and the registration is registered at twice; it refuses the second call because
    /// the agent is there, and the menu may pair.
    #[test]
    fn an_agent_bluez_already_has_is_a_registered_one() {
        let daemon = TestBus::start();
        let address: zbus::Address = daemon.address().parse().unwrap();
        let (bluez, calls) = fake_bluez(&address, false);
        bluez.request_name(BLUEZ).unwrap();
        let panel = crate::dbus::connect_with_timeout(&address, LONG).unwrap();
        let (events, rx) = mpsc::channel();
        for time in ["first", "second"] {
            register_agent(&panel, &events);
            assert!(matches!(next(&rx), BtEvent::Agent(true)), "the {time} registration");
            assert!(next(&calls).0.starts_with("RegisterAgent "), "the {time} call");
        }
    }
}
