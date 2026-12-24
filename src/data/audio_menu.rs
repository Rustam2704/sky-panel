//! Sound menu device facts, saved switches, and commands (`audiomenu.py`).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use serde_json::Value;

use crate::log;
use crate::data::mute::Kind;
use crate::data::pulse::MuteControl;

mod live;
pub use live::SystemAudioBus;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDevice { pub name: String, pub description: String }

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioMenuSnapshot {
    pub sinks: Vec<AudioDevice>, pub default_sink: String,
    pub sources: Vec<AudioDevice>, pub default_source: String,
    pub keysound: bool,
    /// Whether the sound server HAS the panel's echo cancellation module; `None` until it has answered, also while a flip of the
    /// switch is being carried out.
    pub echo: Option<bool>,
    /// The saved switch: what the person wants. The menu's switch shows this and flips this; the server may refuse.
    pub echo_wanted: bool,
    /// The last executed slider command of the output (0) and of the microphone (1), with the worker's own reading.
    pub settled: [Option<Settled>; 2],
}

impl AudioMenuSnapshot {
    /// The server is not in the state the switch asks for: it would not load the module, or would not let it go.
    pub fn echo_refused(&self) -> bool { self.echo.is_some_and(|has| has != self.echo_wanted) }
}

/// What the sound server holds after one executed slider command. The worker reads it back itself, right after the
/// command, so this value is newer than the command; the panel's own copy of the volume is `pulse::BATCH` behind and at
/// that moment still shows the value from before it. `serial` counts the executed commands of the row: two commands
/// that asked for the same value are two different answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settled { pub asked: u32, pub now: Option<u32>, pub serial: u64 }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioCommand {
    SetVolume(u32), SetMicVolume(u32), SetMute(bool), SetMicMute(bool),
    /// A wheel notch or an arrow key: so many percent up or down from what the sound server has NOW. The menu does not
    /// name the result: its own copy of the volume is 150 ms behind (`pulse::BATCH`), and three notches counted from one
    /// stale value were three times the same volume.
    StepVolume(i32), StepMicVolume(i32),
    SetSink(String), SetSource(String), SetKeysound(bool), SetEcho(bool),
}

/// `pactl`/`run_command` and the two saved files, behind a fakeable boundary.
pub trait AudioBus: Send + Sync {
    fn run(&self, program: &str, args: &[&str]) -> Result<String, String>;
    fn read_keysound(&self) -> Result<bool, String>;
    fn read_echo(&self) -> Result<bool, String>;
    fn write_keysound(&self, on: bool) -> Result<(), String>;
    fn write_echo(&self, on: bool) -> Result<(), String>;
}

pub struct AudioMenuHandle { tx: mpsc::Sender<Message>, latest: Arc<Mutex<AudioMenuSnapshot>> }
enum Message { Command(AudioCommand), Visible(bool), DevicesChanged, Connected, MuteControl(MuteControl) }

impl AudioMenuHandle {
    pub fn new(bus: Arc<dyn AudioBus>, wake: Box<dyn Fn() + Send>) -> Self {
        let (tx, rx) = mpsc::channel();
        let latest = Arc::new(Mutex::new(AudioMenuSnapshot::default()));
        let worker_latest = Arc::clone(&latest);
        thread::spawn(move || Worker::new(bus, worker_latest, wake).run(rx));
        Self { tx, latest }
    }

    pub fn snapshot(&self) -> AudioMenuSnapshot {
        self.latest.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub fn set_mute_control(&self, control: MuteControl) { let _ = self.tx.send(Message::MuteControl(control)); }
    pub fn command(&self, c: AudioCommand) { let _ = self.tx.send(Message::Command(c)); }
    pub fn set_visible(&self, visible: bool) { let _ = self.tx.send(Message::Visible(visible)); }
    /// The sound server's device set or defaults changed (`pulse::AudioState::devices` moved): the lists are read again
    /// while the menu is open. Called by the menu that owns this handle, from the state the Pulse subscription publishes.
    pub fn devices_changed(&self) { let _ = self.tx.send(Message::DevicesChanged); }
    /// There is a new connection to the sound server (`pulse::AudioState::connection` changed): the server may have lost the
    /// loaded module, so the saved switch is applied to it again, with the menu open or not.
    pub fn connected(&self) { let _ = self.tx.send(Message::Connected); }
}

/// `parse_sinks`/`parse_sources`: description, property, then name fallback.
fn parse_devices(json: &str, sources: bool) -> Vec<AudioDevice> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(json) else { return Vec::new(); };
    items.into_iter().filter_map(|item| {
        let name = item.get("name")?.as_str()?.to_string();
        if name.is_empty() { return None; }
        let properties = item.get("properties");
        if sources && (name.ends_with(".monitor")
            || properties.and_then(|p| p.get("device.class")).and_then(Value::as_str) == Some("monitor")) {
            return None;
        }
        let description = item.get("description").and_then(Value::as_str).filter(|s| !s.is_empty())
            .or_else(|| properties.and_then(|p| p.get("device.description")).and_then(Value::as_str).filter(|s| !s.is_empty()))
            .unwrap_or(&name).to_string();
        Some(AudioDevice { name, description })
    }).collect()
}

pub fn parse_sinks(json: &str) -> Vec<AudioDevice> { parse_devices(json, false) }
pub fn parse_sources(json: &str) -> Vec<AudioDevice> { parse_devices(json, true) }

/// `build_move_sink_inputs_commands`/`build_move_source_outputs_commands`.
fn stream_ids(output: &str) -> impl Iterator<Item = &str> {
    output.lines().filter_map(|line| line.split_whitespace().next())
}

/// The panel's own echo cancellation devices. The source's name in a module's arguments is also what tells the panel's module from
/// one that somebody else loaded: the server keeps no other word of who loaded it.
const ECHO_SOURCE: &str = "echo-cancel-source";
const ECHO_SINK: &str = "echo-cancel-sink";
const ECHO_SOURCE_ARG: &str = "source_name=echo-cancel-source";

struct Worker {
    bus: Arc<dyn AudioBus>, latest: Arc<Mutex<AudioMenuSnapshot>>,
    wake: Box<dyn Fn() + Send>, snapshot: AudioMenuSnapshot,
    errors: HashMap<&'static str, String>, visible: bool,
    previous_sink: Option<String>, previous_source: Option<String>, mute_control: Option<MuteControl>,
}

impl Worker {
    fn new(bus: Arc<dyn AudioBus>, latest: Arc<Mutex<AudioMenuSnapshot>>, wake: Box<dyn Fn() + Send>) -> Self {
        Self { bus, latest, wake, snapshot: AudioMenuSnapshot::default(), errors: HashMap::new(), visible: false,
            previous_sink: None, previous_source: None, mute_control: None }
    }

    fn run(mut self, rx: mpsc::Receiver<Message>) {
        self.read_switches();
        self.publish();
        let mut pending = VecDeque::new();
        loop {
            if pending.is_empty() {
                let Ok(message) = rx.recv() else { break; };
                pending.push_back(message);
            }
            while let Ok(message) = rx.try_recv() { pending.push_back(message); }
            let Some(mut message) = pending.pop_front() else { continue; };
            // The queued steps of one slider add up: a fast turn of the wheel is one command.
            if let Message::Command(AudioCommand::StepVolume(sum)) = &mut message {
                pending.retain(|next| match next { Message::Command(AudioCommand::StepVolume(n)) => { *sum += n; false } _ => true });
            }
            if let Message::Command(AudioCommand::StepMicVolume(sum)) = &mut message {
                pending.retain(|next| match next { Message::Command(AudioCommand::StepMicVolume(n)) => { *sum += n; false } _ => true });
            }
            // A later slider value supersedes this one, even across other commands.
            if matches!(&message, Message::Command(AudioCommand::SetVolume(_)))
                && pending.iter().any(|next| matches!(next, Message::Command(AudioCommand::SetVolume(_)))) { continue; }
            if matches!(&message, Message::Command(AudioCommand::SetMicVolume(_)))
                && pending.iter().any(|next| matches!(next, Message::Command(AudioCommand::SetMicVolume(_)))) { continue; }
            self.handle(message);
            self.publish();
        }
    }

    fn warn(&mut self, what: &'static str, error: &str) {
        if self.errors.get(what).is_none_or(|old| old != error) {
            log::warn("audio-menu", &[("what", what), ("error", error)]);
        }
        self.errors.insert(what, error.to_string());
    }

    fn read<T>(&mut self, what: &'static str, f: impl FnOnce(&dyn AudioBus) -> Result<T, String>) -> Option<T> {
        match f(self.bus.as_ref()) {
            Ok(value) => { self.errors.remove(what); Some(value) }
            Err(error) => { self.warn(what, &error); None }
        }
    }

    fn run_command(&mut self, what: &'static str, program: &str, args: &[&str]) -> Option<String> {
        self.read(what, |bus| bus.run(program, args))
    }

    fn read_switches(&mut self) {
        // `keysound_on` is a saved fact, independent of audio state.
        if let Some(on) = self.read("read-keysound", |bus| bus.read_keysound()) { self.snapshot.keysound = on; }
        let _ = self.read_echo_wish();
    }

    /// The saved switch as the file has it now; `None` (and the previous wish stays) when it cannot be read.
    fn read_echo_wish(&mut self) -> Option<bool> {
        let on = self.read("read-echo", |bus| bus.read_echo())?;
        self.snapshot.echo_wanted = on;
        Some(on)
    }

    fn read_devices(&mut self) {
        // `read_devices`: retain each previous fact if its own command fails.
        if let Some(raw) = self.run_command("list-sinks", "pactl", &["-f", "json", "list", "sinks"]) {
            self.snapshot.sinks = parse_sinks(&raw);
        }
        self.read_default_sink();
        if let Some(raw) = self.run_command("list-sources", "pactl", &["-f", "json", "list", "sources"]) {
            self.snapshot.sources = parse_sources(&raw);
        }
        self.read_default_source();
    }

    /// The default now, kept in the snapshot too; `None` when the server did not answer (the snapshot keeps the previous name).
    fn read_default_sink(&mut self) -> Option<String> {
        let name = self.run_command("default-sink", "pactl", &["get-default-sink"])?.trim().to_string();
        self.snapshot.default_sink.clone_from(&name);
        Some(name)
    }

    fn read_default_source(&mut self) -> Option<String> {
        let name = self.run_command("default-source", "pactl", &["get-default-source"])?.trim().to_string();
        self.snapshot.default_source.clone_from(&name);
        Some(name)
    }

    /// The ids of the panel's echo cancellation modules on the server (`id TAB name TAB arguments`); `None` when the server did not
    /// answer. A module of somebody else's is not the panel's to unload, and the switch does not show it as its own.
    fn echo_modules(&mut self) -> Option<Vec<String>> {
        let modules = self.run_command("list-modules", "pactl", &["list", "short", "modules"])?;
        Some(modules.lines().filter_map(|line| {
            let mut fields = line.split('\t');
            let (id, name, args) = (fields.next()?, fields.next()?, fields.next()?);
            (name == "module-echo-cancel" && args.split_whitespace().any(|arg| arg == ECHO_SOURCE_ARG)).then(|| id.to_string())
        }).collect())
    }

    /// What the server has now; an unanswered question keeps the previous fact, as in `read_devices`.
    fn read_echo_module(&mut self) {
        if let Some(loaded) = self.echo_modules() { self.snapshot.echo = Some(!loaded.is_empty()); }
    }

    /// `apply_echo`: list modules, load only if absent, then select both virtual defaults. `asked` = the person has just
    /// flipped the switch. Without it (a new connection) the defaults are selected only when this call loaded the module:
    /// a module that was already there (the panel restarted, not the server) leaves the person's choice of devices alone.
    fn apply_echo(&mut self, asked: bool) {
        // the wish is known also while the server does not answer
        let wish = self.read_echo_wish();
        let Some(loaded) = self.echo_modules() else { return; };
        self.snapshot.echo = Some(!loaded.is_empty());
        let Some(on) = wish else { return; };
        if on {
            let load = loaded.is_empty();
            let take = asked || load;
            // read before the module is there, and with the menu closed too: the last picture of the menu may be old
            if take { self.read_default_sink(); self.read_default_source(); }
            if load && self.run_command("load-echo", "pactl", &[
                    "load-module", "module-echo-cancel", "aec_method=webrtc",
                    ECHO_SOURCE_ARG, "sink_name=echo-cancel-sink",
                    "source_properties=device.description=Microphone-echo-cancelled",
                    "sink_properties=device.description=Speakers-echo-cancelled",
                ]).is_none() { return; }
            self.snapshot.echo = Some(true);
            if take {
                // what switching off gives back is what is taken here. A default that is the panel's own device was taken before; and after
                // a restart of the server the default is the server's own pick while the chosen device is still not given back
                let taken = |held: &mut Option<String>, name: &str, own: &str| {
                    if !name.is_empty() && name != own && (asked || held.is_none()) { *held = Some(name.to_string()); }
                };
                taken(&mut self.previous_sink, &self.snapshot.default_sink, ECHO_SINK);
                taken(&mut self.previous_source, &self.snapshot.default_source, ECHO_SOURCE);
                let _ = self.run_command("echo-default-source", "pactl", &["set-default-source", ECHO_SOURCE]);
                let _ = self.run_command("echo-default-sink", "pactl", &["set-default-sink", ECHO_SINK]);
            }
        } else {
            // Asked before the module goes: the server picks another default when it does. What was taken is given back only while
            // the panel's own device is still the default: any other one was chosen since and stays. Without an answer the choice is
            // not known, so nothing is changed. What was taken is forgotten in every case.
            let source = self.previous_source.take().filter(|_| self.read_default_source().as_deref() == Some(ECHO_SOURCE));
            let sink = self.previous_sink.take().filter(|_| self.read_default_sink().as_deref() == Some(ECHO_SINK));
            let mut left = false;
            for module in &loaded {
                left |= self.run_command("unload-echo", "pactl", &["unload-module", module]).is_none();
            }
            self.snapshot.echo = Some(left);
            if let Some(source) = source {
                let _ = self.run_command("echo-restore-source", "pactl", &["set-default-source", &source]);
            }
            if let Some(sink) = sink {
                let _ = self.run_command("echo-restore-sink", "pactl", &["set-default-sink", &sink]);
            }
        }
    }

    fn handle(&mut self, message: Message) {
        match message {
            Message::Visible(true) => { self.visible = true; self.read_devices(); self.read_switches(); self.read_echo_module(); }
            Message::Visible(false) => self.visible = false,
            // loading and unloading the module change the device set, so it is asked about here too
            Message::DevicesChanged if self.visible => { self.read_devices(); self.read_echo_module(); }
            Message::DevicesChanged => {}
            Message::Connected => self.apply_echo(false),
            Message::MuteControl(control) => self.mute_control = Some(control),
            Message::Command(command) => self.command(command),
        }
    }

    fn command(&mut self, command: AudioCommand) {
        // `slider_row`: setters use the original output and microphone command lines.
        match command {
            AudioCommand::SetVolume(value) => {
                let percent = format!("{}%", value.min(150));
                let _ = self.run_command("set-volume", "pactl", &["set-sink-volume", "@DEFAULT_SINK@", &percent]);
                self.settle(0, value.min(150), "get-sink-volume", "@DEFAULT_SINK@");
                self.mute_by_volume(false, Some(value.min(150)));
            }
            AudioCommand::SetMicVolume(value) => {
                let percent = format!("{}%", value.min(150));
                let _ = self.run_command("set-mic-volume", "wpctl", &["set-volume", "@DEFAULT_AUDIO_SOURCE@", &percent]);
                self.settle(1, value.min(150), "get-source-volume", "@DEFAULT_SOURCE@");
                self.mute_by_volume(true, Some(value.min(150)));
            }
            // The sound server adds the step to its own value and keeps the slider's range (0 - 150 %) in the same call.
            AudioCommand::StepVolume(by) => self.step(false, by),
            AudioCommand::StepMicVolume(by) => self.step(true, by),
            AudioCommand::SetMute(on) => self.button_mute(false, on),
            AudioCommand::SetMicMute(on) => self.button_mute(true, on),
            AudioCommand::SetSink(sink) => {
                // `apply_sink`: change the default, then move each existing playback stream. The streams go to "the default device",
                // not to this device by name: a stream moved to a name stops following the default (a Bluetooth speaker, the dock
                // coming and going), and WirePlumber saves the name as the target of the WHOLE program, so its next streams play
                // into that device even when nothing is connected to it (P199: no sound in YouTube). A move to the default clears
                // the saved target (run live 14.11: the metadata gets target -1).
                let _ = self.run_command("set-sink", "pactl", &["set-default-sink", &sink]);
                if let Some(inputs) = self.run_command("sink-inputs", "pactl", &["list", "short", "sink-inputs"]) {
                    for id in stream_ids(&inputs) {
                        let _ = self.run_command("move-sink-input", "pactl", &["move-sink-input", id, "@DEFAULT_SINK@"]);
                    }
                }
                self.read_devices();
            }
            AudioCommand::SetSource(source) => {
                // `apply_source`: change the default, then move each existing capture stream, to "the default device" as the
                // playback streams above.
                let _ = self.run_command("set-source", "pactl", &["set-default-source", &source]);
                if let Some(outputs) = self.run_command("source-outputs", "pactl", &["list", "short", "source-outputs"]) {
                    for id in stream_ids(&outputs) {
                        let _ = self.run_command("move-source-output", "pactl", &["move-source-output", id, "@DEFAULT_SOURCE@"]);
                    }
                }
                self.read_devices();
            }
            AudioCommand::SetKeysound(on) => {
                // `keysound`: save the switch immediately.
                if self.read("write-keysound", |bus| bus.write_keysound(on)).is_some() { self.snapshot.keysound = on; }
            }
            AudioCommand::SetEcho(on) => {
                // `set_echo`: save first, then reconcile the Pulse module.
                if self.read("write-echo", |bus| bus.write_echo(on)).is_some() {
                    // the menu has the wish at once, so the next click flips it back: the server takes its time to load the module
                    self.snapshot.echo_wanted = on;
                    let was = self.snapshot.echo.take();
                    self.publish();
                    self.apply_echo(true);
                    // a server that did not answer has not carried it out
                    self.snapshot.echo = self.snapshot.echo.or(was);
                }
            }
        }
    }

    /// The button uses the Pulse worker's global mode. Tests without a control keep the old pactl seam.
    fn button_mute(&mut self, mic: bool, on: bool) {
        if let Some(control) = &self.mute_control { control.set(if mic { Kind::Microphone } else { Kind::Output }, on); }
        else { self.set_mute(mic, on); }
    }
    fn set_mute(&mut self, mic: bool, on: bool) {
        let value = if on { "1" } else { "0" };
        if mic {
            let _ = self.run_command("set-mic-mute", "pactl", &["set-source-mute", "@DEFAULT_SOURCE@", value]);
        } else {
            let _ = self.run_command("set-mute", "pactl", &["set-sink-mute", "@DEFAULT_SINK@", value]);
        }
    }

    /// The answer to one executed slider command: what the server holds now, in the percent the panel's own copy uses
    /// (`pactl` prints `pulse::percent_of`). A command the server did not take (a locked microphone) shows here.
    fn settle(&mut self, row: usize, asked: u32, query: &'static str, device: &str) {
        let now = self.run_command(query, "pactl", &[query, device]).and_then(|text| first_percent(&text));
        let serial = self.snapshot.settled[row].map_or(1, |old| old.serial + 1);
        self.snapshot.settled[row] = Some(Settled { asked, now, serial });
    }

    fn step(&mut self, mic: bool, by: i32) {
        if by == 0 { return; }
        let amount = format!("{}%{}", by.unsigned_abs().min(150), if by > 0 { '+' } else { '-' });
        let (what, device) = if mic { ("step-mic-volume", "@DEFAULT_AUDIO_SOURCE@") } else { ("step-volume", "@DEFAULT_AUDIO_SINK@") };
        if self.run_command(what, "wpctl", &["set-volume", "-l", "1.5", device, &amount]).is_none() { return; }
        let (query, device) = if mic { ("get-source-volume", "@DEFAULT_SOURCE@") } else { ("get-sink-volume", "@DEFAULT_SINK@") };
        let now = self.run_command(query, "pactl", &[query, device]).and_then(|text| first_percent(&text));
        self.mute_by_volume(mic, now);
    }

    /// A volume set by the menu mutes the device at 0 and unmutes it above, as the stock applet's slider
    /// (`ListItemBase.qml` `onMoved`: `Muted = value === 0`) and plasma-pa's volume keys (`changeVolumePercent`:
    /// `setMuted(newPercent == 0)`) do. Without it a device muted elsewhere (pavucontrol, a program) stayed silent
    /// while the slider moved. An unknown new volume changes nothing.
    fn mute_by_volume(&mut self, mic: bool, percent: Option<u32>) {
        if let Some(percent) = percent { self.set_mute(mic, percent == 0); }
    }

    fn publish(&self) {
        let mut latest = self.latest.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if *latest != self.snapshot {
            *latest = self.snapshot.clone();
            drop(latest);
            (self.wake)();
        }
    }
}

#[cfg(test)]
mod tests;

/// The first `NN%` of `pactl get-sink-volume` / `get-source-volume`: the first channel, as the panel's own copy reads it.
pub(crate) fn first_percent(text: &str) -> Option<u32> {
    let before = &text[..text.find('%')?];
    let digits = before.len() - before.bytes().rev().take_while(u8::is_ascii_digit).count();
    before[digits..].parse().ok()
}

#[cfg(test)]
mod device_event_tests {
    use super::*;

    struct FakeBus { state: Mutex<FakeState> }
    const OWN: &str = "7\tmodule-echo-cancel\taec_method=webrtc source_name=echo-cancel-source sink_name=echo-cancel-sink\t\n";
    const FOREIGN: &str = "9\tmodule-echo-cancel\taec_method=webrtc\t\n";

    struct FakeState { echo: bool, loaded: bool, foreign: bool, unloaded: Vec<String>, fail_load: bool, fail_list: bool, sink: String, source: String, sink_reads: usize, selected: usize }

    impl FakeBus {
        fn new() -> Self { Self { state: Mutex::new(FakeState { echo: false, loaded: false, foreign: false, unloaded: Vec::new(), fail_load: false, fail_list: false,
            sink: "speakers".into(), source: "microphone".into(), sink_reads: 0, selected: 0 }) } }
    }

    impl AudioBus for FakeBus {
        fn run(&self, _program: &str, args: &[&str]) -> Result<String, String> {
            let mut s = self.state.lock().unwrap();
            match args {
                ["-f", "json", "list", "sinks"] => { s.sink_reads += 1; Ok("[]".into()) }
                ["-f", "json", "list", "sources"] => Ok("[]".into()),
                ["get-default-sink"] => Ok(s.sink.clone()),
                ["get-default-source"] => Ok(s.source.clone()),
                ["list", "short", "modules"] if s.fail_list => Err("no answer".into()),
                ["list", "short", "modules"] => Ok([(s.foreign, FOREIGN), (s.loaded, OWN)].iter().filter(|(there, _)| *there).map(|(_, line)| *line).collect()),
                ["load-module", "module-echo-cancel", ..] => {
                    if s.fail_load { Err("load failed".into()) } else { s.loaded = true; Ok("7".into()) }
                }
                ["unload-module", id] => {
                    s.unloaded.push((*id).into());
                    if *id == "7" { s.loaded = false; } else { s.foreign = false; }
                    Ok(String::new())
                }
                ["set-default-sink", name] => { s.selected += 1; s.sink = (*name).into(); Ok(String::new()) }
                ["set-default-source", name] => { s.source = (*name).into(); Ok(String::new()) }
                _ => Ok(String::new()),
            }
        }
        fn read_keysound(&self) -> Result<bool, String> { Ok(false) }
        fn read_echo(&self) -> Result<bool, String> { Ok(self.state.lock().unwrap().echo) }
        fn write_keysound(&self, _on: bool) -> Result<(), String> { Ok(()) }
        fn write_echo(&self, on: bool) -> Result<(), String> { self.state.lock().unwrap().echo = on; Ok(()) }
    }

    fn worker(bus: Arc<FakeBus>) -> Worker {
        Worker::new(bus, Arc::new(Mutex::new(AudioMenuSnapshot::default())), Box::new(|| {}))
    }

    #[test]
    fn device_events_read_lists_only_while_visible() {
        let bus = Arc::new(FakeBus::new());
        let mut w = worker(Arc::clone(&bus));
        w.handle(Message::DevicesChanged);
        assert_eq!(bus.state.lock().unwrap().sink_reads, 0);
        w.handle(Message::Visible(true));
        w.handle(Message::DevicesChanged);
        assert_eq!(bus.state.lock().unwrap().sink_reads, 2);
        w.handle(Message::Visible(false));
        w.handle(Message::DevicesChanged);
        assert_eq!(bus.state.lock().unwrap().sink_reads, 2);
    }

    #[test]
    fn echo_restores_defaults_and_does_not_select_virtual_devices_on_load_failure() {
        let bus = Arc::new(FakeBus::new());
        let mut w = worker(Arc::clone(&bus));
        w.handle(Message::Visible(true));
        bus.state.lock().unwrap().fail_load = true;
        w.command(AudioCommand::SetEcho(true));
        {
            let s = bus.state.lock().unwrap();
            assert_eq!((&*s.sink, &*s.source), ("speakers", "microphone"));
            assert!(!s.loaded);
        }
        bus.state.lock().unwrap().fail_load = false;
        w.handle(Message::Connected);
        {
            let s = bus.state.lock().unwrap();
            assert_eq!((&*s.sink, &*s.source), ("echo-cancel-sink", "echo-cancel-source"));
        }
        w.command(AudioCommand::SetEcho(false));
        let s = bus.state.lock().unwrap();
        assert_eq!((&*s.sink, &*s.source), ("speakers", "microphone"));
        assert!(!s.loaded);
    }

    #[test]
    fn a_new_connection_loads_the_wanted_module_again_with_the_menu_closed() {
        let bus = Arc::new(FakeBus::new());
        bus.state.lock().unwrap().echo = true;
        let mut w = worker(Arc::clone(&bus));
        for _server in 0..2 {
            w.handle(Message::Connected);
            let mut s = bus.state.lock().unwrap();
            assert!(s.loaded && w.snapshot.echo == Some(true));
            assert_eq!((&*s.sink, &*s.source), ("echo-cancel-sink", "echo-cancel-source"));
            // the server is restarted: its modules and defaults are gone
            (s.loaded, s.sink, s.source) = (false, "speakers".into(), "microphone".into());
        }
    }

    #[test]
    fn an_unanswered_module_list_is_made_up_at_the_next_connection() {
        let bus = Arc::new(FakeBus::new());
        (bus.state.lock().unwrap().echo, bus.state.lock().unwrap().fail_list) = (true, true);
        let mut w = worker(Arc::clone(&bus));
        w.handle(Message::Connected);
        assert!(w.snapshot.echo.is_none() && !bus.state.lock().unwrap().loaded);
        bus.state.lock().unwrap().fail_list = false;
        w.handle(Message::Connected);
        assert!(w.snapshot.echo == Some(true) && bus.state.lock().unwrap().loaded);
    }

    #[test]
    fn a_module_that_is_already_loaded_leaves_the_chosen_devices() {
        let bus = Arc::new(FakeBus::new());
        (bus.state.lock().unwrap().echo, bus.state.lock().unwrap().loaded) = (true, true);
        let mut w = worker(Arc::clone(&bus));
        w.handle(Message::Connected);
        assert_eq!(w.snapshot.echo, Some(true));
        assert_eq!(bus.state.lock().unwrap().selected, 0);
    }

    #[test]
    fn a_module_of_somebody_else_is_neither_unloaded_nor_shown_as_the_panels() {
        let bus = Arc::new(FakeBus::new());
        bus.state.lock().unwrap().foreign = true;
        let mut w = worker(Arc::clone(&bus));
        w.handle(Message::Connected);
        w.handle(Message::Visible(true));
        assert!(w.snapshot.echo == Some(false) && !w.snapshot.echo_refused());
        assert!(bus.state.lock().unwrap().unloaded.is_empty());
        w.command(AudioCommand::SetEcho(true));
        assert!(w.snapshot.echo == Some(true) && bus.state.lock().unwrap().loaded, "the panel's own is loaded beside it");
        w.command(AudioCommand::SetEcho(false));
        let s = bus.state.lock().unwrap();
        assert!(w.snapshot.echo == Some(false) && s.foreign);
        assert_eq!(s.unloaded, ["7"]);
    }

    #[test]
    fn a_refused_switch_is_taken_back_and_the_module_does_not_come_later() {
        let bus = Arc::new(FakeBus::new());
        bus.state.lock().unwrap().fail_load = true;
        let mut w = worker(Arc::clone(&bus));
        w.handle(Message::Connected);
        w.handle(Message::Visible(true));
        w.command(AudioCommand::SetEcho(true));
        assert_eq!((w.snapshot.echo_wanted, w.snapshot.echo, w.snapshot.echo_refused()), (true, Some(false), true));
        // the person picks another device meanwhile, then flips the switch, which stands at "on"
        w.command(AudioCommand::SetSink("headphones".into()));
        w.command(AudioCommand::SetEcho(!w.snapshot.echo_wanted));
        assert_eq!((w.snapshot.echo_wanted, w.snapshot.echo, w.snapshot.echo_refused()), (false, Some(false), false));
        assert_eq!(bus.state.lock().unwrap().sink, "headphones", "nothing was taken, nothing is given back");
        bus.state.lock().unwrap().fail_load = false;
        w.handle(Message::Connected);
        let s = bus.state.lock().unwrap();
        assert!(!s.echo && !s.loaded);
    }

    #[test]
    fn a_server_that_has_not_answered_is_no_refusal_until_it_is_asked_for_a_change() {
        let bus = Arc::new(FakeBus::new());
        (bus.state.lock().unwrap().echo, bus.state.lock().unwrap().fail_list) = (true, true);
        let mut w = worker(Arc::clone(&bus));
        w.handle(Message::Visible(true));
        assert!(w.snapshot.echo_wanted && !w.snapshot.echo_refused());
        bus.state.lock().unwrap().fail_list = false;
        w.handle(Message::Connected);
        assert_eq!((w.snapshot.echo, w.snapshot.echo_refused()), (Some(true), false));
        bus.state.lock().unwrap().fail_list = true;
        w.command(AudioCommand::SetEcho(false));
        assert_eq!((w.snapshot.echo_wanted, w.snapshot.echo, w.snapshot.echo_refused()), (false, Some(true), true));
    }

    #[test]
    fn the_wish_is_in_the_menu_before_the_server_has_carried_it_out() {
        let bus = Arc::new(FakeBus::new());
        let (seen, latest) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(AudioMenuSnapshot::default())));
        let (told, picture) = (Arc::clone(&seen), Arc::clone(&latest));
        let wake = Box::new(move || {
            let s = picture.lock().unwrap();
            told.lock().unwrap().push((s.echo_wanted, s.echo, s.echo_refused()));
        });
        let mut w = Worker::new(bus, latest, wake);
        w.command(AudioCommand::SetEcho(true));
        w.publish();
        assert_eq!(*seen.lock().unwrap(), [(true, None, false), (true, Some(true), false)]);
    }

    #[test]
    fn switching_off_gives_back_the_devices_that_were_there_when_the_module_took_them() {
        let bus = Arc::new(FakeBus::new());
        bus.state.lock().unwrap().fail_load = true;
        let mut w = worker(Arc::clone(&bus));
        w.handle(Message::Visible(true));
        w.command(AudioCommand::SetEcho(true));
        // the module is refused; the person picks other devices, with the menu closed; a new connection takes them
        w.handle(Message::Visible(false));
        {
            let mut s = bus.state.lock().unwrap();
            (s.sink, s.source, s.fail_load) = ("headphones".into(), "headset".into(), false);
        }
        w.handle(Message::Connected);
        assert_eq!(bus.state.lock().unwrap().sink, "echo-cancel-sink");
        // the server is restarted and picks a device by itself until the module is there again
        {
            let mut s = bus.state.lock().unwrap();
            (s.loaded, s.sink, s.source) = (false, "hdmi".into(), "webcam".into());
        }
        w.handle(Message::Connected);
        // asked for once more: the panel's own device is no device to give back
        w.command(AudioCommand::SetEcho(true));
        w.command(AudioCommand::SetEcho(false));
        let s = bus.state.lock().unwrap();
        assert_eq!((&*s.sink, &*s.source), ("headphones", "headset"));
    }

    #[test]
    fn a_wanted_module_that_cannot_be_loaded_shows_as_refused() {
        let bus = Arc::new(FakeBus::new());
        (bus.state.lock().unwrap().echo, bus.state.lock().unwrap().fail_load) = (true, true);
        let mut w = worker(Arc::clone(&bus));
        w.handle(Message::Connected);
        w.handle(Message::Visible(true));
        assert!(w.snapshot.echo_wanted && w.snapshot.echo == Some(false) && w.snapshot.echo_refused());
        assert!(bus.state.lock().unwrap().echo, "the wish stays saved for the next connection");
    }
}
