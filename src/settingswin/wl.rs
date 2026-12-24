//! The kit's Wayland client: the surfaces of one window process on their own connection, each with the Sky renderer's pixmap in a
//! `wl_shm` buffer, pointer, touch and keyboard (`wl_keyboard` + xkbcommon through smithay-client-toolkit, key repeat by its calloop
//! timer) translated into the kit's [`Ev`]s. [`run_app`] runs an [`App`] with any number of `xdg_toplevel`s (a main window and a
//! dialog with `set_parent`); [`run`] is the one-window [`Content`] of the settings and date-and-time windows on top of it. The loop
//! sleeps until the compositor, a repeating key, a worker's [`Waker`], the app's one deadline or a signal wakes it; nothing is polled.
//!
//! The clipboard (`wl_data_device`, plain text only): a text field's Ctrl+C / Ctrl+X leaves a [`Clip::Copy`] in `GuiState::clip`, and
//! the client offers that text as the selection, serving each read from a non-blocking pipe on the loop; Ctrl+V leaves a
//! [`Clip::Paste`], and the client reads the selection's text through a pipe on the loop and hands it to the same surface as
//! `Ev::Text` when the writer has closed the pipe. No thread and no timer: every pipe is a calloop source.

use std::collections::HashMap;
use std::error::Error;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::rc::Rc;
use std::time::Instant;

use calloop::EventLoop;
use calloop::RegistrationToken;
use calloop::generic::{Generic, NoIoDrop};
use calloop::{Interest, Mode, PostAction, Readiness};
use calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::activation::{ActivationHandler, ActivationState, RequestData};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, FrameCallbackData, Region};
use smithay_client_toolkit::data_device_manager::data_device::{DataDevice, DataDeviceHandler};
use smithay_client_toolkit::data_device_manager::data_offer::{DataOfferHandler, DragOffer};
use smithay_client_toolkit::data_device_manager::data_source::{CopyPasteSource, DataSourceHandler};
use smithay_client_toolkit::data_device_manager::{DataDeviceManagerState, WritePipe};
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::LoopHandle;
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::keyboard::{KeyEvent, KeyboardHandler, Keymap, Keysym, Modifiers, RawModifiers};
use smithay_client_toolkit::seat::pointer::{AxisScroll, PointerEvent, PointerEventKind, PointerHandler};
use smithay_client_toolkit::seat::touch::TouchHandler;
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::xdg::popup::{Popup, PopupConfigure, PopupHandler};
use smithay_client_toolkit::shell::xdg::window::{Window, WindowConfigure, WindowDecorations, WindowHandler};
use smithay_client_toolkit::shell::xdg::{XdgPositioner, XdgShell, XdgSurface};
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{delegate_registry, registry_handlers};
use tiny_skia::{IntSize, Pixmap, PixmapPaint, Transform};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::wl_data_device::WlDataDevice;
use wayland_client::protocol::wl_data_device_manager::DndAction;
use wayland_client::protocol::wl_data_source::WlDataSource;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface, wl_touch};
use wayland_client::{Connection, Proxy, QueueHandle};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{self, WpFractionalScaleV1};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::shell::client::xdg_positioner::{Anchor, ConstraintAdjustment, Gravity};
use wayland_protocols::xdg::shell::client::{xdg_positioner, xdg_surface};
use xkbcommon::xkb;

use super::geom::Rect;
use super::input::{Ev, Key, Mods};
use super::kit::{DevRect, Gui, GuiState, Mode as Paint, Pal, Pass};
use super::textedit::Clip;
use crate::ending::Ending;
use crate::log;
use crate::wayland::output_devices::{OutputDevice, OutputDevices, OutputDevicesHost};
use crate::wayland::surfaces::{Ui, buffer_of, write_argb};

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
    /// A worker thread called the [`Waker`], or something [followed](Self::follows) changed.
    fn woken(&mut self) {}
    /// A folder and the names in it whose change wakes the app ([`woken`](Self::woken)); asked once, at the start.
    fn follows(&self) -> Option<(std::path::PathBuf, &'static [&'static str])> {
        None
    }
    /// The screens the compositor knows, asked before every pass (what a page lists per screen).
    fn output_devices(&mut self, _devices: &[OutputDevice]) {}
    /// `Some(code)`: the window ends and the process exits with `code`.
    fn exit_code(&self) -> Option<i32>;
    /// Every way out of the loop ends here.
    fn shutdown(&mut self) {}
}

/// The app's own name for one of its surfaces: chosen by the app, the same for as long as the surface exists.
pub type SurfaceId = u32;

/// What kind of surface a [`SurfaceSpec`] asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// An `xdg_toplevel` with server-side decorations. `parent`: sent as `xdg_toplevel.set_parent` while that surface exists (a
    /// dialog over its main window: the compositor keeps it above and centres it); `None`, or the parent gone, = no parent.
    Toplevel { parent: Option<SurfaceId> },
    /// An `xdg_popup` of surface `parent` (a toplevel or a grabbing popup; listed after it in [`App::surfaces`]): the time list, the
    /// drop-down's list. `anchor` = `[x, y, w, h]` in the parent's logical px; `place` says where the popup goes against it, and the
    /// compositor slides it inside the screen. Its size is [`App::size`] grown to [`App::min_size`] (which has the `Ui` to measure).
    /// `grab`: an `xdg_popup.grab` with the serial of the last press, key or touch (the popup gets the keyboard; a press on any other
    /// surface, the app's own included, dismisses it). A dismissed popup ends in [`App::popup_done`]. The title is not used.
    Popup { parent: SurfaceId, anchor: [i32; 4], place: Place, grab: bool },
    /// A tooltip: an `xdg_popup` of `parent` without a grab and without input (the pointer goes through it), centred below the
    /// `anchor` box (the pointer's cursor box, `popover::Tooltip::role`), flipped above it at the bottom of the screen.
    Tooltip { parent: SurfaceId, anchor: [i32; 4] },
}

/// Where a [`Role::Popup`] goes against its anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// its top-left at the anchor's bottom-left (a list under its field)
    Below,
    /// its top-left at the anchor's top-left moved down by `dy` px (negative = up): a drop-down's list whose active row covers the
    /// field (`popover::dropdown_popup`)
    Over { dy: i32 },
}

/// One surface the app wants to exist now ([`App::surfaces`]).
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceSpec {
    pub id: SurfaceId,
    pub role: Role,
    /// the toplevel's title; a change is sent to the existing toplevel
    pub title: String,
    /// the toplevel's `app_id`, set once when the surface is created
    pub app_id: &'static str,
}

/// A window process with any number of surfaces, run by [`run_app`]. Every surface has its own pixmap and its own [`GuiState`]
/// (focus, pointer, text fields), created with the surface and dropped with it.
pub trait App {
    /// The prefix of the client's log events: `{log_name}-window` (a surface's first frame), `{log_name}-draw` (a paint error),
    /// `{log_name}-closed` (the end of the loop), `{log_name}-keyboard` / `-pointer` / `-touch` / `-timer` (setup errors).
    fn log_name(&self) -> &'static str;
    /// The palette, read once at start.
    fn palette(&self, theme: &str) -> Pal;
    /// The surfaces that should exist now. Asked once at start and after every turn of the loop (events, a wake, the deadline, a
    /// close): an id not yet there is created; an id left out is destroyed with its pixmap and kit state; a changed title or parent
    /// is sent. Hiding the main window = leaving its id out; showing it again = giving the id again (a new toplevel, fresh kit state).
    fn surfaces(&mut self) -> Vec<SurfaceSpec>;
    /// The size of surface `id` when it is created, and on a configure without a size (`bounds` = the compositor's suggested bounds).
    fn size(&self, id: SurfaceId, bounds: Option<(u32, u32)>) -> (u32, u32);
    /// The minimum size of surface `id` when it is `width` wide, asked at creation and before every paint; a change is sent and the
    /// surface grows to it.
    fn min_size(&mut self, id: SurfaceId, ui: &mut Ui, width: u32) -> Option<(u32, u32)>;
    /// One pass over surface `id` (`win` = its rectangle in logical px): an event pass (`g.paint == false`) or the paint.
    fn frame(&mut self, id: SurfaceId, g: &mut Gui, win: Rect);
    /// The compositor's close button of toplevel `id`; nothing is destroyed by the client (the app leaves the id out of
    /// [`surfaces`](Self::surfaces) to hide it, or sets [`exit_code`](Self::exit_code)).
    fn request_close(&mut self, id: SurfaceId);
    /// Popup `id` (a [`Role::Popup`] or [`Role::Tooltip`]) was dismissed and is already destroyed: by the compositor
    /// (`xdg_popup.popup_done`: a press on another client), by a press on another surface of the app while it grabs, or because its
    /// parent went away. The app drops its state of the popup here. An id dismissed is not created again until the app has left it
    /// out of [`surfaces`](Self::surfaces) once. A popup the app leaves out itself does not get this call; toplevels never do.
    fn popup_done(&mut self, _id: SurfaceId) {}
    /// Surface `id` lost the keyboard focus (`wl_keyboard.leave`; a grabbing popup that opens takes it from its parent): an
    /// in-surface popover closes here, as GTK's does.
    fn focus_out(&mut self, _id: SurfaceId) {}
    /// A token to present a surface with (`xdg_activation_v1.activate`): the `activation-token` of the D-Bus platform data, or
    /// `XDG_ACTIVATION_TOKEN` on a cold start. Asked after every turn of the loop; return each token once. The client activates the
    /// surface as soon as it has its first frame on screen (at once when it has one already); a token for an id that does not exist
    /// is dropped with a log line.
    fn activation(&mut self) -> Option<(SurfaceId, String)> {
        None
    }
    /// Whether event `ev` reaches the app's passes at all (default: every event). The adapter of [`run`] takes only the events the
    /// one-window client always gave ([`legacy_event`]), so the settings and date-and-time windows run the passes they always ran.
    fn wants(&self, _ev: &Ev) -> bool {
        true
    }
    /// A worker thread called the [`Waker`], or something [followed](Self::follows) changed; every surface is repainted after it.
    fn woken(&mut self) {}
    /// A folder and the names in it whose change wakes the app ([`woken`](Self::woken)); asked once, at the start.
    fn follows(&self) -> Option<(std::path::PathBuf, &'static [&'static str])> {
        None
    }
    /// The screens the compositor knows (every one of them, switched-off ones included), told before every pass of a surface.
    fn output_devices(&mut self, _devices: &[OutputDevice]) {}
    /// The one instant at which [`timer`](Self::timer) is to be called (a tooltip delay, a reload deadline), asked after every turn of
    /// the loop; `None` = no timer. A deadline fires once: the same instant again after its call does not fire twice.
    fn deadline(&self) -> Option<Instant> {
        None
    }
    /// The [`deadline`](Self::deadline) was reached; every surface is repainted after it.
    fn timer(&mut self) {}
    /// Asked after every event pass: `true` = the event changed what another surface shows, every surface is repainted (by default
    /// only the surface of the event is).
    fn repaint_all(&mut self) -> bool {
        false
    }
    /// Whether surface `id` draws only what changed (asked before every paint; default `false`). `true`: a frame is a `Record` pass
    /// (logic, no pixels), the kit's diff of its draw list ([`GuiState::take_damage`]), then one `Within` pass per changed rectangle
    /// (all passes of one frame see one [`Gui::now`]); only those rectangles are copied into a free buffer of the surface's small
    /// ring and damaged. A frame that changed nothing commits nothing. `false`: every paint draws the whole picture into a new buffer.
    ///
    /// Only for an app whose pixels all come from the kit's primitives (`fill`, `stroke`, `text`, `icon`, `picture`, `clipped`, ...):
    /// a frame that writes `g.pm` directly is invisible to the diff and must not opt in.
    fn partial_repaint(&self, _id: SurfaceId) -> bool {
        false
    }
    /// `Some(code)`: the loop ends and the process exits with `code`. Checked after every event pass and every turn of the loop.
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

/// The number of a function key F1..F24 (`None` for any other key).
pub fn function_key(keysym: Keysym) -> Option<u8> {
    let (raw, f1) = (keysym.raw(), Keysym::F1.raw());
    (f1..f1 + 24).contains(&raw).then(|| (raw - f1 + 1) as u8)
}

/// A key as the events of [`run_app`]: a function key is `Key::F(n)` (with the modifiers), everything else as [`key_events`].
pub fn app_key_events(keysym: Keysym, utf8: Option<&str>, mods: Mods) -> Vec<Ev> {
    match function_key(keysym) {
        Some(n) => vec![Ev::Key(Key::F(n), mods)],
        None => key_events(keysym, utf8, mods),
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

/// One pointer frame's scrolling as `Ev::Scroll` in GDK 3's units (`None` when nothing moved and no axis stopped). A wheel source,
/// or no source with steps on an axis, gives wheel steps ([`wheel_steps`]); a finger or continuous source, or no source without
/// steps, gives the axis px / 10.
pub fn scroll_event(horizontal: &AxisScroll, vertical: &AxisScroll, source: Option<wl_pointer::AxisSource>) -> Option<Ev> {
    use wl_pointer::AxisSource as S;
    let stepped = |a: &AxisScroll| a.value120 != 0 || a.discrete != 0;
    let smooth = match source {
        Some(S::Wheel | S::WheelTilt) => false,
        Some(_) => true,
        None => !stepped(horizontal) && !stepped(vertical),
    };
    let delta = |a: &AxisScroll| if smooth { a.absolute / 10.0 } else { wheel_steps(a.value120, a.discrete, a.absolute) };
    let (dx, dy) = (delta(horizontal), delta(vertical));
    let stop = horizontal.stop || vertical.stop;
    (dx != 0.0 || dy != 0.0 || stop).then_some(Ev::Scroll { dx, dy, smooth, stop })
}

/// The events the one-window client of [`run`] always gave: everything but `Press` / `Release` (buttons other than the left one),
/// `Scroll`, `FocusIn` and the function keys.
pub fn legacy_event(ev: &Ev) -> bool {
    !matches!(ev, Ev::Press { .. } | Ev::Release { .. } | Ev::Scroll { .. } | Ev::FocusIn | Ev::Key(Key::F(_), _))
}

/// The character every key gives in the first layout (xkb layout 0, shift level 0) of the keymap text the compositor sent, by evdev
/// code (the xkb keycode - 8, `KeyEvent::raw_code`): the source of `Gui::phys`. Keys without a printable character are left out; a
/// keymap that does not compile gives an empty table.
pub fn phys_table(keymap_text: &str) -> HashMap<u32, char> {
    let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let Some(km) = xkb::Keymap::new_from_string(&ctx, keymap_text.to_string(), xkb::KEYMAP_FORMAT_TEXT_V1, xkb::COMPILE_NO_FLAGS) else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    for code in km.min_keycode().raw().max(8)..=km.max_keycode().raw() {
        let sym = km.key_get_syms_by_level(xkb::Keycode::new(code), 0, 0).first().copied();
        if let Some(c) = sym.and_then(|s| s.key_char())
            && !c.is_control()
        {
            out.insert(code - 8, c);
        }
    }
    out
}

/// Ctrl + a letter of a non-Latin layout (Ctrl+ф on the Russian layout) as the letter of the same key in the first layout (Ctrl+A on
/// us,ru), as GTK and Qt match shortcuts (REGISTER RU-5): a `Key::Char` of a non-ASCII character becomes `Key::Char(phys)` when the
/// first layout gives an ASCII letter there. Everything else, typed text included, is unchanged.
fn latin_ctrl(evs: Vec<Ev>, phys: Option<char>) -> Vec<Ev> {
    let latin = phys.filter(char::is_ascii_alphabetic).map(|c| c.to_ascii_lowercase());
    evs.into_iter()
        .map(|ev| match (ev, latin) {
            (Ev::Key(Key::Char(c), m), Some(l)) if !c.is_ascii() => Ev::Key(Key::Char(l), m),
            (ev, _) => ev,
        })
        .collect()
}

/// The text types the kit offers when it copies and takes when it pastes, best first; all of them are UTF-8 (sctk's example list
/// without X11's Latin-1 `STRING` and `TEXT`).
pub const TEXT_MIMES: [&str; 4] = ["text/plain;charset=utf-8", "text/plain;charset=UTF-8", "UTF8_STRING", "text/plain"];

/// The type a paste is read in: the first of [`TEXT_MIMES`] the selection offers (`None` = no text in the clipboard).
fn paste_mime(offered: &[String]) -> Option<&'static str> {
    TEXT_MIMES.into_iter().find(|m| offered.iter().any(|o| o == m))
}

/// Puts a pipe end in non-blocking mode: a pipe on the loop is read and written only as far as it goes at that moment.
fn nonblocking(fd: impl AsFd) -> io::Result<()> {
    let flags = rustix::fs::fcntl_getfl(fd.as_fd())?;
    rustix::fs::fcntl_setfl(fd.as_fd(), flags | rustix::fs::OFlags::NONBLOCK)?;
    Ok(())
}

/// Reads what the non-blocking `r` holds now into `buf`: `Ok(true)` = the end of the data (the writer closed its end), `Ok(false)` =
/// more may come.
fn drain(r: &mut impl Read, buf: &mut Vec<u8>) -> io::Result<bool> {
    let mut chunk = [0u8; 8192];
    loop {
        match r.read(&mut chunk) {
            Ok(0) => return Ok(true),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Writes `data[*at..]` as far as the non-blocking `w` takes it now: `Ok(true)` = all of it is written. A reader that closed its end is
/// an error (`EPIPE`: Rust programs ignore `SIGPIPE`).
fn pump(w: &mut impl Write, data: &[u8], at: &mut usize) -> io::Result<bool> {
    while *at < data.len() {
        match w.write(&data[*at..]) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => *at += n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

/// What an `xdg_positioner` is given for a popup role (logical px of the parent).
#[derive(Debug, PartialEq)]
struct Positioning {
    size: (i32, i32),
    rect: [i32; 4],
    anchor: Anchor,
    gravity: Gravity,
    offset: (i32, i32),
    adjust: ConstraintAdjustment,
}

impl Positioning {
    fn apply(&self, p: &xdg_positioner::XdgPositioner) {
        p.set_size(self.size.0, self.size.1);
        p.set_anchor_rect(self.rect[0], self.rect[1], self.rect[2], self.rect[3]);
        p.set_anchor(self.anchor);
        p.set_gravity(self.gravity);
        p.set_offset(self.offset.0, self.offset.1);
        p.set_constraint_adjustment(self.adjust);
    }
}

/// The positioner of a popup of `size` (`None` for a toplevel). Below / Over: the popup slides along both screen edges (it is never
/// flipped or resized); a tooltip is centred under its box, flipped above it at the bottom and slid at the sides.
fn positioning(role: &Role, size: (u32, u32)) -> Option<Positioning> {
    let size = (size.0.max(1) as i32, size.1.max(1) as i32);
    let rect = |a: [i32; 4]| [a[0], a[1], a[2].max(1), a[3].max(1)];
    let slide = ConstraintAdjustment::SlideX | ConstraintAdjustment::SlideY;
    match *role {
        Role::Toplevel { .. } => None,
        Role::Popup { anchor, place: Place::Below, .. } => {
            Some(Positioning { size, rect: rect(anchor), anchor: Anchor::BottomLeft, gravity: Gravity::BottomRight, offset: (0, 0), adjust: slide })
        }
        Role::Popup { anchor, place: Place::Over { dy }, .. } => {
            Some(Positioning { size, rect: rect(anchor), anchor: Anchor::TopLeft, gravity: Gravity::BottomRight, offset: (0, dy), adjust: slide })
        }
        Role::Tooltip { anchor, .. } => Some(Positioning {
            size,
            rect: rect(anchor),
            anchor: Anchor::Bottom,
            gravity: Gravity::Bottom,
            offset: (0, 0),
            adjust: ConstraintAdjustment::FlipY | ConstraintAdjustment::SlideX,
        }),
    }
}

/// One live surface as the popup bookkeeping sees it: its parent (popups only) and whether it grabs.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Node {
    id: SurfaceId,
    parent: Option<SurfaceId>,
    grab: bool,
}

/// The surfaces to destroy with `roots`: the roots and every popup under them, children before their parents (`tree` is in creation
/// order, where a parent always comes before its popups; a popup is destroyed before the surface it hangs on).
fn close_order(tree: &[Node], roots: &[SurfaceId]) -> Vec<SurfaceId> {
    let mut gone: Vec<SurfaceId> = Vec::new();
    for n in tree {
        if roots.contains(&n.id) || n.parent.is_some_and(|p| gone.contains(&p)) {
            gone.push(n.id);
        }
    }
    gone.reverse();
    gone
}

/// What a press on surface `on` dismisses (in [`close_order`]): every grabbing popup that is neither `on` nor above it in its chain
/// of parents, with the popups under it. A press on a popup's parent popup closes only the popups above that parent.
fn outside_press(tree: &[Node], on: SurfaceId) -> Vec<SurfaceId> {
    let mut chain = vec![on];
    let mut at = on;
    while let Some(p) = tree.iter().find(|n| n.id == at).and_then(|n| n.parent) {
        if chain.contains(&p) {
            break;
        }
        chain.push(p);
        at = p;
    }
    let roots: Vec<SurfaceId> = tree.iter().filter(|n| n.grab && !chain.contains(&n.id)).map(|n| n.id).collect();
    close_order(tree, &roots)
}

/// Keeps a dismissed popup closed while the app still lists it (it learnt of the dismissal in `popup_done` and leaves it out on its
/// next turn): `dismissed` forgets an id the app no longer lists, `want` loses the ids still dismissed.
fn admit(dismissed: &mut Vec<SurfaceId>, want: &mut Vec<SurfaceSpec>) {
    dismissed.retain(|d| want.iter().any(|w| w.id == *d));
    want.retain(|w| !dismissed.contains(&w.id));
}

/// What [`Win::reconcile`] does to go from the surfaces that exist (`have`: id and title) to the ones the app wants.
#[derive(Debug, Default, PartialEq)]
struct Diff {
    /// ids to destroy
    destroy: Vec<SurfaceId>,
    /// indexes into `want` to create, in the app's order
    create: Vec<usize>,
    /// indexes into `want` of existing surfaces whose title changed
    retitle: Vec<usize>,
}

fn surface_diff(have: &[(SurfaceId, &str)], want: &[SurfaceSpec]) -> Diff {
    let mut d = Diff { destroy: have.iter().map(|h| h.0).filter(|id| !want.iter().any(|w| w.id == *id)).collect(), ..Diff::default() };
    for (i, w) in want.iter().enumerate() {
        // a repeated id counts once (the first spec)
        if want[..i].iter().any(|v| v.id == w.id) {
            continue;
        }
        match have.iter().find(|h| h.0 == w.id) {
            None => d.create.push(i),
            Some(h) if h.1 != w.title => d.retitle.push(i),
            Some(_) => {}
        }
    }
    d
}

/// The timer to arm after a turn of the loop: `Some(new)` when it changes (`Some(None)` = remove the armed one). `armed` = the
/// instant of the armed timer, `fired` = the instant that fired last, `want` = [`App::deadline`].
fn timer_change(armed: Option<Instant>, fired: Option<Instant>, want: Option<Instant>) -> Option<Option<Instant>> {
    let want = want.filter(|w| Some(*w) != fired);
    (want != armed).then_some(want)
}

/// The adapter of [`run`]: one toplevel, id 0, the [`Content`]'s events as the one-window client gave them.
struct ContentApp {
    content: Box<dyn Content>,
    spec: WindowSpec,
    activation_rx: Option<std::sync::mpsc::Receiver<String>>,
}

impl App for ContentApp {
    fn activation(&mut self) -> Option<(SurfaceId, String)> {
        let rx = self.activation_rx.as_ref()?;
        let mut latest = None;
        while let Ok(token) = rx.try_recv() { latest = Some(token); }
        latest.map(|token| (0, token))
    }
    fn log_name(&self) -> &'static str {
        self.spec.log_name
    }

    fn palette(&self, theme: &str) -> Pal {
        self.content.palette(theme)
    }

    fn surfaces(&mut self) -> Vec<SurfaceSpec> {
        vec![SurfaceSpec { id: 0, role: Role::Toplevel { parent: None }, title: self.spec.title.clone(), app_id: self.spec.app_id }]
    }

    fn size(&self, _: SurfaceId, bounds: Option<(u32, u32)>) -> (u32, u32) {
        self.content.size(bounds)
    }

    fn min_size(&mut self, _: SurfaceId, ui: &mut Ui, width: u32) -> Option<(u32, u32)> {
        self.content.min_size(ui, width)
    }

    fn frame(&mut self, _: SurfaceId, g: &mut Gui, win: Rect) {
        self.content.frame(g, win);
    }

    fn request_close(&mut self, _: SurfaceId) {
        // `closing()`: with unapplied changes the prompt opens instead
        self.content.request_close();
    }

    fn wants(&self, ev: &Ev) -> bool {
        legacy_event(ev)
    }

    fn woken(&mut self) {
        self.content.woken();
    }

    fn follows(&self) -> Option<(std::path::PathBuf, &'static [&'static str])> {
        self.content.follows()
    }

    fn output_devices(&mut self, devices: &[OutputDevice]) {
        self.content.output_devices(devices);
    }

    fn exit_code(&self) -> Option<i32> {
        self.content.exit_code()
    }

    fn shutdown(&mut self) {
        self.content.shutdown();
    }
}

/// User data of objects whose events the window ignores.
struct Plain;

impl<I: Proxy> Dispatch2<I, Win> for Plain {
    fn event(&self, _: &mut Win, _: &I, _: <I as Proxy>::Event, _: &Connection, _: &QueueHandle<Win>) {}
}

struct FractionalData;

impl Dispatch2<WpFractionalScaleV1, Win> for FractionalData {
    fn event(&self, win: &mut Win, fractional: &WpFractionalScaleV1, event: wp_fractional_scale_v1::Event, _: &Connection, _: &QueueHandle<Win>) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && scale > 0
            && let Some(s) = win.surfs.iter_mut().find(|s| s.fractional.as_ref().is_some_and(|(_, f)| f == fractional))
            && s.scale120 != scale
        {
            s.scale120 = scale;
            s.dirty = true;
        }
    }
}

fn surface_dpr(fractional_scale120: Option<u32>, int_scale: i32) -> f64 {
    fractional_scale120.map_or_else(|| f64::from(int_scale.max(1)), |scale| f64::from(scale) / 120.0)
}

/// Pixel size and optional viewport destination for a logical surface.
fn buffer_geometry(logical: (u32, u32), fractional_scale120: Option<u32>, int_scale: i32) -> ((u32, u32), Option<(i32, i32)>) {
    match fractional_scale120 {
        Some(scale) => {
            let pixels = |n: u32| ((u64::from(n) * u64::from(scale) + 60) / 120).max(1) as u32;
            ((pixels(logical.0), pixels(logical.1)), Some((logical.0 as i32, logical.1 as i32)))
        }
        None => {
            let scale = int_scale.max(1) as u32;
            ((logical.0 * scale, logical.1 * scale), None)
        }
    }
}

/// At most this many changed rectangles per frame of the partial path ([`GuiState::take_damage`]).
const MAX_DAMAGE: usize = 4;

/// One frame of a surface on the partial path ([`App::partial_repaint`]) drawn into `pm`; returns the device rectangles of `pm` that
/// changed (empty: nothing did). `pass(picture, state, mode)` runs one painting pass of the app over `picture` in `mode` (the
/// window's size through `Gui::set_window`, one `Gui::now` for the frame). `forget`: `pm` is not the last recorded frame (a new
/// picture), so the frame is drawn whole.
///
/// A `Record` pass (no pixel touched), then the kit's diff: no previous frame → one `Full` pass, the whole picture changed; nothing
/// changed → no more passes; rectangles over half the picture or more → one `Full` pass; else per rectangle a `Within` pass into `scratch` (cleared, that rectangle's size, its allocation kept)
/// put on `pm` at the rectangle with `BlendMode::Source`.
fn paint_frame(pm: &mut Pixmap, scratch: &mut Option<Pixmap>, gst: &mut GuiState, forget: bool, mut pass: impl FnMut(&mut Pixmap, &mut GuiState, Paint)) -> Vec<DevRect> {
    if forget {
        gst.forget_frame();
    }
    let whole = DevRect { x0: 0, y0: 0, x1: pm.width() as i32, y1: pm.height() as i32 };
    pass(pm, gst, Paint::Record);
    let Some(rects) = gst.take_damage(MAX_DAMAGE) else {
        pass(pm, gst, Paint::Full);
        return vec![whole];
    };
    // a change over much of the window (a month sliding in, a page turning) is one whole pass, not several overlapping
    // rectangles each drawn with the whole frame's logic: cheaper, and exact by definition; the compositor still gets only
    // the rectangles (nothing outside them differs from the last frame)
    let changed: i64 = rects.iter().map(DevRect::area).sum();
    if changed * 2 >= whole.area() {
        pass(pm, gst, Paint::Full);
        return rects;
    }
    let source = PixmapPaint { blend_mode: tiny_skia::BlendMode::Source, ..PixmapPaint::default() };
    for d in &rects {
        let (w, h) = ((d.x1 - d.x0) as u32, (d.y1 - d.y0) as u32);
        let mut bytes = scratch.take().map(Pixmap::take).unwrap_or_default();
        bytes.clear();
        bytes.resize(w as usize * h as usize * 4, 0);
        let Some(mut tmp) = IntSize::from_wh(w, h).and_then(|size| Pixmap::from_vec(bytes, size)) else {
            // a rectangle is never empty (`take_damage`); should one be, the frame is drawn whole
            gst.forget_frame();
            pass(pm, gst, Paint::Full);
            return vec![whole];
        };
        pass(&mut tmp, gst, Paint::Within(*d));
        pm.draw_pixmap(d.x0, d.y0, tmp.as_ref(), &source, Transform::identity(), None);
        *scratch = Some(tmp);
    }
    rects
}

/// Where the buffers of a [`Ring`] live: the client's shm pool (or a test's).
trait Canvas {
    type Buf;
    /// A new ARGB8888 buffer `w` × `h` (stride `w * 4`).
    fn create(&mut self, w: u32, h: u32) -> Option<Self::Buf>;
    /// The buffer's bytes while the compositor does not hold it (it was never attached, or its `wl_buffer.release` came); `None`
    /// while it does.
    fn bytes(&mut self, b: &Self::Buf) -> Option<&mut [u8]>;
}

impl Canvas for SlotPool {
    type Buf = Buffer;
    fn create(&mut self, w: u32, h: u32) -> Option<Buffer> {
        let (w, h) = (i32::try_from(w).ok()?, i32::try_from(h).ok()?);
        self.create_buffer(w, h, w.checked_mul(4)?, wl_shm::Format::Argb8888).ok().map(|(b, _)| b)
    }
    fn bytes(&mut self, b: &Buffer) -> Option<&mut [u8]> {
        b.canvas(self)
    }
}

/// Never more buffers per surface than this: the one shown, the one the compositor will show next and one to draw into.
const RING_MAX: usize = 3;

/// More rectangles than this in a buffer's arrears are replaced by the one rectangle holding them all.
const STALE_MAX: usize = 8;

/// Why [`Ring::present`] gave no buffer; the damage stays in the ring.
#[derive(Debug, PartialEq)]
enum NoBuffer {
    /// every buffer is held by the compositor and `RING_MAX` are made: a `wl_buffer.release` wakes the loop
    Busy,
    /// the shm pool gave no buffer
    Create,
}

/// The shm buffers of one surface on the partial path (the model of rustam's `wl/present.rs`): the surface's `pm` is the truth, and
/// every buffer knows what it lacks of it. A frame's damage is added to every buffer's arrears and to what the compositor has not been
/// told of; [`present`](Self::present) takes the free buffer that lacks least (or makes one, which lacks everything), copies just its
/// arrears from `pm` and hands the untold damage out for `damage_buffer`. A buffer is free when sctk has seen its
/// `wl_buffer.release`: nothing here polls or waits.
struct Ring<B> {
    /// the buffers' pixel size; another size drops them all
    size: (u32, u32),
    /// each buffer with the device rectangles of `pm` it lacks
    slots: Vec<(B, Vec<DevRect>)>,
    /// what changed since the last commit (for `damage_buffer`); non-empty: a frame waits to be shown
    pending: Vec<DevRect>,
}

impl<B> Ring<B> {
    fn new() -> Self {
        Ring { size: (0, 0), slots: Vec::new(), pending: Vec::new() }
    }

    /// `rects` of the picture (`size` device px) changed; another size than the buffers' drops them (a frame of a new size is whole).
    fn damage(&mut self, rects: &[DevRect], size: (u32, u32)) {
        if size != self.size {
            *self = Ring { size, ..Ring::new() };
        }
        for (_, stale) in &mut self.slots {
            add_rects(stale, rects, size);
        }
        add_rects(&mut self.pending, rects, size);
    }

    /// A frame is drawn and not yet shown.
    fn waiting(&self) -> bool {
        !self.pending.is_empty()
    }

    fn buffer(&self, i: usize) -> &B {
        &self.slots[i].0
    }

    /// A free buffer brought up to `pm` (premultiplied RGBA, the ring's size): its index and the rectangles changed since the last
    /// commit, which the caller damages, attaches and commits. The ring counts the buffer as up to date from here on.
    fn present<C: Canvas<Buf = B>>(&mut self, pool: &mut C, pm: &Pixmap) -> Result<(usize, Vec<DevRect>), NoBuffer> {
        let (w, h) = self.size;
        debug_assert_eq!((pm.width(), pm.height()), (w, h));
        let free = self.slots.iter().enumerate().filter(|(_, (b, _))| pool.bytes(b).is_some()).map(|(i, (_, stale))| (stale.iter().map(DevRect::area).sum::<i64>(), i)).min();
        let i = match free {
            Some((_, i)) => i,
            None if self.slots.len() >= RING_MAX => return Err(NoBuffer::Busy),
            None => {
                let b = pool.create(w, h).ok_or(NoBuffer::Create)?;
                self.slots.push((b, vec![DevRect { x0: 0, y0: 0, x1: w as i32, y1: h as i32 }]));
                self.slots.len() - 1
            }
        };
        let (b, stale) = &mut self.slots[i];
        let dst = pool.bytes(b).ok_or(NoBuffer::Busy)?;
        let src = pm.data();
        let stride = w as usize * 4;
        for r in stale.iter() {
            let (x0, x1) = (r.x0 as usize * 4, r.x1 as usize * 4);
            for y in r.y0 as usize..r.y1 as usize {
                let row = y * stride;
                write_argb(&src[row + x0..row + x1], &mut dst[row + x0..row + x1]);
            }
        }
        stale.clear();
        Ok((i, std::mem::take(&mut self.pending)))
    }
}

/// `rects` cut to a picture of `size` added to `list`; past [`STALE_MAX`] the list becomes the one rectangle holding it all.
fn add_rects(list: &mut Vec<DevRect>, rects: &[DevRect], size: (u32, u32)) {
    let bounds = DevRect { x0: 0, y0: 0, x1: size.0 as i32, y1: size.1 as i32 };
    list.extend(rects.iter().filter_map(|r| r.intersect(&bounds)));
    if list.len() > STALE_MAX {
        let all = list.iter().fold(DevRect { x0: 0, y0: 0, x1: 0, y1: 0 }, |a, r| a.union(r));
        *list = vec![all];
    }
}

/// The shell role of a live surface.
enum Shell {
    Top(Window),
    /// a popup of `parent` (a tooltip too: then `grab` is false)
    Pop { popup: Popup, parent: SurfaceId, grab: bool },
}

impl Shell {
    fn wl_surface(&self) -> &wl_surface::WlSurface {
        match self {
            Shell::Top(w) => w.wl_surface(),
            Shell::Pop { popup, .. } => popup.wl_surface(),
        }
    }

    fn xdg_surface(&self) -> &xdg_surface::XdgSurface {
        match self {
            Shell::Top(w) => w.xdg_surface(),
            Shell::Pop { popup, .. } => popup.xdg_surface(),
        }
    }

    fn commit(&self) {
        self.wl_surface().commit();
    }
}

/// One live surface: its toplevel or popup, its picture and its kit state.
struct Surf {
    id: SurfaceId,
    shell: Shell,
    /// the activation token to send once the surface has its first frame on screen ([`App::activation`])
    activate: Option<String>,
    /// the title last sent
    title: String,
    /// the parent last sent (`set_parent`)
    parent_sent: Option<SurfaceId>,
    configured: bool,
    /// logical size
    size: (u32, u32),
    scale: i32,
    fractional: Option<(WpViewport, WpFractionalScaleV1)>,
    scale120: u32,
    buffer: Option<Buffer>,
    dirty: bool,
    /// the first frame went out (logged once)
    drawn: bool,
    /// whether a frame callback has been requested from the compositor and is pending
    frame_pending: bool,
    gst: GuiState,
    /// the whole picture of the surface (both paths); on the partial path the truth every ring buffer is brought up to
    pm: Pixmap,
    /// the partial path ([`App::partial_repaint`]): the picture a `Within` pass draws into, its allocation kept between rectangles
    scratch: Option<Pixmap>,
    /// the partial path: the shm buffers the compositor is shown, each with what it lacks of `pm`
    ring: Ring<Buffer>,
    /// the minimum size last sent to the compositor
    min_sent: Option<(u32, u32)>,
}

impl Surf {
    fn fractional_scale120(&self) -> Option<u32> {
        self.fractional.as_ref().map(|_| self.scale120)
    }

    fn dpr(&self) -> f64 {
        surface_dpr(self.fractional_scale120(), self.scale)
    }
}

/// An event for the passes of one surface; `phys` = the key's character in the first layout (`Gui::phys`).
struct Queued {
    id: SurfaceId,
    ev: Ev,
    phys: Option<char>,
}

/// Queues `q`, a pointer move replacing the move it directly follows on the same surface (motion compression, as GDK and Qt do): a
/// pass reads only where the pointer is now (hover, a drag, a selection are all taken from the current position), and a mouse sends
/// hundreds of moves a second, so one logic pass per move fell behind the painting and the hover showed a second late (light-year 06.12).
/// A move after any other event (a press, a release, a leave) is kept: the order of the gestures stays as it came.
fn enqueue(events: &mut Vec<Queued>, q: Queued) {
    if let Ev::Move(..) = q.ev
        && let Some(last) = events.last_mut()
        && last.id == q.id
        && matches!(last.ev, Ev::Move(..))
    {
        *last = q;
        return;
    }
    events.push(q);
}

struct Win {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    shm: Shm,
    compositor: CompositorState,
    xdg_shell: XdgShell,
    viewporter: Option<WpViewporter>,
    fractional_manager: Option<WpFractionalScaleManagerV1>,
    exit: bool,
    pool: SlotPool,
    surfs: Vec<Surf>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    /// `wp_cursor_shape_manager_v1` (optional: without it the compositor keeps whatever cursor it has)
    shape_manager: Option<WpCursorShapeManagerV1>,
    shape: Option<WpCursorShapeDeviceV1>,
    /// every screen KWin knows, the switched-off ones too (`kde_output_device_registry_v2`); nothing reads it yet
    output_devices: Option<OutputDevices>,
    touch: Option<wl_touch::WlTouch>,
    /// the first finger: its touch id and its surface
    /// the finger that acts as the pointer: its id, its surface, its last place
    touch_on: Option<(i32, SurfaceId, (f64, f64))>,
    /// the surface under the pointer, the serial of its `enter` (for `set_shape`), the shape last sent there
    pointer_on: Option<SurfaceId>,
    enter_serial: u32,
    cursor_sent: Option<Shape>,
    /// the surface with the keyboard focus
    kb_on: Option<SurfaceId>,
    /// the seat and the serial of its last press, key or touch: the serial of a popup's grab
    seat: Option<wl_seat::WlSeat>,
    serial: Option<u32>,
    /// popups dismissed that the app still lists ([`admit`])
    dismissed: Vec<SurfaceId>,
    /// `xdg_activation_v1` (optional: without it an activation token is dropped with a log line)
    activation: Option<ActivationState>,
    /// [`phys_table`] of the current keymap
    phys: HashMap<u32, char>,
    /// `wl_data_device_manager` (optional: without it the clipboard keys do nothing but log) and the data device of the seat
    data_manager: Option<DataDeviceManagerState>,
    data_device: Option<DataDevice>,
    /// the selection this client offers (the last Ctrl+C / Ctrl+X): its source and its text in UTF-8, until the compositor cancels it
    /// (another client took the selection) or a newer copy replaces it
    copied: Option<(CopyPasteSource, Rc<[u8]>)>,
    loop_handle: LoopHandle<'static, Win>,
    mods: Mods,
    events: Vec<Queued>,
    ui: Ui,
    pal: Pal,
    app: Box<dyn App>,
    log_name: &'static str,
    /// the armed timer of [`App::deadline`] and the instant that fired last
    timer: Option<(Instant, RegistrationToken)>,
    fired: Option<Instant>,
    qh: QueueHandle<Win>,
}

pub fn theme_text() -> String {
    let path = crate::theme::theme_path(|k| std::env::var(k).ok());
    path.and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default()
}

/// Runs the window `make` builds until it is closed; returns the content's exit code (0 after a signal). Errors are those of
/// starting (no compositor, no xdg shell, no font).
pub fn run(make: impl FnOnce(Waker) -> Box<dyn Content>) -> Result<i32, Box<dyn Error>> {
    run_activated(make, None)
}

/// The settings single-instance endpoint can send a token to the open window.
pub fn run_activated(make: impl FnOnce(Waker) -> Box<dyn Content>, activation_rx: Option<std::sync::mpsc::Receiver<String>>) -> Result<i32, Box<dyn Error>> {
    run_app(|wake| {
        let content = make(wake);
        content_app(content, activation_rx)
    })
}

/// The app of the one window that draws `content`.
pub(super) fn content_app(content: Box<dyn Content>, activation_rx: Option<std::sync::mpsc::Receiver<String>>) -> Box<dyn App> {
    let spec = content.spec();
    Box::new(ContentApp { content, spec, activation_rx })
}

/// The loop's data as the watch of what an app [follows](App::follows) sees it.
pub(super) trait Followed {
    fn followed(&mut self) -> &mut dyn App;
    fn repaint_every_surface(&mut self);
}

impl Followed for Win {
    fn followed(&mut self) -> &mut dyn App {
        &mut *self.app
    }

    fn repaint_every_surface(&mut self) {
        self.dirty_all();
    }
}

/// Watches what `app` [follows](App::follows): every change there wakes it and has every surface painted again.
pub(super) fn follow<D: Followed + 'static>(handle: &LoopHandle<'static, D>, app: &mut dyn App) {
    let Some((dir, names)) = app.follows() else { return };
    let wake = |data: &mut D, _: &str| {
        data.followed().woken();
        data.repaint_every_surface();
    };
    match crate::settings::watch::watch_names(handle, &[dir], names, wake) {
        // what changed between the app's first reading and the watch has no event
        Ok(()) => app.woken(),
        Err(e) => log::warn(&format!("{}-follow", app.log_name()), &[("error", &e.to_string())]),
    }
}

/// The signals a window ends cleanly by.
const ENDING: [i32; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

/// Runs the app `make` builds until its [`exit_code`](App::exit_code) is set or a signal comes; returns the exit code (0 after a
/// signal). Errors are those of starting (no compositor, no xdg shell, no font).
pub fn run_app(make: impl FnOnce(Waker) -> Box<dyn App>) -> Result<i32, Box<dyn Error>> {
    // before the app can make a trial change: a signal from here on waits for the loop, whose end restores them
    let ending = Ending::take(&ENDING).map_err(|e| format!("signals: {e}"))?;
    let theme = theme_text();
    let env = |k: &str| std::env::var(k).ok();
    let session = crate::data::sessionconfig::SessionConfig::read(&env);
    let ui = Ui::load(&env, &theme, &session).ok_or("no usable font or theme.json for the window")?;

    let mut event_loop: EventLoop<Win> = EventLoop::try_new()?;
    let handle = event_loop.handle();
    let (ping, ping_source) = calloop::ping::make_ping()?;
    handle
        .insert_source(ping_source, |_, _, w: &mut Win| {
            w.app.woken();
            w.dirty_all();
        })
        .map_err(|e| format!("ping source: {e}"))?;
    let mut app = make(std::sync::Arc::new(move || ping.ping()));
    follow(&handle, &mut *app);
    let pal = app.palette(&theme);
    let log_name = app.log_name();

    let conn = Connection::connect_to_env()?;
    let (globals, event_queue) = registry_queue_init(&conn)?;
    let qh = event_queue.handle();
    WaylandSource::new(conn.clone(), event_queue).insert(handle.clone())?;

    let compositor = CompositorState::bind(&globals, &qh).map_err(|e| format!("wl_compositor: {e}"))?;
    let xdg_shell = XdgShell::bind(&globals, &qh).map_err(|e| format!("xdg_wm_base: {e}"))?;
    let viewporter = globals.bind::<WpViewporter, _, _>(&qh, 1..=1, Plain).ok();
    let fractional_manager = globals.bind::<WpFractionalScaleManagerV1, _, _>(&qh, 1..=1, Plain).ok();
    let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm: {e}"))?;
    let bytes: u32 = app
        .surfaces()
        .iter()
        .map(|s| {
            let (w, h) = app.size(s.id, None);
            w * h * 4
        })
        .sum();
    let pool = SlotPool::new(bytes.max(4) as usize, &shm).map_err(|e| format!("shm pool: {e}"))?;
    let mut win = Win {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        shm,
        compositor,
        xdg_shell,
        viewporter,
        fractional_manager,
        exit: false,
        pool,
        surfs: Vec::new(),
        keyboard: None,
        pointer: None,
        shape_manager: globals.bind::<WpCursorShapeManagerV1, _, _>(&qh, 1..=1, Plain).ok(),
        shape: None,
        output_devices: OutputDevices::bind::<Win>(&globals, &qh),
        touch: None,
        touch_on: None,
        pointer_on: None,
        enter_serial: 0,
        cursor_sent: None,
        kb_on: None,
        seat: None,
        serial: None,
        dismissed: Vec::new(),
        activation: ActivationState::bind(&globals, &qh).ok(),
        phys: HashMap::new(),
        data_manager: DataDeviceManagerState::bind(&globals, &qh).ok(),
        data_device: None,
        copied: None,
        loop_handle: handle.clone(),
        mods: Mods::default(),
        events: Vec::new(),
        ui,
        pal,
        app,
        log_name,
        timer: None,
        fired: None,
        qh: qh.clone(),
    };
    win.reconcile();
    // a terminating signal still restores unsaved changes (the session's close)
    ending.insert(&handle, |_, w: &mut Win| w.exit = true).map_err(|e| format!("signal source: {e}"))?;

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
    win.app.shutdown();
    log::info(&format!("{}-closed", win.log_name), &[]);
    ended.map(|()| win.app.exit_code().unwrap_or(0))
}

impl Win {
    /// True when dirty, configured, and no frame callback is pending with the compositor.
    pub fn can_draw(dirty: bool, configured: bool, frame_pending: bool) -> bool {
        dirty && configured && !frame_pending
    }

    fn index(&self, id: SurfaceId) -> Option<usize> {
        self.surfs.iter().position(|s| s.id == id)
    }

    fn by_surface(&self, surface: &wl_surface::WlSurface) -> Option<usize> {
        self.surfs.iter().position(|s| s.shell.wl_surface() == surface)
    }

    /// Every live surface for the popup bookkeeping, in creation order.
    fn tree(&self) -> Vec<Node> {
        self.surfs
            .iter()
            .map(|s| match &s.shell {
                Shell::Top(_) => Node { id: s.id, parent: None, grab: false },
                Shell::Pop { parent, grab, .. } => Node { id: s.id, parent: Some(*parent), grab: *grab },
            })
            .collect()
    }

    /// Destroys the surfaces of `order` (children first, [`close_order`]) with their pixmaps and kit state; nothing may point at a
    /// gone surface. A popup among them that is not in `by_app` (the ids the app left out itself) was dismissed: the app hears of it
    /// in [`App::popup_done`], and [`admit`] keeps it closed until the app leaves it out.
    fn destroy(&mut self, order: &[SurfaceId], by_app: &[SurfaceId]) {
        for &id in order {
            let Some(i) = self.index(id) else { continue };
            // dropping the `Window` / `Popup` destroys the role object and its surface
            let s = self.surfs.remove(i);
            if let Some((viewport, fractional)) = &s.fractional {
                fractional.destroy();
                viewport.destroy();
            }
            let popup = matches!(s.shell, Shell::Pop { .. });
            drop(s);
            if self.pointer_on == Some(id) {
                self.pointer_on = None;
                self.cursor_sent = None;
            }
            if self.kb_on == Some(id) {
                self.kb_on = None;
            }
            if self.touch_on.is_some_and(|t| t.1 == id) {
                self.touch_on = None;
            }
            if popup && !by_app.contains(&id) {
                self.dismissed.push(id);
                self.app.popup_done(id);
            }
        }
        if !order.is_empty() {
            self.dirty_all();
        }
    }

    /// A press on surface `on`: the grabbing popups it is outside of are dismissed ([`outside_press`]). An `xdg_popup` grab is an
    /// owner-events grab - the app's own surfaces still get the press, and only a press on another client makes the compositor
    /// dismiss - so the client does it for its own surfaces. True when something was dismissed: the press is eaten, as GTK's grab
    /// eats the press that closes a popup.
    fn press_outside(&mut self, on: SurfaceId) -> bool {
        let order = outside_press(&self.tree(), on);
        if order.is_empty() {
            return false;
        }
        self.destroy(&order, &[]);
        true
    }

    fn dirty_all(&mut self) {
        for s in &mut self.surfs {
            s.dirty = true;
        }
    }

    /// `ev` for every surface (a pointer or touch device that went away).
    fn push_all(&mut self, ev: &Ev) {
        let ids: Vec<SurfaceId> = self.surfs.iter().map(|s| s.id).collect();
        self.events.extend(ids.into_iter().map(|id| Queued { id, ev: ev.clone(), phys: None }));
    }

    fn push(&mut self, id: SurfaceId, ev: Ev) {
        enqueue(&mut self.events, Queued { id, ev, phys: None });
    }

    /// Brings the surfaces to [`App::surfaces`] and the timer to [`App::deadline`].
    fn reconcile(&mut self) {
        let mut want = self.app.surfaces();
        admit(&mut self.dismissed, &mut want);
        let diff = {
            let have: Vec<(SurfaceId, &str)> = self.surfs.iter().map(|s| (s.id, s.title.as_str())).collect();
            surface_diff(&have, &want)
        };
        if !diff.destroy.is_empty() {
            // the popups of a surface that goes go with it (first); those the app still lists count as dismissed
            let order = close_order(&self.tree(), &diff.destroy);
            self.destroy(&order, &diff.destroy);
        }
        for &i in &diff.create {
            self.create(&want[i]);
        }
        for &i in &diff.retitle {
            if let Some(j) = self.index(want[i].id) {
                if let Shell::Top(w) = &self.surfs[j].shell {
                    w.set_title(want[i].title.clone());
                }
                self.surfs[j].title = want[i].title.clone();
            }
        }
        for spec in &want {
            let Role::Toplevel { parent } = spec.role else { continue };
            // a toplevel's parent is a toplevel
            let pj = parent.filter(|p| *p != spec.id).and_then(|p| self.index(p)).filter(|&j| matches!(self.surfs[j].shell, Shell::Top(_)));
            let parent = pj.map(|j| self.surfs[j].id);
            if let Some(i) = self.index(spec.id)
                && self.surfs[i].parent_sent != parent
            {
                let pw = pj.and_then(|j| match &self.surfs[j].shell {
                    Shell::Top(w) => Some(w),
                    Shell::Pop { .. } => None,
                });
                if let Shell::Top(w) = &self.surfs[i].shell {
                    w.set_parent(pw);
                }
                self.surfs[i].parent_sent = parent;
            }
        }
        self.arm_timer();
    }

    /// A new surface for `spec`. A toplevel: title, `app_id`, minimum size and parent go out with its first commit. A popup whose
    /// parent does not exist (or that cannot be made) is dismissed at once, as a compositor would.
    fn create(&mut self, spec: &SurfaceSpec) {
        let Some(pm) = Pixmap::new(1, 1) else {
            log::error(&format!("{}-draw", self.log_name), &[("error", "pixmap")]);
            return;
        };
        let (shell, size, scale, parent_sent, min) = match spec.role {
            Role::Toplevel { parent } => {
                let surface = self.compositor.create_surface(&self.qh);
                let window = self.xdg_shell.create_window(surface, WindowDecorations::RequestServer, &self.qh);
                let (w, h) = self.app.size(spec.id, None);
                let min = self.app.min_size(spec.id, &mut self.ui, w);
                window.set_title(spec.title.clone());
                window.set_app_id(spec.app_id);
                window.set_min_size(min);
                let parent = parent.filter(|p| *p != spec.id).and_then(|p| self.index(p).map(|j| (p, j)));
                let pw = parent.and_then(|(_, j)| match &self.surfs[j].shell {
                    Shell::Top(w) => Some(w),
                    Shell::Pop { .. } => None,
                });
                window.set_parent(pw);
                let parent_sent = pw.and(parent.map(|(p, _)| p));
                window.commit();
                (Shell::Top(window), (w, h), 1, parent_sent, min)
            }
            Role::Popup { parent, grab, .. } => match self.open_popup(spec, parent, grab) {
                Some((popup, size, scale)) => (Shell::Pop { popup, parent, grab }, size, scale, None, None),
                None => return self.refuse(spec.id),
            },
            Role::Tooltip { parent, .. } => match self.open_popup(spec, parent, false) {
                Some((popup, size, scale)) => (Shell::Pop { popup, parent, grab: false }, size, scale, None, None),
                None => return self.refuse(spec.id),
            },
        };
        // the fields of a surface take the clipboard keys when this client can carry them out
        let mut gst = GuiState::default();
        gst.clipboard = self.data_manager.is_some();
        let fractional = match (&self.viewporter, &self.fractional_manager) {
            (Some(v), Some(m)) => {
                let surface = shell.wl_surface();
                Some((v.get_viewport(surface, &self.qh, Plain), m.get_fractional_scale(surface, &self.qh, FractionalData)))
            }
            _ => None,
        };
        self.surfs.push(Surf {
            id: spec.id,
            shell,
            activate: None,
            title: spec.title.clone(),
            parent_sent,
            configured: false,
            size,
            scale,
            fractional,
            scale120: 120,
            buffer: None,
            dirty: false,
            drawn: false,
            frame_pending: false,
            gst,
            pm,
            scratch: None,
            ring: Ring::new(),
            min_sent: min,
        });
    }

    /// A popup that could not be made counts as dismissed.
    fn refuse(&mut self, id: SurfaceId) {
        self.dismissed.push(id);
        self.app.popup_done(id);
        self.dirty_all();
    }

    /// A new `xdg_popup` of `parent` for `spec`, placed by [`positioning`]; it grabs the seat with the serial of the last press when
    /// `grab` (without a press yet it opens without a grab), and a tooltip gets an empty input region. Returns the popup, its size
    /// and the parent's scale; `None` when the parent does not exist.
    fn open_popup(&mut self, spec: &SurfaceSpec, parent: SurfaceId, grab: bool) -> Option<(Popup, (u32, u32), i32)> {
        let j = self.index(parent).filter(|_| parent != spec.id)?;
        let (w, h) = self.app.size(spec.id, None);
        let (w, h) = match self.app.min_size(spec.id, &mut self.ui, w) {
            Some((mw, mh)) => (w.max(mw), h.max(mh)),
            None => (w, h),
        };
        let (w, h) = (w.max(1), h.max(1));
        let pos = positioning(&spec.role, (w, h))?;
        let err = |e: String| log::error(&format!("{}-popup", self.log_name), &[("error", &e)]);
        let positioner = match XdgPositioner::new(&self.xdg_shell) {
            Ok(p) => p,
            Err(e) => {
                err(e.to_string());
                return None;
            }
        };
        pos.apply(&positioner);
        // the first commit carries no buffer: the grab and the input region still come before the popup is mapped
        let popup = match Popup::new(self.surfs[j].shell.xdg_surface(), &positioner, &self.qh, &self.compositor, &self.xdg_shell) {
            Ok(p) => p,
            Err(e) => {
                err(e.to_string());
                return None;
            }
        };
        if grab && let (Some(seat), Some(serial)) = (&self.seat, self.serial) {
            popup.xdg_popup().grab(seat, serial);
        }
        if matches!(spec.role, Role::Tooltip { .. })
            && let Ok(region) = Region::new(&self.compositor)
        {
            popup.wl_surface().set_input_region(Some(region.wl_region()));
        }
        Some((popup, (w, h), self.surfs[j].scale))
    }

    /// Arms, moves or removes the one calloop timer of [`App::deadline`].
    fn arm_timer(&mut self) {
        let Some(want) = timer_change(self.timer.as_ref().map(|t| t.0), self.fired, self.app.deadline()) else {
            return;
        };
        if let Some((_, token)) = self.timer.take() {
            self.loop_handle.remove(token);
        }
        if let Some(at) = want {
            let fire = move |_: Instant, _: &mut (), w: &mut Win| {
                w.timer = None;
                w.fired = Some(at);
                w.app.timer();
                w.dirty_all();
                TimeoutAction::Drop
            };
            match self.loop_handle.insert_source(Timer::from_deadline(at), fire) {
                Ok(token) => self.timer = Some((at, token)),
                Err(e) => log::error(&format!("{}-timer", self.log_name), &[("error", &e.to_string())]),
            }
        }
    }

    fn pass(&mut self, i: usize, ev: Option<Ev>, phys: Option<char>, paint: bool) {
        let s = &mut self.surfs[i];
        // the pointer (or its device) is gone: a held button cannot be released here any more, so it is not held (every leave path,
        // pointer leave, capability removed, touch cancelled, comes through this one event)
        if matches!(ev, Some(Ev::Leave)) {
            s.gst.down = false;
        }
        let dpr = s.dpr();
        let win = Rect::new(0.0, 0.0, f64::from(s.size.0), f64::from(s.size.1));
        let mut gui = Gui::new(&mut self.ui, &mut s.pm, &mut s.gst, &self.pal, Pass { dpr, ev, mods: self.mods, paint });
        gui.phys = phys;
        if let Some(devices) = &self.output_devices {
            self.app.output_devices(&devices.devices());
        }
        self.app.frame(s.id, &mut gui, win);
        gui.finish();
        self.after_pass(i);
    }

    /// What the last pass over surface `i` asked of the client: the pointer shape, a clipboard request.
    fn after_pass(&mut self, i: usize) {
        let s = &mut self.surfs[i];
        let (id, clip) = (s.id, s.gst.clip.take());
        // the shape the widgets asked for, when the pointer is over this surface and the shape differs from the one sent
        if self.pointer_on == Some(s.id) {
            let want = s.gst.cursor.unwrap_or(Shape::Default);
            if self.cursor_sent != Some(want) {
                if let Some(d) = &self.shape {
                    d.set_shape(self.enter_serial, want);
                }
                self.cursor_sent = Some(want);
            }
        }
        match clip {
            Some(Clip::Copy(text)) => self.copy(text),
            Some(Clip::Paste) => self.paste(id),
            None => {}
        }
    }

    fn clip_error(&self, error: &str) {
        log::error(&format!("{}-clipboard", self.log_name), &[("error", error)]);
    }

    /// Offers `text` as the selection (`wl_data_device.set_selection` with the serial of the key that asked); the source it replaces
    /// is destroyed. The reads are served by [`DataSourceHandler::send_request`].
    fn copy(&mut self, text: String) {
        let (Some(m), Some(d), Some(serial)) = (&self.data_manager, &self.data_device, self.serial) else {
            return self.clip_error("no wl_data_device_manager or seat");
        };
        let source = m.create_copy_paste_source(&self.qh, TEXT_MIMES);
        source.set_selection(d, serial);
        self.copied = Some((source, text.into_bytes().into()));
    }

    /// Reads the selection's text through a pipe registered on the loop (read as far as it has data, nothing waits on this thread);
    /// when the writer has closed it, the text goes to surface `id` ([`pasted`](Self::pasted)). An empty clipboard, or one without
    /// text, gives nothing.
    fn paste(&mut self, id: SurfaceId) {
        let Some(offer) = self.data_device.as_ref().and_then(|d| d.data().selection_offer()) else { return };
        let Some(mime) = offer.with_mime_types(paste_mime) else { return };
        let fd = match offer.receive(mime.to_string()) {
            Ok(pipe) => OwnedFd::from(pipe),
            Err(e) => return self.clip_error(&format!("receive: {e}")),
        };
        if let Err(e) = nonblocking(&fd) {
            return self.clip_error(&format!("pipe: {e}"));
        }
        let mut buf = Vec::new();
        let read = move |_: Readiness, f: &mut NoIoDrop<File>, w: &mut Win| {
            let mut r: &File = f;
            match drain(&mut r, &mut buf) {
                Ok(false) => Ok(PostAction::Continue),
                Ok(true) => {
                    w.pasted(id, &buf);
                    Ok(PostAction::Remove)
                }
                Err(e) => {
                    w.clip_error(&format!("read: {e}"));
                    Ok(PostAction::Remove)
                }
            }
        };
        if let Err(e) = self.loop_handle.insert_source(Generic::new(File::from(fd), Interest::READ, Mode::Level), read) {
            self.clip_error(&format!("read source: {}", e.error));
        }
    }

    /// The selection's text, read whole, for surface `id`: typed into its focused field as `Ev::Text` (UTF-8; invalid bytes are
    /// replaced). A surface that went away meanwhile gets nothing.
    fn pasted(&mut self, id: SurfaceId, bytes: &[u8]) {
        let text = String::from_utf8_lossy(bytes).into_owned();
        if !text.is_empty() && self.index(id).is_some() {
            self.push(id, Ev::Text(text));
        }
    }

    /// Applies the queued events (logic only), then brings the surfaces and the timer to the app and paints every surface that
    /// changed and has no frame pending.
    fn process(&mut self) {
        let evs = std::mem::take(&mut self.events);
        for q in evs {
            if !self.app.wants(&q.ev) {
                continue;
            }
            let Some(i) = self.index(q.id) else { continue };
            self.surfs[i].dirty = true;
            if !self.surfs[i].configured {
                continue;
            }
            self.pass(i, Some(q.ev), q.phys, false);
            if self.app.repaint_all() {
                self.dirty_all();
            }
            if self.app.exit_code().is_some() {
                self.exit = true;
                return;
            }
        }
        // a wake or the deadline can end the app too (a hidden window has no events)
        if self.app.exit_code().is_some() {
            self.exit = true;
            return;
        }
        self.reconcile();
        if let Some((id, token)) = self.app.activation() {
            match self.index(id) {
                Some(i) => self.surfs[i].activate = Some(token),
                None => log::error(&format!("{}-activation", self.log_name), &[("error", "no such surface"), ("id", &id.to_string())]),
            }
        }
        for i in 0..self.surfs.len() {
            let s = &self.surfs[i];
            // a frame drawn while every buffer of the ring was busy is still to be shown: a `wl_buffer.release` brings the loop here
            if Self::can_draw(s.dirty || s.ring.waiting(), s.configured, s.frame_pending) {
                self.draw(i);
            }
        }
        // a token is sent for a surface that is on screen (KWin activates only a surface it knows as a window)
        for s in &mut self.surfs {
            if s.drawn
                && let Some(token) = s.activate.take()
            {
                match &self.activation {
                    Some(a) => a.activate::<Win>(s.shell.wl_surface(), token),
                    None => log::error(&format!("{}-activation", self.log_name), &[("error", "no xdg_activation_v1")]),
                }
            }
        }
    }

    fn draw(&mut self, i: usize) {
        let id = self.surfs[i].id;
        if !self.surfs[i].dirty {
            // only a frame that waited for a free buffer
            return self.present(i);
        }
        self.surfs[i].dirty = false;
        // a longer status wraps to more lines: the minimum grows and the window with it (GTK grows to its minimum request and
        // does not shrink back); the settings window's minimum never changes. A popup keeps the size it was made with.
        if let Shell::Top(_) = self.surfs[i].shell {
            let min = self.app.min_size(id, &mut self.ui, self.surfs[i].size.0);
            let s = &mut self.surfs[i];
            if min != s.min_sent {
                if let Shell::Top(w) = &s.shell {
                    w.set_min_size(min);
                }
                s.min_sent = min;
                if let Some((mw, mh)) = min {
                    s.size = (s.size.0.max(mw), s.size.1.max(mh));
                }
            }
        }
        let s = &mut self.surfs[i];
        let (pixels, destination) = buffer_geometry(s.size, s.fractional_scale120(), s.scale);
        let (pw, ph) = pixels;
        let mut new_pm = false;
        if (s.pm.width(), s.pm.height()) != (pw, ph) {
            match Pixmap::new(pw.max(1), ph.max(1)) {
                Some(p) => {
                    s.pm = p;
                    new_pm = true;
                }
                None => {
                    log::error(&format!("{}-draw", self.log_name), &[("error", "pixmap")]);
                    return;
                }
            }
        }
        if self.app.partial_repaint(id) {
            return self.draw_damage(i, new_pm);
        }
        self.pass(i, None, None, true);
        let s = &mut self.surfs[i];
        if !s.ring.slots.is_empty() {
            // the app left the partial path: its buffers do not know this frame (empty for an app that never took it)
            s.ring = Ring::new();
        }
        let Some(buffer) = buffer_of(&mut self.pool, &s.pm) else {
            log::error(&format!("{}-draw", self.log_name), &[("error", "no shm buffer")]);
            return;
        };
        let surface = s.shell.wl_surface();
        if let Some((w, h)) = destination {
            surface.set_buffer_scale(1);
            if let Some((viewport, _)) = &s.fractional {
                viewport.set_destination(w, h);
            }
        } else {
            surface.set_buffer_scale(s.scale.max(1));
        }
        surface.damage_buffer(0, 0, pw as i32, ph as i32);
        surface.frame(&self.qh, FrameCallbackData(surface.clone()));
        s.frame_pending = true;
        if buffer.attach_to(surface).is_err() {
            s.frame_pending = false;
            log::error(&format!("{}-draw", self.log_name), &[("error", "attach")]);
            return;
        }
        s.shell.commit();
        s.buffer = Some(buffer);
        if !s.drawn {
            s.drawn = true;
            log::info(&format!("{}-window", self.log_name), &[("state", "drawn"), ("size", &format!("{}x{}", s.size.0, s.size.1)), ("scale", &s.scale.to_string())]);
        }
    }

    /// A frame of a surface that draws only what changed ([`App::partial_repaint`]): [`paint_frame`] into `pm`, the changed
    /// rectangles to the ring, and [`present`](Self::present) when anything changed. `new_pm`: the picture was made anew (the first
    /// frame, a new size or scale), so the previous frame says nothing about it.
    fn draw_damage(&mut self, i: usize, new_pm: bool) {
        let now = Instant::now();
        let mods = self.mods;
        let s = &mut self.surfs[i];
        let (id, dpr) = (s.id, s.dpr());
        let win = Rect::new(0.0, 0.0, f64::from(s.size.0), f64::from(s.size.1));
        let (pw, ph) = (s.pm.width(), s.pm.height());
        let (app, ui, pal, devices) = (&mut self.app, &mut self.ui, &self.pal, &self.output_devices);
        let damage = paint_frame(&mut s.pm, &mut s.scratch, &mut s.gst, new_pm, |pm, gst, mode| {
            let mut gui = Gui::new(ui, pm, gst, pal, Pass { dpr, ev: None, mods, paint: true });
            gui.now = now;
            gui.set_window(pw, ph);
            gui.set_mode(mode);
            if let Some(d) = devices {
                app.output_devices(&d.devices());
            }
            app.frame(id, &mut gui, win);
            gui.finish();
        });
        self.after_pass(i);
        let s = &mut self.surfs[i];
        s.ring.damage(&damage, (pw, ph));
        if s.ring.waiting() {
            self.present(i);
        }
    }

    /// Shows the partial path's `pm` (surface `i`): a free buffer of the ring gets what it lacks, the compositor is told what changed
    /// since the last commit, then attach, frame callback, commit. Every buffer busy: the damage stays in the ring
    /// ([`Ring::waiting`]) and the next turn of the loop after a `wl_buffer.release` or a frame callback shows it.
    fn present(&mut self, i: usize) {
        let s = &mut self.surfs[i];
        let (idx, damage) = match s.ring.present(&mut self.pool, &s.pm) {
            Ok(v) => v,
            Err(NoBuffer::Busy) => return,
            Err(NoBuffer::Create) => {
                log::error(&format!("{}-draw", self.log_name), &[("error", "no shm buffer")]);
                return;
            }
        };
        let (_, destination) = buffer_geometry(s.size, s.fractional_scale120(), s.scale);
        let surface = s.shell.wl_surface();
        if let Some((w, h)) = destination {
            surface.set_buffer_scale(1);
            if let Some((viewport, _)) = &s.fractional {
                viewport.set_destination(w, h);
            }
        } else {
            surface.set_buffer_scale(s.scale.max(1));
        }
        for r in &damage {
            surface.damage_buffer(r.x0, r.y0, r.x1 - r.x0, r.y1 - r.y0);
        }
        if s.ring.buffer(idx).attach_to(surface).is_err() {
            // the buffer was free a moment ago (`canvas`), so this does not happen; if it does, the next frame starts over whole
            s.ring = Ring::new();
            s.gst.forget_frame();
            s.dirty = true;
            log::error(&format!("{}-draw", self.log_name), &[("error", "attach")]);
            return;
        }
        surface.frame(&self.qh, FrameCallbackData(surface.clone()));
        s.frame_pending = true;
        s.shell.commit();
        if !s.drawn {
            s.drawn = true;
            log::info(&format!("{}-window", self.log_name), &[("state", "drawn"), ("size", &format!("{}x{}", s.size.0, s.size.1)), ("scale", &s.scale.to_string())]);
        }
    }

    fn push_keys(&mut self, event: &KeyEvent) {
        let Some(id) = self.kb_on else { return };
        let phys = self.phys.get(&event.raw_code).copied();
        let evs = latin_ctrl(app_key_events(event.keysym, event.utf8.as_deref(), self.mods), phys);
        self.events.extend(evs.into_iter().map(|ev| Queued { id, ev, phys }));
    }
}

impl CompositorHandler for Win {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, new_factor: i32) {
        if let Some(i) = self.by_surface(surface)
            && self.surfs[i].fractional.is_none()
            && new_factor != self.surfs[i].scale
        {
            self.surfs[i].scale = new_factor;
            self.surfs[i].dirty = true;
        }
    }

    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, _: u32) {
        // the draw waits for `process`, which runs after every dispatch: it applies the events read with this callback first, so the
        // picture shows where the pointer is now and not where it was one batch ago
        if let Some(i) = self.by_surface(surface) {
            self.surfs[i].frame_pending = false;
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
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, window: &Window) {
        let Some(i) = self.by_surface(window.wl_surface()) else { return };
        self.app.request_close(self.surfs[i].id);
        if self.app.exit_code().is_some() {
            self.exit = true;
        }
        self.surfs[i].dirty = true;
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, window: &Window, configure: WindowConfigure, _: u32) {
        let Some(i) = self.by_surface(window.wl_surface()) else { return };
        let (aw, ah) = self.app.size(self.surfs[i].id, configure.suggested_bounds);
        let w = configure.new_size.0.map_or(aw, |v| v.get());
        let h = configure.new_size.1.map_or(ah, |v| v.get());
        let s = &mut self.surfs[i];
        s.size = (w, h);
        s.configured = true;
        s.dirty = true;
    }
}

impl SeatHandler for Win {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, capability: Capability) {
        self.seat = Some(seat.clone());
        if self.data_device.is_none()
            && let Some(m) = &self.data_manager
        {
            self.data_device = Some(m.get_data_device(qh, &seat));
        }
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
                self.kb_on = None;
            }
            Capability::Pointer => {
                if let Some(p) = self.pointer.take() {
                    p.release();
                }
                if let Some(d) = self.shape.take() {
                    d.destroy();
                }
                self.pointer_on = None;
                self.cursor_sent = None;
                self.push_all(&Ev::Leave);
            }
            Capability::Touch => {
                if let Some(t) = self.touch.take() {
                    t.release();
                }
                self.touch_on = None;
                self.push_all(&Ev::Leave);
            }
            _ => {}
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        if self.seat.as_ref() == Some(&seat) {
            self.seat = None;
            self.serial = None;
            // the selection belongs to the seat
            self.data_device = None;
            self.copied = None;
        }
    }
}

impl KeyboardHandler for Win {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, surface: &wl_surface::WlSurface, _: u32, _: &[u32], _: &[Keysym]) {
        self.kb_on = self.by_surface(surface).map(|i| self.surfs[i].id);
        if let Some(id) = self.kb_on {
            self.push(id, Ev::FocusIn);
        }
    }

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, surface: &wl_surface::WlSurface, _: u32) {
        self.mods = Mods::default();
        if let Some(i) = self.by_surface(surface) {
            let id = self.surfs[i].id;
            if self.kb_on == Some(id) {
                self.kb_on = None;
            }
            self.app.focus_out(id);
            self.surfs[i].dirty = true;
        }
    }

    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, serial: u32, event: KeyEvent) {
        self.serial = Some(serial);
        self.push_keys(&event);
    }

    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, event: KeyEvent) {
        self.push_keys(&event);
    }

    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}

    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, m: Modifiers, _: RawModifiers, _: u32) {
        self.mods = Mods { shift: m.shift, ctrl: m.ctrl, alt: m.alt };
    }

    fn update_keymap(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, keymap: Keymap<'_>) {
        self.phys = phys_table(&keymap.as_string());
    }
}

impl PointerHandler for Win {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for e in events {
            let Some(i) = self.by_surface(&e.surface) else { continue };
            let id = self.surfs[i].id;
            let (x, y) = e.position;
            match e.kind {
                PointerEventKind::Enter { serial } => {
                    // the cursor of a client is the client's to set on enter: the shape this surface's last pass asked for
                    let want = self.surfs[i].gst.cursor.unwrap_or(Shape::Default);
                    if let Some(d) = &self.shape {
                        d.set_shape(serial, want);
                    }
                    self.pointer_on = Some(id);
                    self.enter_serial = serial;
                    self.cursor_sent = Some(want);
                    self.push(id, Ev::Move(x, y));
                }
                PointerEventKind::Motion { .. } => self.push(id, Ev::Move(x, y)),
                PointerEventKind::Leave { .. } => {
                    if self.pointer_on == Some(id) {
                        self.pointer_on = None;
                        self.cursor_sent = None;
                    }
                    self.push(id, Ev::Leave);
                }
                PointerEventKind::Press { button, serial, .. } => {
                    self.serial = Some(serial);
                    if self.press_outside(id) {
                        // the press closed a popup and is eaten; the surface still learns where the pointer is
                        self.push(id, Ev::Move(x, y));
                    } else if button == BTN_LEFT {
                        self.push(id, Ev::Move(x, y));
                        self.push(id, Ev::Down(x, y));
                    } else {
                        self.push(id, Ev::Press { button, x, y });
                    }
                }
                PointerEventKind::Release { button, .. } if button == BTN_LEFT => self.push(id, Ev::Up(x, y)),
                PointerEventKind::Release { button, .. } => self.push(id, Ev::Release { button, x, y }),
                PointerEventKind::Axis { ref horizontal, ref vertical, source, .. } => {
                    let steps = wheel_steps(vertical.value120, vertical.discrete, vertical.absolute);
                    if steps != 0.0 {
                        self.push(id, Ev::Move(x, y));
                        self.push(id, Ev::Wheel(steps));
                    }
                    if let Some(ev) = scroll_event(horizontal, vertical, source) {
                        self.push(id, ev);
                    }
                }
            }
        }
    }
}

impl TouchHandler for Win {
    fn down(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, serial: u32, _: u32, surface: wl_surface::WlSurface, id: i32, position: (f64, f64)) {
        self.serial = Some(serial);
        // the first finger acts as the pointer, the others are ignored while it is down; a finger that closes a popup is eaten
        if let Some(i) = self.by_surface(&surface)
            && self.touch_on.is_none()
            && !self.press_outside(self.surfs[i].id)
        {
            let sid = self.surfs[i].id;
            self.touch_on = Some((id, sid, position));
            self.push(sid, Ev::Move(position.0, position.1));
            self.push(sid, Ev::Down(position.0, position.1));
        }
    }

    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, id: i32) {
        if let Some((tid, sid, p)) = self.touch_on
            && tid == id
        {
            self.touch_on = None;
            // (the window's own pointer follows only when the events are handled: a quick tap is one batch)
            if self.index(sid).is_some() {
                self.push(sid, Ev::Up(p.0, p.1));
                self.push(sid, Ev::Leave);
            }
        }
    }

    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, id: i32, position: (f64, f64)) {
        if let Some((tid, sid, at)) = self.touch_on.as_mut()
            && *tid == id
        {
            *at = position;
            let sid = *sid;
            self.push(sid, Ev::Move(position.0, position.1));
        }
    }

    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}

    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}

    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        self.touch_on = None;
        self.push_all(&Ev::Leave);
    }
}

impl PopupHandler for Win {
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, popup: &Popup, config: PopupConfigure) {
        let Some(i) = self.by_surface(popup.wl_surface()) else { return };
        let s = &mut self.surfs[i];
        if config.width > 0 && config.height > 0 {
            s.size = (config.width as u32, config.height as u32);
        }
        s.configured = true;
        s.dirty = true;
    }

    fn done(&mut self, _: &Connection, _: &QueueHandle<Self>, popup: &Popup) {
        // the compositor dismissed it (a press on another client): it and the popups above it go now, the app hears of each
        let Some(i) = self.by_surface(popup.wl_surface()) else { return };
        let order = close_order(&self.tree(), &[self.surfs[i].id]);
        self.destroy(&order, &[]);
    }
}

impl DataDeviceHandler for Win {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, _: f64, _: f64, _: &wl_surface::WlSurface) {}

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}

    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, _: f64, _: f64) {}

    // sctk's data device keeps the selection offer (`selection_offer`); a paste reads the one current at that moment
    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}

    fn drop_performed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}
}

// drag and drop is not the kit's: an offer dragged over a window is left unaccepted
impl DataOfferHandler for Win {
    fn source_actions(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: DndAction) {}

    fn selected_action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: DndAction) {}
}

impl DataSourceHandler for Win {
    fn accept_mime(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: Option<String>) {}

    /// Another client reads the text this one offers: it is written into `fd` as far as the pipe takes it each time the pipe can be
    /// written (a calloop source), and the pipe is closed when all is written or the reader went away. A source that is no longer
    /// the offered one, or a type the kit did not offer, gets the pipe closed at once (an empty read).
    fn send_request(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource, mime: String, fd: WritePipe) {
        let Some(data) = self.copied.as_ref().filter(|c| c.0.inner() == source && TEXT_MIMES.contains(&mime.as_str())).map(|c| c.1.clone()) else {
            return;
        };
        let fd = OwnedFd::from(fd);
        if let Err(e) = nonblocking(&fd) {
            return self.clip_error(&format!("pipe: {e}"));
        }
        let mut at = 0;
        let write = move |_: Readiness, f: &mut NoIoDrop<File>, w: &mut Win| {
            let mut out: &File = f;
            match pump(&mut out, &data, &mut at) {
                Ok(false) => Ok(PostAction::Continue),
                Ok(true) => Ok(PostAction::Remove),
                Err(e) => {
                    w.clip_error(&format!("write: {e}"));
                    Ok(PostAction::Remove)
                }
            }
        };
        if let Err(e) = self.loop_handle.insert_source(Generic::new(File::from(fd), Interest::WRITE, Mode::Level), write) {
            self.clip_error(&format!("write source: {}", e.error));
        }
    }

    /// Another client took the selection: this one's text is offered no longer (reads already started still finish).
    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
        if self.copied.as_ref().is_some_and(|c| c.0.inner() == source) {
            self.copied = None;
        }
    }

    fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}

    fn dnd_finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}

    fn action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: DndAction) {}
}

impl ActivationHandler for Win {
    type RequestUdata = ();

    // the client asks for no tokens of its own: it only presents its surfaces with the tokens the app is given
    fn new_token(&mut self, _: String, _: &RequestData<()>) {}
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

impl OutputDevicesHost for Win {
    fn output_devices(&mut self) -> Option<&mut OutputDevices> {
        self.output_devices.as_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO: Mods = Mods { shift: false, ctrl: false, alt: false };

    #[test]
    fn fractional_buffer_uses_rounded_pixels_and_logical_destination() {
        assert_eq!(buffer_geometry((560, 420), Some(168), 2), ((784, 588), Some((560, 420))));
        assert_eq!(surface_dpr(Some(168), 2), 1.4);
    }

    #[test]
    fn integer_buffer_fallback_keeps_integer_scale() {
        assert_eq!(buffer_geometry((560, 420), None, 2), ((1120, 840), None));
        assert_eq!(surface_dpr(None, 2), 2.0);
    }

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

/// K1: the multi-surface client's pure parts (keys, scroll, the first layout, the surface diff, the timer, the adapter).
#[cfg(test)]
mod app_tests {
    use super::*;
    use std::time::Duration;

    const NO: Mods = Mods { shift: false, ctrl: false, alt: false };
    const THEME: &str = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");

    #[test]
    fn function_keys_reach_apps_only() {
        assert_eq!(app_key_events(Keysym::F5, None, NO), vec![Ev::Key(Key::F(5), NO)]);
        let ctrl = Mods { ctrl: true, ..NO };
        assert_eq!(app_key_events(Keysym::F1, None, ctrl), vec![Ev::Key(Key::F(1), ctrl)]);
        assert_eq!(app_key_events(Keysym::F24, None, NO), vec![Ev::Key(Key::F(24), NO)]);
        assert_eq!(function_key(Keysym::a), None);
        assert_eq!(app_key_events(Keysym::a, Some("a"), NO), vec![Ev::Text("a".into())]);
        assert!(key_events(Keysym::F5, None, NO).is_empty(), "the one-window events stay without F keys");
        assert!(!legacy_event(&Ev::Key(Key::F(5), NO)));
    }

    #[test]
    fn the_one_window_client_keeps_its_old_events() {
        for ev in [Ev::Move(1.0, 2.0), Ev::Down(1.0, 2.0), Ev::Up(1.0, 2.0), Ev::Wheel(1.0), Ev::Leave, Ev::Key(Key::Char('z'), NO), Ev::Text("x".into())] {
            assert!(legacy_event(&ev), "{ev:?}");
        }
        for ev in [Ev::Press { button: 0x111, x: 1.0, y: 2.0 }, Ev::Release { button: 0x112, x: 1.0, y: 2.0 }, Ev::Scroll { dx: 1.0, dy: 0.0, smooth: true, stop: false }, Ev::FocusIn] {
            assert!(!legacy_event(&ev), "{ev:?}");
        }
    }

    fn axis(absolute: f64, discrete: i32, value120: i32, stop: bool) -> AxisScroll {
        AxisScroll { absolute, discrete, value120, relative_direction: None, stop }
    }

    #[test]
    fn scroll_is_in_gdk_units() {
        use wl_pointer::AxisSource as S;
        let none = axis(0.0, 0, 0, false);
        // a finger: px / 10, both axes
        assert_eq!(scroll_event(&axis(30.0, 0, 0, false), &axis(-5.0, 0, 0, false), Some(S::Finger)), Some(Ev::Scroll { dx: 3.0, dy: -0.5, smooth: true, stop: false }));
        // the finger lifted: a stop without movement
        assert_eq!(scroll_event(&axis(0.0, 0, 0, true), &none, Some(S::Finger)), Some(Ev::Scroll { dx: 0.0, dy: 0.0, smooth: true, stop: true }));
        // a wheel: steps (value120 first, then discrete)
        assert_eq!(scroll_event(&none, &axis(15.0, 1, 120, false), Some(S::Wheel)), Some(Ev::Scroll { dx: 0.0, dy: 1.0, smooth: false, stop: false }));
        assert_eq!(scroll_event(&axis(-30.0, -2, 0, false), &none, Some(S::WheelTilt)), Some(Ev::Scroll { dx: -2.0, dy: 0.0, smooth: false, stop: false }));
        // no source: steps decide
        assert_eq!(scroll_event(&none, &axis(15.0, 0, 240, false), None), Some(Ev::Scroll { dx: 0.0, dy: 2.0, smooth: false, stop: false }));
        assert_eq!(scroll_event(&axis(20.0, 0, 0, false), &none, None), Some(Ev::Scroll { dx: 2.0, dy: 0.0, smooth: true, stop: false }));
        assert_eq!(scroll_event(&none, &none, Some(S::Finger)), None);
    }

    fn keymap_text(layouts: &str) -> String {
        let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let km = xkb::Keymap::new_from_names(&ctx, "evdev", "pc105", layouts, "", None, xkb::COMPILE_NO_FLAGS).expect("xkeyboard-config");
        km.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1)
    }

    /// Risk 2 of the plan: on the Cyrillic layout T gives `е` and Ctrl+Z gives Ctrl+я, the first layout still names T and Z.
    #[test]
    fn the_physical_letter_comes_from_the_first_layout() {
        let us_ru = phys_table(&keymap_text("us,ru"));
        // evdev KEY_T = 20, KEY_R = 19, KEY_Z = 44 (xkb keycodes 28, 27, 52)
        assert_eq!((us_ru.get(&20), us_ru.get(&19), us_ru.get(&44)), (Some(&'t'), Some(&'r'), Some(&'z')));
        assert_eq!(key_events(Keysym::Cyrillic_ie, Some("е"), NO), vec![Ev::Text("е".into())]);
        let ctrl = Mods { ctrl: true, ..NO };
        assert_eq!(key_events(Keysym::Cyrillic_ya, Some("\u{1a}"), ctrl), vec![Ev::Key(Key::Char('я'), ctrl)]);
        // KEY_F5 has no character; KEY_1 is '1'
        assert_eq!((us_ru.get(&63), us_ru.get(&2)), (None, Some(&'1')));
        let ru_us = phys_table(&keymap_text("ru,us"));
        assert_eq!(ru_us.get(&20), Some(&'е'), "the first layout, whichever it is");
        assert!(phys_table("not a keymap").is_empty());
    }

    fn spec(id: SurfaceId, title: &str, parent: Option<SurfaceId>) -> SurfaceSpec {
        SurfaceSpec { id, role: Role::Toplevel { parent }, title: title.into(), app_id: "light-year" }
    }

    #[test]
    fn the_surface_diff_hides_shows_and_retitles() {
        let both = [spec(0, "light-year", None), spec(1, "New event", Some(0))];
        assert_eq!(surface_diff(&[], &both), Diff { destroy: vec![], create: vec![0, 1], retitle: vec![] });
        // the main window hidden while the dialog stays
        assert_eq!(surface_diff(&[(0, "light-year"), (1, "New event")], &both[1..]), Diff { destroy: vec![0], create: vec![], retitle: vec![] });
        // shown again: a new toplevel for id 0
        assert_eq!(surface_diff(&[(1, "New event")], &both), Diff { destroy: vec![], create: vec![0], retitle: vec![] });
        // the dialog's title changes, nothing else
        let edit = [spec(0, "light-year", None), spec(1, "Edit event", Some(0))];
        assert_eq!(surface_diff(&[(0, "light-year"), (1, "New event")], &edit), Diff { destroy: vec![], create: vec![], retitle: vec![1] });
        // a repeated id is one surface
        assert_eq!(surface_diff(&[], &[spec(3, "a", None), spec(3, "b", None)]), Diff { destroy: vec![], create: vec![0], retitle: vec![] });
        assert_eq!(surface_diff(&[(0, "x")], &[]), Diff { destroy: vec![0], create: vec![], retitle: vec![] });
    }

    #[test]
    fn a_deadline_fires_once() {
        let t = Instant::now() + Duration::from_secs(1);
        let t2 = t + Duration::from_secs(1);
        assert_eq!(timer_change(None, None, Some(t)), Some(Some(t)));
        assert_eq!(timer_change(Some(t), None, Some(t)), None, "armed already");
        assert_eq!(timer_change(Some(t), None, Some(t2)), Some(Some(t2)), "moved");
        assert_eq!(timer_change(Some(t), None, None), Some(None), "removed");
        assert_eq!(timer_change(None, Some(t), Some(t)), None, "the instant that fired does not fire again");
        assert_eq!(timer_change(None, Some(t), Some(t2)), Some(Some(t2)));
        assert_eq!(timer_change(None, None, None), None);
    }

    /// A content that records what the adapter forwards.
    struct Probe {
        closes: u32,
        wakes: u32,
        exit: Option<i32>,
    }

    impl Content for Probe {
        fn spec(&self) -> WindowSpec {
            WindowSpec { title: "Probe".into(), app_id: "probe-id", log_name: "probe" }
        }
        fn palette(&self, theme: &str) -> Pal {
            Pal::from_theme(theme)
        }
        fn size(&self, bounds: Option<(u32, u32)>) -> (u32, u32) {
            bounds.unwrap_or((300, 200))
        }
        fn min_size(&mut self, _: &mut Ui, width: u32) -> Option<(u32, u32)> {
            Some((width.min(100), 50))
        }
        fn frame(&mut self, _: &mut Gui, _: Rect) {}
        fn request_close(&mut self) {
            self.closes += 1;
            self.exit = Some(3);
        }
        fn woken(&mut self) {
            self.wakes += 1;
        }
        fn exit_code(&self) -> Option<i32> {
            self.exit
        }
    }

    #[test]
    fn a_run_of_moves_on_one_surface_is_one_move() {
        let q = |id: SurfaceId, ev: Ev| Queued { id, ev, phys: None };
        let mut events = Vec::new();
        for ev in [Ev::Move(1.0, 1.0), Ev::Move(2.0, 2.0), Ev::Move(3.0, 3.0)] {
            enqueue(&mut events, q(1, ev));
        }
        enqueue(&mut events, q(2, Ev::Move(9.0, 9.0)));
        enqueue(&mut events, q(2, Ev::Move(8.0, 8.0)));
        enqueue(&mut events, q(2, Ev::Down(8.0, 8.0)));
        enqueue(&mut events, q(2, Ev::Move(7.0, 7.0)));
        enqueue(&mut events, q(2, Ev::Move(6.0, 6.0)));
        enqueue(&mut events, q(2, Ev::Up(6.0, 6.0)));
        let got: Vec<(SurfaceId, Ev)> = events.into_iter().map(|q| (q.id, q.ev)).collect();
        assert_eq!(
            got,
            vec![(1, Ev::Move(3.0, 3.0)), (2, Ev::Move(8.0, 8.0)), (2, Ev::Down(8.0, 8.0)), (2, Ev::Move(6.0, 6.0)), (2, Ev::Up(6.0, 6.0))]
        );
    }

    #[test]
    fn run_adapts_a_content_to_one_toplevel() {
        let content = Box::new(Probe { closes: 0, wakes: 0, exit: None });
        let ws = content.spec();
        let mut app = ContentApp { content, spec: ws, activation_rx: None };
        assert_eq!(app.log_name(), "probe");
        assert_eq!(app.surfaces(), vec![SurfaceSpec { id: 0, role: Role::Toplevel { parent: None }, title: "Probe".into(), app_id: "probe-id" }]);
        assert_eq!((app.size(0, None), app.size(0, Some((10, 20)))), ((300, 200), (10, 20)));
        assert!(app.wants(&Ev::Down(1.0, 1.0)) && !app.wants(&Ev::FocusIn) && !app.wants(&Ev::Scroll { dx: 0.0, dy: 1.0, smooth: false, stop: false }));
        assert_eq!((app.deadline(), app.repaint_all()), (None, false));
        app.woken();
        assert_eq!(app.exit_code(), None);
        app.request_close(0);
        assert_eq!(app.exit_code(), Some(3));
    }

    #[test]
    fn activation_channel_targets_the_existing_toplevel_once() {
        let content = Box::new(Probe { closes: 0, wakes: 0, exit: None });
        let spec = content.spec();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut app = ContentApp { content, spec, activation_rx: Some(rx) };
        tx.send("old".to_string()).unwrap();
        tx.send("latest".to_string()).unwrap();
        assert_eq!(app.activation(), Some((0, "latest".to_string())));
        assert_eq!(app.activation(), None);
    }

    #[test]
    fn the_cursor_and_phys_live_one_pass() {
        let env = |k: &str| std::env::var(k).ok();
        let session = crate::data::sessionconfig::SessionConfig::read(&env);
        let mut ui = Ui::load(&env, THEME, &session).expect("ui");
        let pal = Pal::from_theme(THEME);
        let mut pm = Pixmap::new(20, 20).expect("pm");
        let mut gst = GuiState::default();
        {
            let mut g = Gui::new(&mut ui, &mut pm, &mut gst, &pal, Pass { dpr: 1.0, ev: Some(Ev::Move(5.0, 5.0)), mods: NO, paint: false });
            assert_eq!(g.phys, None);
            g.set_cursor(Shape::Text);
            g.finish();
        }
        assert_eq!(gst.cursor, Some(Shape::Text));
        {
            let g = Gui::new(&mut ui, &mut pm, &mut gst, &pal, Pass { dpr: 1.0, ev: None, mods: NO, paint: false });
            g.finish();
        }
        assert_eq!(gst.cursor, None, "a pass without a call is the default arrow");
    }
}

/// K2: popups (the positioner, what an outside press and a dismissal close), Ctrl+letter on a non-Latin layout.
#[cfg(test)]
mod popup_tests {
    use super::*;

    const NO: Mods = Mods { shift: false, ctrl: false, alt: false };

    /// The xdg-shell placement rules for the anchors, gravities and adjustments the kit uses: where the popup's top-left lands on a
    /// screen `screen` = `[x, y, w, h]` when its parent's origin is at `at`. A model of the protocol text, not of KWin.
    fn solve(p: &Positioning, at: (i32, i32), screen: [i32; 4]) -> (i32, i32) {
        let r = p.rect;
        let (w, h) = p.size;
        let ax = match p.anchor {
            Anchor::TopLeft | Anchor::BottomLeft => r[0],
            Anchor::Bottom | Anchor::Top => r[0] + r[2] / 2,
            other => panic!("anchor {other:?}"),
        };
        let place_y = |anchor: Anchor, gravity: Gravity| {
            let ay = match anchor {
                Anchor::TopLeft | Anchor::Top => r[1],
                _ => r[1] + r[3],
            };
            match gravity {
                Gravity::Top => ay - h,
                _ => ay,
            }
        };
        let mut x = at.0 + p.offset.0 + if p.gravity == Gravity::Bottom { ax - w / 2 } else { ax };
        let mut y = at.1 + p.offset.1 + place_y(p.anchor, p.gravity);
        let bottom = screen[1] + screen[3];
        if p.adjust.contains(ConstraintAdjustment::FlipY) && y + h > bottom {
            let flipped = at.1 + p.offset.1 + place_y(Anchor::Top, Gravity::Top);
            if flipped >= screen[1] {
                y = flipped;
            }
        }
        if p.adjust.contains(ConstraintAdjustment::SlideX) {
            x = x.min(screen[0] + screen[2] - w).max(screen[0]);
        }
        if p.adjust.contains(ConstraintAdjustment::SlideY) {
            y = y.min(bottom - h).max(screen[1]);
        }
        (x, y)
    }

    const SCREEN: [i32; 4] = [0, 0, 1920, 1080];

    #[test]
    fn a_popup_opens_below_its_anchor_and_slides_on_the_screen_edge() {
        // the End field's time list: 110 x 280 under the field at x 463 of the dialog
        let role = Role::Popup { parent: 1, anchor: [463, 300, 97, 34], place: Place::Below, grab: true };
        let p = positioning(&role, (110, 280)).expect("a popup has a positioner");
        assert_eq!((p.size, p.rect, p.anchor, p.gravity, p.offset), ((110, 280), [463, 300, 97, 34], Anchor::BottomLeft, Gravity::BottomRight, (0, 0)));
        assert_eq!(p.adjust, ConstraintAdjustment::SlideX | ConstraintAdjustment::SlideY);
        // in the open: its top-left at the field's bottom-left
        assert_eq!(solve(&p, (600, 200), SCREEN), (600 + 463, 200 + 334));
        // the dialog at the right edge: slid left so it ends at the edge
        assert_eq!(solve(&p, (1400, 200), SCREEN).0, 1920 - 110);
        // at the bottom: slid up, not flipped
        assert_eq!(solve(&p, (600, 900), SCREEN).1, 1080 - 280);
        // a toplevel has none; a zero anchor box is sent as 1 x 1
        assert_eq!(positioning(&Role::Toplevel { parent: None }, (10, 10)), None);
        let tip = positioning(&Role::Tooltip { parent: 0, anchor: [5, 6, 0, 0] }, (0, 0)).expect("tooltip");
        assert_eq!((tip.rect, tip.size), ([5, 6, 1, 1], (1, 1)));
    }

    #[test]
    fn the_active_row_of_a_drop_down_covers_the_field_and_a_tooltip_flips_up() {
        let over = positioning(&Role::Popup { parent: 1, anchor: [20, 400, 200, 34], place: Place::Over { dy: -56 }, grab: true }, (200, 86)).expect("over");
        assert_eq!((over.anchor, over.gravity, over.offset), (Anchor::TopLeft, Gravity::BottomRight, (0, -56)));
        assert_eq!(solve(&over, (100, 100), SCREEN), (120, 100 + 400 - 56));
        // a tooltip of 200 x 30 centred under the 24 px cursor box at (500, 500)
        let tip = positioning(&Role::Tooltip { parent: 0, anchor: [488, 488, 24, 24] }, (200, 30)).expect("tooltip");
        assert_eq!(solve(&tip, (0, 0), SCREEN), (400, 512));
        // at the bottom of the screen: above the box
        let low = positioning(&Role::Tooltip { parent: 0, anchor: [488, 1060, 24, 24] }, (200, 30)).expect("tooltip");
        assert_eq!(solve(&low, (0, 0), SCREEN), (400, 1030));
    }

    fn node(id: SurfaceId, parent: Option<SurfaceId>, grab: bool) -> Node {
        Node { id, parent, grab }
    }

    #[test]
    fn an_outside_press_dismisses_the_grabbing_popups_children_first() {
        // main 0, dialog 1, the dialog's time list 2 (grab) with a nested menu 3 (grab), a tooltip 4 of the main window
        let tree = [node(0, None, false), node(1, None, false), node(2, Some(1), true), node(3, Some(2), true), node(4, Some(0), false)];
        assert_eq!(close_order(&tree, &[2]), vec![3, 2], "the nested popup first");
        assert_eq!(close_order(&tree, &[1]), vec![3, 2, 1], "a toplevel takes its popups with it");
        // a press in the dialog (or the main window) closes both grabbing popups, the tooltip stays the app's
        assert_eq!(outside_press(&tree, 1), vec![3, 2]);
        assert_eq!(outside_press(&tree, 0), vec![3, 2]);
        // a press in the list closes only the menu above it; one in the menu closes nothing
        assert_eq!(outside_press(&tree, 2), vec![3]);
        assert!(outside_press(&tree, 3).is_empty());
        // no grabbing popup: nothing
        assert!(outside_press(&tree[..2], 0).is_empty());
    }

    fn popup(id: SurfaceId) -> SurfaceSpec {
        SurfaceSpec { id, role: Role::Popup { parent: 1, anchor: [0, 0, 10, 10], place: Place::Below, grab: true }, title: String::new(), app_id: "light-year" }
    }

    #[test]
    fn a_dismissed_popup_stays_closed_until_the_app_leaves_it_out() {
        let mut dismissed = vec![2];
        // the app still lists it on the turn of the dismissal: not created again
        let mut want = vec![popup(2), popup(5)];
        admit(&mut dismissed, &mut want);
        assert_eq!((dismissed.clone(), want.iter().map(|w| w.id).collect::<Vec<_>>()), (vec![2], vec![5]));
        // the app left it out: forgotten
        let mut want = vec![popup(5)];
        admit(&mut dismissed, &mut want);
        assert!(dismissed.is_empty());
        // opened again later: it is created
        let mut want = vec![popup(2)];
        admit(&mut dismissed, &mut want);
        assert_eq!(want.len(), 1);
    }

    /// REGISTER RU-5: Ctrl+A on the Russian layout reaches the field as Ctrl+A.
    #[test]
    fn ctrl_with_a_cyrillic_letter_is_the_first_layouts_letter() {
        let ctrl = Mods { ctrl: true, ..NO };
        // KEY_A on us,ru: the active Russian layout gives ф, the first layout a
        let evs = key_events(Keysym::Cyrillic_ef, Some("\u{1}"), ctrl);
        assert_eq!(evs, vec![Ev::Key(Key::Char('ф'), ctrl)]);
        assert_eq!(latin_ctrl(evs, Some('a')), vec![Ev::Key(Key::Char('a'), ctrl)]);
        for (sym, phys, want) in [(Keysym::Cyrillic_es, 'c', 'c'), (Keysym::Cyrillic_em, 'v', 'v'), (Keysym::Cyrillic_che, 'x', 'x'), (Keysym::Cyrillic_ya, 'z', 'z')] {
            assert_eq!(latin_ctrl(key_events(sym, None, ctrl), Some(phys)), vec![Ev::Key(Key::Char(want), ctrl)]);
        }
        // typing Cyrillic text is unchanged
        assert_eq!(latin_ctrl(key_events(Keysym::Cyrillic_ef, Some("ф"), NO), Some('a')), vec![Ev::Text("ф".into())]);
        // a Latin layout, a first layout that is not Latin, a key without a first-layout letter: unchanged
        assert_eq!(latin_ctrl(key_events(Keysym::a, None, ctrl), Some('a')), vec![Ev::Key(Key::Char('a'), ctrl)]);
        assert_eq!(latin_ctrl(key_events(Keysym::Cyrillic_ef, None, ctrl), Some('ф')), vec![Ev::Key(Key::Char('ф'), ctrl)]);
        assert_eq!(latin_ctrl(key_events(Keysym::Cyrillic_ef, None, ctrl), None), vec![Ev::Key(Key::Char('ф'), ctrl)]);
        assert_eq!(latin_ctrl(vec![Ev::Key(Key::Escape, ctrl)], Some('a')), vec![Ev::Key(Key::Escape, ctrl)]);
    }

    /// The physical letter of KEY_A in a real us,ru keymap feeds `latin_ctrl` (the path of `push_keys`).
    #[test]
    fn the_keymap_gives_the_latin_letter_of_a_cyrillic_key() {
        let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let km = xkb::Keymap::new_from_names(&ctx, "evdev", "pc105", "us,ru", "", None, xkb::COMPILE_NO_FLAGS).expect("xkeyboard-config");
        let table = phys_table(&km.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1));
        // evdev KEY_A = 30
        let ctrl = Mods { ctrl: true, ..NO };
        assert_eq!(latin_ctrl(key_events(Keysym::Cyrillic_ef, None, ctrl), table.get(&30).copied()), vec![Ev::Key(Key::Char('a'), ctrl)]);
    }
}

#[cfg(test)]
mod clip_tests {
    use super::*;

    fn offer(m: &[&str]) -> Vec<String> {
        m.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_paste_reads_the_first_text_type_the_selection_offers() {
        assert_eq!(paste_mime(&offer(&["image/png", "UTF8_STRING", "text/plain;charset=utf-8"])), Some("text/plain;charset=utf-8"));
        assert_eq!(paste_mime(&offer(&["text/plain", "UTF8_STRING"])), Some("UTF8_STRING"));
        assert_eq!(paste_mime(&offer(&["image/png", "STRING", "TEXT"])), None);
        assert_eq!(paste_mime(&[]), None);
    }

    #[test]
    fn the_pipes_are_read_and_written_as_far_as_they_go_without_waiting() {
        let (mut r, mut w) = std::io::pipe().expect("pipe");
        nonblocking(&r).expect("reader");
        nonblocking(&w).expect("writer");
        // more than a pipe holds (64 KiB on Linux): the writer stops where the pipe is full instead of waiting
        let text = "копія тексту ".repeat(20_000);
        let data = text.as_bytes();
        let (mut at, mut got) = (0, Vec::new());
        assert!(!pump(&mut w, data, &mut at).expect("pump"));
        assert!(at > 0 && at < data.len(), "{at}");
        let mut turns = 0;
        loop {
            // what is there is read; the writer still open is not the end
            assert!(!drain(&mut r, &mut got).expect("drain"));
            if pump(&mut w, data, &mut at).expect("pump") {
                break;
            }
            turns += 1;
            assert!(turns < 1000);
        }
        assert!(!drain(&mut r, &mut got).expect("drain"));
        // the writer closes: the end of the data, the text whole
        drop(w);
        assert!(drain(&mut r, &mut got).expect("the end"));
        assert_eq!(String::from_utf8_lossy(&got), text);
    }

    #[test]
    fn a_reader_that_went_away_ends_the_write() {
        let (r, mut w) = std::io::pipe().expect("pipe");
        nonblocking(&w).expect("writer");
        drop(r);
        let mut at = 0;
        assert!(pump(&mut w, b"text", &mut at).is_err());
    }
}

/// D2: the partial path (`paint_frame`, `Ring`) — what the buffers hold equals a full render, an unchanged frame commits nothing, a
/// buffer reused after being busy gets what it missed.
#[cfg(test)]
mod damage_tests {
    use super::*;
    use super::super::kit::Rgba;

    const THEME: &str = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
    const WIN: (f64, f64) = (240.0, 120.0);
    const DPR: f64 = 2.25;

    /// A fake app: a background and a row of rounded chips; `(hover, sel)` paint one chip in the accent and one in the danger colour.
    fn frame(g: &mut Gui, (hover, sel): (usize, usize)) {
        let pal = g.pal.clone();
        g.fill(Rect::new(0.0, 0.0, WIN.0, WIN.1), 0.0, pal.window);
        for k in 0..6 {
            let r = Rect::new(8.0 + k as f64 * 38.0, 40.0 + (k % 2) as f64 * 0.5, 32.0, 24.0);
            let c: Rgba = if k == hover { pal.accent } else if k == sel { pal.danger } else { pal.raised };
            g.fill(r, 7.0, c);
            g.stroke(r, 7.0, pal.border, 1.0);
        }
    }

    struct Rig {
        ui: Ui,
        pal: Pal,
    }

    fn rig() -> Rig {
        let env = |k: &str| std::env::var(k).ok();
        let session = crate::data::sessionconfig::SessionConfig::read(&env);
        Rig { ui: Ui::load(&env, THEME, &session).expect("ui"), pal: Pal::from_theme(THEME) }
    }

    fn px() -> (u32, u32) {
        ((WIN.0 * DPR).ceil() as u32, (WIN.1 * DPR).ceil() as u32)
    }

    /// One frame of the partial path, as `Win::draw_damage` runs it.
    fn partial(rig: &mut Rig, pm: &mut Pixmap, scratch: &mut Option<Pixmap>, gst: &mut GuiState, forget: bool, hover: (usize, usize)) -> Vec<DevRect> {
        let (w, h) = px();
        let now = Instant::now();
        let (ui, pal) = (&mut rig.ui, &rig.pal);
        paint_frame(pm, scratch, gst, forget, |pm, gst, mode| {
            let mut g = Gui::new(ui, pm, gst, pal, Pass { dpr: DPR, ev: None, mods: Mods::default(), paint: true });
            g.now = now;
            g.set_window(w, h);
            g.set_mode(mode);
            frame(&mut g, hover);
            g.finish();
        })
    }

    /// What the buffer of a full render of `hover` holds (wl_shm ARGB8888).
    fn full_bytes(rig: &mut Rig, hover: (usize, usize)) -> Vec<u8> {
        let (w, h) = px();
        let mut pm = Pixmap::new(w, h).expect("pm");
        let mut gst = GuiState::default();
        let mut g = Gui::new(&mut rig.ui, &mut pm, &mut gst, &rig.pal, Pass { dpr: DPR, ev: None, mods: Mods::default(), paint: true });
        frame(&mut g, hover);
        g.finish();
        let mut out = vec![0; pm.data().len()];
        write_argb(pm.data(), &mut out);
        out
    }

    /// Buffers as a compositor holds them: `busy` = attached and not released.
    #[derive(Default)]
    struct Fake {
        bufs: Vec<Vec<u8>>,
        busy: Vec<bool>,
    }

    impl Canvas for Fake {
        type Buf = usize;
        fn create(&mut self, w: u32, h: u32) -> Option<usize> {
            // garbage, so that a byte the ring forgot to copy shows
            self.bufs.push(vec![0x5A; w as usize * h as usize * 4]);
            self.busy.push(false);
            Some(self.bufs.len() - 1)
        }
        fn bytes(&mut self, b: &usize) -> Option<&mut [u8]> {
            (!self.busy[*b]).then(|| self.bufs[*b].as_mut_slice())
        }
    }

    /// `present` and the commit: the buffer is held from now on.
    fn show(ring: &mut Ring<usize>, fake: &mut Fake, pm: &Pixmap) -> Result<(usize, Vec<DevRect>), NoBuffer> {
        let (i, damage) = ring.present(fake, pm)?;
        fake.busy[*ring.buffer(i)] = true;
        Ok((i, damage))
    }

    fn covers(rects: &[DevRect], r: &DevRect) -> bool {
        (r.y0..r.y1).all(|y| (r.x0..r.x1).all(|x| rects.iter().any(|d| d.x0 <= x && x < d.x1 && d.y0 <= y && y < d.y1)))
    }

    #[test]
    fn the_partial_path_shows_what_a_full_render_shows() {
        let mut rig = rig();
        let (w, h) = px();
        let whole = DevRect { x0: 0, y0: 0, x1: w as i32, y1: h as i32 };
        let mut pm = Pixmap::new(w, h).expect("pm");
        let (mut scratch, mut gst, mut ring, mut fake) = (None, GuiState::default(), Ring::new(), Fake::default());

        // the first frame is whole, into a new buffer
        let d = partial(&mut rig, &mut pm, &mut scratch, &mut gst, true, (99, 99));
        assert_eq!(d, vec![whole]);
        ring.damage(&d, (w, h));
        let (a, told) = show(&mut ring, &mut fake, &pm).expect("buffer");
        assert_eq!((a, told), (0, vec![whole]));
        assert!(fake.bufs[0] == full_bytes(&mut rig, (99, 99)));

        // one chip changes: a small damage, drawn only there, into a second buffer (the first is held) that lacks everything
        let d1 = partial(&mut rig, &mut pm, &mut scratch, &mut gst, false, (2, 99));
        assert!(!d1.is_empty() && d1.iter().map(DevRect::area).sum::<i64>() < whole.area() / 4, "{d1:?}");
        ring.damage(&d1, (w, h));
        let (b, told) = show(&mut ring, &mut fake, &pm).expect("buffer");
        assert_eq!(b, 1);
        assert_eq!(told, d1, "the compositor hears only this frame's damage");
        assert!(fake.bufs[1] == full_bytes(&mut rig, (2, 99)), "a new buffer gets the whole picture");

        // the first buffer is released and reused: it missed frame 2 and gets it with frame 3
        fake.busy[0] = false;
        let d2 = partial(&mut rig, &mut pm, &mut scratch, &mut gst, false, (2, 4));
        assert!(d1.iter().any(|r| !covers(&d2, r)), "frame 3's damage {d2:?} must not hold frame 2's {d1:?}, or the reuse proves nothing");
        ring.damage(&d2, (w, h));
        let (c, told) = show(&mut ring, &mut fake, &pm).expect("buffer");
        assert_eq!((c, &told), (0, &d2));
        assert!(fake.bufs[0] == full_bytes(&mut rig, (2, 4)), "the reused buffer holds frame 3 whole");

        // nothing changes: no pass after the record, no damage, nothing to commit
        let d3 = partial(&mut rig, &mut pm, &mut scratch, &mut gst, false, (2, 4));
        assert!(d3.is_empty());
        ring.damage(&d3, (w, h));
        assert!(!ring.waiting(), "an unchanged frame commits nothing");
    }

    #[test]
    fn a_frame_waits_while_every_buffer_is_busy_and_keeps_its_damage() {
        let mut rig = rig();
        let (w, h) = px();
        let mut pm = Pixmap::new(w, h).expect("pm");
        let (mut scratch, mut gst, mut ring, mut fake) = (None, GuiState::default(), Ring::new(), Fake::default());
        let mut frames = Vec::new();
        for (k, hover) in [(99, 99), (0, 99), (1, 99)].into_iter().enumerate() {
            let d = partial(&mut rig, &mut pm, &mut scratch, &mut gst, k == 0, hover);
            ring.damage(&d, (w, h));
            frames.push(show(&mut ring, &mut fake, &pm).expect("buffer").0);
        }
        assert_eq!(frames, vec![0, 1, 2], "three buffers, each held");
        // every buffer is held and the ring is full: two frames wait, their damage adds up
        let d4 = partial(&mut rig, &mut pm, &mut scratch, &mut gst, false, (3, 99));
        ring.damage(&d4, (w, h));
        assert_eq!(show(&mut ring, &mut fake, &pm).unwrap_err(), NoBuffer::Busy);
        let d5 = partial(&mut rig, &mut pm, &mut scratch, &mut gst, false, (5, 99));
        ring.damage(&d5, (w, h));
        assert!(ring.waiting());
        assert_eq!(fake.bufs.len(), 3, "no fourth buffer");
        // a release: the waiting frame goes out into that buffer, whole, with both frames' damage told
        fake.busy[1] = false;
        let (i, told) = show(&mut ring, &mut fake, &pm).expect("buffer");
        assert_eq!(i, 1);
        assert!(d4.iter().chain(&d5).all(|r| covers(&told, r)), "told {told:?}, frames {d4:?} {d5:?}");
        assert!(fake.bufs[1] == full_bytes(&mut rig, (5, 99)));
        assert!(!ring.waiting());
        // a new size drops the buffers: the next is new and whole
        ring.damage(&[DevRect { x0: 0, y0: 0, x1: 10, y1: 10 }], (w + 1, h));
        assert!(ring.slots.is_empty());
    }

    #[test]
    fn arrears_past_the_limit_become_one_rectangle_cut_to_the_picture() {
        let mut list = Vec::new();
        let r = |x: i32| DevRect { x0: x, y0: 0, x1: x + 2, y1: 2 };
        add_rects(&mut list, &[DevRect { x0: -4, y0: -4, x1: 3, y1: 3 }], (100, 50));
        assert_eq!(list, vec![DevRect { x0: 0, y0: 0, x1: 3, y1: 3 }]);
        add_rects(&mut list, &(1..=STALE_MAX as i32).map(|k| r(k * 10)).collect::<Vec<_>>(), (100, 50));
        assert_eq!(list, vec![DevRect { x0: 0, y0: 0, x1: 82, y1: 3 }]);
    }
}
