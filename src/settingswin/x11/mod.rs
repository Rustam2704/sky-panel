//! The kit's X11 runner: the surfaces of one window process as X windows on their own connection (`x11rb`, the protocol in pure
//! Rust), each with the Sky renderer's pixmap shown through MIT-SHM (core `PutImage` where the server has no shared memory with
//! this process). [`run_app`] runs the same [`App`] as `wl::run_app`, so a client picks the runner at start and nothing else:
//! - a toplevel is a normal window (`WM_CLASS` = the app id twice, `_NET_WM_NAME`, `WM_DELETE_WINDOW`, `WM_NORMAL_HINTS` with the
//!   app's minimum, `_NET_WM_PID`); one with a parent is a dialog (`WM_TRANSIENT_FOR`, `_NET_WM_WINDOW_TYPE_DIALOG`: i3 floats it);
//! - a popup is an override-redirect window placed by the kit's anchor rules on the RandR monitor of its anchor, with a pointer and
//!   keyboard grab when it grabs: a press outside the app's windows or an Escape its pass leaves alone dismisses it
//!   ([`App::popup_done`]); a tooltip is one without input (an empty SHAPE input region) and never has the focus;
//! - keys go through xkbcommon with the keymap of the server's `_XKB_RULES_NAMES` and the group and modifiers of each event, so
//!   the kit gets the same keysyms, text and first-layout letters (`Gui::phys`) as from a Wayland compositor's keymap;
//! - the scale is `SKY_SCALE`, else the session's `Xft/DPI` (XSETTINGS), else the `Xft.dpi` resource, / 96 (144 dpi = 1.5);
//! - presenting an existing window ([`App::activation`]) is `_NET_ACTIVE_WINDOW` with source 2 (a pager: i3 switches to it);
//! - the clipboard is the `CLIPBOARD` selection (`clip.rs`).
//!
//! `SKY_X11_TRACE=1` prints every X event the runner reads to stderr (pointer events with their window and position).
//!
//! The loop sleeps until the X connection, a worker's [`Waker`], the app's one deadline or a signal wakes it; nothing is polled.
//! Every event read is applied in a logic pass (a run of pointer moves on one window is one move, as on Wayland), then the windows
//! that changed are painted once; a window whose last picture the server has not taken yet (`ShmCompletion`) waits for it.

mod clip;
pub mod logic;

use std::collections::HashMap;
use std::error::Error;
use std::fs::File;
use std::os::fd::AsFd;
use std::rc::Rc;
use std::time::Instant;

use calloop::generic::Generic;
use calloop::signals::{Signal, Signals};
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, Interest, LoopHandle, Mode, PostAction, RegistrationToken};
use tiny_skia::Pixmap;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::shm::{self, ConnectionExt as _};
use x11rb::protocol::xkb as xkb_proto;
use x11rb::protocol::xkb::ConnectionExt as _;
use x11rb::protocol::xproto::{
    self, AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, CreateGCAux,
    CreateWindowAux, EventMask, GrabMode, GrabStatus, ImageFormat, ImageOrder, NotifyDetail, NotifyMode, PropMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use xkbcommon::xkb;

use super::cursor::Cursor;
use super::geom::Rect;
use super::input::{Ev, Key, Mods};
use super::kit::{Gui, GuiState, Pal, Pass};
use super::runner::{Node, Queued, admit, app_key_events, close_order, enqueue, latin_ctrl, outside_press, phys_table, surface_diff, theme_text, timer_change};
use super::surface::{App, Content, ContentApp, Role, SurfaceId, SurfaceSpec, Waker};
use super::textedit::Clip;
use super::ui::Ui;
use crate::log;
use logic::{Strut, monitor_at, popup_origin, press_events, release_event, rmlvo, scale_choice, size_hints, to_logical, to_px, wm_class, work_area, xsettings_dpi};

x11rb::atom_manager! {
    /// The atoms the runner names.
    pub Atoms: AtomsCookie {
        WM_PROTOCOLS,
        WM_DELETE_WINDOW,
        WM_CLIENT_MACHINE,
        UTF8_STRING,
        _NET_WM_NAME,
        _NET_WM_PID,
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_NORMAL,
        _NET_WM_WINDOW_TYPE_DIALOG,
        _NET_WM_WINDOW_TYPE_POPUP_MENU,
        _NET_WM_WINDOW_TYPE_DROPDOWN_MENU,
        _NET_WM_WINDOW_TYPE_TOOLTIP,
        _NET_ACTIVE_WINDOW,
        _NET_WORKAREA,
        _NET_CURRENT_DESKTOP,
        _NET_FRAME_EXTENTS,
        _NET_REQUEST_FRAME_EXTENTS,
        _NET_WM_STRUT,
        _NET_WM_STRUT_PARTIAL,
        _XKB_RULES_NAMES,
        _XSETTINGS_SETTINGS,
        CLIPBOARD,
        TARGETS,
        INCR,
        SKY_CLIP,
        TEXT_PLAIN_UTF8: b"text/plain;charset=utf-8",
        TEXT_PLAIN_UTF8_UPPER: b"text/plain;charset=UTF-8",
    }
}

/// What a live surface is to the window manager.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// a toplevel; `parent` = the toplevel last sent as its `WM_TRANSIENT_FOR`
    Top { parent: Option<SurfaceId> },
    /// an override-redirect popup of `parent` (a tooltip: no grab, no input)
    Pop { parent: SurfaceId, grab: bool, tooltip: bool },
}

/// A MIT-SHM segment the server reads a window's picture from.
struct Segment {
    seg: shm::Seg,
    addr: *mut u8,
    len: usize,
}

/// One live surface: its window, picture, kit state.
struct Surf {
    id: SurfaceId,
    win: xproto::Window,
    gc: xproto::Gcontext,
    kind: Kind,
    title: String,
    /// mapped and not unmapped since: drawn into
    mapped: bool,
    /// logical size and device size
    size: (u32, u32),
    px: (u32, u32),
    /// the picture is to be painted again / only shown again (an `Expose`)
    dirty: bool,
    expose: bool,
    /// Sequence and deadline of the MIT-SHM request awaiting `ShmCompletion`.
    put: Option<(u16, Instant)>,
    drawn: bool,
    /// to be activated once on screen
    activate: bool,
    gst: GuiState,
    pm: Pixmap,
    min_sent: Option<(u32, u32)>,
    cursor_sent: Cursor,
    segment: Option<Segment>,
}

/// The runner's state.
pub(super) struct X {
    conn: Rc<RustConnection>,
    atoms: Atoms,
    root: xproto::Window,
    root_size: (u32, u32),
    depth: u8,
    visual: xproto::Visualid,
    msb: bool,
    scale: f64,
    /// MIT-SHM is used (the server attached a segment of this process)
    shm: bool,
    shape: bool,
    background: u32,
    surfs: Vec<Surf>,
    /// the toplevel with the X input focus, and the grabbing popup the pointer and keyboard are grabbed for
    x_focus: Option<SurfaceId>,
    grabbed: Option<SurfaceId>,
    /// the last event time (`CurrentTime` before the first)
    time: xproto::Timestamp,
    mods: Mods,
    xkb_ctx: xkb::Context,
    xkb_state: Option<xkb::State>,
    phys: HashMap<u32, char>,
    cursors: HashMap<Cursor, xproto::Cursor>,
    cursor_handle: Option<x11rb::cursor::Handle>,
    dismissed: Vec<SurfaceId>,
    events: Vec<Queued>,
    /// the clipboard: the unmapped window that owns the selection and receives pastes, the text copied, the paste under way
    clip_win: xproto::Window,
    copied: Option<Rc<[u8]>>,
    pasting: Option<clip::Paste>,
    ui: Ui,
    pal: Pal,
    app: Box<dyn App>,
    log_name: &'static str,
    exit: bool,
    loop_handle: LoopHandle<'static, X>,
    timer: Option<(Instant, RegistrationToken)>,
    fired: Option<Instant>,
    /// the window manager's frame around a toplevel ([`X::frame_extents`])
    extents: Option<[u32; 4]>,
    /// `SKY_X11_TRACE` is set: every X event is printed to stderr
    trace: bool,
}

/// Runs the window `make` builds until it is closed, as `wl::run` does on Wayland.
pub fn run(make: impl FnOnce(Waker) -> Box<dyn Content>) -> Result<i32, Box<dyn Error>> {
    run_app(|wake| {
        let content = make(wake);
        let spec = content.spec();
        Box::new(ContentApp { content, spec })
    })
}

/// The DPI of the session: XSETTINGS `Xft/DPI` (the selection `_XSETTINGS_S<screen>`'s owner), then the `Xft.dpi` resource.
fn session_dpi(conn: &RustConnection, atoms: &Atoms, screen: usize) -> (Option<f64>, Option<f64>) {
    let xsettings = (|| {
        let sel = conn.intern_atom(true, format!("_XSETTINGS_S{screen}").as_bytes()).ok()?.reply().ok()?.atom;
        if sel == x11rb::NONE {
            return None;
        }
        let owner = conn.get_selection_owner(sel).ok()?.reply().ok()?.owner;
        if owner == x11rb::NONE {
            return None;
        }
        let p = conn.get_property(false, owner, atoms._XSETTINGS_SETTINGS, atoms._XSETTINGS_SETTINGS, 0, 1 << 16).ok()?.reply().ok()?;
        xsettings_dpi(&p.value)
    })();
    let xft = x11rb::resource_manager::new_from_default(conn).ok().and_then(|db| db.get_value::<f64>("Xft.dpi", "").ok().flatten());
    (xsettings, xft)
}

/// Runs the app `make` builds on the X display of `DISPLAY` until its exit code is set or a signal comes; returns the exit code (0
/// after a signal). Errors are those of starting (no X server, an unsupported visual, no font).
pub fn run_app(make: impl FnOnce(Waker) -> Box<dyn App>) -> Result<i32, Box<dyn Error>> {
    let theme = theme_text();
    let env = |k: &str| std::env::var(k).ok();
    let session = crate::data::sessionconfig::SessionConfig::read(&env);
    let ui = Ui::load(&env, &theme, &session).ok_or("no usable font or theme.json for the window")?;

    let mut event_loop: EventLoop<X> = EventLoop::try_new()?;
    let handle = event_loop.handle();
    let (ping, ping_source) = calloop::ping::make_ping()?;
    handle
        .insert_source(ping_source, |_, _, x: &mut X| {
            x.app.woken();
            x.dirty_all();
        })
        .map_err(|e| format!("ping source: {e}"))?;
    let app = make(std::sync::Arc::new(move || ping.ping()));
    let pal = app.palette(&theme);
    let log_name = app.log_name();

    let (conn, screen_num) = x11rb::connect(None)?;
    let conn = Rc::new(conn);
    let mut grab_guard = GrabGuard { conn: Rc::clone(&conn), released: false };
    let atoms = Atoms::new(&conn)?.reply()?;
    let setup = conn.setup();
    let screen = setup.roots.get(screen_num).ok_or("no such X screen")?;
    let (root, depth, visual) = (screen.root, screen.root_depth, screen.root_visual);
    let root_size = (u32::from(screen.width_in_pixels), u32::from(screen.height_in_pixels));
    let bpp = setup.pixmap_formats.iter().find(|f| f.depth == depth).map(|f| f.bits_per_pixel);
    let vis = screen.allowed_depths.iter().flat_map(|d| d.visuals.iter()).find(|v| v.visual_id == visual);
    let true_colour = vis.is_some_and(|v| v.red_mask == 0xff_0000 && v.green_mask == 0xff00 && v.blue_mask == 0xff);
    if !(matches!(depth, 24 | 32) && bpp == Some(32) && true_colour) {
        return Err(format!("unsupported X visual: depth {depth}, {bpp:?} bits per pixel, not 8-bit RGB").into());
    }
    let msb = setup.image_byte_order == ImageOrder::MSB_FIRST;
    let (xsettings, xft) = session_dpi(&conn, &atoms, screen_num);
    let scale = scale_choice(env("SKY_SCALE").as_deref(), xsettings, xft);
    let shm = env("SKY_X11_SHM").as_deref() != Some("0") && conn.shm_query_version().ok().and_then(|c| c.reply().ok()).is_some();
    let shape = conn.shape_query_version().ok().and_then(|c| c.reply().ok()).is_some();
    if !shape {
        log::warn(&format!("{log_name}-x11"), &[("error", "SHAPE unavailable; tooltips disabled")]);
    }
    // the group of every key event (state bits 13-14) is the XKB one only for a client that uses the extension
    match conn.xkb_use_extension(1, 0).map_err(|e| e.to_string()).and_then(|c| c.reply().map_err(|e| e.to_string())) {
        Ok(reply) if reply.supported => {
            let core = xkb_proto::DeviceSpec::from(u16::from(xkb_proto::ID::USE_CORE_KBD));
            let events = xkb_proto::EventType::NEW_KEYBOARD_NOTIFY | xkb_proto::EventType::MAP_NOTIFY;
            if let Err(e) = conn.xkb_select_events(core, 0u16.into(), events, 0u16.into(), 0u16.into(), &xkb_proto::SelectEventsAux::default()) {
                log::warn(&format!("{log_name}-keyboard"), &[("error", &format!("XKB select: {e}"))]);
            }
        }
        Ok(_) => log::warn(&format!("{log_name}-keyboard"), &[("error", "XKB unsupported")]),
        Err(e) => log::warn(&format!("{log_name}-keyboard"), &[("error", &format!("XKB: {e}"))]),
    }
    // the keymap follows setxkbmap (the root's `_XKB_RULES_NAMES`)
    conn.change_window_attributes(root, &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE))?;
    let clip_win = conn.generate_id()?;
    let attrs = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE).override_redirect(1);
    conn.create_window(0, clip_win, root, -10, -10, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &attrs)?;
    let resources = x11rb::resource_manager::new_from_default(&conn).ok();
    let cursor_handle = resources.as_ref().and_then(|db| x11rb::cursor::Handle::new(&conn, screen_num, db).ok()).and_then(|c| c.reply().ok());
    let background = u32::from_be_bytes([0, pal.window[0], pal.window[1], pal.window[2]]);

    let fd = File::from(rustix::io::dup(conn.stream().as_fd())?);
    handle
        .insert_source(Generic::new(fd, Interest::READ, Mode::Level), |_, _, _: &mut X| Ok(PostAction::Continue))
        .map_err(|e| format!("X source: {e}"))?;
    let signals = Signals::new(&[Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP]).map_err(|e| format!("signals: {e}"))?;
    handle.insert_source(signals, |_, _, x: &mut X| x.exit = true).map_err(|e| format!("signal source: {e}"))?;

    let mut x = X {
        conn,
        atoms,
        root,
        root_size,
        depth,
        visual,
        msb,
        scale,
        shm,
        shape,
        background,
        surfs: Vec::new(),
        x_focus: None,
        grabbed: None,
        time: x11rb::CURRENT_TIME,
        mods: Mods::default(),
        xkb_ctx: xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
        xkb_state: None,
        phys: HashMap::new(),
        cursors: HashMap::new(),
        cursor_handle,
        dismissed: Vec::new(),
        events: Vec::new(),
        clip_win,
        copied: None,
        pasting: None,
        ui,
        pal,
        app,
        log_name,
        exit: false,
        loop_handle: handle,
        timer: None,
        fired: None,
        extents: None,
        trace: trace_enabled(env("SKY_X11_TRACE").as_deref()),
    };
    x.load_keymap();
    log::info(&format!("{log_name}-x11"), &[("scale", &scale.to_string()), ("shm", if shm { "yes" } else { "no" })]);
    x.reconcile();

    // Every way out of the loop goes through `shutdown`, as in `wl::run_app`.
    let mut ended: Result<(), Box<dyn Error>> = Ok(());
    while !x.exit {
        // apply what is read, paint, and read again what the round trips of that brought in, until nothing is left unread:
        // only then may the loop sleep on the socket
        loop {
            if let Err(e) = x.pump() {
                ended = Err(e);
                x.exit = true;
                break;
            }
            x.process();
            if x.exit || !x.has_buffered() {
                break;
            }
        }
        if x.exit {
            break;
        }
        if let Err(e) = x.conn.flush() {
            ended = Err(e.into());
            break;
        }
        if let Err(e) = event_loop.dispatch(None, &mut x) {
            ended = Err(e.into());
            break;
        }
    }
    grab_guard.release();
    x.app.shutdown();
    for s in std::mem::take(&mut x.surfs) {
        x.release(s);
    }
    let _ = x.conn.flush();
    log::info(&format!("{}-closed", x.log_name), &[]);
    ended.map(|()| x.app.exit_code().unwrap_or(0))
}

/// The kit's modifiers of an X event state.
fn mods_of(state: u16) -> Mods {
    Mods { shift: state & 1 != 0, ctrl: state & 4 != 0, alt: state & 8 != 0 }
}

/// Releases both server grabs on normal exit, early returns and panic unwind.
struct GrabGuard {
    conn: Rc<RustConnection>,
    released: bool,
}

impl GrabGuard {
    fn release(&mut self) {
        if !self.released {
            let _ = self.conn.ungrab_pointer(x11rb::CURRENT_TIME);
            let _ = self.conn.ungrab_keyboard(x11rb::CURRENT_TIME);
            let _ = self.conn.flush();
            self.released = true;
        }
    }
}

impl Drop for GrabGuard {
    fn drop(&mut self) {
        self.release();
    }
}

fn trace_enabled(value: Option<&str>) -> bool {
    value.is_some_and(|v| !v.is_empty() && v != "0")
}

fn put_matches(pending: Option<(u16, Instant)>, sequence: u16) -> bool {
    pending.is_some_and(|(seq, _)| seq == sequence)
}

impl Drop for Segment {
    fn drop(&mut self) {
        // SAFETY: `addr` is the address `shmat` returned for this segment and nothing else holds it
        unsafe {
            libc::shmdt(self.addr.cast());
        }
    }
}

impl X {
    fn index(&self, id: SurfaceId) -> Option<usize> {
        self.surfs.iter().position(|s| s.id == id)
    }

    fn by_win(&self, win: xproto::Window) -> Option<usize> {
        self.surfs.iter().position(|s| s.win == win)
    }

    fn tree(&self) -> Vec<Node> {
        self.surfs
            .iter()
            .map(|s| match s.kind {
                Kind::Top { .. } => Node { id: s.id, parent: None, grab: false },
                Kind::Pop { parent, grab, .. } => Node { id: s.id, parent: Some(parent), grab },
            })
            .collect()
    }

    fn dirty_all(&mut self) {
        for s in &mut self.surfs {
            s.dirty = true;
        }
    }

    fn push(&mut self, id: SurfaceId, ev: Ev) {
        enqueue(&mut self.events, Queued { id, ev, phys: None });
    }

    fn warn(&self, what: &str, error: &str) {
        log::warn(&format!("{}-{what}", self.log_name), &[("error", error)]);
    }

    fn fallback_from_shm(&mut self, reason: &str) {
        self.warn("shm", reason);
        self.shm = false;
        for s in &mut self.surfs {
            if s.put.take().is_some() {
                s.dirty = true;
            }
        }
    }

    /// Whether the connection holds events read but not handled yet (a reply's round trip reads the events before it).
    fn has_buffered(&mut self) -> bool {
        match self.conn.poll_for_event() {
            Ok(Some(ev)) => {
                self.handle(ev);
                true
            }
            _ => false,
        }
    }

    /// Handles a bounded batch, then gives the app a pass. The outer loop checks x11rb's buffered events before sleeping.
    fn pump(&mut self) -> Result<(), Box<dyn Error>> {
        for _ in 0..256 {
            let Some(ev) = self.conn.poll_for_event()? else { break };
            self.handle(ev);
        }
        Ok(())
    }

    // ------------------------------------------------------------------------------------------------------------------------------
    // keyboard

    /// The keymap of the server's rules, model, layouts, variants and options (`_XKB_RULES_NAMES`, what setxkbmap sets), and the
    /// first layout's letters of it ([`phys_table`]). Without the property: evdev, pc105, us.
    fn load_keymap(&mut self) {
        let names = self
            .conn
            .get_property(false, self.root, self.atoms._XKB_RULES_NAMES, AtomEnum::STRING, 0, 1024)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.value)
            .unwrap_or_default();
        let [rules, model, layout, variant, options] = rmlvo(&names);
        let options = (!options.is_empty()).then_some(options);
        match xkb::Keymap::new_from_names(&self.xkb_ctx, &rules, &model, &layout, &variant, options, xkb::COMPILE_NO_FLAGS) {
            Some(km) => {
                self.phys = phys_table(&km.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1));
                self.xkb_state = Some(xkb::State::new(&km));
            }
            None => self.warn("keyboard", &format!("no keymap for {rules}/{model}/{layout}/{variant}")),
        }
    }

    /// The surface keys go to: the newest grabbing popup (it has the keyboard grab), else the focused toplevel.
    fn key_target(&self) -> Option<SurfaceId> {
        self.grabbed.or(self.x_focus)
    }

    fn key_press(&mut self, e: &xproto::KeyPressEvent) {
        self.time = e.time;
        let state = u16::from(e.state);
        self.mods = mods_of(state);
        let Some(id) = self.key_target() else { return };
        let Some(st) = self.xkb_state.as_mut() else { return };
        // the modifiers and the group of this very event (bits 13-14: the XKB group)
        st.update_mask(u32::from(state & 0xff), 0, 0, 0, 0, u32::from((state >> 13) & 3));
        let code = xkb::Keycode::new(u32::from(e.detail));
        let sym = st.key_get_one_sym(code);
        let text = st.key_get_utf8(code);
        let phys = self.phys.get(&u32::from(e.detail).wrapping_sub(8)).copied();
        let evs = latin_ctrl(app_key_events(sym, (!text.is_empty()).then_some(text.as_str()), self.mods), phys);
        self.events.extend(evs.into_iter().map(|ev| Queued { id, ev, phys }));
    }

    // ------------------------------------------------------------------------------------------------------------------------------
    // events

    fn handle(&mut self, ev: Event) {
        if self.trace {
            match &ev {
                Event::ButtonPress(e) | Event::ButtonRelease(e) => {
                    eprintln!("x11 event button {} {} win 0x{:x} at {},{} root {},{}", e.response_type, e.detail, e.event, e.event_x, e.event_y, e.root_x, e.root_y);
                }
                Event::MotionNotify(e) => eprintln!("x11 event motion win 0x{:x} at {},{}", e.event, e.event_x, e.event_y),
                other => eprintln!("x11 event {other:?}"),
            }
        }
        match ev {
            Event::Expose(e) if e.count == 0 => {
                if let Some(i) = self.by_win(e.window) {
                    self.surfs[i].expose = true;
                }
            }
            Event::ConfigureNotify(e) => {
                if let Some(i) = self.by_win(e.window)
                    && matches!(self.surfs[i].kind, Kind::Top { .. })
                {
                    let px = (u32::from(e.width).max(1), u32::from(e.height).max(1));
                    let s = &mut self.surfs[i];
                    if px != s.px {
                        s.px = px;
                        s.size = (to_logical(px.0, self.scale), to_logical(px.1, self.scale));
                        s.dirty = true;
                    }
                }
            }
            Event::MapNotify(e) => {
                if let Some(i) = self.by_win(e.window) {
                    self.surfs[i].mapped = true;
                    self.surfs[i].dirty = true;
                }
            }
            Event::UnmapNotify(e) => {
                if let Some(i) = self.by_win(e.window) {
                    self.surfs[i].mapped = false;
                }
            }
            Event::ClientMessage(e) => {
                let data = e.data.as_data32();
                if e.type_ == self.atoms.WM_PROTOCOLS
                    && data[0] == self.atoms.WM_DELETE_WINDOW
                    && let Some(i) = self.by_win(e.window)
                {
                    let id = self.surfs[i].id;
                    self.app.request_close(id);
                    if self.app.exit_code().is_some() {
                        self.exit = true;
                    }
                    self.surfs[i].dirty = true;
                }
            }
            Event::FocusIn(e) => {
                if matches!(e.mode, NotifyMode::GRAB | NotifyMode::UNGRAB) || e.detail == NotifyDetail::POINTER {
                    return;
                }
                if let Some(i) = self.by_win(e.event)
                    && matches!(self.surfs[i].kind, Kind::Top { .. })
                {
                    let id = self.surfs[i].id;
                    self.x_focus = Some(id);
                    if self.grabbed.is_none() {
                        self.push(id, Ev::FocusIn);
                    }
                }
            }
            Event::FocusOut(e) => {
                if matches!(e.mode, NotifyMode::GRAB | NotifyMode::UNGRAB) || matches!(e.detail, NotifyDetail::POINTER | NotifyDetail::INFERIOR) {
                    return;
                }
                if let Some(i) = self.by_win(e.event) {
                    let id = self.surfs[i].id;
                    if self.x_focus == Some(id) {
                        self.x_focus = None;
                        self.mods = Mods::default();
                        if self.grabbed.is_none() {
                            self.app.focus_out(id);
                        }
                    }
                    self.surfs[i].dirty = true;
                }
            }
            Event::KeyPress(e) => self.key_press(&e),
            Event::KeyRelease(e) => {
                self.time = e.time;
                self.mods = mods_of(u16::from(e.state));
            }
            Event::ButtonPress(e) => {
                self.time = e.time;
                self.mods = mods_of(u16::from(e.state));
                self.button_press(e.event, e.detail, (e.event_x, e.event_y));
            }
            Event::ButtonRelease(e) => {
                self.time = e.time;
                self.mods = mods_of(u16::from(e.state));
                if let Some(i) = self.by_win(e.event) {
                    let (x, y) = self.logical(e.event_x, e.event_y);
                    if let Some(ev) = release_event(e.detail, x, y) {
                        let id = self.surfs[i].id;
                        self.push(id, ev);
                    }
                }
            }
            Event::MotionNotify(e) => {
                self.mods = mods_of(u16::from(e.state));
                if let Some(i) = self.by_win(e.event) {
                    let (x, y) = self.logical(e.event_x, e.event_y);
                    let id = self.surfs[i].id;
                    self.push(id, Ev::Move(x, y));
                }
            }
            Event::EnterNotify(e) => {
                if e.mode == NotifyMode::NORMAL
                    && let Some(i) = self.by_win(e.event)
                {
                    let (x, y) = self.logical(e.event_x, e.event_y);
                    let id = self.surfs[i].id;
                    self.push(id, Ev::Move(x, y));
                }
            }
            Event::LeaveNotify(e) => {
                if e.mode == NotifyMode::NORMAL
                    && e.detail != NotifyDetail::INFERIOR
                    && let Some(i) = self.by_win(e.event)
                {
                    let id = self.surfs[i].id;
                    self.push(id, Ev::Leave);
                }
            }
            Event::PropertyNotify(e) => {
                if e.window == self.root && e.atom == self.atoms._XKB_RULES_NAMES {
                    self.load_keymap();
                } else {
                    self.clip_property(&e);
                }
            }
            Event::MappingNotify(e) if e.request == xproto::Mapping::KEYBOARD => self.load_keymap(),
            Event::XkbNewKeyboardNotify(_) | Event::XkbMapNotify(_) => self.load_keymap(),
            Event::SelectionRequest(e) => self.selection_request(&e),
            Event::SelectionNotify(e) => self.selection_notify(&e),
            Event::SelectionClear(e) => self.selection_clear(&e),
            Event::ShmCompletion(e) => {
                if let Some(i) = self.by_win(e.drawable)
                    && put_matches(self.surfs[i].put, e.sequence)
                {
                    self.surfs[i].put = None;
                }
            }
            Event::Error(e) => {
                if self.surfs.iter().any(|s| put_matches(s.put, e.sequence)) {
                    self.fallback_from_shm("ShmPutImage failed");
                }
                self.warn("x11", &format!("{:?} (request {}.{})", e.error_kind, e.major_opcode, e.minor_opcode));
            }
            _ => {}
        }
    }

    fn logical(&self, x: i16, y: i16) -> (f64, f64) {
        (f64::from(x) / self.scale, f64::from(y) / self.scale)
    }

    /// A press on window `win`. While a popup grabs, a press outside every window of the app comes to the grabbing popup outside
    /// its rectangle: it dismisses every grabbing popup and is eaten. A press on one of the app's windows dismisses the grabbing
    /// popups it is outside of (`outside_press`, as `wl.rs`) and is eaten when it did.
    fn button_press(&mut self, win: xproto::Window, button: u8, at: (i16, i16)) {
        let Some(i) = self.by_win(win) else { return };
        let id = self.surfs[i].id;
        let (px, py) = (i32::from(at.0), i32::from(at.1));
        let outside_all = matches!(self.surfs[i].kind, Kind::Pop { grab: true, .. })
            && (px < 0 || py < 0 || px >= self.surfs[i].px.0 as i32 || py >= self.surfs[i].px.1 as i32);
        if outside_all {
            let tree = self.tree();
            let roots: Vec<SurfaceId> = tree.iter().filter(|n| n.grab).map(|n| n.id).collect();
            let order = close_order(&tree, &roots);
            self.destroy(&order, &[]);
            return;
        }
        let order = outside_press(&self.tree(), id);
        let (x, y) = self.logical(at.0, at.1);
        if !order.is_empty() {
            self.destroy(&order, &[]);
            self.push(id, Ev::Move(x, y));
            return;
        }
        for ev in press_events(button, x, y) {
            self.push(id, ev);
        }
    }

    // ------------------------------------------------------------------------------------------------------------------------------
    // surfaces

    /// Brings the windows to [`App::surfaces`] and the timer to [`App::deadline`].
    fn reconcile(&mut self) {
        let mut want = self.app.surfaces();
        admit(&mut self.dismissed, &mut want);
        let diff = {
            let have: Vec<(SurfaceId, &str)> = self.surfs.iter().map(|s| (s.id, s.title.as_str())).collect();
            surface_diff(&have, &want)
        };
        if !diff.destroy.is_empty() {
            let order = close_order(&self.tree(), &diff.destroy);
            self.destroy(&order, &diff.destroy);
        }
        for &i in &diff.create {
            self.create(&want[i]);
        }
        for &i in &diff.retitle {
            if let Some(j) = self.index(want[i].id) {
                let win = self.surfs[j].win;
                self.set_title(win, &want[i].title);
                self.surfs[j].title = want[i].title.clone();
            }
        }
        for spec in &want {
            let Role::Toplevel { parent } = spec.role else { continue };
            let parent = parent.filter(|p| *p != spec.id).filter(|p| self.index(*p).is_some_and(|j| matches!(self.surfs[j].kind, Kind::Top { .. })));
            if let Some(i) = self.index(spec.id)
                && self.surfs[i].kind != (Kind::Top { parent })
            {
                let win = self.surfs[i].win;
                let pw = parent.and_then(|p| self.index(p)).map(|j| self.surfs[j].win);
                self.set_parent(win, pw);
                self.surfs[i].kind = Kind::Top { parent };
            }
        }
        self.regrab();
        self.arm_timer();
    }

    fn set_title(&self, win: xproto::Window, title: &str) {
        let _ = self.conn.change_property8(PropMode::REPLACE, win, self.atoms._NET_WM_NAME, self.atoms.UTF8_STRING, title.as_bytes());
        let _ = self.conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_NAME, AtomEnum::STRING, &logic::latin1(title));
    }

    /// `WM_TRANSIENT_FOR` and the window type of a toplevel: a dialog over `parent`, or a normal window.
    fn set_parent(&self, win: xproto::Window, parent: Option<xproto::Window>) {
        let a = &self.atoms;
        match parent {
            Some(p) => {
                let _ = self.conn.change_property32(PropMode::REPLACE, win, AtomEnum::WM_TRANSIENT_FOR, AtomEnum::WINDOW, &[p]);
                let _ = self.conn.change_property32(PropMode::REPLACE, win, a._NET_WM_WINDOW_TYPE, AtomEnum::ATOM, &[a._NET_WM_WINDOW_TYPE_DIALOG]);
            }
            None => {
                let _ = self.conn.delete_property(win, AtomEnum::WM_TRANSIENT_FOR.into());
                let _ = self.conn.change_property32(PropMode::REPLACE, win, a._NET_WM_WINDOW_TYPE, AtomEnum::ATOM, &[a._NET_WM_WINDOW_TYPE_NORMAL]);
            }
        }
    }

    /// The monitors of the screen (RandR 1.5 `GetMonitors`, active ones), in device px.
    fn monitors(&self) -> Vec<[i32; 4]> {
        let reply = self.conn.randr_get_monitors(self.root, true).ok().and_then(|c| c.reply().ok());
        reply.map_or_else(Vec::new, |r| {
            r.monitors.iter().map(|m| [i32::from(m.x), i32::from(m.y), i32::from(m.width), i32::from(m.height)]).collect()
        })
    }

    /// The work area of the monitor holding `at` (device px): `_NET_WORKAREA` when the window manager publishes it and it lies on
    /// that monitor, else the monitor without the struts of the windows on the root and one level below (i3 keeps a dock client
    /// inside its own frame).
    fn work_area_at(&self, at: (i32, i32)) -> [i32; 4] {
        let screen = [0, 0, self.root_size.0 as i32, self.root_size.1 as i32];
        let monitor = monitor_at(&self.monitors(), at, screen);
        let published = self
            .conn
            .get_property(false, self.root, self.atoms._NET_WORKAREA, AtomEnum::CARDINAL, 0, 1024)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(|v| v.collect::<Vec<u32>>()))
            .and_then(|v| {
                let desktop = self.conn.get_property(false, self.root, self.atoms._NET_CURRENT_DESKTOP, AtomEnum::CARDINAL, 0, 1)
                    .ok().and_then(|c| c.reply().ok()).and_then(|r| r.value32().and_then(|mut v| v.next())).unwrap_or(0);
                logic::desktop_work_area(&v, desktop)
            });
        if let Some(w) = published {
            let (l, t) = (w[0].max(monitor[0]), w[1].max(monitor[1]));
            let (r, b) = ((w[0] + w[2]).min(monitor[0] + monitor[2]), (w[1] + w[3]).min(monitor[1] + monitor[3]));
            if r - l > 0 && b - t > 0 {
                return [l, t, r - l, b - t];
            }
        }
        work_area(monitor, self.root_size, &self.struts())
    }

    fn struts(&self) -> Vec<Strut> {
        let children = |w: xproto::Window| self.conn.query_tree(w).ok().and_then(|c| c.reply().ok()).map(|r| r.children).unwrap_or_default();
        let mut wins = Vec::new();
        for c in children(self.root) {
            wins.push(c);
            wins.extend(children(c));
        }
        let read = |w: xproto::Window, atom: xproto::Atom, n: u32| {
            self.conn
                .get_property(false, w, atom, AtomEnum::CARDINAL, 0, n)
                .ok()
                .and_then(|c| c.reply().ok())
                .and_then(|r| r.value32().map(|v| v.collect::<Vec<u32>>()))
                .and_then(|v| Strut::from_values(&v))
        };
        wins.into_iter().filter_map(|w| read(w, self.atoms._NET_WM_STRUT_PARTIAL, 12).or_else(|| read(w, self.atoms._NET_WM_STRUT, 4))).collect()
    }

    /// A new window for `spec`. A popup whose parent does not exist, or that cannot be made, is dismissed at once.
    fn create(&mut self, spec: &SurfaceSpec) {
        let Some(pm) = Pixmap::new(1, 1) else {
            log::error(&format!("{}-draw", self.log_name), &[("error", "pixmap")]);
            return;
        };
        let made = match spec.role {
            Role::Toplevel { parent } => self.create_toplevel(spec, parent),
            Role::Popup { parent, grab, .. } => self.create_popup(spec, parent, grab, false),
            Role::Tooltip { parent, .. } => self.create_popup(spec, parent, false, true),
        };
        let Some((win, kind, size, px, min)) = made else {
            if !matches!(spec.role, Role::Toplevel { .. }) {
                self.dismissed.push(spec.id);
                self.app.popup_done(spec.id);
                self.dirty_all();
            }
            return;
        };
        let gc = match self.conn.generate_id() {
            Ok(gc) => gc,
            Err(e) => {
                let _ = self.conn.destroy_window(win);
                self.warn("draw", &e.to_string());
                if matches!(kind, Kind::Pop { .. }) {
                    self.dismissed.push(spec.id);
                    self.app.popup_done(spec.id);
                    self.dirty_all();
                }
                return;
            }
        };
        if let Err(e) = self.conn.create_gc(gc, win, &CreateGCAux::new().graphics_exposures(0)).map_err(|e| e.to_string()).and_then(|c| c.check().map_err(|e| e.to_string())) {
            let _ = self.conn.destroy_window(win);
            self.warn("draw", &e.to_string());
            if matches!(kind, Kind::Pop { .. }) {
                self.dismissed.push(spec.id);
                self.app.popup_done(spec.id);
                self.dirty_all();
            }
            return;
        }
        let mut gst = GuiState::default();
        gst.clipboard = true;
        self.surfs.push(Surf {
            id: spec.id,
            win,
            gc,
            kind,
            title: spec.title.clone(),
            mapped: false,
            size,
            px,
            dirty: true,
            expose: false,
            put: None,
            drawn: false,
            activate: false,
            gst,
            pm,
            min_sent: min,
            cursor_sent: Cursor::Default,
            segment: None,
        });
        if let Kind::Pop { grab: true, .. } = kind {
            // the popup takes the keyboard from its toplevel, as an `xdg_popup` grab does
            if let Some(f) = self.x_focus.filter(|_| self.grabbed.is_none()) {
                self.app.focus_out(f);
            }
            self.grabbed = None;
            self.regrab();
            self.push(spec.id, Ev::FocusIn);
        }
    }

    fn new_window(&self, x: i32, y: i32, px: (u32, u32), attrs: &CreateWindowAux) -> Option<xproto::Window> {
        let win = self.conn.generate_id().ok()?;
        let clamp16 = |v: i32| v.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        let (w, h) = (px.0 as u16, px.1 as u16);
        let made = self.conn.create_window(self.depth, win, self.root, clamp16(x), clamp16(y), w, h, 0, WindowClass::INPUT_OUTPUT, self.visual, attrs)
            .map_err(|e| e.to_string()).and_then(|c| c.check().map_err(|e| e.to_string()));
        if let Err(e) = made {
            self.warn("window", &e.to_string());
            let _ = self.conn.destroy_window(win);
            return None;
        }
        Some(win)
    }

    fn event_mask(popup: bool) -> EventMask {
        let pointer = EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION | EventMask::ENTER_WINDOW | EventMask::LEAVE_WINDOW;
        let base = EventMask::EXPOSURE | EventMask::STRUCTURE_NOTIFY | pointer | EventMask::KEY_PRESS | EventMask::KEY_RELEASE;
        if popup { base } else { base | EventMask::FOCUS_CHANGE }
    }

    /// A toplevel window: its size the app's at creation, no larger than the work area of the monitor the pointer is on (the
    /// app gets that area as the `bounds` of [`App::size`]), grown to its minimum; WM properties set, then mapped.
    #[allow(clippy::type_complexity)]
    fn create_toplevel(&mut self, spec: &SurfaceSpec, parent: Option<SurfaceId>) -> Option<(xproto::Window, Kind, (u32, u32), (u32, u32), Option<(u32, u32)>)> {
        let pointer = self.conn.query_pointer(self.root).ok().and_then(|c| c.reply().ok()).map_or((0, 0), |r| (i32::from(r.root_x), i32::from(r.root_y)));
        let area = self.work_area_at(pointer);
        let attrs = CreateWindowAux::new()
            .background_pixel(self.background)
            .bit_gravity(xproto::Gravity::NORTH_WEST)
            .event_mask(Self::event_mask(false))
            .cursor(self.cursor(Cursor::Default));
        let win = self.new_window(area[0], area[1], (1, 1), &attrs)?;
        // the window manager's frame around it (title bar, borders): the app's bounds are the work area without it
        let [fl, fr, ft, fb] = self.frame_extents(win).unwrap_or([0; 4]).map(|v| v as i32);
        let bounds = (to_logical((area[2] - fl - fr).max(1) as u32, self.scale), to_logical((area[3] - ft - fb).max(1) as u32, self.scale));
        let (w, h) = self.app.size(spec.id, Some(bounds));
        let min = self.app.min_size(spec.id, &mut self.ui, w);
        let (mw, mh) = min.unwrap_or((1, 1));
        let size = (w.max(mw).max(1), h.max(mh).max(1));
        let px = (to_px(size.0, self.scale), to_px(size.1, self.scale));
        // the frame centred in the work area: with NorthWest gravity the position asked for is the frame's (ICCCM 4.1.2.3)
        let (x, y) = logic::frame_origin(area, px, [fl, fr, ft, fb]);
        let aux = ConfigureWindowAux::new().x(x).y(y).width(px.0).height(px.1);
        let _ = self.conn.configure_window(win, &aux);
        let a = &self.atoms;
        let c = &self.conn;
        self.set_title(win, &spec.title);
        let _ = c.change_property8(PropMode::REPLACE, win, AtomEnum::WM_CLASS, AtomEnum::STRING, &wm_class(spec.app_id));
        let _ = c.change_property32(PropMode::REPLACE, win, a.WM_PROTOCOLS, AtomEnum::ATOM, &[a.WM_DELETE_WINDOW]);
        let _ = c.change_property32(PropMode::REPLACE, win, a._NET_WM_PID, AtomEnum::CARDINAL, &[std::process::id()]);
        if let Some(host) = hostname() {
            let _ = c.change_property8(PropMode::REPLACE, win, a.WM_CLIENT_MACHINE, AtomEnum::STRING, host.as_bytes());
        }
        // WM_HINTS: input true, initial state normal
        let _ = c.change_property32(PropMode::REPLACE, win, AtomEnum::WM_HINTS, AtomEnum::WM_HINTS, &[1 | 2, 1, 1, 0, 0, 0, 0, 0, 0]);
        let min_px = min.map(|(w, h)| (to_px(w, self.scale), to_px(h, self.scale)));
        let _ = c.change_property32(PropMode::REPLACE, win, AtomEnum::WM_NORMAL_HINTS, AtomEnum::WM_SIZE_HINTS, &size_hints(min_px));
        let parent = parent.filter(|p| *p != spec.id).filter(|p| self.index(*p).is_some_and(|j| matches!(self.surfs[j].kind, Kind::Top { .. })));
        let pw = parent.and_then(|p| self.index(p)).map(|j| self.surfs[j].win);
        self.set_parent(win, pw);
        let _ = c.map_window(win);
        Some((win, Kind::Top { parent }, size, px, min))
    }

    /// The frame the window manager puts around a toplevel, `[left, right, top, bottom]` device px: asked once with
    /// `_NET_REQUEST_FRAME_EXTENTS` for a window not yet mapped (i3 answers with `_NET_FRAME_EXTENTS`; up to 100 ms are given
    /// to it) and kept for later toplevels. `None` from a window manager that does not answer.
    fn frame_extents(&mut self, win: xproto::Window) -> Option<[u32; 4]> {
        if self.extents.is_some() {
            return self.extents;
        }
        let ask = ClientMessageEvent::new(32, win, self.atoms._NET_REQUEST_FRAME_EXTENTS, [0, 0, 0, 0, 0]);
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        self.conn.send_event(false, self.root, mask, ask).ok()?;
        self.conn.flush().ok()?;
        for _ in 0..20 {
            let got = self
                .conn
                .get_property(false, win, self.atoms._NET_FRAME_EXTENTS, AtomEnum::CARDINAL, 0, 4)
                .ok()
                .and_then(|c| c.reply().ok())
                .and_then(|r| r.value32().map(|v| v.collect::<Vec<u32>>()))
                .filter(|v| v.len() == 4);
            if let Some(v) = got {
                self.extents = Some([v[0], v[1], v[2], v[3]]);
                return self.extents;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        None
    }

    /// An override-redirect window for a popup or tooltip of `parent`, placed by [`popup_origin`] on the monitor of its anchor;
    /// a tooltip gets an empty input region. The grab follows in [`regrab`](Self::regrab).
    #[allow(clippy::type_complexity)]
    fn create_popup(&mut self, spec: &SurfaceSpec, parent: SurfaceId, grab: bool, tooltip: bool) -> Option<(xproto::Window, Kind, (u32, u32), (u32, u32), Option<(u32, u32)>)> {
        if tooltip && !self.shape {
            return None;
        }
        let j = self.index(parent).filter(|_| parent != spec.id)?;
        let (w, h) = self.app.size(spec.id, None);
        let (w, h) = match self.app.min_size(spec.id, &mut self.ui, w) {
            Some((mw, mh)) => (w.max(mw), h.max(mh)),
            None => (w, h),
        };
        let size = (w.max(1), h.max(1));
        let px = (to_px(size.0, self.scale), to_px(size.1, self.scale));
        let origin = self.conn.translate_coordinates(self.surfs[j].win, self.root, 0, 0).ok().and_then(|c| c.reply().ok());
        let origin = origin.map_or((0, 0), |r| (i32::from(r.dst_x), i32::from(r.dst_y)));
        let anchor = match spec.role {
            Role::Popup { anchor, .. } | Role::Tooltip { anchor, .. } => anchor,
            Role::Toplevel { .. } => return None,
        };
        let at = (origin.0 + (f64::from(anchor[0]) * self.scale) as i32, origin.1 + (f64::from(anchor[1]) * self.scale) as i32);
        let screen = [0, 0, self.root_size.0 as i32, self.root_size.1 as i32];
        let monitor = monitor_at(&self.monitors(), at, screen);
        let (x, y) = popup_origin(&spec.role, px, origin, self.scale, monitor)?;
        let attrs = CreateWindowAux::new()
            .background_pixel(self.background)
            .override_redirect(1)
            .save_under(1)
            .event_mask(Self::event_mask(true))
            .cursor(self.cursor(Cursor::Default));
        let win = self.new_window(x, y, px, &attrs)?;
        let a = &self.atoms;
        let kind_atom = match spec.role {
            Role::Tooltip { .. } => a._NET_WM_WINDOW_TYPE_TOOLTIP,
            Role::Popup { place: super::surface::Place::Over { .. }, .. } => a._NET_WM_WINDOW_TYPE_DROPDOWN_MENU,
            _ => a._NET_WM_WINDOW_TYPE_POPUP_MENU,
        };
        let _ = self.conn.change_property32(PropMode::REPLACE, win, a._NET_WM_WINDOW_TYPE, AtomEnum::ATOM, &[kind_atom]);
        let _ = self.conn.change_property32(PropMode::REPLACE, win, AtomEnum::WM_TRANSIENT_FOR, AtomEnum::WINDOW, &[self.surfs[j].win]);
        let _ = self.conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_CLASS, AtomEnum::STRING, &wm_class(spec.app_id));
        if tooltip {
            let _ = self.conn.shape_rectangles(shape::SO::SET, shape::SK::INPUT, xproto::ClipOrdering::UNSORTED, win, 0, 0, &[]);
        }
        let _ = self.conn.map_window(win);
        Some((win, Kind::Pop { parent, grab, tooltip }, size, px, None))
    }

    /// Keeps the pointer and keyboard grabbed for the newest grabbing popup, and lets them go when none is left. The pointer grab
    /// reports the app's own windows as usual (owner events), every press elsewhere to the popup; the keyboard all to the popup.
    fn regrab(&mut self) {
        let want = self.surfs.iter().rev().find(|s| matches!(s.kind, Kind::Pop { grab: true, .. })).map(|s| (s.id, s.win));
        if want.map(|w| w.0) == self.grabbed {
            return;
        }
        match want {
            Some((id, win)) => {
                let mask = EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION | EventMask::ENTER_WINDOW | EventMask::LEAVE_WINDOW;
                let status = |r: Option<GrabStatus>| r.map_or_else(|| "no reply".to_string(), |s| format!("{s:?}"));
                let start = Instant::now();
                let (p, k) = loop {
                    let pointer = self.conn.grab_pointer(true, win, mask, GrabMode::ASYNC, GrabMode::ASYNC, x11rb::NONE, x11rb::NONE, x11rb::CURRENT_TIME);
                    let keyboard = self.conn.grab_keyboard(false, win, x11rb::CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC);
                    let p = pointer.ok().and_then(|c| c.reply().ok()).map(|r| r.status);
                    let k = keyboard.ok().and_then(|c| c.reply().ok()).map(|r| r.status);
                    if p == Some(GrabStatus::SUCCESS) && k == Some(GrabStatus::SUCCESS) {
                        break (p, k);
                    }
                    let _ = self.conn.ungrab_pointer(x11rb::CURRENT_TIME);
                    let _ = self.conn.ungrab_keyboard(x11rb::CURRENT_TIME);
                    let _ = self.conn.flush();
                    if start.elapsed() >= std::time::Duration::from_millis(100) {
                        break (p, k);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                };
                if p != Some(GrabStatus::SUCCESS) || k != Some(GrabStatus::SUCCESS) {
                    self.warn("grab", &format!("pointer {}, keyboard {}", status(p), status(k)));
                    self.grabbed = Some(SurfaceId::MAX);
                    let order = close_order(&self.tree(), &[id]);
                    self.destroy(&order, &[]);
                    return;
                }
                self.grabbed = Some(id);
            }
            None => {
                let _ = self.conn.ungrab_pointer(x11rb::CURRENT_TIME);
                let _ = self.conn.ungrab_keyboard(x11rb::CURRENT_TIME);
                self.grabbed = None;
                // the keyboard is back with the toplevel that has the X focus
                if let Some(f) = self.x_focus {
                    self.push(f, Ev::FocusIn);
                }
            }
        }
    }

    /// Destroys the windows of `order` (children first); a popup not in `by_app` was dismissed: the app hears of it in
    /// [`App::popup_done`] and [`admit`] keeps it closed until the app leaves it out.
    fn destroy(&mut self, order: &[SurfaceId], by_app: &[SurfaceId]) {
        for &id in order {
            let Some(i) = self.index(id) else { continue };
            let s = self.surfs.remove(i);
            let popup = matches!(s.kind, Kind::Pop { .. });
            self.release(s);
            if self.x_focus == Some(id) {
                self.x_focus = None;
            }
            if self.grabbed == Some(id) {
                // `regrab` moves the grab to the popup below, or ends it
                self.grabbed = Some(SurfaceId::MAX);
            }
            if popup && !by_app.contains(&id) {
                self.dismissed.push(id);
                self.app.popup_done(id);
            }
        }
        if !order.is_empty() {
            self.regrab();
            self.dirty_all();
        }
    }

    fn release(&self, s: Surf) {
        if let Some(seg) = &s.segment {
            let _ = self.conn.shm_detach(seg.seg);
        }
        let _ = self.conn.free_gc(s.gc);
        let _ = self.conn.destroy_window(s.win);
    }

    /// The X cursor of a kit cursor: the Xcursor theme's (`XCURSOR_THEME`, `Xcursor.theme`), else the core cursor font's.
    fn cursor(&mut self, c: Cursor) -> xproto::Cursor {
        if let Some(&x) = self.cursors.get(&c) {
            return x;
        }
        let name = c.xcursor_names()[1];
        let loaded = self.cursor_handle.as_ref().and_then(|h| h.load_cursor(&self.conn, name).ok()).unwrap_or(x11rb::NONE);
        self.cursors.insert(c, loaded);
        loaded
    }

    /// Arms, moves or removes the one timer shared by the app, INCR paste and SHM puts.
    fn arm_timer(&mut self) {
        let clip_deadline = self.pasting.as_ref().and_then(|p| p.deadline);
        let put_deadline = self.surfs.iter().filter_map(|s| s.put.map(|(_, at)| at)).min();
        let want_at = match (self.app.deadline(), clip_deadline) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }.into_iter().chain(put_deadline).min();
        let Some(want) = timer_change(self.timer.as_ref().map(|t| t.0), self.fired, want_at) else {
            return;
        };
        if let Some((_, token)) = self.timer.take() {
            self.loop_handle.remove(token);
        }
        if let Some(at) = want {
            let fire = move |_: Instant, _: &mut (), x: &mut X| {
                x.timer = None;
                x.fired = Some(at);
                // the timer may wake a little before its deadline: what was due at `at` is due now
                let now = Instant::now().max(at);
                if clip::incr_expired(x.pasting.as_ref().and_then(|p| p.deadline), now) {
                    x.pasting = None;
                    x.warn("clipboard", "INCR paste timed out");
                }
                // a completion that never came (a server too slow or a lost event) frees its surface for the next picture; MIT-SHM
                // stays on: only an X error of a put turns it off (`fallback_from_shm`)
                let mut stale = false;
                for s in &mut x.surfs {
                    if s.put.is_some_and(|(_, deadline)| deadline <= now) {
                        s.put = None;
                        s.dirty = true;
                        stale = true;
                    }
                }
                if stale {
                    x.warn("shm", "ShmCompletion timed out");
                }
                if x.app.deadline().is_some_and(|deadline| deadline <= now) {
                    x.app.timer();
                    x.dirty_all();
                }
                TimeoutAction::Drop
            };
            match self.loop_handle.insert_source(Timer::from_deadline(at), fire) {
                Ok(token) => self.timer = Some((at, token)),
                Err(e) => log::error(&format!("{}-timer", self.log_name), &[("error", &e.to_string())]),
            }
        }
    }

    // ------------------------------------------------------------------------------------------------------------------------------
    // passes and pictures

    /// One pass over surface `i`; returns whether a widget consumed the event.
    fn pass(&mut self, i: usize, ev: Option<Ev>, phys: Option<char>, paint: bool) -> bool {
        let s = &mut self.surfs[i];
        if matches!(ev, Some(Ev::Leave)) {
            s.gst.down = false;
        }
        let win = Rect::new(0.0, 0.0, f64::from(s.size.0), f64::from(s.size.1));
        let mut gui = Gui::new(&mut self.ui, &mut s.pm, &mut s.gst, &self.pal, Pass { dpr: self.scale, ev, mods: self.mods, paint });
        gui.phys = phys;
        self.app.frame(s.id, &mut gui, win);
        let consumed = gui.finish();
        let (id, clip, want, sent, xwin) = (s.id, s.gst.clip.take(), s.gst.cursor.unwrap_or_default(), s.cursor_sent, s.win);
        if want != sent {
            let c = self.cursor(want);
            let _ = self.conn.change_window_attributes(xwin, &ChangeWindowAttributesAux::new().cursor(c));
            self.surfs[i].cursor_sent = want;
        }
        match clip {
            Some(Clip::Copy(text)) => self.copy(text),
            Some(Clip::Paste) => self.paste(id),
            None => {}
        }
        consumed
    }

    /// Applies the queued events (logic only), then brings the windows and the timer to the app and paints every window that
    /// changed and whose last picture the server has taken.
    fn process(&mut self) {
        let evs = std::mem::take(&mut self.events);
        for q in evs {
            if !self.app.wants(&q.ev) {
                continue;
            }
            let Some(i) = self.index(q.id) else { continue };
            self.surfs[i].dirty = true;
            let escape = matches!(q.ev, Ev::Key(Key::Escape, _));
            let consumed = self.pass(i, Some(q.ev), q.phys, false);
            // an Escape the popup's own widgets leave alone dismisses a grabbing popup, as a click outside does
            if escape && !consumed && self.grabbed == Some(q.id) {
                let order = close_order(&self.tree(), &[q.id]);
                self.destroy(&order, &[]);
            }
            if self.app.repaint_all() {
                self.dirty_all();
            }
            if self.app.exit_code().is_some() {
                self.exit = true;
                return;
            }
        }
        if self.app.exit_code().is_some() {
            self.exit = true;
            return;
        }
        self.reconcile();
        if let Some((id, _token)) = self.app.activation() {
            match self.index(id) {
                Some(i) => self.surfs[i].activate = true,
                None => log::error(&format!("{}-activation", self.log_name), &[("error", "no such surface"), ("id", &id.to_string())]),
            }
        }
        for i in 0..self.surfs.len() {
            let s = &self.surfs[i];
            if s.mapped && s.put.is_none() && (s.dirty || s.expose) {
                self.draw(i);
            }
        }
        for i in 0..self.surfs.len() {
            if self.surfs[i].drawn && self.surfs[i].activate {
                self.surfs[i].activate = false;
                self.activate(self.surfs[i].win);
            }
        }
        self.arm_timer();
    }

    /// `_NET_ACTIVE_WINDOW` for `win` with source 2 (a pager): i3 shows the window's workspace and focuses it whatever its
    /// focus-stealing rule says for applications.
    fn activate(&self, win: xproto::Window) {
        let event = ClientMessageEvent::new(32, win, self.atoms._NET_ACTIVE_WINDOW, [2, self.time, 0, 0, 0]);
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        match self.conn.send_event(false, self.root, mask, event) {
            Ok(_) => log::info(&format!("{}-activation", self.log_name), &[("sent", "_NET_ACTIVE_WINDOW")]),
            Err(e) => self.warn("activation", &e.to_string()),
        }
    }

    fn draw(&mut self, i: usize) {
        let id = self.surfs[i].id;
        if self.surfs[i].dirty {
            self.surfs[i].dirty = false;
            // a toplevel's minimum is asked before every paint; a larger one grows the window (as `wl.rs`)
            if let Kind::Top { .. } = self.surfs[i].kind {
                let min = self.app.min_size(id, &mut self.ui, self.surfs[i].size.0);
                if min != self.surfs[i].min_sent {
                    let s = &mut self.surfs[i];
                    s.min_sent = min;
                    let min_px = min.map(|(w, h)| (to_px(w, self.scale), to_px(h, self.scale)));
                    let _ = self.conn.change_property32(PropMode::REPLACE, s.win, AtomEnum::WM_NORMAL_HINTS, AtomEnum::WM_SIZE_HINTS, &size_hints(min_px));
                    if let Some((mw, mh)) = min
                        && (s.size.0 < mw || s.size.1 < mh)
                    {
                        s.size = (s.size.0.max(mw), s.size.1.max(mh));
                        s.px = (to_px(s.size.0, self.scale), to_px(s.size.1, self.scale));
                        let _ = self.conn.configure_window(s.win, &ConfigureWindowAux::new().width(s.px.0).height(s.px.1));
                    }
                }
            }
            let (pw, ph) = self.surfs[i].px;
            if (self.surfs[i].pm.width(), self.surfs[i].pm.height()) != (pw, ph) {
                match Pixmap::new(pw.max(1), ph.max(1)) {
                    Some(p) => self.surfs[i].pm = p,
                    None => {
                        log::error(&format!("{}-draw", self.log_name), &[("error", "pixmap")]);
                        return;
                    }
                }
            }
            self.pass(i, None, None, true);
        }
        self.surfs[i].expose = false;
        self.present(i);
        let s = &mut self.surfs[i];
        if !s.drawn {
            s.drawn = true;
            log::info(
                &format!("{}-window", self.log_name),
                &[("state", "drawn"), ("size", &format!("{}x{}", s.size.0, s.size.1)), ("scale", &self.scale.to_string()), ("shm", if s.segment.is_some() { "yes" } else { "no" })],
            );
        }
    }

    /// Shows surface `i`'s pixmap in its window: through its MIT-SHM segment (made or remade for the pixmap's size), else in
    /// core `PutImage` strips that each fit one request.
    fn present(&mut self, i: usize) {
        let (w, h) = (self.surfs[i].pm.width(), self.surfs[i].pm.height());
        let len = w as usize * h as usize * 4;
        if self.shm && self.surfs[i].segment.as_ref().is_none_or(|s| s.len != len) {
            if let Some(old) = self.surfs[i].segment.take() {
                let _ = self.conn.shm_detach(old.seg);
            }
            match self.new_segment(len) {
                Ok(seg) => self.surfs[i].segment = Some(seg),
                Err(e) => {
                    // a server that cannot see this process's memory (a remote display): core requests from now on
                    self.warn("shm", &e);
                    self.shm = false;
                }
            }
        }
        let msb = self.msb;
        let s = &mut self.surfs[i];
        if let Some(seg) = &s.segment && self.shm {
            // SAFETY: the segment is `len` bytes long, mapped for this process and written only here, while the server is not
            // reading it (no put remains pending until its `ShmCompletion`)
            let dst = unsafe { std::slice::from_raw_parts_mut(seg.addr, seg.len) };
            write_pixels(&s.pm, dst, msb);
            let put = self.conn.shm_put_image(s.win, s.gc, w as u16, h as u16, 0, 0, w as u16, h as u16, 0, 0, self.depth, ImageFormat::Z_PIXMAP.into(), true, seg.seg, 0);
            match put {
                Ok(cookie) => s.put = Some((cookie.sequence_number() as u16, Instant::now() + std::time::Duration::from_secs(1))),
                Err(e) => log::error(&format!("{}-draw", self.log_name), &[("error", &e.to_string())]),
            }
            return;
        }
        let rows = logic::rows_per_request(w, self.conn.maximum_request_bytes());
        let mut buf = vec![0u8; (w * rows) as usize * 4];
        let mut y = 0;
        while y < h {
            let n = rows.min(h - y);
            let part = &mut buf[..(w * n) as usize * 4];
            let start = (y * w) as usize;
            for (k, px) in s.pm.pixels()[start..start + (w * n) as usize].iter().enumerate() {
                part[k * 4..k * 4 + 4].copy_from_slice(&pixel(px, msb));
            }
            let put = self.conn.put_image(ImageFormat::Z_PIXMAP, s.win, s.gc, w as u16, n as u16, 0, y as i16, 0, self.depth, part);
            if let Err(e) = put {
                log::error(&format!("{}-draw", self.log_name), &[("error", &e.to_string())]);
                return;
            }
            y += n;
        }
    }

    /// A shared memory segment of `len` bytes attached to the server (the id is marked for removal at once: it goes with the
    /// last detach, also when this process is killed).
    fn new_segment(&self, len: usize) -> Result<Segment, String> {
        // SAFETY: plain System V calls; the address is checked before use and detached on every failure path
        unsafe {
            let shmid = libc::shmget(libc::IPC_PRIVATE, len, libc::IPC_CREAT | 0o600);
            if shmid < 0 {
                return Err(format!("shmget: {}", std::io::Error::last_os_error()));
            }
            let addr = libc::shmat(shmid, std::ptr::null(), 0);
            if addr as isize == -1 {
                libc::shmctl(shmid, libc::IPC_RMID, std::ptr::null_mut());
                return Err(format!("shmat: {}", std::io::Error::last_os_error()));
            }
            // Linux shmctl(2): a segment marked IPC_RMID can still be attached while an attachment keeps it alive.
            // Mark it before the server round trip, so even a killed client leaves no orphaned segment.
            libc::shmctl(shmid, libc::IPC_RMID, std::ptr::null_mut());
            // owned from here: every way out detaches it (`Drop`)
            let mut segment = Segment { seg: 0, addr: addr.cast(), len };
            let attached = self.conn.generate_id().map_err(|e| e.to_string()).and_then(|seg| {
                self.conn.shm_attach(seg, shmid as u32, true).map_err(|e| e.to_string())?.check().map_err(|e| e.to_string())?;
                Ok(seg)
            });
            segment.seg = attached?;
            Ok(segment)
        }
    }
}

/// One pixel of a premultiplied tiny-skia pixmap as a 32-bit ZPixmap pixel of a 24-bit TrueColor visual (BGRX in the server's
/// LSB-first byte order, XRGB in MSB-first).
fn pixel(px: &tiny_skia::PremultipliedColorU8, msb: bool) -> [u8; 4] {
    if msb { [px.alpha(), px.red(), px.green(), px.blue()] } else { [px.blue(), px.green(), px.red(), px.alpha()] }
}

fn write_pixels(pm: &Pixmap, dst: &mut [u8], msb: bool) {
    for (out, px) in dst.as_chunks_mut::<4>().0.iter_mut().zip(pm.pixels()) {
        *out = pixel(px, msb);
    }
}

/// This machine's name for `WM_CLIENT_MACHINE` (with `_NET_WM_PID` it names the process).
fn hostname() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/hostname").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shm_error_only_releases_the_matching_put() {
        let pending = Some((65535, Instant::now()));
        assert!(put_matches(pending, 65535));
        assert!(!put_matches(pending, 0));
        assert!(!put_matches(None, 65535));
    }

    #[test]
    fn trace_requires_a_nonzero_nonempty_value() {
        assert!(!trace_enabled(None));
        assert!(!trace_enabled(Some("")));
        assert!(!trace_enabled(Some("0")));
        assert!(trace_enabled(Some("1")));
    }

    #[test]
    fn the_x_state_is_the_kits_modifiers() {
        assert_eq!(mods_of(1 | 4), Mods { shift: true, ctrl: true, alt: false });
        assert_eq!(mods_of(8 | 16 | (1 << 13)), Mods { shift: false, ctrl: false, alt: true }, "NumLock and the group are no modifiers");
    }

    #[test]
    fn pixels_are_bgrx_on_an_lsb_server() {
        let mut pm = Pixmap::new(2, 1).expect("pixmap");
        pm.fill(tiny_skia::Color::from_rgba8(0x10, 0x20, 0x30, 0xff));
        let mut out = [0u8; 8];
        write_pixels(&pm, &mut out, false);
        assert_eq!(out, [0x30, 0x20, 0x10, 0xff, 0x30, 0x20, 0x10, 0xff]);
        write_pixels(&pm, &mut out, true);
        assert_eq!(&out[..4], &[0xff, 0x10, 0x20, 0x30]);
    }

    /// The keys of `wl.rs`'s keymap test, through the X path: a keycode and an X event state (group in bits 13-14) give the same
    /// keysym, text and first-layout letter on us,ru.
    #[test]
    fn a_key_of_the_second_group_types_cyrillic_and_its_ctrl_is_latin() {
        let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let [rules, model, layout, variant, _] = rmlvo(b"evdev\0pc105\0us,ru\0\0\0");
        let km = xkb::Keymap::new_from_names(&ctx, &rules, &model, &layout, &variant, None, xkb::COMPILE_NO_FLAGS).expect("xkeyboard-config");
        let phys = phys_table(&km.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1));
        let mut st = xkb::State::new(&km);
        let key = |st: &mut xkb::State, code: u32, state: u16| {
            st.update_mask(u32::from(state & 0xff), 0, 0, 0, 0, u32::from((state >> 13) & 3));
            let k = xkb::Keycode::new(code);
            let text = st.key_get_utf8(k);
            let p = phys.get(&(code - 8)).copied();
            latin_ctrl(app_key_events(st.key_get_one_sym(k), (!text.is_empty()).then_some(text.as_str()), mods_of(state)), p)
        };
        // keycode 38 = the A key
        assert_eq!(key(&mut st, 38, 0), vec![Ev::Text("a".into())]);
        assert_eq!(key(&mut st, 38, 1 << 13), vec![Ev::Text("ф".into())]);
        assert_eq!(key(&mut st, 38, (1 << 13) | 1), vec![Ev::Text("Ф".into())]);
        let ctrl = Mods { ctrl: true, ..Mods::default() };
        assert_eq!(key(&mut st, 54, (1 << 13) | 4), vec![Ev::Key(Key::Char('c'), ctrl)], "Ctrl+С on ru is Ctrl+C");
        assert_eq!(key(&mut st, 9, 1 << 13), vec![Ev::Key(Key::Escape, Mods::default())]);
        assert_eq!(phys.get(&(38 - 8)), Some(&'a'));
    }
}
