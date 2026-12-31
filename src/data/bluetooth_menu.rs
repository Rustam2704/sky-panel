//! The Bluetooth page of the network menu: the translation of `desktop/share/sky-desktop/bluetooth.py` (`BluezBackend`,
//! `device_rows`, and the behaviour of `BluetoothTab`): BlueZ's adapter and devices, power with the rfkill unblock in front,
//! a 20 s discovery, pair / connect / disconnect / forget (a device the user paired or connected is also trusted, so it can
//! come back on its own), and the pairing agent whose questions are answered in the menu.
//!
//! As the Wi-Fi model: its own thread, BlueZ read only while the menu is open and once per burst of signals, every call on
//! a thread of its own, the bus behind a trait so the tests drive a fake BlueZ. A subscription to the signals lives as long as its bus
//! connection: the one after it is made on a new connection.

use std::future::Future;
use std::pin::Pin;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::thread;
use std::time::{Duration, Instant};

mod live;
mod receive;
pub use live::SystemBluez;
#[cfg(test)]
mod tests;

/// `_scan_timeout`: a scan never runs for the popup's whole life.
const SCAN_FOR: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BtDevice {
    pub path: String,
    /// `Alias`, else `Name`, else `Address`; empty when BlueZ has none (the menu says "Unknown device").
    pub name: String,
    /// BlueZ's `Icon` (`audio-headset`, `input-keyboard`…), `bluetooth-symbolic` without one.
    pub icon: String,
    pub paired: bool,
    pub connected: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiveMode {
    Ask,
    Trusted,
    Always,
}

/// What BlueZ says, as read by one `GetManagedObjects`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BtData {
    /// The service answers.
    pub available: bool,
    pub adapter: Option<String>,
    pub powered: bool,
    pub discovering: bool,
    pub devices: Vec<BtDevice>,
    pub receive: Option<ReceiveMode>,
}

/// `device_rows`: connected, then paired, then discovered; by name inside each.
pub fn sort_devices(devices: &mut [BtDevice]) {
    devices.sort_by_key(|d| (!d.connected, !d.paired, d.name.to_lowercase()));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceMethod {
    Pair,
    Connect,
    Disconnect,
}

/// `connect()`: what a click on a device does.
pub fn device_method(device: &BtDevice) -> DeviceMethod {
    if device.connected {
        DeviceMethod::Disconnect
    } else if device.paired {
        DeviceMethod::Connect
    } else {
        DeviceMethod::Pair
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BtAction {
    /// `sudo -n rfkill unblock bluetooth`: a soft-blocked adapter cannot be powered.
    Unblock,
    SetPower { adapter: String, on: bool },
    StartDiscovery { adapter: String },
    StopDiscovery { adapter: String },
    Device { path: String, method: DeviceMethod },
    /// `Device1.Trusted = true`.
    Trust { path: String },
    /// `Adapter1.RemoveDevice`.
    Forget { adapter: String, path: String },
    /// `sudo -n systemctl start bluetooth`.
    StartService,
    SetReceive(ReceiveMode),
}

/// The pairing agent's line (`_agent_call`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BtPrompt {
    /// `DisplayPasskey` / `DisplayPinCode`: shown, nothing to answer.
    Passkey(u32),
    Pin(String),
    /// `RequestConfirmation`: Confirm / Cancel.
    Confirm(u32),
    /// `RequestAuthorization` / `AuthorizeService`.
    Allow,
    /// `RequestPinCode` / `RequestPasskey`: typed in the line.
    EnterPin,
    EnterPasskey,
}

impl BtPrompt {
    pub fn asks(&self) -> bool {
        !matches!(self, BtPrompt::Passkey(_) | BtPrompt::Pin(_))
    }
    pub fn typed(&self) -> bool {
        matches!(self, BtPrompt::EnterPin | BtPrompt::EnterPasskey)
    }
}

/// The user's answer to the agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Accept(String),
    Reject,
    /// Another question took this one's place.
    Replaced,
}

pub type ReplyFn = Box<dyn FnOnce(Answer) + Send>;

pub enum BtEvent {
    /// BlueZ signalled a change, appeared or vanished.
    Changed,
    /// The agent is (not) registered.
    Agent(bool),
    Prompt(BtPrompt, Option<ReplyFn>),
    /// `Cancel` / `Release`.
    PromptGone,
}

pub trait BtBus: Send + Sync + 'static {
    fn read(&self) -> Result<BtData, String>;
    fn action(&self, action: BtAction) -> Result<(), String>;
    /// Deliver BlueZ's signals and the agent's questions until the receiver is gone.
    fn subscribe(&self, events: mpsc::Sender<BtEvent>) -> Result<(), String>;
}

/// The status line under the switch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum BtStatus {
    #[default]
    None,
    Scanning,
    /// "Waiting for Bluetooth service…" after "Start service".
    Waiting,
    /// The service could not be started from here: "Run: sudo systemctl start bluetooth".
    RunStart,
    /// Pairing needs the agent and it is not registered.
    AgentUnavailable,
    /// rfkill would not unblock.
    Blocked,
    Error(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BtSnapshot {
    pub available: bool,
    pub adapter: bool,
    /// The adapter's last actual state.
    pub powered: bool,
    /// The user's wish while the action and its following read are pending.
    pub pending_power: Option<bool>,
    pub devices: Vec<BtDevice>,
    /// The devices a click is working on, and what it asked of them.
    pub busy: Vec<(String, DeviceMethod)>,
    pub receive: Option<ReceiveMode>,
    pub status: BtStatus,
    pub prompt: Option<BtPrompt>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BtCommand {
    SetPower(bool),
    Scan,
    /// A click on a device's row.
    Device(String),
    Forget(String),
    /// Confirm (with the typed PIN / passkey) or Cancel of the agent's line.
    Reply { accepted: bool, text: String },
    StartService,
    SetReceive(ReceiveMode),
}

pub struct BtHandle {
    tx: mpsc::Sender<Message>,
    latest: Arc<Mutex<BtSnapshot>>,
    /// The model's thread could not connect to its bus, at its start or after a connection was lost, and has ended; the owner makes a
    /// new handle when it wants another try.
    gone: Arc<std::sync::atomic::AtomicBool>,
}

enum Message {
    Command(BtCommand),
    Visible(bool),
    /// An event of the subscription with this number.
    Event(u64, BtEvent),
    /// The subscription with this number ended, and why. Its last events may still be on their way: they come through a thread of
    /// their own.
    SubscriberEnded(u64, String),
    Done { what: Did, result: Result<(), String> },
    /// [`BtHandle::settled`]: the sender is answered when no action is in flight.
    #[cfg(test)]
    Settled(mpsc::Sender<()>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Did {
    /// the adapter was asked to go on or off
    Power(bool),
    Scan,
    Service,
    /// a click on the device at this path: it was asked to pair, to connect or to go
    Device(String),
    Other,
}

impl BtHandle {
    pub fn new(bus: Arc<dyn BtBus>, wake: Box<dyn Fn() + Send>) -> BtHandle {
        Self::connecting(move || Ok(Arc::clone(&bus)), wake)
    }

    /// Start the model on its own thread, which makes the bus connection first thing: the caller (the Wayland thread) never waits
    /// for a socket or a handshake. Until the bus is there the snapshot is the empty one and commands wait in the queue. `connect` is
    /// called again, on the same thread, for every later subscription: the one before has ended because its connection was lost.
    /// While that connection is made the snapshot stays as it was and commands wait. A connection that fails, the first or a later
    /// one, is logged, the snapshot is the empty one, the owner is woken, the thread ends and [`Self::is_gone`] tells the owner it may
    /// start another handle.
    pub fn connecting(mut connect: impl FnMut() -> Result<Arc<dyn BtBus>, String> + Send + 'static, wake: Box<dyn Fn() + Send>) -> BtHandle {
        let (tx, rx) = mpsc::channel();
        let latest = Arc::new(Mutex::new(BtSnapshot::default()));
        let gone = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (worker_tx, worker_latest, worker_gone) = (tx.clone(), Arc::clone(&latest), Arc::clone(&gone));
        thread::spawn(move || match connect() {
            Ok(bus) => Worker { bus, connect: Box::new(connect), gone: worker_gone, tx: worker_tx, latest: worker_latest, wake, data: BtData::default(), visible: false, changed: true, status: BtStatus::None, read_failed: false, power_wish: None, power_asked: None, power_done: false, busy: Vec::new(), prompt: None, agent: false, scan_until: None, subscription: 0, subscriber_active: false, subscriber_retrying: false, subscriber_failed: false, #[cfg(test)] in_flight: 0, #[cfg(test)] settled: Vec::new() }.run(rx),
            Err(error) => bus_failed(&error, &worker_latest, &worker_gone, &*wake),
        });
        BtHandle { tx, latest, gone }
    }

    /// The bus could not be connected, at the start or after a connection was lost: this handle will never answer again.
    pub fn is_gone(&self) -> bool {
        self.gone.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn snapshot(&self) -> BtSnapshot {
        self.latest.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub fn command(&self, command: BtCommand) {
        let _ = self.tx.send(Message::Command(command));
    }

    pub fn set_visible(&self, visible: bool) {
        let _ = self.tx.send(Message::Visible(visible));
    }

    /// The receiver gets `()` when every message sent before this question is handled, every action those messages started has reached
    /// the bus and its answer is handled, and the snapshot of that state is published. The signals of a subscription come to the model
    /// through a thread of their own: the question does not order them.
    #[cfg(test)]
    pub(super) fn settled(&self) -> mpsc::Receiver<()> {
        let (asker, answer) = mpsc::channel();
        let _ = self.tx.send(Message::Settled(asker));
        answer
    }
}

/// The way to a bus connection.
type Connect = Box<dyn FnMut() -> Result<Arc<dyn BtBus>, String> + Send>;

/// There is no bus connection and the model ends: the owner is woken when the snapshot is the empty one and the handle says it is gone.
fn bus_failed(error: &str, latest: &Mutex<BtSnapshot>, gone: &std::sync::atomic::AtomicBool, wake: &dyn Fn()) {
    crate::log::error("bluetooth-menu", &[("state", "bus-failed"), ("error", error)]);
    *latest.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = BtSnapshot::default();
    gone.store(true, std::sync::atomic::Ordering::SeqCst);
    wake();
}

struct Worker {
    /// The connection of the newest subscription: reads and new actions go through it.
    bus: Arc<dyn BtBus>,
    connect: Connect,
    /// [`BtHandle::is_gone`]: set when a later connection fails, and [`Self::run`] ends.
    gone: Arc<std::sync::atomic::AtomicBool>,
    tx: mpsc::Sender<Message>,
    latest: Arc<Mutex<BtSnapshot>>,
    wake: Box<dyn Fn() + Send>,
    data: BtData,
    visible: bool,
    /// BlueZ is to be read, by [`Self::run`]: with the menu open and a subscription alive.
    changed: bool,
    status: BtStatus,
    read_failed: bool,
    /// `power_wish`: the power change the user asked for, until BlueZ reports it (the switch does not flip back meanwhile).
    power_wish: Option<bool>,
    /// The power change BlueZ is working on. One at a time: each runs on a thread of its own (and the way on begins with rfkill), so two
    /// of them could reach BlueZ the wrong way round.
    power_asked: Option<bool>,
    power_done: bool,
    /// The devices a click is working on: their rows say so, and a second click on one of them asks for nothing (BlueZ would refuse a
    /// second pairing, and the refusal would take away the code that is shown for the first).
    busy: Vec<(String, DeviceMethod)>,
    /// The number of the newest subscription; the next one is made only after its end.
    subscription: u64,
    /// The newest subscription has not ended.
    subscriber_active: bool,
    /// The newest subscription is a restart that has delivered no signal so far: its end is not followed by another restart.
    subscriber_retrying: bool,
    subscriber_failed: bool,
    prompt: Option<(BtPrompt, Option<ReplyFn>)>,
    /// The pairing agent is registered on the connection of the newest subscription.
    agent: bool,
    scan_until: Option<Instant>,
    /// Calls of [`Self::spawn`] whose `Done` is not handled yet.
    #[cfg(test)]
    in_flight: usize,
    /// The askers of [`BtHandle::settled`] that wait.
    #[cfg(test)]
    settled: Vec<mpsc::Sender<()>>,
}

impl Worker {
    fn run(mut self, rx: mpsc::Receiver<Message>) {
        self.start_subscriber();
        loop {
            let sleep = match self.scan_until {
                Some(until) if self.visible => until.saturating_duration_since(Instant::now()),
                _ => Duration::from_secs(3600),
            };
            match rx.recv_timeout(sleep) {
                Ok(message) => self.handle(message),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            while !self.is_gone() && let Ok(message) = rx.try_recv() { self.handle(message); }
            if self.is_gone() { return; }
            if self.scan_until.is_some_and(|until| Instant::now() >= until) { self.stop_scan(); }
            // what is shown is listened to: with no subscription alive nothing is read, and the read is made when the next one comes
            if self.changed && self.visible && self.subscriber_active { self.read(); }
            self.publish();
            // after the publishing: an asker is answered when the snapshot of this state is there
            #[cfg(test)]
            {
                if self.in_flight == 0 {
                    for asker in self.settled.drain(..) { let _ = asker.send(()); }
                }
            }
        }
    }

    fn is_gone(&self) -> bool {
        self.gone.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The first subscription is made on the connection of the model's start, each later one on a connection of its own: the one before
    /// has ended because its connection was lost, and nothing can be asked through that one any more.
    fn start_subscriber(&mut self) {
        if self.subscription > 0 {
            match (self.connect)() {
                // the old connection is not closed here: an action in flight may still hold it, and a dead one ends its own threads
                Ok(bus) => self.bus = bus,
                Err(error) => return bus_failed(&error, &self.latest, &self.gone, &*self.wake),
            }
        }
        self.subscription += 1;
        self.subscriber_active = true;
        let number = self.subscription;
        let (events, event_rx) = mpsc::channel();
        let (event_bus, event_tx) = (Arc::clone(&self.bus), self.tx.clone());
        thread::spawn(move || {
            let forward_tx = event_tx.clone();
            thread::spawn(move || {
                while let Ok(event) = event_rx.recv() {
                    if forward_tx.send(Message::Event(number, event)).is_err() {
                        break;
                    }
                }
            });
            let result = event_bus.subscribe(events);
            let error = result.err().unwrap_or_else(|| "Signal subscription ended".into());
            let _ = event_tx.send(Message::SubscriberEnded(number, error));
        });
    }

    /// The next subscription after one that ended while the menu is open. One that delivered a signal is followed at once; a restart
    /// that delivered nothing waits for the next opening or for «Start service». Asked at the end of a subscription and at a signal
    /// of it, whichever is handled last.
    fn restart_subscriber(&mut self) {
        if self.subscriber_active || self.subscriber_retrying || !self.visible { return; }
        self.subscriber_retrying = true;
        self.start_subscriber();
        self.changed = true;
    }

    fn read(&mut self) {
        self.changed = false;
        self.data = match self.bus.read() {
            Ok(data) => {
                if self.read_failed { self.status = BtStatus::None; }
                self.read_failed = false;
                self.subscriber_failed = false;
                // the service is gone, and with it whatever refused the last click: the menu offers to start it
                if !data.available && matches!(self.status, BtStatus::Error(_)) { self.status = BtStatus::None; }
                data
            }
            Err(error) => {
                self.status = BtStatus::Error(error);
                self.read_failed = true;
                BtData::default()
            }
        };
        sort_devices(&mut self.data.devices);
        if self.power_done {
            self.power_wish = None;
            self.power_done = false;
        }
        if self.data.available && matches!(self.status, BtStatus::Waiting | BtStatus::RunStart) {
            self.status = BtStatus::None;
        }
    }

    fn spawn(&mut self, what: Did, actions: Vec<BtAction>) {
        #[cfg(test)]
        {
            self.in_flight += 1;
        }
        let (bus, tx) = (Arc::clone(&self.bus), self.tx.clone());
        thread::spawn(move || {
            let mut result = Ok(());
            for action in actions {
                result = bus.action(action);
                if result.is_err() {
                    break;
                }
            }
            let _ = tx.send(Message::Done { what, result });
        });
    }

    fn stop_scan(&mut self) {
        // only a discovery this menu started is its to stop: another program's goes on, and BlueZ would answer with an error
        let ours = self.scan_until.take().is_some();
        if let (Some(adapter), true, true) = (&self.data.adapter, self.data.discovering, ours) {
            self.spawn(Did::Other, vec![BtAction::StopDiscovery { adapter: adapter.clone() }]);
        }
        if self.status == BtStatus::Scanning {
            self.status = BtStatus::None;
        }
    }

    fn answer(&mut self, answer: Answer) {
        if let Some((_, Some(reply))) = self.prompt.take() {
            reply(answer);
        }
    }

    fn handle(&mut self, message: Message) {
        match message {
            Message::Visible(true) => {
                self.visible = true;
                if !self.subscriber_active {
                    self.subscriber_retrying = false;
                    self.start_subscriber();
                }
                self.changed = true;
            }
            Message::Visible(false) => {
                self.visible = false;
                self.stop_scan();
                if !matches!(self.status, BtStatus::Waiting) {
                    self.status = BtStatus::None;
                }
            }
            Message::Event(number, BtEvent::Changed) => {
                self.changed = true;
                // a late signal of an older subscription tells of BlueZ, and nothing of the newest one
                if number == self.subscription {
                    self.subscriber_retrying = false;
                    self.restart_subscriber();
                }
            }
            Message::SubscriberEnded(number, error) => {
                debug_assert_eq!(number, self.subscription, "a subscription is made only after the end of the one before");
                self.subscriber_active = false;
                self.changed = false;
                self.data = BtData::default();
                crate::log::error("bluetooth-menu", &[("state", "listen-failed"), ("error", &error)]);
                self.status = BtStatus::None;
                self.subscriber_failed = true;
                self.agent = false;
                self.restart_subscriber();
            }
            Message::Event(number, BtEvent::Agent(registered)) => {
                // the agent is an object on the connection of its subscription, and the next pairing goes through the newest one's: what
                // an older or an ended subscription says of its agent is not about that pairing
                if number == self.subscription && self.subscriber_active { self.agent = registered; }
            }
            // a question, and its end, is taken from any subscription: it is asked by the agent on the connection its pairing was started
            // through, which may be an older one's; dropped by the number, it would stay without an answer and the pairing would fail
            Message::Event(_, BtEvent::Prompt(prompt, reply)) => {
                // `show_prompt`: a question still open is told it was replaced
                self.answer(Answer::Replaced);
                self.prompt = Some((prompt, reply));
            }
            Message::Event(_, BtEvent::PromptGone) => {
                self.answer(Answer::Replaced);
                self.prompt = None;
            }
            Message::Done { what, result } => {
                #[cfg(test)]
                {
                    self.in_flight -= 1;
                }
                self.changed = true;
                if let Did::Power(asked) = what {
                    self.power_asked = None;
                    if self.power_wish.is_some_and(|wish| wish != asked) {
                        // the switch was pressed again meanwhile: this answer is about a wish that is gone
                        self.ask_power();
                        return;
                    }
                    self.power_done = true;
                }
                if let Did::Device(device) = &what {
                    let paired = self.busy.iter().any(|(path, method)| path == device && *method == DeviceMethod::Pair);
                    self.busy.retain(|(path, _)| path != device);
                    // a code that was only shown (typed on the other device) goes with the answer of its pairing; BlueZ sends no `Cancel`
                    // for it
                    let another = self.busy.iter().any(|(_, method)| *method == DeviceMethod::Pair);
                    if paired && !another && self.prompt.as_ref().is_some_and(|(p, _)| !p.asks()) { self.prompt = None; }
                }
                match result {
                    // `_done`: a second Refresh while scanning is not an error
                    Err(error) if error.contains("InProgress") => {}
                    Err(error) => {
                        match what {
                            Did::Power(_) => self.power_wish = None,
                            Did::Scan => self.scan_until = None,
                            _ => {}
                        }
                        self.status = match what {
                            Did::Service => BtStatus::RunStart,
                            Did::Power(_) if error == BLOCKED => BtStatus::Blocked,
                            _ => BtStatus::Error(error),
                        };
                    }
                    Ok(()) if what == Did::Scan && self.scan_until.is_none() => {
                        if let Some(adapter) = &self.data.adapter {
                            self.spawn(Did::Other, vec![BtAction::StopDiscovery { adapter: adapter.clone() }]);
                        }
                    }
                    // «Start service» is a person's act, as an opening is: a model that listens to nothing tries again
                    Ok(()) if what == Did::Service && !self.subscriber_active => {
                        self.subscriber_retrying = false;
                        self.start_subscriber();
                    }
                    Ok(()) if what != Did::Scan && what != Did::Service && self.status != BtStatus::Scanning => self.status = BtStatus::None,
                    Ok(()) => {}
                }
            }
            Message::Command(command) => self.command(command),
            #[cfg(test)]
            Message::Settled(asker) => self.settled.push(asker),
        }
    }

    /// Ask BlueZ for the power state the switch was last put to; its answer (`Did::Power`) looks at the switch again.
    fn ask_power(&mut self) {
        let (Some(wanted), Some(adapter)) = (self.power_wish, self.data.adapter.clone()) else {
            self.power_wish = None;
            return;
        };
        self.power_asked = Some(wanted);
        // the adapter may be soft-blocked by rfkill: unblock first, only then power it on
        let mut actions = if wanted { vec![BtAction::Unblock] } else { Vec::new() };
        actions.push(BtAction::SetPower { adapter, on: wanted });
        self.spawn(Did::Power(wanted), actions);
    }

    fn command(&mut self, command: BtCommand) {
        let adapter = self.data.adapter.clone();
        match command {
            BtCommand::SetPower(wanted) => {
                if adapter.is_none() { return; }
                self.power_wish = Some(wanted);
                self.power_done = false;
                if self.power_asked.is_none() { self.ask_power(); }
            }
            BtCommand::Scan => {
                if let (Some(adapter), true) = (adapter, self.data.powered) {
                    self.status = BtStatus::Scanning;
                    self.scan_until = Some(Instant::now() + SCAN_FOR);
                    self.spawn(Did::Scan, vec![BtAction::StartDiscovery { adapter }]);
                }
            }
            BtCommand::Device(path) => {
                let Some(device) = self.data.devices.iter().find(|d| d.path == path) else { return };
                if self.busy.iter().any(|(busy, _)| *busy == path) { return; }
                let method = device_method(device);
                // the message of an earlier attempt is not about this one
                if matches!(self.status, BtStatus::Error(_) | BtStatus::AgentUnavailable) { self.status = BtStatus::None; }
                if method == DeviceMethod::Pair && !self.agent {
                    self.status = BtStatus::AgentUnavailable;
                    return;
                }
                let mut actions = vec![BtAction::Device { path: path.clone(), method }];
                if method != DeviceMethod::Disconnect {
                    actions.push(BtAction::Trust { path: path.clone() });
                }
                self.busy.push((path.clone(), method));
                self.spawn(Did::Device(path), actions);
            }
            BtCommand::Forget(path) => {
                if let Some(adapter) = adapter {
                    self.spawn(Did::Other, vec![BtAction::Forget { adapter, path }]);
                }
            }
            BtCommand::Reply { accepted, text } => {
                self.answer(if accepted { Answer::Accept(text) } else { Answer::Reject });
            }
            BtCommand::StartService => {
                self.status = BtStatus::Waiting;
                self.spawn(Did::Service, vec![BtAction::StartService]);
            }
            BtCommand::SetReceive(mode) => {
                if adapter.is_some() && self.data.receive.is_some() && self.data.receive != Some(mode) {
                    self.spawn(Did::Other, vec![BtAction::SetReceive(mode)]);
                }
            }
        }
    }

    fn publish(&self) {
        let snapshot = BtSnapshot {
            available: !self.subscriber_failed && (self.data.available || matches!(self.status, BtStatus::Error(_))),
            adapter: self.data.adapter.is_some(),
            powered: self.data.powered,
            pending_power: self.power_wish,
            devices: if self.data.powered { self.data.devices.clone() } else { Vec::new() },
            busy: self.busy.clone(),
            receive: self.data.receive,
            status: self.status.clone(),
            prompt: self.prompt.as_ref().map(|(p, _)| p.clone()),
        };
        let mut lock = self.latest.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if *lock != snapshot {
            *lock = snapshot;
            drop(lock);
            (self.wake)();
        }
    }
}

/// The error text of a failed rfkill unblock (the status line shows "Bluetooth is blocked (rfkill)").
pub const BLOCKED: &str = "rfkill";

// ---------------------------------------------------------------------------------------------------------------------------------
// a one-answer channel an async agent method can wait on without blocking the connection

struct Slot<T> {
    value: Option<T>,
    waker: Option<Waker>,
    closed: bool,
}

pub struct AnswerTx<T>(Arc<Mutex<Slot<T>>>);
pub struct AnswerRx<T>(Arc<Mutex<Slot<T>>>);

pub fn answer_channel<T>() -> (AnswerTx<T>, AnswerRx<T>) {
    let slot = Arc::new(Mutex::new(Slot { value: None, waker: None, closed: false }));
    (AnswerTx(Arc::clone(&slot)), AnswerRx(slot))
}

impl<T> AnswerTx<T> {
    pub fn send(self, value: T) {
        let mut slot = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.value = Some(value);
    }
}

impl<T> Drop for AnswerTx<T> {
    fn drop(&mut self) {
        let mut slot = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.closed = true;
        if let Some(waker) = slot.waker.take() {
            waker.wake();
        }
    }
}

/// `None`: the sender went away without an answer.
impl<T> Future for AnswerRx<T> {
    type Output = Option<T>;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<T>> {
        let mut slot = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(value) = slot.value.take() {
            return Poll::Ready(Some(value));
        }
        if slot.closed {
            return Poll::Ready(None);
        }
        slot.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}
