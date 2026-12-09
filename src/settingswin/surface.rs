//! The window kit's surface contract, the same for every backend: what an [`App`] (or a one-window [`Content`]) asks for and is
//! told, with no window-system type in it. The runners are `wl::run_app` (Wayland: xdg toplevels and popups) and `x11::run_app`
//! (X11: toplevel windows, override-redirect popups); `wl` re-exports everything here under its old paths.

use std::time::Instant;

use super::geom::Rect;
use super::input::{Ev, Key};
use super::kit::{Gui, Pal};
use super::ui::Ui;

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

/// A window process with any number of surfaces, run by [`run_app`](super::wl::run_app). Every surface has its own pixmap and its own [`GuiState`](super::kit::GuiState)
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
    /// Whether event `ev` reaches the app's passes at all (default: every event). The adapter of [`run`](super::wl::run) takes only the events the
    /// one-window client always gave ([`legacy_event`]), so the settings and date-and-time windows run the passes they always ran.
    fn wants(&self, _ev: &Ev) -> bool {
        true
    }
    /// A worker thread called the [`Waker`]; every surface is repainted after it.
    fn woken(&mut self) {}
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
    /// `Some(code)`: the loop ends and the process exits with `code`. Checked after every event pass and every turn of the loop.
    fn exit_code(&self) -> Option<i32>;
    /// Every way out of the loop ends here.
    fn shutdown(&mut self) {}
}

/// The events the one-window client of [`run`](super::wl::run) always gave: everything but `Press` / `Release` (buttons other than the left one),
/// `Scroll`, `FocusIn` and the function keys.
pub fn legacy_event(ev: &Ev) -> bool {
    !matches!(ev, Ev::Press { .. } | Ev::Release { .. } | Ev::Scroll { .. } | Ev::FocusIn | Ev::Key(Key::F(_), _))
}

/// The adapter of [`run`](super::wl::run): one toplevel, id 0, the [`Content`]'s events as the one-window client gave them.
pub(crate) struct ContentApp {
    pub(crate) content: Box<dyn Content>,
    pub(crate) spec: WindowSpec,
}

impl App for ContentApp {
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

    fn exit_code(&self) -> Option<i32> {
        self.content.exit_code()
    }

    fn shutdown(&mut self) {
        self.content.shutdown();
    }
}
