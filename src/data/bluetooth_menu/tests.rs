use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, MutexGuard};

/// How long a test waits for an event before it fails; never the thing waited for.
const LIMIT: Duration = Duration::from_secs(10);

/// Which actions fail, and with what.
type Failing = Option<(fn(&BtAction) -> bool, String)>;

/// What the worker has asked of the fake so far, and the subscription it has now.
#[derive(Default)]
struct Asked {
    /// Every `subscribe`, a refused one too.
    subscriptions: usize,
    reads: usize,
    /// The subscription that takes signals. It is stored together with its number, and it is gone the moment a test ends it: the
    /// next signal waits for the next subscription.
    live: Option<Live>,
}

struct Live {
    events: mpsc::Sender<BtEvent>,
    end: mpsc::Sender<()>,
}

struct Fake {
    data: Mutex<BtData>,
    read_error: Mutex<Option<String>>,
    asked: Mutex<Asked>,
    /// The event of every change of `asked`.
    asked_more: Condvar,
    fail_next_subscription: std::sync::atomic::AtomicBool,
    /// The connection is lost: every later `subscribe` and `read` is refused at once.
    dead: std::sync::atomic::AtomicBool,
    hold_power: Mutex<Option<mpsc::Receiver<()>>>,
    hold_pair: Mutex<Option<mpsc::Receiver<()>>>,
    actions: Mutex<Vec<BtAction>>,
    /// The event of every action that reached the fake.
    acted: Condvar,
    /// The error every action of this kind answers with.
    fail: Mutex<Failing>,
}

impl Fake {
    fn new(data: BtData) -> Arc<Fake> {
        Arc::new(Fake { data: Mutex::new(data), read_error: Mutex::new(None), asked: Mutex::new(Asked::default()), asked_more: Condvar::new(), fail_next_subscription: std::sync::atomic::AtomicBool::new(false), dead: std::sync::atomic::AtomicBool::new(false), hold_power: Mutex::new(None), hold_pair: Mutex::new(None), actions: Mutex::new(Vec::new()), acted: Condvar::new(), fail: Mutex::new(None) })
    }
    fn actions(&self) -> Vec<BtAction> {
        self.actions.lock().unwrap().clone()
    }
    fn subscriptions(&self) -> usize {
        self.asked.lock().unwrap().subscriptions
    }
    fn reads(&self) -> usize {
        self.asked.lock().unwrap().reads
    }
    /// Wait until the worker has asked for this much.
    fn wait_asked(&self, what: &str, enough: impl Fn(&Asked) -> bool) -> MutexGuard<'_, Asked> {
        let (asked, waited) = self.asked_more.wait_timeout_while(self.asked.lock().unwrap(), LIMIT, |asked| !enough(asked)).unwrap();
        if waited.timed_out() {
            let (subscriptions, reads) = (asked.subscriptions, asked.reads);
            drop(asked);
            panic!("no {what} came: {subscriptions} subscriptions, {reads} reads");
        }
        asked
    }
    /// Wait until the worker has asked for its subscription number `count`, taken or refused.
    fn wait_subscriptions(&self, count: usize) {
        drop(self.wait_asked("further subscription", |asked| asked.subscriptions >= count));
    }
    fn wait_reads_above(&self, count: usize) {
        drop(self.wait_asked("further read", |asked| asked.reads > count));
    }
    /// Take the worker's subscription, the one it has or is about to make: the test ends it, and may signal through it after its end.
    fn take_subscription(&self) -> Live {
        self.wait_asked("subscription to end", |asked| asked.live.is_some()).live.take().unwrap()
    }
    /// End the worker's subscription, the one it has or is about to make.
    fn end_subscription(&self) {
        self.take_subscription().end.send(()).unwrap();
    }
    /// Lose the connection, as a closed bus connection is lost: the worker's subscription ends, and nothing more is answered.
    fn die(&self) {
        let live = self.take_subscription();
        self.dead.store(true, Ordering::SeqCst);
        live.end.send(()).unwrap();
    }
    /// The sender of the worker's subscription, the one it has or is about to make.
    fn events(&self) -> mpsc::Sender<BtEvent> {
        self.wait_asked("subscription to signal", |asked| asked.live.is_some()).live.as_ref().unwrap().events.clone()
    }
    fn send(&self, event: BtEvent) {
        self.events().send(event).unwrap();
    }
    fn change(&self, data: BtData) {
        *self.data.lock().unwrap() = data;
        self.send(BtEvent::Changed);
    }
}

impl BtBus for Fake {
    fn read(&self) -> Result<BtData, String> {
        self.asked.lock().unwrap().reads += 1;
        self.asked_more.notify_all();
        if self.dead.load(Ordering::SeqCst) { return Err("connection closed".into()); }
        if let Some(error) = self.read_error.lock().unwrap().clone() { return Err(error); }
        Ok(self.data.lock().unwrap().clone())
    }
    fn action(&self, action: BtAction) -> Result<(), String> {
        let power = matches!(action, BtAction::SetPower { .. });
        let pair = matches!(action, BtAction::Device { method: DeviceMethod::Pair, .. });
        let failed = self.fail.lock().unwrap().as_ref().filter(|(matches, _)| matches(&action)).map(|(_, error)| error.clone());
        if failed.is_none() && let BtAction::SetReceive(mode) = action {
            self.data.lock().unwrap().receive = Some(mode);
        }
        self.actions.lock().unwrap().push(action);
        self.acted.notify_all();
        if power && let Some(release) = self.hold_power.lock().unwrap().take() { let _ = release.recv(); }
        if pair && let Some(release) = self.hold_pair.lock().unwrap().take() { let _ = release.recv(); }
        failed.map_or(Ok(()), Err)
    }
    fn subscribe(&self, events: mpsc::Sender<BtEvent>) -> Result<(), String> {
        let refused = self.fail_next_subscription.swap(false, Ordering::SeqCst) || self.dead.load(Ordering::SeqCst);
        let (end, ended) = mpsc::channel();
        let mut asked = self.asked.lock().unwrap();
        asked.subscriptions += 1;
        if !refused { asked.live = Some(Live { events, end }); }
        drop(asked);
        self.asked_more.notify_all();
        if refused { return Err("subscriber failed".into()); }
        ended.recv().map_err(|error| error.to_string())?;
        Err("subscriber ended".into())
    }
}

fn device(name: &str, paired: bool, connected: bool) -> BtDevice {
    BtDevice { path: format!("/org/bluez/hci0/{name}"), name: name.into(), icon: "audio-headset".into(), paired, connected }
}

fn fixture() -> BtData {
    BtData { available: true, adapter: Some("/org/bluez/hci0".into()), powered: true, discovering: false, devices: vec![device("Mouse", false, false), device("keyboard", true, false), device("Headphones", true, true), device("Zed", true, true)], receive: None }
}

#[test]
fn bluetooth_read_error_clears_old_devices_and_reports_error() {
    let (fake, handle) = open(fixture());
    wait_for(&handle, |snapshot| !snapshot.devices.is_empty());
    *fake.read_error.lock().unwrap() = Some("object read failed".into());
    fake.send(BtEvent::Changed);
    let failed = wait_for(&handle, |snapshot| snapshot.status == BtStatus::Error("object read failed".into()));
    assert!(failed.devices.is_empty());
    assert!(failed.available, "a read error must not mean the service is off");
    *fake.read_error.lock().unwrap() = None;
    fake.send(BtEvent::Changed);
    wait_for(&handle, |snapshot| !snapshot.devices.is_empty());
}

#[test]
fn ended_bluetooth_subscriber_restarts_then_retries_after_reopen() {
    let (fake, handle) = open(fixture());
    wait_for(&handle, |snapshot| !snapshot.devices.is_empty());
    // the restart reads by itself: a device stored with no signal shows that this read is published, before the next change
    let mut restarted = fixture();
    restarted.devices.push(device("Restarted", true, false));
    *fake.data.lock().unwrap() = restarted;
    fake.end_subscription();
    wait_for(&handle, |snapshot| snapshot.devices.iter().any(|d| d.name == "Restarted"));
    fake.wait_subscriptions(2);
    assert_eq!(fake.subscriptions(), 2);
    // a device of its own: with the restart's read behind, only the signal of the second subscription brings it
    let mut heard = fixture();
    heard.devices.push(device("Heard", true, false));
    fake.change(heard);
    wait_for(&handle, |snapshot| snapshot.devices.iter().any(|d| d.name == "Heard"));
    fake.fail_next_subscription.store(true, Ordering::SeqCst);
    fake.end_subscription();
    wait_for(&handle, |snapshot| !snapshot.available);
    // the opening reads by itself too: again a device stored with no signal first, then one that only the signal brings
    let mut reopened = fixture();
    reopened.devices.push(device("Reopened", true, false));
    *fake.data.lock().unwrap() = reopened;
    handle.set_visible(false);
    handle.set_visible(true);
    wait_for(&handle, |snapshot| snapshot.devices.iter().any(|d| d.name == "Reopened"));
    fake.wait_subscriptions(4);
    assert_eq!(fake.subscriptions(), 4);
    let mut heard = fixture();
    heard.devices.push(device("Heard again", true, false));
    fake.change(heard);
    wait_for(&handle, |snapshot| snapshot.devices.iter().any(|d| d.name == "Heard again"));
}

/// A subscription's signals come to the worker through a forwarding thread and its end comes straight, so its last signal may be handled
/// after its end. The outcome is that of the other order: it delivered, so the next subscription follows. The devices stood in the
/// menu with no subscription alive, and no change of BlueZ reached it until the next opening.
#[test]
fn a_signal_overtaken_by_the_end_of_its_subscription_still_brings_the_next_one() {
    let (fake, handle) = open(fixture());
    wait_for(&handle, |snapshot| !snapshot.devices.is_empty());
    fake.end_subscription();
    fake.wait_subscriptions(2);
    let second = fake.take_subscription();
    second.end.send(()).unwrap();
    // the restart's own end, with nothing delivered so far, is handled: no further restart
    wait_for(&handle, |snapshot| !snapshot.available);
    assert_eq!(fake.subscriptions(), 2);
    second.events.send(BtEvent::Changed).unwrap();
    fake.wait_subscriptions(3);
    wait_for(&handle, |snapshot| snapshot.available && !snapshot.devices.is_empty());
}

/// A signal that comes when the next subscription is already there tells of BlueZ, which is read, and nothing of that subscription:
/// one that ends with nothing delivered waits for the next opening, and the menu does not show devices nobody listens to.
#[test]
fn a_late_signal_of_an_older_subscription_proves_nothing_about_the_newest() {
    let (fake, handle) = open(fixture());
    wait_for(&handle, |snapshot| !snapshot.devices.is_empty());
    // the restart reads by itself: its own device first, so that only the signal brings the next one
    let mut restarted = fixture();
    restarted.devices.push(device("Restarted", true, false));
    *fake.data.lock().unwrap() = restarted;
    let first = fake.take_subscription();
    first.end.send(()).unwrap();
    wait_for(&handle, |snapshot| snapshot.devices.iter().any(|d| d.name == "Restarted"));
    let mut late = fixture();
    late.devices.push(device("Late", true, false));
    *fake.data.lock().unwrap() = late;
    first.events.send(BtEvent::Changed).unwrap();
    wait_for(&handle, |snapshot| snapshot.devices.iter().any(|d| d.name == "Late"));
    fake.end_subscription();
    wait_for(&handle, |snapshot| !snapshot.available);
    first.events.send(BtEvent::Changed).unwrap();
    assert!(!wait_events_handled(&first.events, &handle).available, "devices are shown and no subscription is alive");
    assert_eq!(fake.subscriptions(), 2);
}

/// End the worker's subscription and then its restart, which has delivered nothing: no subscription is alive and none is made.
fn end_subscription_and_restart(fake: &Fake, menu: &Menu) {
    fake.end_subscription();
    fake.wait_subscriptions(2);
    fake.end_subscription();
    wait_for(menu, |snapshot| !snapshot.available);
    assert_eq!(fake.subscriptions(), 2);
}

/// A pairing may take two minutes, and the subscription may end meanwhile. The answer of the pairing asks for a read, and the read
/// showed devices whose changes nobody heard until the next opening.
#[test]
fn an_answer_that_comes_with_no_subscription_alive_shows_no_devices() {
    let (fake, handle) = open(fixture());
    wait_for(&handle, |snapshot| !snapshot.devices.is_empty());
    let events = fake.events();
    events.send(BtEvent::Agent(true)).unwrap();
    wait_events_handled(&events, &handle);
    let (release, gate) = mpsc::channel();
    *fake.hold_pair.lock().unwrap() = Some(gate);
    handle.command(BtCommand::Device("/org/bluez/hci0/Mouse".into()));
    wait_actions(&fake, 1);
    end_subscription_and_restart(&fake, &handle);
    assert_eq!(handle.snapshot().busy.len(), 1, "the pairing is still asked");
    release.send(()).unwrap();
    let answered = wait_for(&handle, |snapshot| snapshot.busy.is_empty());
    assert!(!answered.available && answered.devices.is_empty(), "devices are shown and no subscription is alive: {answered:?}");
    // the read the answer asked for is made at the opening, with a subscription there
    handle.set_visible(false);
    handle.set_visible(true);
    wait_for(&handle, |snapshot| snapshot.available && !snapshot.devices.is_empty());
    fake.wait_subscriptions(3);
}

/// «Start service» in the menu that says «unavailable» is asked for by a person, as an opening is: the model listens again, and what it
/// shows then is heard.
#[test]
fn start_service_with_no_subscription_alive_brings_the_next_one() {
    let (fake, handle) = open(fixture());
    wait_for(&handle, |snapshot| !snapshot.devices.is_empty());
    end_subscription_and_restart(&fake, &handle);
    handle.command(BtCommand::StartService);
    assert_eq!(wait_actions(&fake, 1), [BtAction::StartService]);
    fake.wait_subscriptions(3);
    let started = wait_for(&handle, |snapshot| snapshot.available && !snapshot.devices.is_empty());
    assert_eq!(started.status, BtStatus::None);
    let mut heard = fixture();
    heard.devices.push(device("Heard", true, false));
    fake.change(heard);
    wait_for(&handle, |snapshot| snapshot.devices.iter().any(|d| d.name == "Heard"));
    assert_eq!(fake.subscriptions(), 3);
}

/// The menu of a model that is handed one connection after another, and the count of the connections it asked for. With none left the
/// connection fails.
fn open_connecting(fakes: &[&Arc<Fake>]) -> (Menu, Arc<AtomicUsize>) {
    let asked = Arc::new(AtomicUsize::new(0));
    let published = Arc::new(Published::default());
    let count = Arc::clone(&asked);
    let mut buses = fakes.iter().map(|fake| Arc::clone(fake)).collect::<Vec<_>>().into_iter();
    let connect = move || {
        count.fetch_add(1, Ordering::SeqCst);
        buses.next().map(|bus| bus as Arc<dyn BtBus>).ok_or_else(|| "no system bus".to_string())
    };
    let menu = Menu { handle: BtHandle::connecting(connect, Box::new(published.wake())), published };
    menu.set_visible(true);
    (menu, asked)
}

/// A subscription ends when its connection is lost, and on a lost connection every later subscription and read fails: the menu stayed
/// unavailable at this and every later opening, for as long as the panel lived.
#[test]
fn a_lost_connection_is_made_again_and_the_menu_shows_devices() {
    let lost = Fake::new(fixture());
    let next = Fake::new(BtData { devices: vec![device("Speaker", true, false)], ..fixture() });
    let (menu, connections) = open_connecting(&[&lost, &next]);
    wait_for(&menu, |snapshot| snapshot.devices.len() == 4);
    lost.die();
    wait_for(&menu, |snapshot| snapshot.devices.iter().any(|d| d.name == "Speaker"));
    let mut heard = fixture();
    heard.devices = vec![device("Speaker", true, false), device("Heard", true, false)];
    next.change(heard);
    wait_for(&menu, |snapshot| snapshot.devices.iter().any(|d| d.name == "Heard"));
    assert_eq!((lost.subscriptions(), next.subscriptions()), (1, 1), "a lost connection is asked for nothing more");
    assert_eq!(connections.load(Ordering::SeqCst), 2);
}

/// A connection that cannot be made again ends the model as a failed first one does: nothing is shown, and the owner is woken to a
/// handle that says it is gone.
#[test]
fn a_connection_that_cannot_be_made_again_ends_the_model() {
    let lost = Fake::new(fixture());
    let (menu, connections) = open_connecting(&[&lost]);
    wait_for(&menu, |snapshot| !snapshot.devices.is_empty());
    lost.die();
    wait_for(&menu, |_| menu.is_gone());
    assert_eq!(menu.snapshot(), BtSnapshot::default());
    assert_eq!((lost.subscriptions(), connections.load(Ordering::SeqCst)), (1, 2));
}

/// An open menu whose first subscription, on which the pairing agent was registered, has ended, and the restart is there: the first one,
/// whose sender outlives its end, and the sender of the second.
fn open_with_a_second_subscription() -> (Arc<Fake>, Menu, Live, mpsc::Sender<BtEvent>) {
    let (fake, menu) = open(fixture());
    wait_for(&menu, |snapshot| !snapshot.devices.is_empty());
    let first = fake.take_subscription();
    first.events.send(BtEvent::Agent(true)).unwrap();
    wait_events_handled(&first.events, &menu);
    first.end.send(()).unwrap();
    fake.wait_subscriptions(2);
    let second = fake.events();
    (fake, menu, first, second)
}

/// The agent is an object on the connection of its subscription, and the next pairing goes through the connection of the newest one.
/// The last word of the subscription before, that its agent is gone, came late and refused the pairing.
#[test]
fn an_older_subscription_does_not_take_the_agent_of_the_newest_away() {
    let (fake, menu, first, second) = open_with_a_second_subscription();
    second.send(BtEvent::Agent(true)).unwrap();
    wait_events_handled(&second, &menu);
    first.events.send(BtEvent::Agent(false)).unwrap();
    wait_events_handled(&first.events, &menu);
    // the pairing is not answered before the test ends: an answer handled together with the click would leave no snapshot of a busy device
    let (_release, gate) = mpsc::channel();
    *fake.hold_pair.lock().unwrap() = Some(gate);
    menu.command(BtCommand::Device("/org/bluez/hci0/Mouse".into()));
    let asked = wait_for(&menu, |snapshot| !snapshot.busy.is_empty() || snapshot.status == BtStatus::AgentUnavailable);
    assert_eq!(asked.status, BtStatus::None, "the newest subscription has its agent");
    assert_eq!(wait_actions(&fake, 1)[0], BtAction::Device { path: "/org/bluez/hci0/Mouse".into(), method: DeviceMethod::Pair });
}

/// The other way round: the agent of the subscription before answers for nothing on the connection the pairing would go through.
#[test]
fn an_older_subscription_does_not_give_the_newest_an_agent() {
    let (fake, menu, first, second) = open_with_a_second_subscription();
    second.send(BtEvent::Agent(false)).unwrap();
    wait_events_handled(&second, &menu);
    first.events.send(BtEvent::Agent(true)).unwrap();
    wait_events_handled(&first.events, &menu);
    menu.command(BtCommand::Device("/org/bluez/hci0/Mouse".into()));
    let refused = wait_for(&menu, |snapshot| !snapshot.busy.is_empty() || snapshot.status == BtStatus::AgentUnavailable);
    assert_eq!(refused.status, BtStatus::AgentUnavailable, "the pairing was asked, and no agent of its connection answers for it");
    assert!(fake.actions().is_empty());
}

/// The agent of a subscription ends with it, also when that one is still the newest: its «registered», handled after its end, must not
/// stay for the next opening, where a click would pair before the new subscription has its agent.
#[test]
fn the_newest_subscription_gives_no_agent_after_its_end() {
    let (fake, menu) = open(fixture());
    wait_for(&menu, |snapshot| !snapshot.devices.is_empty());
    fake.end_subscription();
    // the restart ends without a signal: no further one follows it while the menu stays open, and nothing is shown
    let second = fake.take_subscription();
    second.end.send(()).unwrap();
    wait_for(&menu, |snapshot| snapshot.devices.is_empty());
    second.events.send(BtEvent::Agent(true)).unwrap();
    wait_events_handled(&second.events, &menu);
    assert_eq!(fake.subscriptions(), 2);
    menu.set_visible(false);
    menu.set_visible(true);
    // the fake's subscription says nothing unless the test sends it: the third one has no word about its agent here
    fake.wait_subscriptions(3);
    wait_for(&menu, |snapshot| !snapshot.devices.is_empty());
    // a pairing that goes out all the same is held, so that a snapshot shows its busy device
    let (_release, gate) = mpsc::channel();
    *fake.hold_pair.lock().unwrap() = Some(gate);
    menu.command(BtCommand::Device("/org/bluez/hci0/Mouse".into()));
    let refused = wait_for(&menu, |snapshot| !snapshot.busy.is_empty() || snapshot.status == BtStatus::AgentUnavailable);
    assert_eq!(refused.status, BtStatus::AgentUnavailable, "the agent of an ended subscription answers for no pairing");
    assert!(fake.actions().is_empty());
}

/// A question belongs to the pairing that was started, and that pairing goes on through the connection of an older subscription when the
/// newest one is already there: it is shown, and the answer reaches it.
#[test]
fn a_question_that_comes_through_an_ended_subscription_is_shown_and_answered() {
    let (_fake, menu, first, _second) = open_with_a_second_subscription();
    let (reply, replied) = mpsc::channel();
    let question = BtEvent::Prompt(BtPrompt::Confirm(123_456), Some(Box::new(move |answer| { let _ = reply.send(answer); })));
    first.events.send(question).unwrap();
    wait_for(&menu, |snapshot| snapshot.prompt == Some(BtPrompt::Confirm(123_456)));
    menu.command(BtCommand::Reply { accepted: true, text: String::new() });
    assert_eq!(replied.recv_timeout(LIMIT), Ok(Answer::Accept(String::new())));
    wait_for(&menu, |snapshot| snapshot.prompt.is_none());
}

#[test]
fn bluetooth_power_wish_ends_after_result_and_following_read() {
    let mut data = fixture();
    data.powered = false;
    let (fake, handle) = open(data);
    wait_for(&handle, |snapshot| snapshot.adapter);
    let (release, gate) = mpsc::channel();
    *fake.hold_power.lock().unwrap() = Some(gate);
    handle.command(BtCommand::SetPower(true));
    wait_actions(&fake, 2);
    wait_for(&handle, |snapshot| snapshot.pending_power == Some(true));
    release.send(()).unwrap();
    let settled = wait_for(&handle, |snapshot| snapshot.pending_power.is_none());
    assert!(!settled.powered, "the read still says the adapter is off");
}

#[test]
fn receive_mode_is_published_changed_and_absent_when_unavailable() {
    let mut data = fixture();
    data.receive = Some(ReceiveMode::Trusted);
    let (fake, handle) = open(data);
    assert_eq!(wait_for(&handle, |s| s.receive == Some(ReceiveMode::Trusted)).receive, Some(ReceiveMode::Trusted));
    handle.command(BtCommand::SetReceive(ReceiveMode::Always));
    assert_eq!(wait_actions(&fake, 1), [BtAction::SetReceive(ReceiveMode::Always)]);
    assert_eq!(wait_for(&handle, |s| s.receive == Some(ReceiveMode::Always)).receive, Some(ReceiveMode::Always));
    fake.change(fixture());
    assert_eq!(wait_for(&handle, |s| s.receive.is_none()).receive, None);
    handle.command(BtCommand::SetReceive(ReceiveMode::Trusted));
    settled(&handle);
    assert_eq!(fake.actions().len(), 1, "an unavailable receiver cannot be changed");
}

/// The event of the model's snapshots: the model calls its `wake` when a new one is there to be read.
#[derive(Default)]
struct Published {
    count: Mutex<usize>,
    more: Condvar,
}

impl Published {
    fn wake(self: &Arc<Self>) -> impl Fn() + Send + Sync + 'static {
        let published = Arc::clone(self);
        move || {
            *published.count.lock().unwrap() += 1;
            published.more.notify_all();
        }
    }
    /// Wait until the model has woken its owner `n` times.
    #[track_caller]
    fn wait_woken(&self, n: usize) {
        let (count, waited) = self.more.wait_timeout_while(self.count.lock().unwrap(), LIMIT, |count| *count < n).unwrap();
        drop(count);
        assert!(!waited.timed_out(), "the model did not wake its owner");
    }
}

/// The handle of the model with the event of its snapshots.
struct Menu {
    handle: BtHandle,
    published: Arc<Published>,
}

impl Menu {
    fn new(fake: &Arc<Fake>) -> Menu {
        let published = Arc::new(Published::default());
        Menu { handle: BtHandle::new(fake.clone(), Box::new(published.wake())), published }
    }
}

impl std::ops::Deref for Menu {
    type Target = BtHandle;
    fn deref(&self) -> &BtHandle {
        &self.handle
    }
}

fn open(data: BtData) -> (Arc<Fake>, Menu) {
    let fake = Fake::new(data);
    let handle = Menu::new(&fake);
    handle.set_visible(true);
    (fake, handle)
}

/// Wait for a snapshot the predicate takes.
fn wait_for(menu: &Menu, predicate: impl Fn(&BtSnapshot) -> bool) -> BtSnapshot {
    let limit = Instant::now() + LIMIT;
    loop {
        // the count is read before the snapshot: one published after this look has raised it, and the wait ends at once
        let looked = *menu.published.count.lock().unwrap();
        let snapshot = menu.snapshot();
        if predicate(&snapshot) {
            return snapshot;
        }
        let left = limit.saturating_duration_since(Instant::now());
        let (count, waited) = menu.published.more.wait_timeout_while(menu.published.count.lock().unwrap(), left, |count| *count == looked).unwrap();
        drop(count);
        assert!(!waited.timed_out(), "the snapshot never came: {snapshot:?}");
    }
}

/// Wait until the worker has handled every event sent before this call through the same subscription (the sender may outlive its
/// end), with the menu open or closed; the snapshot of that moment. The events of a subscription reach the worker in the order they were sent (one channel, one forwarding thread), and the worker publishes after what it has
/// handled: with this last one, a code to be shown, in a snapshot, the earlier ones are behind. The code is gone again on return; a
/// question that was open before is replaced by it.
fn wait_events_handled(events: &mpsc::Sender<BtEvent>, menu: &Menu) -> BtSnapshot {
    const MARKER: BtPrompt = BtPrompt::Passkey(999_999);
    events.send(BtEvent::Prompt(MARKER, None)).unwrap();
    wait_for(menu, |s| s.prompt == Some(MARKER));
    events.send(BtEvent::PromptGone).unwrap();
    wait_for(menu, |s| s.prompt.is_none())
}

fn wait_actions(fake: &Fake, count: usize) -> Vec<BtAction> {
    let (actions, waited) = fake.acted.wait_timeout_while(fake.actions.lock().unwrap(), LIMIT, |actions| actions.len() < count).unwrap();
    drop(actions);
    if waited.timed_out() {
        panic!("only {:?}", fake.actions());
    }
    fake.actions()
}

/// Wait until the model has no action in flight and has published what came of it: [`BtHandle::settled`]. Not while the test holds an
/// action (`hold_power`, `hold_pair`).
fn settled(menu: &Menu) {
    menu.settled().recv_timeout(LIMIT).expect("the model's actions did not end");
}

/// `device_rows`: connected, paired, discovered; by name without regard to case.
#[test]
fn devices_are_sorted_as_the_python_menu_sorts_them() {
    let (_fake, handle) = open(fixture());
    let names: Vec<String> = wait_for(&handle, |s| s.devices.len() == 4).devices.into_iter().map(|d| d.name).collect();
    assert_eq!(names, ["Headphones", "Zed", "keyboard", "Mouse"]);
    assert_eq!(device_method(&device("a", true, true)), DeviceMethod::Disconnect);
    assert_eq!(device_method(&device("a", true, false)), DeviceMethod::Connect);
    assert_eq!(device_method(&device("a", false, false)), DeviceMethod::Pair);
}

/// `_toggle_power`: rfkill is unblocked before the adapter is powered; the wish is separate from actual power.
#[test]
fn power_on_unblocks_first_and_the_switch_keeps_the_wish() {
    let mut off = fixture();
    off.powered = false;
    let (fake, handle) = open(off.clone());
    wait_for(&handle, |s| s.adapter && !s.powered);
    let (release, gate) = mpsc::channel();
    *fake.hold_power.lock().unwrap() = Some(gate);
    handle.command(BtCommand::SetPower(true));
    assert_eq!(wait_actions(&fake, 2), [BtAction::Unblock, BtAction::SetPower { adapter: "/org/bluez/hci0".into(), on: true }]);
    assert!(!wait_for(&handle, |s| s.pending_power == Some(true)).powered, "the wish must not replace actual power");
    release.send(()).unwrap();
    fake.change(fixture());
    wait_for(&handle, |s| s.powered && s.devices.len() == 4);
    // off needs no unblock
    handle.command(BtCommand::SetPower(false));
    assert_eq!(wait_actions(&fake, 3)[2], BtAction::SetPower { adapter: "/org/bluez/hci0".into(), on: false });
}

#[test]
fn a_blocked_adapter_says_so_and_the_switch_goes_back() {
    let mut off = fixture();
    off.powered = false;
    let (fake, handle) = open(off);
    wait_for(&handle, |s| s.adapter);
    *fake.fail.lock().unwrap() = Some((|a| *a == BtAction::Unblock, BLOCKED.to_string()));
    handle.command(BtCommand::SetPower(true));
    let s = wait_for(&handle, |s| s.status == BtStatus::Blocked);
    assert!(!s.powered);
    assert_eq!(fake.actions(), [BtAction::Unblock], "the adapter is not powered when rfkill would not unblock");
}

/// `connect()`: Pair needs the agent; a device the user paired or connected is trusted; a connected one is disconnected.
#[test]
fn a_click_on_a_device_pairs_connects_or_disconnects() {
    let (fake, handle) = open(fixture());
    wait_for(&handle, |s| s.devices.len() == 4);
    let path = |n: &str| format!("/org/bluez/hci0/{n}");
    handle.command(BtCommand::Device(path("Mouse")));
    assert_eq!(wait_for(&handle, |s| s.status == BtStatus::AgentUnavailable).status, BtStatus::AgentUnavailable);
    assert!(fake.actions().is_empty());
    fake.send(BtEvent::Agent(true));
    wait_events_handled(&fake.events(), &handle);
    handle.command(BtCommand::Device(path("Mouse")));
    assert_eq!(wait_actions(&fake, 2), [BtAction::Device { path: path("Mouse"), method: DeviceMethod::Pair }, BtAction::Trust { path: path("Mouse") }]);
    handle.command(BtCommand::Device(path("keyboard")));
    assert_eq!(wait_actions(&fake, 4)[2..], [BtAction::Device { path: path("keyboard"), method: DeviceMethod::Connect }, BtAction::Trust { path: path("keyboard") }]);
    handle.command(BtCommand::Device(path("Headphones")));
    assert_eq!(wait_actions(&fake, 5)[4], BtAction::Device { path: path("Headphones"), method: DeviceMethod::Disconnect });
    handle.command(BtCommand::Forget(path("Zed")));
    assert_eq!(wait_actions(&fake, 6)[5], BtAction::Forget { adapter: "/org/bluez/hci0".into(), path: path("Zed") });
}

/// `_scan` / `_done`: Refresh starts a discovery; a second one while it runs is not an error.
#[test]
fn refresh_scans_and_in_progress_is_not_an_error() {
    let (fake, handle) = open(fixture());
    wait_for(&handle, |s| s.devices.len() == 4);
    *fake.fail.lock().unwrap() = Some((|a| matches!(a, BtAction::StartDiscovery { .. }), "org.bluez.Error.InProgress: Operation already in progress".to_string()));
    handle.command(BtCommand::Scan);
    assert_eq!(wait_actions(&fake, 1), [BtAction::StartDiscovery { adapter: "/org/bluez/hci0".into() }]);
    settled(&handle);
    assert_eq!(handle.snapshot().status, BtStatus::Scanning);
    // closing the menu ends a running discovery
    let mut scanning = fixture();
    scanning.discovering = true;
    // a device of its own: once it is in a snapshot, the read that finds the discovery is done
    scanning.devices.push(device("Discovering", false, false));
    fake.change(scanning);
    wait_for(&handle, |s| s.devices.iter().any(|d| d.name == "Discovering"));
    handle.set_visible(false);
    assert_eq!(wait_actions(&fake, 2)[1], BtAction::StopDiscovery { adapter: "/org/bluez/hci0".into() });
    wait_for(&handle, |s| s.status == BtStatus::None);
}

/// A discovery another program runs is not this menu's to stop: closing the menu sends nothing and leaves no error behind.
#[test]
fn closing_the_menu_leaves_another_programs_discovery_alone() {
    let mut scanning = fixture();
    scanning.discovering = true;
    let (fake, handle) = open(scanning);
    wait_for(&handle, |s| s.devices.len() == 4);
    handle.set_visible(false);
    settled(&handle);
    assert!(fake.actions().is_empty(), "{:?}", fake.actions());
}

/// The code shown for a pairing goes when the pairing is answered; BlueZ sends no `Cancel` after a success.
#[test]
fn a_shown_code_goes_with_the_end_of_its_pairing() {
    let (fake, handle) = open(fixture());
    wait_for(&handle, |s| s.devices.len() == 4);
    fake.send(BtEvent::Agent(true));
    fake.send(BtEvent::Prompt(BtPrompt::Passkey(42), None));
    wait_for(&handle, |s| s.prompt == Some(BtPrompt::Passkey(42)));
    handle.command(BtCommand::Device("/org/bluez/hci0/Mouse".into()));
    wait_actions(&fake, 2);
    wait_for(&handle, |s| s.prompt.is_none());
}

/// BlueZ answers a second `Pair` of the same device with `InProgress`; the code of the first is still to be typed.
#[test]
fn a_second_click_on_a_device_being_paired_leaves_its_code() {
    let (fake, handle) = open(fixture());
    wait_for(&handle, |s| s.devices.len() == 4);
    fake.send(BtEvent::Agent(true));
    fake.send(BtEvent::Prompt(BtPrompt::Pin("0451".into()), None));
    wait_for(&handle, |s| s.prompt.is_some());
    let (release, gate) = mpsc::channel();
    *fake.hold_pair.lock().unwrap() = Some(gate);
    handle.command(BtCommand::Device("/org/bluez/hci0/Mouse".into()));
    wait_actions(&fake, 1);
    wait_for(&handle, |s| s.busy == [("/org/bluez/hci0/Mouse".to_string(), DeviceMethod::Pair)]);
    handle.command(BtCommand::Device("/org/bluez/hci0/Mouse".into()));
    // the scan is asked for after the click: with it answered, the click was looked at
    handle.command(BtCommand::Scan);
    let actions = wait_actions(&fake, 2);
    assert!(matches!(actions[1], BtAction::StartDiscovery { .. }), "{actions:?}");
    assert_eq!(handle.snapshot().prompt, Some(BtPrompt::Pin("0451".into())));
    release.send(()).unwrap();
    wait_for(&handle, |s| s.prompt.is_none() && s.busy.is_empty());
}

/// The switch pressed twice: BlueZ gets one change after the other, and the last one is what the person wanted.
#[test]
fn power_changes_reach_bluez_one_by_one_and_the_last_wish_wins() {
    let (fake, handle) = open(fixture());
    wait_for(&handle, |s| s.adapter);
    let (release, gate) = mpsc::channel();
    *fake.hold_power.lock().unwrap() = Some(gate);
    handle.command(BtCommand::SetPower(false));
    wait_actions(&fake, 1);
    handle.command(BtCommand::SetPower(true));
    wait_for(&handle, |s| s.pending_power == Some(true));
    let power = |on| BtAction::SetPower { adapter: "/org/bluez/hci0".into(), on };
    assert_eq!(fake.actions(), [power(false)], "the first change is still under way");
    release.send(()).unwrap();
    assert_eq!(wait_actions(&fake, 3), [power(false), BtAction::Unblock, power(true)]);
    wait_for(&handle, |s| s.pending_power.is_none());
}

/// bluetoothd stops while a device is being connected: "no service" with its Start button, not the text of the refusal.
#[test]
fn a_refusal_of_a_service_that_is_gone_does_not_hide_its_start() {
    let (fake, handle) = open(fixture());
    wait_for(&handle, |s| s.devices.len() == 4);
    *fake.fail.lock().unwrap() = Some((|a| matches!(a, BtAction::Device { .. }), "the service went away".into()));
    handle.command(BtCommand::Device("/org/bluez/hci0/keyboard".into()));
    wait_for(&handle, |s| s.status == BtStatus::Error("the service went away".into()));
    fake.change(BtData::default());
    let gone = wait_for(&handle, |s| !s.available);
    assert_eq!(gone.status, BtStatus::None);
}

/// `show_prompt` / `_reply`: the agent's question is answered from the menu; a newer question tells the older it was replaced.
#[test]
fn the_agents_question_is_answered_in_the_menu() {
    let (fake, handle) = open(fixture());
    wait_for(&handle, |s| s.devices.len() == 4);
    let answers = Arc::new(Mutex::new(Vec::new()));
    let reply = |tag: &'static str| -> Option<ReplyFn> {
        let answers = Arc::clone(&answers);
        Some(Box::new(move |a| answers.lock().unwrap().push((tag, a))))
    };
    fake.send(BtEvent::Prompt(BtPrompt::Confirm(123456), reply("first")));
    wait_for(&handle, |s| s.prompt == Some(BtPrompt::Confirm(123456)));
    fake.send(BtEvent::Prompt(BtPrompt::EnterPin, reply("second")));
    wait_for(&handle, |s| s.prompt == Some(BtPrompt::EnterPin));
    handle.command(BtCommand::Reply { accepted: true, text: "0000".into() });
    wait_for(&handle, |s| s.prompt.is_none());
    assert_eq!(*answers.lock().unwrap(), [("first", Answer::Replaced), ("second", Answer::Accept("0000".into()))]);
    fake.send(BtEvent::Prompt(BtPrompt::Allow, reply("third")));
    wait_for(&handle, |s| s.prompt == Some(BtPrompt::Allow));
    handle.command(BtCommand::Reply { accepted: false, text: String::new() });
    wait_for(&handle, |s| s.prompt.is_none());
    assert_eq!(answers.lock().unwrap()[2], ("third", Answer::Reject));
    // `Cancel` from BlueZ takes the line away
    fake.send(BtEvent::Prompt(BtPrompt::Passkey(42), None));
    wait_for(&handle, |s| s.prompt == Some(BtPrompt::Passkey(42)));
    fake.send(BtEvent::PromptGone);
    wait_for(&handle, |s| s.prompt.is_none());
}

#[test]
fn no_service_offers_to_start_it_and_a_closed_menu_does_not_read() {
    let fake = Fake::new(BtData::default());
    let handle = Menu::new(&fake);
    for _ in 0..10 {
        fake.send(BtEvent::Changed);
    }
    wait_events_handled(&fake.events(), &handle);
    assert_eq!(fake.reads(), 0, "closed: BlueZ's signals are only remembered");
    handle.set_visible(true);
    fake.wait_reads_above(0);
    assert_eq!(fake.reads(), 1);
    *fake.fail.lock().unwrap() = Some((|a| *a == BtAction::StartService, "sudo: a password is required".to_string()));
    handle.command(BtCommand::StartService);
    // the answer to the command is handled after the opening's read: this snapshot shows what was read, not the empty one of the start
    let read = wait_for(&handle, |s| s.status == BtStatus::RunStart);
    assert!(!read.available);
    *fake.fail.lock().unwrap() = None;
    handle.command(BtCommand::StartService);
    wait_for(&handle, |s| s.status == BtStatus::Waiting);
    fake.change(fixture());
    wait_for(&handle, |s| s.available && s.status == BtStatus::None);
}

#[test]
fn the_answer_channel_wakes_its_waiter_and_a_dropped_sender_is_none() {
    struct Flag(std::sync::atomic::AtomicBool);
    impl std::task::Wake for Flag {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let flag = Arc::new(Flag(std::sync::atomic::AtomicBool::new(false)));
    let waker = Waker::from(Arc::clone(&flag));
    let mut cx = Context::from_waker(&waker);
    let (tx, mut rx) = answer_channel::<u32>();
    assert!(Pin::new(&mut rx).poll(&mut cx).is_pending());
    tx.send(7);
    assert!(flag.0.load(Ordering::SeqCst), "sending wakes the waiting method");
    assert_eq!(Pin::new(&mut rx).poll(&mut cx), Poll::Ready(Some(7)));
    let (tx, mut rx) = answer_channel::<u32>();
    drop(tx);
    assert_eq!(Pin::new(&mut rx).poll(&mut cx), Poll::Ready(None));
}

/// Read-only look at the live BlueZ (`cargo test -p sky-panel --lib bluetooth_menu::tests::live -- --ignored --nocapture`).
#[test]
#[ignore = "read-only live system bus check"]
fn live_read_only() {
    match SystemBluez::connect() {
        Ok(bus) => {
            let data = bus.read().unwrap();
            println!("available={} adapter={:?} powered={} devices={}", data.available, data.adapter, data.powered, data.devices.len());
            for d in data.devices.iter().take(6) {
                println!("{} [{}] paired={} connected={}", d.name, d.icon, d.paired, d.connected);
            }
        }
        Err(e) => println!("no system bus: {e}"),
    }
}

#[test]
fn scan_completion_after_close_stops_unconfirmed_discovery() {
    let fake = Fake::new(fixture());
    let (tx, _rx) = mpsc::channel();
    let mut worker = Worker {
        bus: fake.clone(),
        connect: Box::new(|| Err("no further connection".into())),
        gone: Arc::default(),
        tx,
        latest: Arc::new(Mutex::new(BtSnapshot::default())),
        wake: Box::new(|| {}),
        data: fixture(),
        visible: true,
        changed: false,
        status: BtStatus::Scanning,
        read_failed: false,
        power_wish: None,
        power_asked: None,
        power_done: false,
        busy: Vec::new(),
        subscription: 0,
        subscriber_active: false,
        subscriber_retrying: false,
        subscriber_failed: false,
        prompt: None,
        agent: false,
        scan_until: Some(Instant::now() + SCAN_FOR),
        // the scan that the `Done` below answers: this state is built by hand, with no `spawn` before it
        in_flight: 1,
        settled: Vec::new(),
    };
    worker.handle(Message::Visible(false));
    assert!(fake.actions().is_empty());
    worker.handle(Message::Done { what: Did::Scan, result: Ok(()) });
    assert_eq!(wait_actions(&fake, 1), [BtAction::StopDiscovery { adapter: "/org/bluez/hci0".into() }]);
}

/// The model's thread makes the bus connection: creating the handle does not wait for it, the model starts once it is made, and a
/// connection that fails ends the thread, says so and wakes the owner to look.
#[test]
fn the_model_connects_on_its_own_thread_and_the_caller_does_not_wait() {
    let (release, gate) = mpsc::channel::<()>();
    let fake = Fake::new(fixture());
    let bus = fake.clone();
    let started = Instant::now();
    let published = Arc::new(Published::default());
    let handle = BtHandle::connecting(
        move || {
            gate.recv().map_err(|e| e.to_string())?;
            Ok(bus.clone() as Arc<dyn BtBus>)
        },
        Box::new(published.wake()),
    );
    let handle = Menu { handle, published };
    assert!(started.elapsed() < Duration::from_secs(5), "the constructor returned while the connection is still blocked");
    assert!(!handle.is_gone());
    handle.set_visible(true);
    release.send(()).unwrap();
    wait_for(&handle, |s| s.available);

    let published = Arc::new(Published::default());
    let failed = BtHandle::connecting(|| Err("no system bus".to_string()), Box::new(published.wake()));
    published.wait_woken(1);
    assert!(failed.is_gone(), "the owner is woken when the handle already says that it is gone");
}
