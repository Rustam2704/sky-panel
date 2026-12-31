//! The model's thread: it owns NetworkManager's picture, sends the menu's commands and keeps the scan going while the menu is
//! open (`networkmodel.cpp:202-345`, `handler.cpp:686-751`).
//!
//! Rules of this thread:
//! - NetworkManager is read only while the menu is visible, once per burst of its signals (every message waiting in the queue
//!   is taken first; one read answers them all). A closed menu costs nothing: the signals are only remembered as "changed".
//! - One connect/disconnect per device is the current one (a generation number): the answer of an older one changes nothing.
//! - What NetworkManager says about a connection wins over what the menu asked for.
//! - A failure is the connection's, not the menu's: it is recorded from `Device.StateChanged(new, old, reason)` whether the menu is
//!   open or closed, and stays until the user starts something else on that network or it connects.
//! - A failure of an action (a switch, the hotspot, a save) is not the read's: it stays until the user's next command or until
//!   the menu closes; one that came while the menu was closed is shown at the next opening.
//! - A new network, and a new key for a saved one, are tried on a volatile profile that NetworkManager deletes when the activation
//!   ends; only a trial that reached "activated" is written to disk (`NmAction::Persist`).
//! - A command the user started has one deadline (`activation_timeout`): not at ip-config in time, its active connection is
//!   deactivated and the failure recorded. The thread sleeps until that deadline; nothing is polled.
//! - "Scanning" lasts from the request until the device reports a scan newer than the request (or [`SCAN_WAIT`]); the request's
//!   time is when it was sent, and its answer is checked against the last read (which may already show the newer scan).

use super::*;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use crate::log;

/// A scan that never reports its end is no longer shown as running after this long.
const SCAN_WAIT: Duration = Duration::from_secs(15);

/// IEEE 802.11 status codes (`ieee802_11_defs.h`): `WLAN_STATUS_UNSPECIFIED_FAILURE`, `WLAN_STATUS_CHALLENGE_FAIL`.
const UNSPECIFIED_FAILURE: i32 = 1;
const CHALLENGE_FAILURE: i32 = 15;

pub struct WifiHandle {
    tx: mpsc::Sender<Message>,
    latest: Arc<Mutex<WifiSnapshot>>,
    /// The model's thread could not connect to its bus and has ended; the owner makes a new handle when it wants another try.
    gone: Arc<std::sync::atomic::AtomicBool>,
}

/// What the menu is doing, as the model needs to know it. The menu derives it from its own state and tells it
/// ([`WifiHandle::set_menu`]); one value, so "a key is typed in a closed menu" cannot be said.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MenuState {
    Closed,
    /// NetworkManager is read and scanned at stock's cadence.
    Open,
    /// Open with a key line: the scan stands still; states and rows keep following NetworkManager (the menu holds their order).
    Typing,
}

pub(super) enum Message {
    Command(WifiCommand),
    Menu(MenuState),
    Filter(String),
    /// NetworkManager (or BlueZ) signalled a change.
    Event(NmEvent),
    /// A connect/disconnect was answered.
    Done { device: String, key: WifiRowKey, generation: u64, result: Result<String, String> },
    /// A switch (radio, airplane, hotspot) was answered; the number is the one its command got.
    Switched(u64, Switching, Result<(), String>),
    /// An action the worker started by itself (a deadline's deactivation, a save, an autoconnect block) was answered; the name
    /// says which one.
    Ran(&'static str, Result<(), String>),
    /// A scan request was answered; `asked` is when it was sent.
    ScanDone { device: String, asked: Instant, result: Result<String, String> },
    /// NetworkManager answered GetSecrets for this profile: the key, or none.
    SavedKey { connection: String, result: Result<Option<String>, String> },
    /// A test's question ([`WifiHandle::settled`]).
    #[cfg(test)]
    Settled { held: usize, asker: mpsc::Sender<()> },
}

#[derive(Clone)]
enum AttemptKind { Saved, Trial, Rekey }

/// One activation the user started from the menu, per device. `origin` is the saved profile it is about (the one activated, or the
/// one a new key is tried for); a new network has none. `started` is set when the device enters prepare(40) for it.
struct Attempt {
    key: WifiRowKey,
    ssid: String,
    origin: Option<String>,
    active: Option<String>,
    kind: AttemptKind,
    deadline: Option<Instant>,
    started: bool,
    /// [`Worker::reads`] when its call was answered (`None` before that): what the first read after it shows is newer than the
    /// attempt's own word, see [`Worker::connecting`].
    answered: Option<u64>,
    /// The attempt was given up on (deadline, or the network refused the key); its late answers only clean up.
    timed_out: bool,
    /// `DeactivateConnection` was sent for it: a late answer of the start must not send it again.
    deactivated: bool,
    /// What the device did before the answer of the attempt's own activate call told which active connection is its own: the
    /// activation seen at prepare(40) and how it went on. Settled by [`Worker::own_activation`] when the answer arrives.
    early: Option<Early>,
}

/// The worker's own word on whether a row's network is being connected ([`Worker::connecting`]).
enum Connecting {
    No,
    /// The device is on it, as far as is known.
    OnDevice,
    /// NetworkManager holds this active connection of it, and the device has not been seen on it: it may still wait there for the end
    /// of the network before it.
    Waiting(String),
}

/// An activation the device started (prepare, 40) while the attempt did not yet know its own active connection.
struct Early {
    active: String,
    profile: String,
    /// The device reached ip-config (70..=100) in it.
    progressed: bool,
    end: Option<End>,
}

enum End {
    Activated,
    Failed { old: u32, reason: u32 },
}

/// One call to NetworkManager for the serial executor ([`Worker::jobs`]).
enum Job {
    /// The user's connect/disconnect (or what could not even be built); answered by `Message::Done`.
    Attempt { device: String, key: WifiRowKey, generation: u64, action: Result<NmAction, String> },
    /// The calls of one press of a switch (the radio, airplane mode), in their order; answered by `Message::Switched`.
    Switch { number: u64, switching: Switching, actions: Vec<NmAction> },
    /// A press of the hotspot's switch. What it takes is decided when its turn comes ([`switch_hotspot`]); answered by
    /// `Message::Switched`.
    Hotspot { number: u64, wanted: bool },
    /// An action the worker started by itself; answered by `Message::Ran`.
    Run(NmAction),
}

/// Calls to NetworkManager that change its state reach it in the order the worker issued them (a block of autoconnect sent before
/// a manual connect must not land after it, nor the calls of an earlier press of a switch among those of a later one): one thread
/// takes the jobs one by one. A long call holds only this queue, never the worker's loop. The thread ends with the worker.
fn spawn_executor(bus: Arc<dyn NmBus>, tx: mpsc::Sender<Message>) -> mpsc::Sender<Job> {
    let (jobs, queue) = mpsc::channel::<Job>();
    thread::spawn(move || {
        while let Ok(job) = queue.recv() {
            let message = match job {
                Job::Attempt { device, key, generation, action } => Message::Done { device, key, generation, result: action.and_then(|action| bus.action(action)) },
                Job::Switch { number, switching, actions } => Message::Switched(number, switching, run_all(bus.as_ref(), actions)),
                Job::Hotspot { number, wanted } => Message::Switched(number, Switching::Hotspot(wanted), switch_hotspot(bus.as_ref(), wanted)),
                Job::Run(action) => Message::Ran(action_name(&action), bus.action(action).map(|_| ())),
            };
            if tx.send(message).is_err() {
                break;
            }
        }
    });
    jobs
}

/// The calls of a switch: each one is made whatever the one before it was answered; the first failure is the switch's.
fn run_all(bus: &dyn NmBus, actions: Vec<NmAction>) -> Result<(), String> {
    let mut result = Ok(());
    for action in actions {
        if let Err(error) = bus.action(action)
            && result.is_ok()
        {
            result = Err(error);
        }
    }
    result
}

/// Bring the hotspot to `wanted` from what NetworkManager says now, when every call issued before this one is answered: the start of
/// an earlier press is listed by then, and its stop is seen as ending. The worker's last read may be older than both.
fn switch_hotspot(bus: &dyn NmBus, wanted: bool) -> Result<(), String> {
    let raw = bus.read()?;
    hotspot::run(bus, hotspot::plan(&raw, wanted, hotspot::new_password)?)
}

/// The name of an action the worker starts by itself, for the journal: never its values.
fn action_name(action: &NmAction) -> &'static str {
    match action {
        NmAction::Persist { .. } => "persist",
        NmAction::Deactivate { .. } => "deactivate",
        NmAction::BlockAutoconnect { .. } => "block-autoconnect",
        _ => "other",
    }
}

/// The saved key of the shown network, by its profile's path. It lives only while that network's details are shown.
#[derive(Clone, PartialEq, Eq)]
enum KeyState {
    Idle,
    Asking(String),
    Known(String, String),
    Missing(String),
}

impl KeyState {
    fn connection(&self) -> Option<&str> {
        match self {
            KeyState::Idle => None,
            KeyState::Asking(c) | KeyState::Known(c, _) | KeyState::Missing(c) => Some(c),
        }
    }
}

impl WifiHandle {
    /// Start the model on its own thread over a bus that is already connected; `wake` is called after every new snapshot.
    pub fn new(bus: Arc<dyn NmBus>, wake: Box<dyn Fn() + Send>) -> Self {
        Self::connecting(move || Ok(bus), wake, Duration::from_secs(15))
    }

    /// Start the model on its own thread, which makes the bus connection first thing: the caller (the Wayland thread) never waits
    /// for a socket or a handshake. Until the bus is there the snapshot is the empty one, commands wait in the queue; a connection
    /// that fails is published as "NetworkManager unavailable" with the error (and `wake`), the thread ends and [`Self::is_gone`]
    /// tells the owner it may start another handle.
    pub fn connecting(connect: impl FnOnce() -> Result<Arc<dyn NmBus>, String> + Send + 'static, wake: Box<dyn Fn() + Send>, timeout: Duration) -> Self {
        let (tx, rx) = mpsc::channel();
        let latest = Arc::new(Mutex::new(WifiSnapshot::default()));
        let gone = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (worker_latest, worker_tx, worker_gone) = (Arc::clone(&latest), tx.clone(), Arc::clone(&gone));
        thread::spawn(move || match connect() {
            Ok(bus) => Worker::new(bus, worker_tx, worker_latest, wake, timeout).run(rx),
            Err(error) => {
                log::error("wifi-menu", &[("state", "bus-failed"), ("error", &error)]);
                {
                    let mut snapshot = worker_latest.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    snapshot.error = Some(error);
                    snapshot.nm_down = true;
                }
                worker_gone.store(true, std::sync::atomic::Ordering::SeqCst);
                wake();
            }
        });
        Self { tx, latest, gone }
    }

    /// The bus could not be connected: this handle will never answer.
    pub fn is_gone(&self) -> bool {
        self.gone.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The latest published picture, without a bus call.
    pub fn snapshot(&self) -> WifiSnapshot {
        self.latest.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub fn command(&self, command: WifiCommand) {
        let _ = self.tx.send(Message::Command(command));
    }

    /// What the menu is doing now; the same value again changes nothing.
    pub fn set_menu(&self, menu: MenuState) {
        let _ = self.tx.send(Message::Menu(menu));
    }

    pub fn set_filter(&self, filter: String) {
        let _ = self.tx.send(Message::Filter(filter));
    }

    #[cfg(test)]
    pub fn new_with_timeout(bus: Arc<dyn NmBus>, wake: Box<dyn Fn() + Send>, timeout: Duration) -> Self {
        Self::connecting(move || Ok(bus), wake, timeout)
    }

    /// The answer comes when every message sent to the model before this question is handled; every call those messages started has
    /// reached the bus and its answer is handled, except the `held` calls the test itself keeps unanswered; the read of that turn is
    /// made and its snapshot is published. (A signal comes to the model by another thread: it may still be on its way.)
    #[cfg(test)]
    pub(super) fn settled(&self, held: usize) -> mpsc::Receiver<()> {
        let (asker, answer) = mpsc::channel();
        let _ = self.tx.send(Message::Settled { held, asker });
        answer
    }
}

/// A failure as the worker keeps it: with whether the menu was open when it happened (and has stayed open since).
struct Recorded {
    failure: WifiFailure,
    while_open: bool,
}

pub(super) struct Worker {
    bus: Arc<dyn NmBus>,
    tx: mpsc::Sender<Message>,
    /// The serial executor of the actions that change NetworkManager's state.
    jobs: mpsc::Sender<Job>,
    latest: Arc<Mutex<WifiSnapshot>>,
    wake: Box<dyn Fn() + Send>,
    raw: NmData,
    read_at: Instant,
    /// How many reads of NetworkManager have succeeded: the count at a call's answer tells whether one was made after it
    /// ([`Self::unseen`]).
    reads: u64,
    filter: String,
    /// What the menu said last.
    menu: MenuState,
    /// NetworkManager changed since the last read.
    changed: bool,
    errors: HashMap<WifiRowKey, String>,
    failures: HashMap<String, Recorded>,
    last_failure: Option<WifiFailure>,
    tracked: HashMap<String, (String, String)>,
    /// The state each Wi-Fi device was last told to be in (`Device.StateChanged`).
    device_states: HashMap<String, u32>,
    /// Interfaces whose AP accepted an SAE commit in the current authentication (`AuthStatusCode` 0, not yet followed by a state
    /// other than `authenticating`): a refusal after it is the confirm's.
    sae_commit_accepted: HashSet<String>,
    attempts: HashMap<String, Attempt>,
    activation_timeout: Duration,
    nm_down: bool,
    pending: HashSet<WifiRowKey>,
    pending_by_device: HashMap<String, WifiRowKey>,
    generations: HashMap<String, u64>,
    next_scan: Instant,
    /// The user asked for a scan: the next one is sent without waiting for the cadence.
    scan_now: bool,
    last_requested: HashMap<String, Instant>,
    scan_in_flight: HashSet<String>,
    /// Scans NetworkManager accepted and has not finished yet: device -> when it was asked.
    scan_wait: HashMap<String, Instant>,
    /// Devices whose last scan request NetworkManager refused, with its words: the next one goes when the device can scan again.
    scan_refused: HashMap<String, String>,
    /// Refused requests that were the user's refresh: the one sent again is the user's too.
    user_refused: HashSet<String>,
    /// Devices whose running scan answers the user's refresh (sent for it, or already running when it was pressed).
    user_scans: HashSet<String>,
    /// What the last read, or the signal subscription, failed with; the next good read takes it away.
    global_error: Option<String>,
    /// What an action failed with (a switch, the hotspot, the worker's own calls); the user's next command or the menu's close
    /// takes it away.
    action_error: Option<String>,
    /// A command named a network that is no longer in the list; said until the user does something else.
    gone: Option<String>,
    /// Whether Bluetooth was on before airplane mode, which brings it back (`BLUETOOTH_WAS_ON`); entered by the "on" that starts
    /// airplane mode.
    bluetooth_was_on: bool,
    /// The last airplane switch that called Bluetooth: its number, and [`Self::reads`] when it was answered (`None` before that).
    /// Until a read has seen it ([`Self::unseen`]), `bluetooth_was_on` is newer than the read.
    bluetooth_switch: Option<(u64, Option<u64>)>,
    /// The connected network whose details the menu shows (`WifiCommand::ShowSavedKey`).
    key_shown: Option<WifiRowKey>,
    key: KeyState,
    /// The last switch the user moved and its number, until its call is answered (an older switch's answer leaves it).
    switching: Option<(u64, Switching)>,
    switches: u64,
    subscriber_active: bool,
    subscriber_retrying: bool,
    /// Calls handed to another thread and not yet answered (each is answered by exactly one message).
    #[cfg(test)]
    in_flight: usize,
    /// The tests' questions that wait for their number of `in_flight` ([`WifiHandle::settled`]).
    #[cfg(test)]
    settled: Vec<(usize, mpsc::Sender<()>)>,
}

impl Worker {
    pub(super) fn new(bus: Arc<dyn NmBus>, tx: mpsc::Sender<Message>, latest: Arc<Mutex<WifiSnapshot>>, wake: Box<dyn Fn() + Send>, activation_timeout: Duration) -> Worker {
        Worker {
            jobs: spawn_executor(Arc::clone(&bus), tx.clone()),
            bus,
            tx,
            latest,
            wake,
            raw: NmData::default(),
            read_at: Instant::now(),
            reads: 0,
            filter: String::new(),
            menu: MenuState::Closed,
            changed: false,
            errors: HashMap::new(),
            failures: HashMap::new(),
            last_failure: None,
            tracked: HashMap::new(),
            device_states: HashMap::new(),
            sae_commit_accepted: HashSet::new(),
            attempts: HashMap::new(),
            activation_timeout,
            nm_down: false,
            pending: HashSet::new(),
            pending_by_device: HashMap::new(),
            generations: HashMap::new(),
            next_scan: Instant::now(),
            scan_now: false,
            last_requested: HashMap::new(),
            scan_in_flight: HashSet::new(),
            scan_wait: HashMap::new(),
            scan_refused: HashMap::new(),
            user_refused: HashSet::new(),
            user_scans: HashSet::new(),
            global_error: None,
            action_error: None,
            gone: None,
            bluetooth_was_on: true,
            bluetooth_switch: None,
            key_shown: None,
            key: KeyState::Idle,
            switching: None,
            switches: 0,
            subscriber_active: false,
            subscriber_retrying: false,
            #[cfg(test)]
            in_flight: 0,
            #[cfg(test)]
            settled: Vec::new(),
        }
    }

    fn run(mut self, rx: mpsc::Receiver<Message>) {
        self.start_subscriber();
        self.read();
        self.publish();
        loop {
            match rx.recv_timeout(self.sleep()) {
                Ok(message) => self.handle(message),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            while let Ok(message) = rx.try_recv() { self.handle(message); }
            self.expire_attempts();
            if self.changed && self.visible() { self.read(); }
            self.saved_key();
            self.scan_wait.retain(|_, asked| asked.elapsed() < SCAN_WAIT);
            let (in_flight, wait) = (&self.scan_in_flight, &self.scan_wait);
            self.user_scans.retain(|d| in_flight.contains(d) || wait.contains_key(d));
            if self.menu == MenuState::Open && (self.scan_now || Instant::now() >= self.next_scan) { self.scan(); }
            self.publish();
            #[cfg(test)]
            self.answer_settled();
        }
    }

    /// The end of a turn, its snapshot published: answer the questions whose calls are the only ones left.
    #[cfg(test)]
    fn answer_settled(&mut self) {
        let in_flight = self.in_flight;
        for (_, asker) in self.settled.extract_if(.., |(held, _)| *held == in_flight) {
            let _ = asker.send(());
        }
    }

    fn start_subscriber(&mut self) {
        self.subscriber_active = true;
        let (events, event_rx) = mpsc::channel();
        let (event_bus, event_tx) = (Arc::clone(&self.bus), self.tx.clone());
        // Two threads, because `subscribe` may stay in its call for as long as the bus lives (the system bus adapter reads the
        // signal stream there): one listens, the other hands every signal to the model while the first is still listening.
        // (Forwarding only after `subscribe` returned never forwarded a live signal: the menu learned of a change only at its
        // next opening.) The end of the subscription goes through the same queue as its signals: sent past it, it could overtake
        // the last signal, which then counted as a sign of life of the next subscription and allowed one more restart. The
        // forwarder ends with the subscription and with the model.
        thread::spawn(move || {
            thread::spawn(move || {
                while let Ok(event) = event_rx.recv() {
                    let last = matches!(event, NmEvent::Ended(_));
                    if event_tx.send(Message::Event(event)).is_err() || last { break; }
                }
            });
            let result = event_bus.subscribe(events.clone());
            let _ = events.send(NmEvent::Ended(result.err().unwrap_or_else(|| "Signal subscription ended".into())));
        });
    }

    /// How long the thread may sleep: until the next scan or the end of a scan's wait while the menu is open; else until a message.
    fn sleep(&self) -> Duration {
        let now = Instant::now();
        let deadline = self.attempts.values().filter_map(|a| a.deadline).map(|d| d.saturating_duration_since(now)).min().unwrap_or(Duration::from_secs(3600));
        if !self.visible() { return deadline; }
        let scan = if self.menu == MenuState::Typing { Duration::from_secs(3600) } else { self.next_scan.saturating_duration_since(now) };
        let wait = self.scan_wait.values().map(|asked| (*asked + SCAN_WAIT).saturating_duration_since(now)).min().unwrap_or(Duration::from_secs(3600));
        scan.min(wait).min(deadline)
    }

    fn visible(&self) -> bool {
        self.menu != MenuState::Closed
    }

    fn menu_now(&mut self, menu: MenuState) {
        let before = std::mem::replace(&mut self.menu, menu);
        if menu == before { return; }
        if menu == MenuState::Closed {
            self.scan_now = false;
            self.scan_wait.clear();
            self.key_shown = None;
            self.gone = None;
            self.action_error = None;
            // what failed during this opening is no news of the next one
            for recorded in self.failures.values_mut() {
                recorded.while_open = false;
            }
            return;
        }
        if before == MenuState::Closed {
            if !self.subscriber_active {
                self.subscriber_retrying = false;
                self.start_subscriber();
            }
            self.changed = true;
        }
        self.next_scan = Instant::now();
    }

    pub(super) fn handle(&mut self, message: Message) {
        match message {
            Message::Menu(menu) => self.menu_now(menu),
            Message::Filter(filter) => self.filter = filter,
            Message::Event(NmEvent::Wpa { ifname, fact }) => self.wpa_fact(&ifname, fact),
            Message::Event(NmEvent::Ended(error)) => {
                self.subscriber_active = false;
                self.changed = false;
                self.raw = NmData::default();
                self.global_error = Some(error);
                self.nm_down = true;
                if self.visible() && !self.subscriber_retrying {
                    self.subscriber_retrying = true;
                    self.start_subscriber();
                    self.changed = true;
                }
            }
            Message::Event(event) => {
                self.subscriber_retrying = false;
                if let NmEvent::DeviceState { device, new, old, reason } = event {
                    self.scan_again(&device, new);
                    self.device_state(device, new, old, reason);
                }
                self.changed = true;
            }
            Message::Command(command) => self.command(command),
            Message::Done { device, key, generation, result } => {
                #[cfg(test)]
                {
                    self.in_flight -= 1;
                }
                if self.generations.get(&device).copied() == Some(generation) {
                    self.pending.remove(&key);
                    self.pending_by_device.remove(&device);
                    if let Some(attempt) = self.attempts.get_mut(&device) {
                        attempt.answered = Some(self.reads);
                    }
                    match result {
                        Ok(active) if !active.is_empty() => match self.attempts.get_mut(&device) {
                            Some(attempt) if attempt.timed_out => {
                                if !attempt.deactivated {
                                    attempt.deactivated = true;
                                    self.run_action(NmAction::Deactivate { active });
                                }
                            }
                            Some(_) => self.own_activation(&device, active),
                            None => {}
                        },
                        Err(error) => {
                            self.attempts.remove(&device);
                            self.errors.insert(key, error);
                        }
                        _ => {}
                    }
                }
                self.changed = true;
            }
            Message::Switched(number, switching, result) => {
                #[cfg(test)]
                {
                    self.in_flight -= 1;
                }
                if self.switching.is_some_and(|(n, _)| n == number) {
                    self.switching = None;
                }
                if let Some((_, answered)) = self.bluetooth_switch.as_mut().filter(|(n, _)| *n == number) {
                    *answered = Some(self.reads);
                }
                if let Err(error) = result {
                    let (name, on) = match switching {
                        Switching::Wireless(on) => ("wireless", on),
                        Switching::Airplane(on) => ("airplane", on),
                        Switching::Hotspot(on) => ("hotspot", on),
                    };
                    log::error("wifi-menu", &[("state", "switch-failed"), ("switch", name), ("on", &on.to_string()), ("error", &error)]);
                    // an older switch's refusal is not the news any more: the user has moved a switch since
                    if number == self.switches {
                        self.action_error = Some(error);
                    }
                }
                // some steps may have gone through before the one that failed
                self.changed = true;
            }
            Message::Ran(action, result) => {
                #[cfg(test)]
                {
                    self.in_flight -= 1;
                }
                if let Err(error) = result {
                    log::error("wifi-menu", &[("state", "action-failed"), ("action", action), ("error", &error)]);
                    self.action_error = Some(error);
                }
                self.changed = true;
            }
            Message::ScanDone { device, asked, result } => {
                #[cfg(test)]
                {
                    self.in_flight -= 1;
                }
                self.scan_in_flight.remove(&device);
                match result {
                    // the scan was asked at its request, and the last read may already show it over (its answer can come after the
                    // read that saw NetworkManager's new `LastScan`): only a scan the last read has not seen end is waited for
                    Ok(_) => {
                        self.scan_refused.remove(&device);
                        self.user_refused.remove(&device);
                        if !scan_over(&self.raw, self.read_at, &device, asked) {
                            self.scan_wait.insert(device, asked);
                        }
                    }
                    // NetworkManager refuses while the device is unavailable, or for want of permission (older versions also while
                    // connecting): asking again on a clock does not help. See [`Self::scan_again`]; else the usual cadence.
                    // (A refused request is no scan: it does not count for the limit between two.)
                    Err(error) => {
                        self.last_requested.remove(&device);
                        if self.user_scans.contains(&device) {
                            self.user_refused.insert(device.clone());
                        }
                        if self.scan_refused.get(&device) != Some(&error) {
                            log::info("wifi-menu", &[("state", "scan-refused"), ("device", &device), ("error", &error)]);
                            self.scan_refused.insert(device, error);
                        }
                    }
                }
            }
            Message::SavedKey { connection, result } => {
                #[cfg(test)]
                {
                    self.in_flight -= 1;
                }
                // the answer of the request still wanted; one that comes after the details closed is dropped with its key
                if self.key != KeyState::Asking(connection.clone()) {
                    return;
                }
                self.key = match result {
                    Ok(Some(value)) => KeyState::Known(connection, value),
                    Ok(None) => {
                        log::info("wifi-menu", &[("state", "no-saved-key"), ("connection", &connection)]);
                        KeyState::Missing(connection)
                    }
                    Err(error) => {
                        log::error("wifi-menu", &[("state", "saved-key-failed"), ("connection", &connection), ("error", &error)]);
                        KeyState::Missing(connection)
                    }
                };
            }
            #[cfg(test)]
            Message::Settled { held, asker } => self.settled.push((held, asker)),
        }
    }

    /// The saved key follows what is shown: asked once when the shown network is connected and its profile keeps a key,
    /// forgotten as soon as it is not shown (another network, the details closed, the menu closed, the network gone).
    fn saved_key(&mut self) {
        let wanted = self.key_shown.as_ref().filter(|_| self.visible()).and_then(|key| {
            let profile = self.raw.profiles.iter().find(|p| p.path == key.connection_path)?;
            let connected = self.raw.actives.iter().any(|a| a.connection_path == profile.path && a.device_path == key.ap_path && a.state == 2);
            connected.then(|| profile.secret_key.clone().map(|name| (profile.path.clone(), name)))?
        });
        let Some((connection, name)) = wanted else {
            self.key = KeyState::Idle;
            return;
        };
        if self.key.connection() == Some(connection.as_str()) {
            return;
        }
        self.key = KeyState::Asking(connection.clone());
        let (bus, tx) = (Arc::clone(&self.bus), self.tx.clone());
        thread::spawn(move || {
            let result = bus.security_secrets(&connection).map(|secrets| secret_value(&secrets, &name));
            let _ = tx.send(Message::SavedKey { connection, result });
        });
        #[cfg(test)]
        {
            self.in_flight += 1;
        }
    }

    /// A device whose scan was refused has left a connection attempt or become available (disconnected, activated, failed): it
    /// is asked again now.
    fn scan_again(&mut self, device: &str, new: u32) {
        if !self.visible() || !matches!(new, 30 | 100 | 120) || !self.scan_refused.contains_key(device) { return; }
        if self.user_refused.contains(device) {
            self.scan_now = true;
        }
        self.next_scan = Instant::now();
    }

    fn command(&mut self, command: WifiCommand) {
        // the user does something: what the previous action failed with is no longer the news
        if !matches!(command, WifiCommand::RequestScan | WifiCommand::ShowSavedKey(_)) {
            self.action_error = None;
        }
        match command {
            WifiCommand::RequestScan => {
                if self.menu == MenuState::Open {
                    self.scan_now = true;
                }
            }
            WifiCommand::SetWireless(enabled) => {
                if !enabled { self.cancel_attempts(); }
                self.switch(Switching::Wireless(enabled), vec![NmAction::SetWireless(enabled)]);
            }
            WifiCommand::SetAirplane(on) => {
                // `build_airplane_commands`: on = every radio and Bluetooth off; off = Wi-Fi on, and Bluetooth if it was on before
                let actions = if on {
                    self.cancel_attempts();
                    // a read that has not seen the worker's own last Bluetooth call does not say what Bluetooth is now, and what is
                    // remembered does: after an "off" it is on exactly when that brought it back, after an "on" nothing new is entered.
                    // An "on" when airplane mode is on already (pressed on an older picture) does not start it: Bluetooth is off then
                    // because of airplane mode, not before it
                    if !airplane_on(&self.raw) && self.bluetooth_switch.is_none_or(|(_, answered)| !self.unseen(answered)) {
                        self.bluetooth_was_on = self.raw.bluetooth_powered == Some(true);
                    }
                    let mut all = vec![NmAction::SetWireless(false), NmAction::SetWwan(false)];
                    if self.raw.bluetooth_powered.is_some() {
                        all.push(NmAction::SetBluetooth(false));
                    }
                    all
                } else {
                    let mut all = vec![NmAction::SetWireless(true)];
                    if self.bluetooth_was_on && self.raw.bluetooth_powered.is_some() {
                        all.push(NmAction::SetBluetooth(true));
                    }
                    all
                };
                let bluetooth = actions.iter().any(|a| matches!(a, NmAction::SetBluetooth(_)));
                let number = self.switch(Switching::Airplane(on), actions);
                if bluetooth {
                    self.bluetooth_switch = Some((number, None));
                }
            }
            WifiCommand::ShowSavedKey(key) => self.key_shown = key,
            WifiCommand::SetHotspot(wanted) => {
                let number = self.switched(Switching::Hotspot(wanted));
                self.submit(Job::Hotspot { number, wanted });
            }
            WifiCommand::Activate { ref key } | WifiCommand::AddAndActivate { ref key, .. } | WifiCommand::Rekey { ref key, .. } | WifiCommand::Deactivate { ref key } => {
                let key = key.clone();
                let Some(row) = build_rows(&self.raw, "", &self.errors, &self.pending).into_iter().find(|r| r.key == key) else {
                    let name = self.latest.lock().unwrap_or_else(std::sync::PoisonError::into_inner).rows.iter().find(|r| r.key == key).map(|r| r.ssid.clone()).unwrap_or_else(|| {
                        let raw = key.ap_path.split('%').next().unwrap_or("Network");
                        if raw.len() % 2 != 0 { raw.to_string() } else {
                            raw.as_bytes().as_chunks::<2>().0.iter()
                                .map(|pair| std::str::from_utf8(pair).ok().and_then(|part| u8::from_str_radix(part, 16).ok()))
                                .collect::<Option<Vec<_>>>()
                                .map_or_else(|| raw.to_string(), |bytes| String::from_utf8_lossy(&bytes).into_owned())
                        }
                    });
                    self.gone = Some(name);
                    return;
                };
                self.gone = None;
                let device = row.device_path.clone();
                let action = command_action(&command, &row, &self.raw, self.connecting(&device, &key));
                // the user starts something else: what failed before is no longer the news
                self.errors.remove(&key);
                self.failures.remove(&row.key.connection_path);
                self.failures.remove(&row.ssid);
                if self.last_failure.as_ref().is_some_and(|f| f.ssid == row.ssid) { self.last_failure = None; }
                // a disconnect of a network that is not in use (pressed on an older picture) is that row's news and nothing more: the
                // device goes on with what the user did ask of it, and the record and the answer of that stay valid
                if let (WifiCommand::Deactivate { .. }, Err(error)) = (&command, &action) {
                    self.errors.insert(key, error.clone());
                    self.changed = true;
                    return;
                }
                let generation = *self.generations.entry(device.clone()).and_modify(|n| *n += 1).or_insert(1);
                if let Some(previous) = self.pending_by_device.insert(device.clone(), key.clone()) {
                    self.pending.remove(&previous);
                }
                if !matches!(command, WifiCommand::Deactivate { .. }) {
                    self.pending.insert(key.clone());
                }
                // whatever the device was doing for the previous command is no longer wanted: a disconnect starts no attempt of its own
                self.attempts.remove(&device);
                if !matches!(command, WifiCommand::Deactivate { .. }) {
                    // only what the device does from now on says how far this attempt got, not the network it is still on
                    self.device_states.remove(&device);
                    let kind = match command { WifiCommand::AddAndActivate { .. } => AttemptKind::Trial, WifiCommand::Rekey { .. } => AttemptKind::Rekey, _ => AttemptKind::Saved };
                    self.attempts.insert(device.clone(), Attempt { key: key.clone(), ssid: row.ssid.clone(), origin: row.saved_connection_path.clone(), active: None, kind, deadline: Some(Instant::now() + self.activation_timeout), started: false, answered: None, timed_out: false, deactivated: false, early: None });
                }
                self.submit(Job::Attempt { device, key, generation, action });
            }
        }
    }

    /// No read can have seen yet what a call of the worker's own did: it is not answered, or NetworkManager was not read since its
    /// answer (`answered`: [`Self::reads`] at that moment). Only that long the worker's record of the call says more than the read.
    fn unseen(&self, answered: Option<u64>) -> bool {
        answered.is_none_or(|reads| reads == self.reads)
    }

    /// The worker's own record that this very network is being connected. The click's mark goes with the answer of the connect
    /// call, and the last read may be older than the activation: until the next one the attempt answers. After it an attempt whose
    /// activation was seen on the device does (it ends with that activation), and one that has not started does while the read holds
    /// its own active connection, not ending or over. One whose active connection is not there may have been replaced by another
    /// network, and what the device is on is the read's to say. (That absence ends no attempt here: the signal that explains it may
    /// still be on its way.)
    fn connecting(&self, device: &str, key: &WifiRowKey) -> Connecting {
        let Some(attempt) = self.attempts.get(device).filter(|a| a.key == *key && !a.timed_out) else { return Connecting::No };
        if attempt.started {
            return Connecting::OnDevice;
        }
        match (&attempt.active, self.own_state(attempt)) {
            (Some(active), Some(0 | 1)) => Connecting::Waiting(active.clone()),
            (_, Some(2)) => Connecting::OnDevice,
            _ if self.unseen(attempt.answered) => Connecting::OnDevice,
            _ => Connecting::No,
        }
    }

    /// The state of the attempt's own active connection in the last read: 0 unknown (it waits), 1 activating, 2 activated, 3 ending,
    /// 4 over; `None` when it is not there, or the attempt does not know its path yet.
    fn own_state(&self, attempt: &Attempt) -> Option<u32> {
        let own = attempt.active.as_ref()?;
        self.raw.actives.iter().find(|a| &a.path == own).map(|a| a.state)
    }

    /// The user turned the radio off: no attempt is wanted any more, its end is not a failure and its late answer is not news.
    fn cancel_attempts(&mut self) {
        for (device, attempt) in std::mem::take(&mut self.attempts) {
            self.pending.remove(&attempt.key);
            self.pending_by_device.remove(&device);
            self.generations.entry(device).and_modify(|n| *n += 1);
        }
    }

    /// The user moved a switch: it is what the status line says until its call is answered.
    fn switched(&mut self, switching: Switching) -> u64 {
        self.switches += 1;
        self.switching = Some((self.switches, switching));
        self.switches
    }

    /// Send a switch's actions, after everything the worker has issued before; the first failure is the menu's error line. The
    /// switch's number.
    fn switch(&mut self, switching: Switching, actions: Vec<NmAction>) -> u64 {
        let number = self.switched(switching);
        self.submit(Job::Switch { number, switching, actions });
        number
    }

    fn run_action(&mut self, action: NmAction) {
        self.submit(Job::Run(action));
    }

    /// Hand a call to the executor. When the executor is gone (its thread died) nothing will ever answer: the worker, which owns
    /// what the call would have answered, ends it here with an error the menu shows, and the user's command is no longer pending, nor
    /// the switch in progress.
    fn submit(&mut self, job: Job) {
        let Err(mpsc::SendError(job)) = self.jobs.send(job) else {
            #[cfg(test)]
            {
                self.in_flight += 1;
            }
            return;
        };
        let error = "The call to NetworkManager could not be sent".to_string();
        log::error("wifi-menu", &[("state", "executor-gone"), ("error", &error)]);
        match job {
            Job::Attempt { device, key, .. } => {
                self.pending.remove(&key);
                self.pending_by_device.remove(&device);
                self.attempts.remove(&device);
                self.errors.insert(key, error);
            }
            Job::Switch { number, .. } | Job::Hotspot { number, .. } => {
                if self.switching.is_some_and(|(n, _)| n == number) {
                    self.switching = None;
                }
                self.action_error = Some(error);
            }
            Job::Run(_) => self.action_error = Some(error),
        }
        self.changed = true;
    }

    /// The answer of the attempt's own activate call: this active connection is its activation, and no other. What the device did
    /// before the answer came (its events arrive on another path than the call's answer) is settled now: an activation seen at
    /// prepare that was this one is the attempt's, with whatever it already reached; any other was not the attempt's.
    fn own_activation(&mut self, device: &str, active: String) {
        let Some(attempt) = self.attempts.get_mut(device) else { return };
        attempt.active = Some(active.clone());
        let Some(early) = attempt.early.take().filter(|e| e.active == active) else {
            // nothing seen at prepare was this one (or nothing could be read): the device's state now says whether it is
            self.confirm_own(device);
            return;
        };
        attempt.started = true;
        if early.progressed {
            attempt.deadline = None;
        }
        let Early { active, profile, end, .. } = early;
        match end {
            Some(End::Activated) => {
                self.tracked.insert(device.to_string(), (active, profile));
                self.activated(device);
            }
            Some(End::Failed { old, reason }) => {
                self.tracked.insert(device.to_string(), (active, profile));
                self.failed(device, old, reason);
            }
            None => {}
        }
    }

    /// The attempt knows its own active connection; the device is asked which one it activates now. Only that very path makes the
    /// attempt started (and, at ip-config or beyond, what it already reached); any other is not the attempt's and changes nothing.
    fn confirm_own(&mut self, device: &str) {
        let Some(state) = self.device_states.get(device).copied().filter(|s| (40..=100).contains(s)) else { return };
        let Some(own) = self.attempts.get(device).filter(|a| !a.started && !a.timed_out).and_then(|a| a.active.clone()) else { return };
        let Some((active, profile)) = self.bus.activating(device).ok().flatten().filter(|(active, _)| *active == own) else { return };
        if let Some(attempt) = self.attempts.get_mut(device) {
            attempt.started = true;
            if state >= 70 {
                attempt.deadline = None;
            }
        }
        if state == 100 {
            self.tracked.insert(device.to_string(), (active, profile));
            self.activated(device);
        }
    }

    /// The device's activation ended while the attempt did not yet know whether it was its own: remembered for [`Self::own_activation`].
    fn note_early_end(&mut self, device: &str, end: End) {
        if let Some(early) = self.attempts.get_mut(device).filter(|a| !a.started).and_then(|a| a.early.as_mut()) {
            early.end = Some(end);
        }
    }

    fn record_failure(&mut self, profile: Option<String>, failure: WifiFailure) {
        let key = profile.unwrap_or_else(|| failure.ssid.clone());
        // what the network itself said (the password was refused) is not replaced by the vaguer word NetworkManager finds for the
        // same end; only the user's next command or a connection clears it
        if !failure.auth_rejected && self.failures.get(&key).is_some_and(|old| old.failure.auth_rejected && old.failure.ssid == failure.ssid) {
            return;
        }
        let while_open = self.visible();
        self.failures.insert(key, Recorded { failure: failure.clone(), while_open });
        self.last_failure = Some(failure);
    }

    /// The saved profile (as of the last read) with this path: its network name and whether its key ever worked. NetworkManager
    /// stamps a profile's `timestamp` when its activation succeeds (`nm-active-connection.c:283`), so 0 means never.
    fn saved_profile(&self, path: &str) -> Option<(String, bool)> {
        self.raw.profiles.iter().find(|p| p.path == path).map(|p| (String::from_utf8_lossy(&p.ssid).into_owned(), p.timestamp > 0))
    }

    /// The picture is read only while the menu is open (and at start), but a failure or a refused password is handled whether the
    /// menu is open or not: an event about a device or profile that the last read does not hold reads NetworkManager once now.
    /// (Live run 06.12, virtual radio: the menu had not been opened since the device and its profile appeared, the refusal found
    /// neither and was dropped, and NetworkManager went on retrying the old key.)
    fn know(&mut self, known: impl Fn(&NmData) -> bool) {
        if !known(&self.raw) {
            self.read();
        }
    }

    /// `Device.StateChanged(new, old, reason)`: the one place that knows why an activation failed, because NetworkManager moves
    /// failed -> disconnected(none) within a millisecond and a later read sees only the second. Runs with the menu open or closed.
    fn device_state(&mut self, device: String, new: u32, old: u32, reason: u32) {
        self.device_states.insert(device.clone(), new);
        if new == 40 && let Some(interface) = self.interface_of(&device) {
            // a new activation starts a new authentication story
            self.sae_commit_accepted.remove(&interface);
        }
        // an attempt that was cut short by its deadline is over once the device goes idle or starts something else
        if matches!(new, 20 | 30 | 40 | 120) && self.attempts.get(&device).is_some_and(|a| a.timed_out) {
            self.attempts.remove(&device);
        }
        if matches!(new, 20 | 30 | 110) {
            // an attempt lives as long as its own activation: once the device has left it, the next one to succeed is not its
            // success. A late event of the network before it says the same states while the device is already at the attempt's own.
            if let Some(own) = self.attempts.get(&device).filter(|a| a.started).map(|a| a.active.clone()) {
                let now = self.bus.activating(&device).ok().flatten().map(|(active, _)| active);
                if now != own { self.end_attempt(&device); }
            }
            self.tracked.remove(&device);
        }
        // which profile is activating is read when the device enters prepare (and again at a later step if that read found
        // nothing): the property is gone as soon as the activation ends
        let unconfirmed = (41..=100).contains(&new) && self.attempts.get(&device).is_some_and(|a| !a.started && !a.timed_out);
        if new == 40 || ((41..=90).contains(&new) && !self.tracked.contains_key(&device)) || unconfirmed {
            let activating = self.bus.activating(&device).ok().flatten();
            if let Some((active, profile)) = &activating {
                self.tracked.insert(device.clone(), (active.clone(), profile.clone()));
                if self.attempts.get(&device).is_some_and(|a| a.started && a.active.as_ref() != Some(active)) { self.end_attempt(&device); }
            }
            // an attempt owns the activation whose path its own activate call returned, and no other: NetworkManager's own retry
            // of a profile enters prepare too. Before the call's answer the path is not known: what is seen is only remembered.
            // The path of the attempt's own call is its identity: when it is known it is confirmed from what the device is seen to
            // activate, at prepare or, when that read found nothing, at a later step. Never another path.
            if let Some(attempt) = self.attempts.get_mut(&device)
                && !attempt.started
                && !attempt.timed_out
            {
                if new == 40 {
                    attempt.early = None;
                }
                match (&attempt.active, activating) {
                    (Some(own), Some((active, _))) if *own == active => attempt.started = true,
                    (None, Some((active, profile))) if attempt.early.is_none() => attempt.early = Some(Early { active, profile, progressed: false, end: None }),
                    _ => {}
                }
            }
        }
        // ip-config reached: the network took the key, and the deadline of the user's command has done its work
        if (70..=100).contains(&new) && let Some(attempt) = self.attempts.get_mut(&device) {
            if attempt.started {
                attempt.deadline = None;
            } else if let Some(early) = &mut attempt.early {
                early.progressed = true;
            }
        }
        if new == 100 {
            self.note_early_end(&device, End::Activated);
            self.activated(&device);
        }
        if new == 120 {
            self.note_early_end(&device, End::Failed { old, reason });
            self.failed(&device, old, reason);
        }
    }

    /// The attempt's activation is over without a result of its own (the user or NetworkManager started another network).
    fn end_attempt(&mut self, device: &str) {
        if let Some(attempt) = self.attempts.remove(device) { self.pending.remove(&attempt.key); }
    }

    fn activated(&mut self, device: &str) {
        let tracked = self.tracked.remove(device).or_else(|| self.bus.activating(device).ok().flatten());
        let ours = self.attempts.get(device).is_some_and(|a| a.started);
        // whoever started it (the menu or NetworkManager by itself), the network is connected now
        if let Some((active, profile)) = &tracked {
            let ssid = self.attempts.get(device).filter(|a| a.started && a.active.as_ref() == Some(active)).map(|a| a.ssid.clone());
            self.forget_failures(device, profile, ssid);
            self.key_worked(profile);
        }
        if !ours { return; }
        let Some(attempt) = self.attempts.remove(device) else { return };
        // the activation that succeeded must be the attempt's own: only then its profile is kept and the old one replaced
        let Some((_, connection)) = tracked.filter(|(active, _)| attempt.active.as_ref() == Some(active)) else {
            self.pending.remove(&attempt.key);
            return;
        };
        // a trial profile (new network, or a saved one with a new key) is kept only now that it has worked
        if matches!(attempt.kind, AttemptKind::Trial | AttemptKind::Rekey) {
            let replace = if matches!(attempt.kind, AttemptKind::Rekey) { attempt.origin } else { None };
            // the profile that is active is the saved network itself, not a trial for it: nothing to persist or replace
            if replace.as_deref() == Some(connection.as_str()) {
                log::error("wifi-menu", &[("state", "persist-refused"), ("reason", "trial is the saved profile"), ("connection", &connection)]);
                return;
            }
            self.run_action(NmAction::Persist { connection, replace });
        }
    }

    /// The network of this profile is connected on the device: what it failed with before is forgotten — the rows' errors (of its
    /// saved profiles and of the row it had before it was saved) and its failures. Other networks keep theirs. `ssid` is the
    /// attempt's, when the connection is the menu's own.
    fn forget_failures(&mut self, device: &str, profile: &str, ssid: Option<String>) {
        if self.errors.is_empty() && self.failures.is_empty() && self.last_failure.is_none() { return; }
        if ssid.is_none() {
            self.know(|raw| raw.profiles.iter().any(|p| p.path == profile));
        }
        let ssid = ssid.map(String::into_bytes).or_else(|| self.raw.profiles.iter().find(|p| p.path == profile).map(|p| p.ssid.clone()));
        self.failures.remove(profile);
        let name = ssid.as_deref().map(|s| String::from_utf8_lossy(s).into_owned());
        if let Some(name) = &name {
            self.failures.retain(|_, f| &f.failure.ssid != name);
            if self.last_failure.as_ref().is_some_and(|f| &f.ssid == name) { self.last_failure = None; }
        }
        // the row of a network without a profile (`build_rows`)
        let unsaved = ssid.as_ref().map(|s| format!("{}%{device}", s.iter().map(|b| format!("{b:02x}")).collect::<String>()));
        let profiles = &self.raw.profiles;
        self.errors.retain(|key, _| {
            let saved = key.ap_path == device && (key.connection_path == profile || profiles.iter().any(|p| p.path == key.connection_path && Some(&p.ssid) == ssid.as_ref()));
            !saved && unsaved.as_ref() != Some(&key.ap_path)
        });
    }

    /// The profile's key has just worked. NetworkManager stamps its `timestamp` now; the last picture gets the same at once, so a
    /// refusal that comes before the next read (the menu is closed) knows the key was good. The next read replaces it whole.
    fn key_worked(&mut self, profile: &str) {
        if let Some(saved) = self.raw.profiles.iter_mut().find(|p| p.path == profile && p.timestamp == 0) {
            saved.timestamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(1, |d| d.as_secs());
        }
    }

    fn failed(&mut self, device: &str, old: u32, reason: u32) {
        let tracked = self.tracked.remove(device);
        let ours = self.attempts.get(device).is_some_and(|a| a.started || tracked.as_ref().zip(a.active.as_ref()).is_some_and(|((active, _), a)| active == a));
        let attempt = if ours { self.attempts.remove(device) } else { None };
        if let Some(attempt) = &attempt { self.pending.remove(&attempt.key); }
        let saved_path = attempt.as_ref().map_or_else(|| tracked.as_ref().map(|(_, p)| p.clone()), |a| a.origin.clone());
        if let Some(path) = saved_path.clone() {
            self.know(|raw| raw.profiles.iter().any(|p| p.path == path));
        }
        let saved = saved_path.as_deref().and_then(|p| self.saved_profile(p));
        let ssid = attempt.as_ref().map(|a| a.ssid.clone()).or_else(|| saved.as_ref().map(|(ssid, _)| ssid.clone())).unwrap_or_default();
        if ssid.is_empty() || !is_failure(reason) { return; }
        // the key is proven when it ever worked on this profile, or this very attempt got as far as asking for an address
        let tried_new_key = attempt.as_ref().is_some_and(|a| matches!(a.kind, AttemptKind::Trial | AttemptKind::Rekey));
        let key_proven = !tried_new_key && saved.is_some_and(|(_, worked)| worked) || old >= 70;
        let failure = WifiFailure { reason, ssid, key_proven, auth_rejected: false, timeout: false };
        self.record_failure(saved_path, failure);
    }

    /// D5: the user's command is given up on when its deadline passes before the device got as far as ip-config. Only that active
    /// connection is deactivated (`Manager.DeactivateConnection` leaves the device free to fall back to another network;
    /// `Device.Disconnect` would block autoconnect, `nm-device.c:15237`).
    /// An attempt the device never started may have been replaced by another network long ago: NetworkManager is read once now, and
    /// when the attempt's own active connection is not there any more the attempt is over, with nothing failed and nothing to end.
    /// (Its own failure, had there been one, was recorded when its signal came.) A read that fails says nothing of it.
    pub(super) fn expire_attempts(&mut self) {
        let now = Instant::now();
        let expired: Vec<String> = self.attempts.iter().filter(|(_, a)| a.deadline.is_some_and(|d| d <= now) && !a.timed_out).map(|(d, _)| d.clone()).collect();
        let waiting = |attempt: &Attempt| !attempt.started && attempt.active.is_some();
        let known = expired.iter().filter_map(|d| self.attempts.get(d)).any(waiting) && self.read();
        for device in expired {
            if known && self.attempts.get(&device).is_some_and(|a| waiting(a) && self.own_state(a).is_none()) {
                self.end_attempt(&device);
                continue;
            }
            let Some(attempt) = self.attempts.get_mut(&device) else { continue };
            attempt.deadline = None;
            attempt.timed_out = true;
            let (active, origin, ssid, key) = (attempt.active.clone(), attempt.origin.clone(), attempt.ssid.clone(), attempt.key.clone());
            let tried_new_key = matches!(attempt.kind, AttemptKind::Trial | AttemptKind::Rekey);
            let worked = origin.as_deref().and_then(|p| self.saved_profile(p)).is_some_and(|(_, worked)| worked);
            self.pending.remove(&key);
            self.record_failure(origin, WifiFailure { reason: 0, ssid, key_proven: !tried_new_key && worked, auth_rejected: false, timeout: true });
            if let Some(active) = active { self.run_action(NmAction::Deactivate { active }); }
        }
    }

    /// The interface name (`wlan0`) of a Wi-Fi device of the last read.
    fn interface_of(&self, device: &str) -> Option<String> {
        self.raw.devices.iter().find(|d| d.path == device).map(|d| d.interface.clone()).filter(|i| !i.is_empty())
    }

    /// What wpa_supplicant said about an interface (`wpa.rs`). The AP's SAE answers: the commit is accepted with status 0 (an
    /// `AuthStatusCode` of 0), the confirm that follows is rejected with another status when the password is wrong (`events.c:6817`
    /// notifies every authentication frame; `sme.c:2996-2998` ends a confirm of any status but 0). A rejection with no accepted commit
    /// before it in the same authentication (the state stayed `authenticating`) is not the password's: the AP refused to start.
    fn wpa_fact(&mut self, ifname: &str, fact: WpaFact) {
        match fact {
            WpaFact::State(state) => {
                if state != "authenticating" {
                    self.sae_commit_accepted.remove(ifname);
                }
            }
            WpaFact::AuthStatus(0) => {
                self.sae_commit_accepted.insert(ifname.to_string());
            }
            WpaFact::AuthStatus(status) => {
                // the statuses an AP answers a wrong password's confirm with; any other (17 = full, 30 = try later, ...) is its own trouble
                if self.sae_commit_accepted.remove(ifname) && matches!(status, UNSPECIFIED_FAILURE | CHALLENGE_FAILURE) {
                    self.password_refused(ifname, true);
                }
            }
            WpaFact::PskMismatch | WpaFact::SaePasswordMismatch => self.password_refused(ifname, false),
        }
    }

    /// The network refused the password while the device was activating a profile (states prepare..need-auth, 40-60): the
    /// failure is "the password did not fit" at once, and the activation is ended like a deadline ends it (`Manager.
    /// DeactivateConnection` of that active connection). A saved profile whose key had worked before has a router with a new
    /// password: NetworkManager's own retries of it stop too (`NmAction::BlockAutoconnect`), until it is activated by hand.
    /// `sae_rule`: the fact is an SAE confirm rejection, which counts only for a profile with `key-mgmt=sae`.
    fn password_refused(&mut self, ifname: &str, sae_rule: bool) {
        self.know(|raw| raw.devices.iter().any(|d| d.interface == ifname));
        let Some(device) = self.raw.devices.iter().find(|d| d.interface == ifname).map(|d| (d.path.clone(), d.state)) else { return };
        let (device, read_state) = device;
        // the fact names only the interface: one said of the network before may be handled after the command for the next. The command
        // cleared the device's state, and NetworkManager announces prepare and config before it hands the network to wpa_supplicant:
        // while the device has an attempt, only a signal since its command says that the device is in an activation. The read's state
        // is the word for an activation nobody asked for here (the panel started in the middle of it).
        let state = match self.device_states.get(&device) {
            Some(state) => *state,
            None if self.attempts.contains_key(&device) => return,
            None => read_state,
        };
        if !(40..=60).contains(&state) {
            return;
        }
        let Some((active, profile)) = self.tracked.get(&device).cloned().or_else(|| self.bus.activating(&device).ok().flatten()) else { return };
        // the profile (of an attempt the menu has just started, or one NetworkManager retries by itself) may be newer than the last read
        self.know(|raw| raw.profiles.iter().any(|p| p.path == profile));
        if sae_rule && !self.raw.profiles.iter().any(|p| p.path == profile && p.security == SecurityType::Sae) {
            return;
        }
        if self.attempts.get(&device).is_some_and(|a| a.timed_out) {
            return;
        }
        let ours = self.attempts.get(&device).is_some_and(|a| a.started || a.active.as_deref() == Some(active.as_str()));
        let (origin, tried_new_key, ssid) = match self.attempts.get(&device).filter(|_| ours) {
            Some(a) => (a.origin.clone(), matches!(a.kind, AttemptKind::Trial | AttemptKind::Rekey), a.ssid.clone()),
            None => {
                let ssid = self.raw.profiles.iter().find(|p| p.path == profile).map(|p| String::from_utf8_lossy(&p.ssid).into_owned()).unwrap_or_default();
                (Some(profile.clone()), false, ssid)
            }
        };
        if ssid.is_empty() {
            return;
        }
        let worked = origin.as_deref().and_then(|p| self.saved_profile(p)).is_some_and(|(_, worked)| worked);
        let key_proven = !tried_new_key && worked;
        if let Some(attempt) = self.attempts.get_mut(&device).filter(|_| ours) {
            attempt.deadline = None;
            attempt.timed_out = true;
            attempt.deactivated = true;
            let key = attempt.key.clone();
            self.pending.remove(&key);
        }
        let saved = origin.clone().filter(|_| key_proven);
        log::info("wifi-menu", &[("state", "password-refused"), ("ssid", &ssid), ("proven", &key_proven.to_string())]);
        self.record_failure(origin, WifiFailure { reason: 0, ssid, key_proven, auth_rejected: true, timeout: false });
        self.run_action(NmAction::Deactivate { active });
        if let Some(connection) = saved {
            self.run_action(NmAction::BlockAutoconnect { connection });
        }
        self.changed = true;
    }

    /// Ask NetworkManager for its picture and draw the conclusions a change allows. Whether it answered.
    pub(super) fn read(&mut self) -> bool {
        self.changed = false;
        match self.bus.read() {
            Ok(data) => self.raw = data,
            Err(error) => {
                if self.global_error.as_deref() != Some(error.as_str()) {
                    log::error("wifi-menu", &[("state", "read-failed"), ("error", &error)]);
                }
                self.global_error = Some(error);
                self.nm_down = self.global_error.as_ref().is_some_and(|e| e.contains("ServiceUnknown") || e.contains("NameHasNoOwner") || e.contains("Disconnected") || e.contains("Connection refused"));
                // one unanswered read (NetworkManager is busy with a connection) keeps the networks under the error's text; a service
                // that is gone has none
                if self.nm_down {
                    self.raw = NmData::default();
                }
                return false;
            }
        }
        self.nm_down = false;
        self.global_error = None;
        self.read_at = Instant::now();
        self.reads += 1;
        // a scan is over when the device's last scan is newer than the request
        let (raw, read_at) = (&self.raw, self.read_at);
        self.scan_refused.retain(|path, _| raw.devices.iter().any(|d| &d.path == path));
        self.user_refused.retain(|path| raw.devices.iter().any(|d| &d.path == path));
        self.scan_wait.retain(|path, asked| raw.devices.iter().any(|d| &d.path == path) && !scan_over(raw, read_at, path, *asked));
        true
    }

    /// `handler.cpp:686-751` `requestScan`: every Wi-Fi device that may scan is asked, not more often than [`SCAN_LIMIT`]
    /// unless the user asked.
    fn scan(&mut self) {
        let forced = std::mem::take(&mut self.scan_now);
        let mut scheduled = Instant::now() + SCAN_INTERVAL;
        if self.raw.wireless_enabled && self.raw.hardware_enabled {
            for device in &self.raw.devices {
                // unknown, unmanaged, unavailable: NetworkManager takes no scan request
                if device.state < 30 {
                    continue;
                }
                if self.scan_in_flight.contains(&device.path) {
                    // the request already on its way answers the refresh
                    if forced {
                        self.user_scans.insert(device.path.clone());
                    }
                    continue;
                }
                let now = Instant::now();
                if !forced {
                    let since_asked = self.last_requested.get(&device.path).map_or(SCAN_LIMIT, |t| now.duration_since(*t));
                    let since_scan = if device.last_scan_ms >= 0 { Duration::from_millis(device.last_scan_ms as u64) + self.read_at.elapsed() } else { SCAN_LIMIT };
                    if since_asked < SCAN_LIMIT || since_scan < SCAN_LIMIT {
                        scheduled = scheduled.min(now + SCAN_LIMIT.saturating_sub(since_asked.min(since_scan)));
                        continue;
                    }
                }
                self.last_requested.insert(device.path.clone(), now);
                self.scan_in_flight.insert(device.path.clone());
                if forced {
                    self.user_scans.insert(device.path.clone());
                }
                let (bus, tx, path) = (Arc::clone(&self.bus), self.tx.clone(), device.path.clone());
                thread::spawn(move || {
                    let result = bus.action(NmAction::RequestScan { device: path.clone() });
                    let _ = tx.send(Message::ScanDone { device: path, asked: now, result });
                });
                #[cfg(test)]
                {
                    self.in_flight += 1;
                }
            }
        }
        self.next_scan = scheduled;
    }

    /// Publish a new snapshot and wake the menu, when it differs from the last one.
    pub(super) fn publish(&self) {
        let mut errors = self.errors.clone();
        let mut asking = HashSet::new();
        for row in build_rows(&self.raw, "", &HashMap::new(), &HashSet::new()) {
            if let Some(recorded) = self.failures.get(&row.key.connection_path).or_else(|| self.failures.get(&row.ssid)) {
                let status = recorded.failure.status_key().trim_start_matches("net.status.");
                if recorded.while_open && matches!(status, "check_key" | "wrong_key") {
                    asking.insert(row.key.clone());
                }
                errors.insert(row.key, format!("status:{status}"));
            }
        }
        let error = self.global_error.clone().or_else(|| self.action_error.clone());
        let mut snapshot = snapshot_of(&self.raw, &self.filter, &errors, &self.pending, self.visible() && !(self.scan_in_flight.is_empty() && self.scan_wait.is_empty()), &error);
        for row in &mut snapshot.rows {
            row.asks_key = matches!(row.state, WifiState::Failed(_)) && asking.contains(&row.key);
        }
        snapshot.last_failure = self.last_failure.clone();
        snapshot.nm_down = self.nm_down;
        snapshot.switching = self.switching.map(|(_, switching)| switching);
        snapshot.refreshing = snapshot.scanning && !self.user_scans.is_empty();
        if let Some(name) = &self.gone { snapshot.error = Some(format!("gone:{name}")); }
        with_saved_key(&mut snapshot, &self.key);
        let mut lock = self.latest.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if *lock != snapshot {
            *lock = snapshot;
            drop(lock);
            (self.wake)();
        }
    }
}

/// The read taken at `read_at` shows the device's scan asked at `asked` as over: NetworkManager's `LastScan` (its age at the read)
/// is not older than the request. A device that never scanned (`-1`) or is gone has not finished it.
fn scan_over(raw: &NmData, read_at: Instant, device: &str, asked: Instant) -> bool {
    raw.devices.iter().find(|d| d.path == device).is_some_and(|d| {
        d.last_scan_ms >= 0 && read_at.checked_sub(Duration::from_millis(d.last_scan_ms as u64)).is_some_and(|scanned| scanned >= asked)
    })
}

/// The shown network's row gets its key, or loses the line when NetworkManager gave none.
fn with_saved_key(snapshot: &mut WifiSnapshot, key: &KeyState) {
    let (connection, value) = match key {
        KeyState::Known(c, v) => (c, SavedKey::Known(v.clone())),
        KeyState::Missing(c) => (c, SavedKey::None),
        KeyState::Idle | KeyState::Asking(_) => return,
    };
    for row in snapshot.rows.iter_mut().filter(|r| r.saved_connection_path.as_ref() == Some(connection) && r.saved_key == SavedKey::Expected) {
        row.saved_key = value.clone();
    }
}

/// `parse_airplane_state`: Wi-Fi off and Bluetooth off.
fn airplane_on(raw: &NmData) -> bool {
    !raw.wireless_enabled && raw.bluetooth_powered != Some(true)
}

/// The menu's picture of NetworkManager's.
pub(super) fn snapshot_of(raw: &NmData, filter: &str, errors: &HashMap<WifiRowKey, String>, pending: &HashSet<WifiRowKey>, scanning: bool, error: &Option<String>) -> WifiSnapshot {
    WifiSnapshot {
        wireless_enabled: raw.wireless_enabled,
        hardware_enabled: raw.hardware_enabled,
        airplane: Some(airplane_on(raw)),
        rows: build_rows(raw, filter, errors, pending),
        scanning,
        refreshing: false,
        error: error.clone(),
        nm_down: false,
        device_state: raw.devices.first().map_or(30, |d| d.state),
        last_failure: None,
        hotspot: hotspot::row(raw),
        switching: None,
    }
}

/// `handler.cpp:207,293-371,479`: the exact objects of a row's action — the profile, the device and the access point, or the
/// device; never a search by name. `connecting`: the worker's own word for this row, whatever the row says ([`Worker::connecting`]).
/// A disconnect takes the device, which ends what the device is on and leaves an activation that waits for it to go on; for a network
/// that may still wait it takes that network's own active connection.
fn command_action(command: &WifiCommand, row: &WifiRow, raw: &NmData, connecting: Connecting) -> Result<NmAction, String> {
    match command {
        WifiCommand::Activate { .. } => row
            .saved_connection_path
            .as_ref()
            .map(|connection| NmAction::Activate { connection: connection.clone(), device: row.device_path.clone(), ap: row.ap_path.clone() })
            .ok_or_else(|| "Network is not saved".into()),
        WifiCommand::AddAndActivate { psk, .. } => {
            if row.saved_connection_path.is_some() {
                return Err("Network is already saved".into());
            }
            let ap = raw.devices.iter().find(|d| d.path == row.device_path).and_then(|d| d.aps.iter().find(|a| a.path == row.ap_path)).ok_or_else(|| "Access point disappeared".to_string())?;
            Ok(NmAction::AddAndActivate { settings: new_connection_settings(&ap.ssid, row.security, ap.mode, psk)?, device: row.device_path.clone(), ap: row.ap_path.clone() })
        }
        WifiCommand::Rekey { psk, .. } => {
            if !matches!(row.security, SecurityType::Wep | SecurityType::WpaPsk | SecurityType::Sae) {
                return Err("Network does not use a typed key".into());
            }
            let connection = row.saved_connection_path.as_ref().ok_or_else(|| "Network is not saved".to_string())?;
            Ok(NmAction::Rekey { connection: connection.clone(), device: row.device_path.clone(), psk: psk.clone() })
        }
        WifiCommand::Deactivate { .. } => {
            let used = row.is_active || matches!(row.state, WifiState::Connecting | WifiState::Deactivating);
            match connecting {
                Connecting::Waiting(active) => Ok(NmAction::Deactivate { active }),
                Connecting::No if !used => Err("Network is not active".into()),
                Connecting::No | Connecting::OnDevice => Ok(NmAction::Disconnect { device: row.device_path.clone() }),
            }
        }
        _ => Err("not a row's command".into()),
    }
}
