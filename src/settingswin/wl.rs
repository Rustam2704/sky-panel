//! The settings window as a Wayland client: one `xdg_toplevel` on its own connection, the Sky renderer's pixmap in a `wl_shm` buffer, pointer,
//! touch and keyboard (`wl_keyboard` + xkbcommon through smithay-client-toolkit, key repeat by its calloop timer) translated into the kit's
//! [`Ev`]s. The loop sleeps until the compositor, a repeating key or a signal wakes it; nothing is polled.

use std::error::Error;

use calloop::EventLoop;
use calloop::signals::{Signal, Signals};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, FrameCallbackData};
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::LoopHandle;
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler};
use smithay_client_toolkit::seat::touch::TouchHandler;
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::xdg::XdgShell;
use smithay_client_toolkit::shell::xdg::window::{Window, WindowConfigure, WindowDecorations, WindowHandler};
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{delegate_registry, registry_handlers};
use tiny_skia::Pixmap;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface, wl_touch};
use wayland_client::{Connection, Proxy, QueueHandle};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1;

use super::geom::Rect;
use super::input::{Ev, Key, Mods};
use super::kit::{Gui, GuiState, Pal, Pass};
use crate::log;
use crate::wayland::surfaces::{Ui, buffer_of};

/// `BTN_LEFT`
const BTN_LEFT: u32 = 0x110;
/// The window's `app_id` (not `sky-panel`: the panel's own KWin rules match that class).
pub const APP_ID: &str = "sky-panel-settings";

/// Wakes the window's loop from a worker thread (a calloop ping: several calls before the loop runs are one wake).
pub type Waker = std::sync::Arc<dyn Fn() + Send + Sync>;

/// What the toplevel is called: its title, its `app_id`, the prefix of its log events (`{log_name}-draw`, `{log_name}-closed`, ...).
pub struct WindowSpec {
    pub title: String,
    pub app_id: &'static str,
    pub log_name: &'static str,
}

/// What a window process draws in this client: the settings window (`Shell`) or the date-and-time window (`DateTime`).
pub trait Content {
    fn spec(&self) -> WindowSpec;
    /// The palette, read once at start.
    fn palette(&self, theme: &str) -> Pal;
    /// The size at start, and on a configure without a size (`bounds` = the compositor's suggested bounds).
    fn size(&self, bounds: Option<(u32, u32)>) -> (u32, u32);
    /// The minimum size for the window `width` wide, asked before every paint; a change is sent and the window grows to it.
    fn min_size(&mut self, ui: &mut Ui, width: u32) -> Option<(u32, u32)>;
    fn frame(&mut self, g: &mut Gui, win: Rect);
    /// The compositor's close button.
    fn request_close(&mut self);
    /// A worker thread called the [`Waker`].
    fn woken(&mut self) {}
    /// `Some(code)`: the window ends and the process exits with `code`.
    fn exit_code(&self) -> Option<i32>;
    /// Every way out of the loop ends here.
    fn shutdown(&mut self) {}
}

/// A key as the kit's events: Ctrl+letter is `Key::Char`, named keys are `Key`s, other text is `Ev::Text`.
pub fn key_events(keysym: Keysym, utf8: Option<&str>, mods: Mods) -> Vec<Ev> {
    let named = match keysym {
        Keysym::Left => Some(Key::Left),
        Keysym::Right => Some(Key::Right),
        Keysym::Up => Some(Key::Up),
        Keysym::Down => Some(Key::Down),
        Keysym::Home => Some(Key::Home),
        Keysym::End => Some(Key::End),
        Keysym::Page_Up => Some(Key::PageUp),
        Keysym::Page_Down => Some(Key::PageDown),
        Keysym::BackSpace => Some(Key::Backspace),
        Keysym::Delete => Some(Key::Delete),
        Keysym::Return | Keysym::KP_Enter => Some(Key::Enter),
        Keysym::Escape => Some(Key::Escape),
        Keysym::ISO_Left_Tab => Some(Key::ShiftTab),
        Keysym::Tab => Some(if mods.shift { Key::ShiftTab } else { Key::Tab }),
        Keysym::space => Some(Key::Space),
        _ => None,
    };
    if let Some(k) = named {
        let mut out = vec![Ev::Key(k, mods)];
        // a space is also text for a field that has the focus
        if k == Key::Space && !mods.ctrl && !mods.alt {
            out.push(Ev::Text(" ".to_string()));
        }
        return out;
    }
    if mods.ctrl
        && let Some(c) = keysym.key_char()
    {
        return vec![Ev::Key(Key::Char(c.to_ascii_lowercase()), mods)];
    }
    match utf8 {
        Some(t) if !mods.ctrl && !mods.alt && !t.is_empty() && !t.chars().any(char::is_control) => vec![Ev::Text(t.to_string())],
        _ => Vec::new(),
    }
}

/// The step count of a wheel event: `value120` / 120, else the discrete steps, else 15 px per step.
pub fn wheel_steps(value120: i32, discrete: i32, absolute: f64) -> f64 {
    if value120 != 0 {
        f64::from(value120) / 120.0
    } else if discrete != 0 {
        f64::from(discrete)
    } else {
        absolute / 15.0
    }
}

/// User data of objects whose events the window ignores.
struct Plain;

impl<I: Proxy> Dispatch2<I, Win> for Plain {
    fn event(&self, _: &mut Win, _: &I, _: <I as Proxy>::Event, _: &Connection, _: &QueueHandle<Win>) {}
}

struct Win {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    shm: Shm,
    exit: bool,
    configured: bool,
    pool: SlotPool,
    /// logical size
    size: (u32, u32),
    scale: i32,
    buffer: Option<Buffer>,
    window: Window,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    /// `wp_cursor_shape_manager_v1` (optional: without it the compositor keeps whatever cursor it has)
    shape_manager: Option<WpCursorShapeManagerV1>,
    shape: Option<WpCursorShapeDeviceV1>,
    touch: Option<wl_touch::WlTouch>,
    touch_id: Option<i32>,
    loop_handle: LoopHandle<'static, Win>,
    mods: Mods,
    events: Vec<Ev>,
    dirty: bool,
    /// the first frame went out (logged once)
    drawn: bool,
    /// whether a frame callback has been requested from the compositor and is pending
    frame_pending: bool,
    ui: Ui,
    pal: Pal,
    gst: GuiState,
    pm: Pixmap,
    content: Box<dyn Content>,
    /// the minimum size last sent to the compositor
    min_sent: Option<(u32, u32)>,
    log_name: &'static str,
    qh: QueueHandle<Win>,
}

pub fn theme_text() -> String {
    let path = crate::theme::theme_path(|k| std::env::var(k).ok());
    path.and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default()
}

/// Runs the window `make` builds until it is closed; returns the content's exit code (0 after a signal). Errors are those of
/// starting (no compositor, no xdg shell, no font).
pub fn run(make: impl FnOnce(Waker) -> Box<dyn Content>) -> Result<i32, Box<dyn Error>> {
    let theme = theme_text();
    let env = |k: &str| std::env::var(k).ok();
    let session = crate::data::sessionconfig::SessionConfig::read(&env);
    let mut ui = Ui::load(&env, &theme, &session).ok_or("no usable font or theme.json for the window")?;

    let mut event_loop: EventLoop<Win> = EventLoop::try_new()?;
    let handle = event_loop.handle();
    let (ping, ping_source) = calloop::ping::make_ping()?;
    handle
        .insert_source(ping_source, |_, _, w: &mut Win| {
            w.content.woken();
            w.dirty = true;
        })
        .map_err(|e| format!("ping source: {e}"))?;
    let mut content = make(std::sync::Arc::new(move || ping.ping()));
    let pal = content.palette(&theme);
    let spec = content.spec();

    let conn = Connection::connect_to_env()?;
    let (globals, event_queue) = registry_queue_init(&conn)?;
    let qh = event_queue.handle();
    WaylandSource::new(conn.clone(), event_queue).insert(handle.clone())?;

    let compositor = CompositorState::bind(&globals, &qh).map_err(|e| format!("wl_compositor: {e}"))?;
    let xdg_shell = XdgShell::bind(&globals, &qh).map_err(|e| format!("xdg_wm_base: {e}"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm: {e}"))?;
    let surface = compositor.create_surface(&qh);
    let window = xdg_shell.create_window(surface, WindowDecorations::RequestServer, &qh);
    let (w, h) = content.size(None);
    let min = content.min_size(&mut ui, w);
    window.set_title(spec.title);
    window.set_app_id(spec.app_id);
    window.set_min_size(min);
    window.commit();

    let pool = SlotPool::new((w * h * 4) as usize, &shm).map_err(|e| format!("shm pool: {e}"))?;
    let mut win = Win {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        shm,
        exit: false,
        configured: false,
        pool,
        size: (w, h),
        scale: 1,
        buffer: None,
        window,
        keyboard: None,
        pointer: None,
        shape_manager: globals.bind::<WpCursorShapeManagerV1, _, _>(&qh, 1..=1, Plain).ok(),
        shape: None,
        touch: None,
        touch_id: None,
        loop_handle: handle.clone(),
        mods: Mods::default(),
        events: Vec::new(),
        dirty: false,
        drawn: false,
        frame_pending: false,
        ui,
        pal,
        gst: GuiState::default(),
        pm: Pixmap::new(1, 1).ok_or("pixmap")?,
        content,
        min_sent: min,
        log_name: spec.log_name,
        qh: qh.clone(),
    };
    // a terminating signal still restores unsaved changes (the session's close)
    let signals = Signals::new(&[Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP]).map_err(|e| format!("signals: {e}"))?;
    handle.insert_source(signals, |_, _, w: &mut Win| w.exit = true).map_err(|e| format!("signal source: {e}"))?;

    // Every way out of the loop goes through `shutdown` (the session's close restores unsaved trial changes): an error of the
    // event loop too. A window that is killed or aborts never gets here: the session's snapshot
    // (`panel.json.before-trial`) is put back by the next window or panel start (`settingswin::restore_after_dead_window`).
    let mut ended = Ok(());
    while !win.exit {
        if let Err(e) = event_loop.dispatch(None, &mut win) {
            ended = Err(e.into());
            break;
        }
        win.process();
    }
    win.content.shutdown();
    log::info(&format!("{}-closed", win.log_name), &[]);
    ended.map(|()| win.content.exit_code().unwrap_or(0))
}

impl Win {
    fn dpr(&self) -> f64 {
        f64::from(self.scale.max(1))
    }

    fn pass(&mut self, ev: Option<Ev>, paint: bool) {
        // the pointer (or its device) is gone: a held button cannot be released here any more, so it is not held (every leave path,
        // pointer leave, capability removed, touch cancelled, comes through this one event)
        if matches!(ev, Some(Ev::Leave)) {
            self.gst.down = false;
        }
        let dpr = self.dpr();
        let win = Rect::new(0.0, 0.0, f64::from(self.size.0), f64::from(self.size.1));
        let mut gui = Gui::new(&mut self.ui, &mut self.pm, &mut self.gst, &self.pal, Pass { dpr, ev, mods: self.mods, paint });
        self.content.frame(&mut gui, win);
        gui.finish();
    }

    /// True when dirty, configured, and no frame callback is pending with the compositor.
    pub fn can_draw(dirty: bool, configured: bool, frame_pending: bool) -> bool {
        dirty && configured && !frame_pending
    }

    /// Applies the queued events (logic only), then paints once if anything happened and no frame is pending.
    fn process(&mut self) {
        let evs = std::mem::take(&mut self.events);
        if !evs.is_empty() {
            self.dirty = true;
        }
        if self.configured {
            for ev in evs {
                self.pass(Some(ev), false);
                if self.content.exit_code().is_some() {
                    self.exit = true;
                    return;
                }
            }
        }
        if Self::can_draw(self.dirty, self.configured, self.frame_pending) {
            self.draw();
        }
    }

    fn draw(&mut self) {
        self.dirty = false;
        // a longer status wraps to more lines: the minimum grows and the window with it (GTK grows to its minimum request and
        // does not shrink back); the settings window's minimum never changes
        let min = self.content.min_size(&mut self.ui, self.size.0);
        if min != self.min_sent {
            self.window.set_min_size(min);
            self.min_sent = min;
            if let Some((mw, mh)) = min {
                self.size = (self.size.0.max(mw), self.size.1.max(mh));
            }
        }
        let dpr = self.dpr();
        let (pw, ph) = ((f64::from(self.size.0) * dpr).round() as u32, (f64::from(self.size.1) * dpr).round() as u32);
        if (self.pm.width(), self.pm.height()) != (pw, ph) {
            match Pixmap::new(pw.max(1), ph.max(1)) {
                Some(p) => self.pm = p,
                None => {
                    log::error(&format!("{}-draw", self.log_name), &[("error", "pixmap")]);
                    return;
                }
            }
        }
        self.pass(None, true);
        let Some(buffer) = buffer_of(&mut self.pool, &self.pm) else {
            log::error(&format!("{}-draw", self.log_name), &[("error", "no shm buffer")]);
            return;
        };
        let surface = self.window.wl_surface();
        surface.set_buffer_scale(self.scale.max(1));
        surface.damage_buffer(0, 0, pw as i32, ph as i32);
        surface.frame(&self.qh, FrameCallbackData(surface.clone()));
        self.frame_pending = true;
        if buffer.attach_to(surface).is_err() {
            self.frame_pending = false;
            log::error(&format!("{}-draw", self.log_name), &[("error", "attach")]);
            return;
        }
        self.window.commit();
        self.buffer = Some(buffer);
        if !self.drawn {
            self.drawn = true;
            log::info(&format!("{}-window", self.log_name), &[("state", "drawn"), ("size", &format!("{}x{}", self.size.0, self.size.1)), ("scale", &self.scale.to_string())]);
        }
    }

    fn push_keys(&mut self, event: &KeyEvent) {
        let evs = key_events(event.keysym, event.utf8.as_deref(), self.mods);
        self.events.extend(evs);
    }
}

impl CompositorHandler for Win {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, new_factor: i32) {
        if new_factor != self.scale {
            self.scale = new_factor;
            self.dirty = true;
        }
    }

    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, _: u32) {
        if surface != self.window.wl_surface() {
            return;
        }
        self.frame_pending = false;
        if Self::can_draw(self.dirty, self.configured, self.frame_pending) {
            self.draw();
        }
    }

    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}

    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Win {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl WindowHandler for Win {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        // `closing()`: with unapplied changes the prompt opens instead
        self.content.request_close();
        if self.content.exit_code().is_some() {
            self.exit = true;
        }
        self.dirty = true;
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window, configure: WindowConfigure, _: u32) {
        let (aw, ah) = self.content.size(configure.suggested_bounds);
        let w = configure.new_size.0.map_or(aw, |v| v.get());
        let h = configure.new_size.1.map_or(ah, |v| v.get());
        self.size = (w, h);
        self.configured = true;
        self.dirty = true;
    }
}

impl SeatHandler for Win {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, capability: Capability) {
        match capability {
            Capability::Keyboard if self.keyboard.is_none() => {
                let repeat = Box::new(|win: &mut Win, _: &wl_keyboard::WlKeyboard, event: KeyEvent| win.push_keys(&event));
                match self.seat_state.get_keyboard_with_repeat(qh, &seat, None, self.loop_handle.clone(), repeat) {
                    Ok(k) => self.keyboard = Some(k),
                    Err(e) => log::error(&format!("{}-keyboard", self.log_name), &[("error", &e.to_string())]),
                }
            }
            Capability::Pointer if self.pointer.is_none() => match self.seat_state.get_pointer(qh, &seat) {
                Ok(p) => {
                    self.shape = self.shape_manager.as_ref().map(|m| m.get_pointer(&p, qh, Plain));
                    self.pointer = Some(p);
                }
                Err(e) => log::error(&format!("{}-pointer", self.log_name), &[("error", &e.to_string())]),
            },
            Capability::Touch if self.touch.is_none() => match self.seat_state.get_touch(qh, &seat) {
                Ok(t) => self.touch = Some(t),
                Err(e) => log::error(&format!("{}-touch", self.log_name), &[("error", &e.to_string())]),
            },
            _ => {}
        }
    }

    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, capability: Capability) {
        match capability {
            Capability::Keyboard => {
                if let Some(k) = self.keyboard.take() {
                    k.release();
                }
                self.mods = Mods::default();
            }
            Capability::Pointer => {
                if let Some(p) = self.pointer.take() {
                    p.release();
                }
                if let Some(d) = self.shape.take() {
                    d.destroy();
                }
                self.events.push(Ev::Leave);
            }
            Capability::Touch => {
                if let Some(t) = self.touch.take() {
                    t.release();
                }
                self.touch_id = None;
                self.events.push(Ev::Leave);
            }
            _ => {}
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl KeyboardHandler for Win {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32, _: &[u32], _: &[Keysym]) {}

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32) {
        self.mods = Mods::default();
    }

    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, event: KeyEvent) {
        self.push_keys(&event);
    }

    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, event: KeyEvent) {
        self.push_keys(&event);
    }

    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}

    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, m: Modifiers, _: RawModifiers, _: u32) {
        self.mods = Mods { shift: m.shift, ctrl: m.ctrl, alt: m.alt };
    }
}

impl PointerHandler for Win {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for e in events {
            if &e.surface != self.window.wl_surface() {
                continue;
            }
            let (x, y) = e.position;
            match e.kind {
                PointerEventKind::Enter { serial } => {
                    // the cursor of a client is the client's to set on enter
                    if let Some(d) = &self.shape {
                        d.set_shape(serial, Shape::Default);
                    }
                    self.events.push(Ev::Move(x, y));
                }
                PointerEventKind::Motion { .. } => self.events.push(Ev::Move(x, y)),
                PointerEventKind::Leave { .. } => self.events.push(Ev::Leave),
                PointerEventKind::Press { button, .. } if button == BTN_LEFT => {
                    self.events.push(Ev::Move(x, y));
                    self.events.push(Ev::Down(x, y));
                }
                PointerEventKind::Release { button, .. } if button == BTN_LEFT => self.events.push(Ev::Up(x, y)),
                PointerEventKind::Axis { vertical, .. } => {
                    let steps = wheel_steps(vertical.value120, vertical.discrete, vertical.absolute);
                    if steps != 0.0 {
                        self.events.push(Ev::Move(x, y));
                        self.events.push(Ev::Wheel(steps));
                    }
                }
                _ => {}
            }
        }
    }
}

impl TouchHandler for Win {
    fn down(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, surface: wl_surface::WlSurface, id: i32, position: (f64, f64)) {
        // the first finger acts as the pointer, the others are ignored while it is down
        if &surface == self.window.wl_surface() && self.touch_id.is_none() {
            self.touch_id = Some(id);
            self.events.push(Ev::Move(position.0, position.1));
            self.events.push(Ev::Down(position.0, position.1));
        }
    }

    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, id: i32) {
        if self.touch_id == Some(id) {
            self.touch_id = None;
            let p = self.gst.pointer;
            self.events.push(Ev::Up(p.0, p.1));
            self.events.push(Ev::Leave);
        }
    }

    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, id: i32, position: (f64, f64)) {
        if self.touch_id == Some(id) {
            self.events.push(Ev::Move(position.0, position.1));
        }
    }

    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}

    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}

    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        self.touch_id = None;
        self.events.push(Ev::Leave);
    }
}

impl ShmHandler for Win {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_registry!(Win);

impl ProvidesRegistryState for Win {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState,];
}

smithay_client_toolkit::delegate_dispatch2!(Win);

#[cfg(test)]
mod tests {
    use super::*;

    const NO: Mods = Mods { shift: false, ctrl: false, alt: false };

    #[test]
    fn named_keys_and_text() {
        assert_eq!(key_events(Keysym::Left, None, NO), vec![Ev::Key(Key::Left, NO)]);
        assert_eq!(key_events(Keysym::Return, Some("\r"), NO), vec![Ev::Key(Key::Enter, NO)]);
        assert_eq!(key_events(Keysym::a, Some("a"), NO), vec![Ev::Text("a".into())]);
        assert_eq!(key_events(Keysym::Cyrillic_a, Some("а"), NO), vec![Ev::Text("а".into())]);
        assert_eq!(key_events(Keysym::space, Some(" "), NO), vec![Ev::Key(Key::Space, NO), Ev::Text(" ".into())]);
    }

    #[test]
    fn ctrl_letters_are_not_text() {
        let ctrl = Mods { ctrl: true, ..NO };
        assert_eq!(key_events(Keysym::a, Some("\u{1}"), ctrl), vec![Ev::Key(Key::Char('a'), ctrl)]);
        assert!(key_events(Keysym::F1, None, NO).is_empty());
    }

    #[test]
    fn shift_tab_is_its_own_key() {
        let shift = Mods { shift: true, ..NO };
        assert_eq!(key_events(Keysym::ISO_Left_Tab, None, shift), vec![Ev::Key(Key::ShiftTab, shift)]);
        assert_eq!(key_events(Keysym::Tab, None, shift), vec![Ev::Key(Key::ShiftTab, shift)]);
        assert_eq!(key_events(Keysym::Tab, None, NO), vec![Ev::Key(Key::Tab, NO)]);
    }

    #[test]
    fn wheel_steps_prefer_value120() {
        assert_eq!(wheel_steps(120, 1, 15.0), 1.0);
        assert_eq!(wheel_steps(0, 2, 30.0), 2.0);
        assert_eq!(wheel_steps(0, 0, 30.0), 2.0);
        assert_eq!(wheel_steps(-240, 0, 0.0), -2.0);
    }

    #[test]
    fn frame_throttling_pacing_prevents_draw_while_frame_is_pending() {
        let configured = true;
        let mut dirty = false;
        let mut frame_pending = false;

        // Initially not dirty -> no draw
        assert!(!Win::can_draw(dirty, configured, frame_pending));

        // Motion event marks dirty -> can draw
        dirty = true;
        assert!(Win::can_draw(dirty, configured, frame_pending));

        // Draw starts: clears dirty, requests frame callback (frame_pending = true)
        dirty = false;
        frame_pending = true;
        assert!(!Win::can_draw(dirty, configured, frame_pending));

        // 50 rapid motion events arrive while frame is in-flight:
        for _ in 0..50 {
            dirty = true;
            // Draw remains throttled!
            assert!(!Win::can_draw(dirty, configured, frame_pending));
        }

        // Compositor signals frame callback done:
        frame_pending = false;
        // Deferred draw can now proceed:
        assert!(Win::can_draw(dirty, configured, frame_pending));
    }
}
