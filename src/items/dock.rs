//! The dock (step 3.2, inventory DCK-001..013, DCK-022, DIX-002..007, DIX-027): the slots of the owner's dock plasmoid
//! (`org.sky.panel.dock main.qml:100-190`) and the part of `DockInteractions.qml` that decides what a slot shows (fold of urgent
//! windows, attention counts, the window list of a slot). The model they read is `data::tasks::TasksModel`.
//!
//! Painting, in the order of the QML children of a slot (`main.qml:130-171`):
//!
//! 1. the slot is `px(44)` wide and `iconSize` (= `round(44 * scale)`) high, `visible: shown`, `width: shown ? px(44) : 0`; its opacity is
//!    0.62, or 1.0 when it is dragged, hovered, or its list / menu is open (DCK-010);
//! 2. the icon: `Kirigami.Icon`, `iconSize` square, centred, `scale: 1.16` (the icon overflows the slot by 8 %), opacity 0.8 for a launcher row;
//! 3. the bar (`windowCount > 0`): `px(42)` high-lit `COLOUR_LIGHT` when the row is active, else `px(30)` `COLOUR_MUTED`, 3 high, radius 1, at the
//!    bottom; with two windows or more a gradient strip (transparent to black 0.45) at its right end, `max(4, 12 %)` wide;
//! 4. the attention mark (`shown && (demanding || extraAttentionCount > 0)`): `px(6)` x `px(3)`, radius 1, `COLOUR_LIGHT`, 5 above the bottom.
//!
//! The row is right-aligned in the applet (`layoutDirection: RightToLeft`, `anchors.right`, `spacing: 0`): model index 0 is the rightmost
//! shown slot, a hidden slot has width 0.
//!
//! **The icon pipeline is not ours.** The icon of a slot is one call, [`DockResources::icon`], into `render/icons.rs`
//! (`IconThemes::kirigami_icon`); step 2.R2 replaces that pipeline and this is the only line that follows it.
//!
//! What this file does NOT do (later steps): the hit areas and clicks of the slots (3.3), the hover list, menus and drag (3.4).
//! The item offers the seams for them: [`DockItem::cells`] (the shown slots in panel logical px, left to right),
//! [`Item::set_lit_cell`] (hover) and [`DockItem::set_open`] (a list or menu is open on a slot).

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use tiny_skia::{FillRule, FilterQuality, GradientStop, LinearGradient, Paint, PathBuilder, Pixmap, PixmapPaint, Point, SpreadMode, Transform};

use super::{Feed, Item, StaticCx};
use crate::data::launchers::without_query;
use crate::data::tasks::{Child, Key, TopRow};
use crate::data::unity::{LauncherState, State as UnityState};
use crate::layout::{js_round, DockRow, Rect as LRect, DOCK_ICON};
use crate::render::frame::{blit_over, IRect};
use crate::render::icons::IconThemes;
use crate::render::vector::gpu::{quad, View};

/// `scale: 1.16` of the icon.
pub const ICON_SCALE: f64 = 1.16;
/// A slot that is not lit.
pub const DIM: f64 = 0.62;
/// `opacity: slot.model.IsLauncher ? 0.8 : 1.0` of the icon.
pub const LAUNCHER_ICON_OPACITY: f64 = 0.8;

/// The look of the dock's configuration: `Plasmoid.configuration.hidden / iconSize / itemScale` (`main.xml`, `sky-panel.js:52-56`).
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// lower-cased, empty entries kept (they never match); a part of the app id or the launcher URL is enough
    pub hidden: Vec<String>,
    /// the applications with their own icon on the bar (desktop ids): only their own rows are hidden ([`is_application`])
    pub on_bar: Vec<String>,
    pub scale: f64,
}

impl Settings {
    /// The built-in `hidden` is `telegram,Telegram` (`main.xml`).
    pub fn new(scale: f64) -> Settings {
        Settings { hidden: vec!["telegram".into(), "telegram".into()], on_bar: Vec::new(), scale: if scale > 0.0 { scale } else { 1.0 } }
    }

    pub fn for_items(scale: f64, items: &[crate::settings::EffItem]) -> Settings {
        let on_bar = items.iter().filter(|i| i.kind == "sni" && i.visible).filter_map(|i| i.app.clone()).collect();
        Settings { on_bar, ..Self::new(scale) }
    }

    /// `px(v)`: `Math.round(v * itemScale)` (JS rounding).
    pub fn px(&self, v: f64) -> f64 {
        js_round(v * self.scale)
    }

    /// `iconSize`: `Math.round(44 * scale)`.
    pub fn icon_size(&self) -> f64 {
        js_round(DOCK_ICON * self.scale)
    }

    /// The row of `count` shown slots at this scale (a slot is `px(44)` wide and `iconSize` high: one number).
    pub fn row(&self, count: usize) -> DockRow {
        DockRow { count, side: self.icon_size() }
    }

    /// `isHidden(appId, url)` (`main.qml:49-52`): any non-empty entry is a substring of `lower(appId + " " + url)`; or a row of an
    /// application that stands on the bar.
    pub fn is_hidden(&self, app_id: &str, url: &str) -> bool {
        let key = format!("{app_id} {url}").to_lowercase();
        self.hidden.iter().any(|h| !h.is_empty() && key.contains(h.as_str())) || self.on_bar.iter().any(|id| is_application(app_id, url, id))
    }
}

/// Is a row with this app id and launcher URL one of the application `desktop_id`: the whole id, in either, any case. `steam` is not
/// `steam_app_730`. The id may be written with the file's `.desktop` or without it, and may itself end so (`org.telegram.desktop`).
pub fn is_application(app_id: &str, launcher_url: &str, desktop_id: &str) -> bool {
    let url = without_query(launcher_url);
    let is = |id: &str| !id.is_empty() && (app_id.eq_ignore_ascii_case(id) || url.eq_ignore_ascii_case(&format!("applications:{id}.desktop")));
    is(desktop_id) || desktop_id.strip_suffix(".desktop").is_some_and(is)
}

/// The launcher URL of the application `desktop_id`, written in either way of [`is_application`]: the name of the file is the id and
/// `.desktop`, and only an id that ends so and is no application's (`installed`, asked of a file name) is a file name itself.
pub fn launcher_url_of(desktop_id: &str, installed: impl Fn(&str) -> bool) -> String {
    let file = format!("{desktop_id}.desktop");
    let is_file = desktop_id.ends_with(".desktop") && !installed(&file);
    format!("applications:{}", if is_file { desktop_id } else { &file })
}

// ---------------------------------------------------------------------------------------------------------------
// DockInteractions: what a slot shows
// ---------------------------------------------------------------------------------------------------------------

/// `sameApp(a, b)` (`DockInteractions.qml:47-55`): equal non-empty lower-cased launcher URLs, or equal non-empty lower-cased app ids.
pub fn same_app(a: &TopRow, b: &TopRow) -> bool {
    let (au, bu) = (a.launcher_url.to_lowercase(), b.launcher_url.to_lowercase());
    if !au.is_empty() && !bu.is_empty() && au == bu {
        return true;
    }
    let (ai, bi) = (a.app_id.to_lowercase(), b.app_id.to_lowercase());
    !ai.is_empty() && ai == bi
}

/// `foldTarget(row)` (`:56-68`): the slot an urgent window is counted on. A same-app window row that is not urgent wins at once; else the
/// lowest-index urgent one, only if it is before `row`. `None` for a row that does not demand attention.
pub fn fold_target(rows: &[TopRow], row: &TopRow) -> Option<usize> {
    if !row.demanding {
        return None;
    }
    let mut first_urgent: Option<&TopRow> = None;
    for candidate in rows {
        if candidate.index == row.index || !candidate.is_window || !same_app(candidate, row) {
            continue;
        }
        if !candidate.demanding {
            return Some(candidate.index);
        }
        if first_urgent.is_none_or(|f| candidate.index < f.index) {
            first_urgent = Some(candidate);
        }
    }
    first_urgent.filter(|f| f.index < row.index).map(|f| f.index)
}

/// `attentionCount(slot)` (`:69-77`): the urgent rows folded onto the slot.
pub fn attention_count(rows: &[TopRow], slot: usize) -> usize {
    rows.iter().filter(|r| r.demanding && fold_target(rows, r) == Some(slot)).count()
}

/// One entry of the list of a slot (`windowsOf`): a child of a group or a top-level row.
#[derive(Clone, Debug, PartialEq)]
pub struct WinRef {
    /// the slot this window was found for
    pub slot: usize,
    /// `Some(child index)` for a child of the (selected) group, `None` for a top-level row
    pub child: Option<usize>,
    /// the delegate's `index`: the child's number in its group, or the row's number in the model
    pub index: usize,
    pub uuid: String,
    pub title: String,
    pub icon: Option<String>,
    pub active: bool,
    pub minimized: bool,
    pub desktops: Vec<String>,
    /// the key of the model row (top-level) or of the child
    pub key: Key,
}

fn win_of_child(slot: usize, i: usize, c: &Child) -> WinRef {
    WinRef { slot, child: Some(i), index: i, uuid: c.uuid.clone(), title: c.title.clone(), icon: c.icon.clone(), active: c.active, minimized: c.minimized, desktops: c.desktops.clone(), key: c.key.clone() }
}

fn win_of_row(slot: usize, r: &TopRow) -> WinRef {
    WinRef { slot, child: None, index: r.index, uuid: r.uuid.clone(), title: r.title.clone(), icon: r.icon.clone(), active: r.active, minimized: r.minimized, desktops: r.desktops.clone(), key: r.key.clone() }
}

/// `windowsOf(slot)` (`:100-122`). `selected` = `selectedSlot` (the group parent the hover selected; only its children are listed);
/// `desktop_ids` = `VirtualDesktopInfo.desktopIds`. Sorted by the position of the window's first desktop (-1 when it has none), then index.
pub fn windows_of(rows: &[TopRow], slot: usize, selected: Option<usize>, desktop_ids: &[String]) -> Vec<WinRef> {
    let Some(s) = rows.iter().find(|r| r.index == slot) else { return Vec::new() };
    let mut out = Vec::new();
    if s.is_group_parent && selected == Some(slot) {
        out.extend(s.children.iter().enumerate().map(|(i, c)| win_of_child(slot, i, c)));
    } else if s.is_window {
        out.push(win_of_row(slot, s));
    }
    for row in rows {
        if row.demanding && fold_target(rows, row) == Some(slot) {
            out.push(win_of_row(slot, row));
        }
    }
    let desktop = |w: &WinRef| -> i64 { w.desktops.first().and_then(|d| desktop_ids.iter().position(|id| id == d)).map_or(-1, |p| p as i64) };
    // a stable sort on (desktop, index): the original's comparator is `desktop(a) - desktop(b) || a.index - b.index`
    out.sort_by(|a, b| desktop(a).cmp(&desktop(b)).then(a.index.cmp(&b.index)));
    out
}

/// What the delegate of one row computes (`main.qml:109-135`).
#[derive(Clone, Debug, PartialEq)]
pub struct SlotState {
    pub row: usize,
    /// `foldTarget(slot) != null`
    pub folded: bool,
    /// `pinnedStartup`: a startup row of a pinned app
    pub pinned_startup: bool,
    pub shown: bool,
    pub base_window_count: usize,
    pub extra_attention: usize,
    pub window_count: usize,
}

/// The state of every delegate, in model order.
pub fn slot_states(rows: &[TopRow], settings: &Settings) -> Vec<SlotState> {
    rows.iter()
        .map(|r| {
            let folded = fold_target(rows, r).is_some();
            let pinned_startup = r.is_startup && r.pinned;
            let shown = !settings.is_hidden(&r.app_id, &r.launcher_url) && (!r.is_startup || pinned_startup) && !folded;
            let base = if r.is_group_parent { r.child_count } else { usize::from(r.is_window) };
            let extra = attention_count(rows, r.index);
            SlotState { row: r.index, folded, pinned_startup, shown, base_window_count: base, extra_attention: extra, window_count: base + extra }
        })
        .collect()
}

/// How many slots take room (`row.width / px(44)`).
pub fn shown_count(rows: &[TopRow], settings: &Settings) -> usize {
    slot_states(rows, settings).iter().filter(|s| s.shown).count()
}

// ---------------------------------------------------------------------------------------------------------------
// the feed
// ---------------------------------------------------------------------------------------------------------------

/// What the window model and the launcher list say, one model per output (the dock plasmoid owns one `TasksModel` per panel).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DockFeed {
    /// keyed by the connector name of the panel's output
    pub views: BTreeMap<String, Vec<TopRow>>,
    /// step 3.3: the slot of each output whose list or menu is open or that is dragged (`listAnchor === slot && listVisible`, `menuAnchor`,
    /// `dragSlot`): it is lit (opacity 1.0) like a hovered one
    pub open: BTreeMap<String, Key>,
}

// ---------------------------------------------------------------------------------------------------------------
// resources
// ---------------------------------------------------------------------------------------------------------------

/// `@COLOUR_LIGHT@` and `@COLOUR_MUTED@` of the theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DockColours {
    pub light: [u8; 3],
    pub muted: [u8; 3],
    pub accent: [u8; 3],
}

impl DockColours {
    /// `light` and `muted` of a theme.json text; an absent token takes today's value of the repo's theme.
    pub fn from_theme(text: &str) -> DockColours {
        let v: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
        let pick = |k: &str, d: [u8; 3]| v.get(k).and_then(|x| x.as_str()).and_then(|s| crate::theme::parse_hex(s).ok()).map_or(d, |c| [c.0, c.1, c.2]);
        DockColours { light: pick("light", [0x48, 0xda, 0xf9]), muted: pick("muted", [0x5b, 0x6b, 0x76]), accent: pick("accent", [0x0d, 0x8e, 0xcb]) }
    }
}

/// Icon lookup shared by the docks of all panels: the theme chain and a cache of the rasterised icons.
/// (icon name, box size bits, dpr bits)
type IconKey = (String, u64, u64);

pub struct DockResources {
    themes: RefCell<IconThemes>,
    chain: Vec<String>,
    cache: RefCell<HashMap<IconKey, Option<Rc<Pixmap>>>>,
    pub colours: DockColours,
    badge_art: Option<Rc<super::telegram::TelegramArt>>,
}

impl DockResources {
    pub fn new(themes: IconThemes, chain: Vec<String>, colours: DockColours, badge_art: Option<Rc<super::telegram::TelegramArt>>) -> DockResources {
        DockResources { themes: RefCell::new(themes), chain, cache: RefCell::new(HashMap::new()), colours, badge_art }
    }

    /// `Kirigami.Icon { source: name; width: height: box_logical }` at `dpr`: THE ONE CALL into `render/icons.rs`. A null icon (`None`)
    /// draws nothing (a `Kirigami.Icon` without a source), a name the theme does not know draws the fallback icon of the lookup.
    pub fn icon(&self, name: Option<&str>, box_logical: f64, dpr: f64) -> Option<Rc<Pixmap>> {
        let name = name.filter(|n| !n.is_empty())?;
        // the whole bit pattern of the size: `as u32` kept the low half of the mantissa, which is zero for every whole size, so
        // 44, 62 and 88 px shared one entry and a changed dock scale went on drawing the old resolution (P1-4)
        let key = (name.to_string(), box_logical.to_bits(), dpr.to_bits());
        if let Some(hit) = self.cache.borrow().get(&key) {
            return hit.clone();
        }
        let chain: Vec<&str> = self.chain.iter().map(String::as_str).collect();
        let made = self.themes.borrow_mut().kirigami_icon(&chain, name, box_logical, dpr).map(Rc::new);
        self.cache.borrow_mut().insert(key, made.clone());
        made
    }
}

// ---------------------------------------------------------------------------------------------------------------
// the item
// ---------------------------------------------------------------------------------------------------------------

/// Where a shown slot is, in panel logical px.
#[derive(Clone, Debug, PartialEq)]
pub struct SlotRect {
    pub row: usize,
    pub rect: LRect,
}

/// The shown slots from the right edge of the applet leftwards, in the cells of the row ([`DockRow::cells`], the layout's too).
pub fn slot_rects_from_states(dock: &LRect, states: &[SlotState], settings: &Settings) -> Vec<SlotRect> {
    let shown: Vec<usize> = states.iter().filter(|s| s.shown).map(|s| s.row).collect();
    let cells = settings.row(shown.len()).cells(dock);
    shown.into_iter().zip(cells.into_iter().rev()).map(|(row, rect)| SlotRect { row, rect }).collect()
}

pub fn slot_rects(dock: &LRect, rows: &[TopRow], settings: &Settings) -> Vec<SlotRect> {
    slot_rects_from_states(dock, &slot_states(rows, settings), settings)
}

/// TasksModel supplies the desktop file in launcher_url; app_id is the fallback for window rows.
pub fn launcher_state<'a>(row: &TopRow, unity: &'a UnityState) -> Option<&'a LauncherState> {
    let url = row.launcher_url.split('?').next().unwrap_or("");
    let id = url.strip_prefix("applications:").or_else(|| url.strip_prefix("application://"));
    id.and_then(|id| unity.app(id)).or_else(|| {
        (!row.app_id.is_empty()).then(|| format!("{}.desktop", row.app_id.trim_end_matches(".desktop")))
            .and_then(|id| unity.app(&id))
    })
}

pub fn progress_rect(icon_x: f64, icon_y: f64, icon_size: f64, fraction: f64) -> (LRect, LRect) {
    let track = LRect { x: icon_x, y: icon_y + icon_size - 3.0, w: icon_size, h: 3.0 };
    let fill = LRect { w: icon_size * fraction.clamp(0.0, 1.0), ..track };
    (track, fill)
}

pub fn badge_label(count: i64) -> String {
    if count > 999 { "999+".to_owned() } else { count.to_string() }
}

/// Where the dock is drawn.
#[derive(Clone, Copy, Debug)]
pub struct Geometry {
    /// the applet's slot rectangle, panel logical px
    pub dock: LRect,
    /// the window it is drawn into
    pub view: View,
    pub dpr: f64,
    /// device size of the window
    pub size: (u32, u32),
}

pub struct DockItem {
    dock: LRect,
    settings: Settings,
    view: View,
    dpr: f64,
    res: Rc<DockResources>,
    output: Option<String>,
    feed: DockFeed,
    unity: UnityState,
    rows: Vec<TopRow>,
    states: Vec<SlotState>,
    /// the row count the layout was made for (`row.width`): a change asks for a new layout
    laid_out: usize,
    /// slots whose list / menu is open or that are dragged (keys), plus the hovered one
    open: Option<Key>,
    /// the slot the pointer is on: a place, not an application, so that whatever comes to stand there is lit
    hover: Option<usize>,
    bounds: IRect,
    layer: Option<Pixmap>,
    paints: u32,
    slot_rects: Vec<SlotRect>,
}

impl DockItem {
    /// `geometry`: the applet's slot rectangle and the window it is drawn into; `output`: the connector name of
    /// the panel (the key into the feed); `laid_out`: how many slots the layout reserved.
    pub fn new(geometry: Geometry, settings: Settings, res: Rc<DockResources>, output: Option<String>, laid_out: usize) -> DockItem {
        let Geometry { dock, view, dpr, size } = geometry;
        // the icons overflow their slot by 8 % and the panel window clips them, not the applet
        let pad = 5.0;
        let bounds = IRect::covering(dock.x - pad, dock.y - pad, dock.w + 2.0 * pad, dock.h + 2.0 * pad, dpr).clip_to(size);
        DockItem { dock, settings, view, dpr, res, output, feed: DockFeed::default(), unity: UnityState::new(), rows: Vec::new(), states: Vec::new(), laid_out, open: None, hover: None, bounds, layer: None, paints: 0, slot_rects: Vec::new() }
    }

    pub fn rows(&self) -> &[TopRow] {
        &self.rows
    }

    pub fn states(&self) -> &[SlotState] {
        &self.states
    }

    pub fn shown(&self) -> usize {
        self.states.iter().filter(|s| s.shown).count()
    }

    /// How often the picture was composed (not per paint).
    pub fn paints(&self) -> u32 {
        self.paints
    }

    /// The shown slots left to right (the order of the hit areas of step 3.3).
    pub fn slot_rects(&self) -> Vec<SlotRect> {
        self.slot_rects.clone()
    }

    fn select(&mut self) -> bool {
        let rows = self.output.as_ref().and_then(|o| self.feed.views.get(o)).cloned().unwrap_or_default();
        let open = self.output.as_ref().and_then(|o| self.feed.open.get(o)).cloned();
        if rows == self.rows && open == self.open {
            return false;
        }
        self.states = slot_states(&rows, &self.settings);
        self.rows = rows;
        let mut rects = slot_rects_from_states(&self.dock, &self.states, &self.settings);
        rects.reverse();
        self.slot_rects = rects;
        self.open = open.filter(|k| self.rows.iter().any(|r| &r.key == k));
        self.layer = None;
        true
    }

    /// A list or a menu opened on the slot with this key (or closed: `None`): the slot is lit (`listAnchor === slot && listVisible`).
    pub fn set_open(&mut self, key: Option<Key>) -> Option<IRect> {
        if self.open == key {
            return None;
        }
        self.open = key;
        self.layer = None;
        Some(self.bounds)
    }

    fn opacity_of(&self, key: &Key) -> f64 {
        let under = self.hover.and_then(|cell| self.slot_rects.get(cell)).and_then(|s| self.rows.iter().find(|r| r.index == s.row));
        if under.is_some_and(|r| &r.key == key) || self.open.as_ref() == Some(key) { 1.0 } else { DIM }
    }

    fn dev(&self, x: f64, y: f64, w: f64, h: f64) -> (f64, f64, f64, f64) {
        quad((x, y), (w, h), &self.view)
    }

    fn rounded(x0: f64, y0: f64, x1: f64, y1: f64, r: f64) -> Option<tiny_skia::Path> {
        let k = 0.552_284_75 * r;
        let (x0, y0, x1, y1, r) = (x0 as f32, y0 as f32, x1 as f32, y1 as f32, r as f32);
        let k = k as f32;
        let mut pb = PathBuilder::new();
        pb.move_to(x0 + r, y0);
        pb.line_to(x1 - r, y0);
        pb.cubic_to(x1 - r + k, y0, x1, y0 + r - k, x1, y0 + r);
        pb.line_to(x1, y1 - r);
        pb.cubic_to(x1, y1 - r + k, x1 - r + k, y1, x1 - r, y1);
        pb.line_to(x0 + r, y1);
        pb.cubic_to(x0 + r - k, y1, x0, y1 - r + k, x0, y1 - r);
        pb.line_to(x0, y0 + r);
        pb.cubic_to(x0, y0 + r - k, x0 + r - k, y0, x0 + r, y0);
        pb.close();
        pb.finish()
    }

    /// A `Rectangle { radius: 1 }` of the logical rectangle in `colour` at `alpha`.
    fn fill_rect(&self, layer: &mut Pixmap, origin: IRect, r: &LRect, colour: [u8; 3], alpha: f64) {
        let (x0, x1, y0, y1) = self.dev(r.x, r.y, r.w, r.h);
        let radius = (self.dpr).max(0.5);
        let (ox, oy) = (f64::from(origin.x0), f64::from(origin.y0));
        let Some(path) = Self::rounded(x0 - ox, y0 - oy, x1 - ox, y1 - oy, radius.min((x1 - x0) / 2.0).min((y1 - y0) / 2.0)) else { return };
        let mut paint = Paint::default();
        paint.set_color_rgba8(colour[0], colour[1], colour[2], (alpha * 255.0).round() as u8);
        paint.anti_alias = true;
        layer.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }

    /// The gradient strip at the right end of the bar: `Gradient.Horizontal` transparent -> `rgba(0, 0, 0, 0.45)`.
    fn fill_gradient(&self, layer: &mut Pixmap, origin: IRect, r: &LRect, alpha: f64) {
        let (x0, x1, y0, y1) = self.dev(r.x, r.y, r.w, r.h);
        let (ox, oy) = (f64::from(origin.x0) as f32, f64::from(origin.y0) as f32);
        let a = (0.45 * alpha) as f32;
        let stops = vec![GradientStop::new(0.0, tiny_skia::Color::from_rgba(0.0, 0.0, 0.0, 0.0).unwrap_or(tiny_skia::Color::TRANSPARENT)), GradientStop::new(1.0, tiny_skia::Color::from_rgba(0.0, 0.0, 0.0, a).unwrap_or(tiny_skia::Color::TRANSPARENT))];
        let Some(shader) = LinearGradient::new(Point::from_xy(x0 as f32 - ox, 0.0), Point::from_xy(x1 as f32 - ox, 0.0), stops, SpreadMode::Pad, Transform::identity()) else { return };
        let paint = Paint { shader, anti_alias: false, ..Paint::default() };
        let Some(rect) = tiny_skia::Rect::from_ltrb(x0 as f32 - ox, y0 as f32 - oy, x1 as f32 - ox, y1 as f32 - oy) else { return };
        layer.fill_rect(rect, &paint, Transform::identity(), None);
    }

    fn compose(&mut self) {
        self.paints += 1;
        let b = self.bounds;
        let Some(mut layer) = Pixmap::new(b.width().max(1) as u32, b.height().max(1) as u32) else { return };
        let colours = self.res.colours;
        let isz = self.settings.icon_size();
        for slot in self.slot_rects.iter().rev() {
            let (Some(row), Some(state)) = (self.rows.iter().find(|r| r.index == slot.row), self.states.iter().find(|s| s.row == slot.row)) else { continue };
            let opacity = self.opacity_of(&row.key);
            // the icon: centred in the slot, scaled about its centre
            let icon_x = slot.rect.x + js_round(slot.rect.w / 2.0) - js_round(isz / 2.0);
            if let Some(icon) = self.res.icon(row.icon.as_deref(), isz, self.dpr) {
                let (cx, cy) = (icon_x + isz / 2.0, slot.rect.y + isz / 2.0);
                let s = isz * ICON_SCALE;
                let (x0, x1, y0, y1) = self.dev(cx - s / 2.0, cy - s / 2.0, s, s);
                let t = Transform::from_translate((x0 - f64::from(b.x0)) as f32, (y0 - f64::from(b.y0)) as f32).pre_scale(((x1 - x0) / f64::from(icon.width())) as f32, ((y1 - y0) / f64::from(icon.height())) as f32);
                let paint = PixmapPaint { opacity: (opacity * if row.is_launcher { LAUNCHER_ICON_OPACITY } else { 1.0 }) as f32, quality: FilterQuality::Bilinear, ..PixmapPaint::default() };
                layer.draw_pixmap(0, 0, icon.as_ref().as_ref(), &paint, t, None);
            }
            // the bar
            if state.window_count > 0 {
                let w = if row.active { self.settings.px(42.0) } else { self.settings.px(30.0) };
                let bar = LRect { x: slot.rect.x + js_round(slot.rect.w / 2.0) - js_round(w / 2.0), y: slot.rect.y + isz - 3.0, w, h: 3.0 };
                self.fill_rect(&mut layer, b, &bar, if row.active { colours.light } else { colours.muted }, opacity);
                if state.window_count > 1 {
                    let gw = (w * 0.12).max(4.0);
                    let strip = LRect { x: bar.x + bar.w - gw, y: bar.y, w: gw, h: 3.0 };
                    self.fill_gradient(&mut layer, b, &strip, opacity);
                }
            }
            // the attention mark
            if state.shown && (row.demanding || state.extra_attention > 0) {
                let (mw, mh) = (self.settings.px(6.0), self.settings.px(3.0));
                let mark = LRect { x: slot.rect.x + js_round(slot.rect.w / 2.0) - js_round(mw / 2.0), y: slot.rect.y + isz - 5.0 - mh, w: mw, h: mh };
                self.fill_rect(&mut layer, b, &mark, colours.light, opacity);
            }
            if let Some(unity) = launcher_state(row, &self.unity) {
                if let Some(fraction) = unity.progress_bar() {
                    let (track, fill) = progress_rect(icon_x, slot.rect.y, isz, fraction);
                    self.fill_rect(&mut layer, b, &track, colours.muted, 1.0);
                    if fill.w > 0.0 { self.fill_rect(&mut layer, b, &fill, colours.accent, 1.0); }
                }
                if let (Some(count), Some(art)) = (unity.badge(), self.res.badge_art.as_ref()) {
                    let label = badge_label(count);
                    if let Some(pill) = art.pill(&label) {
                        let (x0, x1, y0, y1) = self.dev(icon_x + isz - f64::from(pill.width()), slot.rect.y + 1.0, f64::from(pill.width()), f64::from(pill.height()));
                        let t = Transform::from_translate((x0 - f64::from(b.x0)) as f32, (y0 - f64::from(b.y0)) as f32).pre_scale(((x1 - x0) / f64::from(pill.width())) as f32, ((y1 - y0) / f64::from(pill.height())) as f32);
                        layer.draw_pixmap(0, 0, pill.as_ref().as_ref(), &PixmapPaint::default(), t, None);
                    }
                }
            }
        }
        self.layer = Some(layer);
    }
}

impl Item for DockItem {
    fn kind(&self) -> &str {
        "dock"
    }

    fn bounds(&self) -> IRect {
        self.bounds
    }

    fn rects(&self) -> Vec<(&'static str, IRect)> {
        vec![("dock", self.bounds)]
    }

    fn paint_static(&mut self, _cx: &mut StaticCx<'_>) {}

    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        if self.layer.is_none() {
            self.compose();
        }
        if let Some(layer) = &self.layer {
            blit_over(canvas, layer, self.bounds.x0, self.bounds.y0, clip);
        }
    }

    fn set_output(&mut self, name: Option<&str>) -> Option<IRect> {
        if self.output.as_deref() == name {
            return None;
        }
        self.output = name.map(String::from);
        self.select().then_some(self.bounds)
    }

    fn set_lit_cell(&mut self, cell: usize, lit: bool) -> Option<IRect> {
        let new = if lit { Some(cell) } else if self.hover == Some(cell) { None } else { return None };
        if self.hover == new {
            return None;
        }
        self.hover = new;
        self.layer = None;
        Some(self.bounds)
    }

    /// `None` on purpose: `Scene::strip_cells` publishes the cells of the workspace strip (`digits.screen.json`) and takes the first
    /// item that has any; the dock's slots light through `Scene::set_lit` by the `dock-slot` kind and need no cells here.
    fn cells(&self) -> Option<&[LRect]> {
        None
    }

    fn feed(&mut self, feed: &Feed, _now_ms: i64) -> Option<IRect> {
        match feed {
            Feed::Dock(f) => {
                self.feed = (**f).clone();
                self.select().then_some(self.bounds)
            }
            Feed::Unity(next) => {
                let damage = self.slot_rects.iter().filter_map(|slot| {
                    let row = self.rows.iter().find(|row| row.index == slot.row)?;
                    (launcher_state(row, &self.unity) != launcher_state(row, next)).then(|| {
                        IRect::covering(slot.rect.x, slot.rect.y, slot.rect.w, slot.rect.h, self.dpr)
                    })
                }).reduce(IRect::union);
                self.unity = (**next).clone();
                if damage.is_some() { self.layer = None; }
                damage
            }
            _ => None,
        }
    }

    fn needs_relayout(&self) -> bool {
        self.shown() != self.laid_out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::unity::{Event as UnityEvent, Properties as UnityProperties};

    fn row(i: usize, app: &str) -> TopRow {
        TopRow {
            index: i,
            key: format!("k{i}"),
            app_id: app.into(),
            app_name: app.into(),
            launcher_url: format!("applications:{app}.desktop"),
            is_window: true,
            is_launcher: false,
            is_startup: false,
            is_group_parent: false,
            demanding: false,
            active: false,
            minimized: false,
            title: format!("{app} {i}"),
            icon: Some(app.into()),
            desktops: Vec::new(),
            child_count: 0,
            children: Vec::new(),
            uuid: format!("{{{i}}}"),
            pinned: false,
        }
    }

    fn launcher(i: usize, app: &str) -> TopRow {
        TopRow { is_window: false, is_launcher: true, uuid: String::new(), ..row(i, app) }
    }

    fn urgent(mut r: TopRow) -> TopRow {
        r.demanding = true;
        r
    }

    fn startup(i: usize, app: &str, pinned: bool) -> TopRow {
        TopRow { is_window: false, is_startup: true, pinned, uuid: String::new(), ..row(i, app) }
    }

    fn group(i: usize, app: &str, n: usize) -> TopRow {
        let children = (0..n).map(|c| Child { key: format!("c{c}"), uuid: format!("{{{i}.{c}}}"), title: format!("t{c}"), icon: None, active: false, minimized: false, demanding: false, desktops: vec![] }).collect();
        TopRow { is_group_parent: true, child_count: n, children, uuid: String::new(), ..row(i, app) }
    }

    // parity: DIX-003
    #[test]
    fn two_rows_are_the_same_app_by_url_or_by_app_id_ignoring_case_and_empties() {
        let a = row(0, "kitty");
        let mut b = row(1, "other");
        b.launcher_url = "APPLICATIONS:kitty.desktop".into();
        assert!(same_app(&a, &b), "equal URLs, case-insensitive");
        let mut c = row(2, "KITTY");
        c.launcher_url = String::new();
        assert!(same_app(&a, &c), "equal app ids, case-insensitive");
        let mut d = row(3, "");
        d.launcher_url = String::new();
        let mut e = row(4, "");
        e.launcher_url = String::new();
        assert!(!same_app(&d, &e), "two empty identities are not the same app");
        assert!(!same_app(&a, &row(5, "firefox")));
    }

    // parity: DIX-004
    #[test]
    fn an_urgent_window_folds_onto_a_calm_window_of_its_app() {
        let rows = vec![row(0, "kitty"), urgent(row(1, "kitty")), row(2, "gimp")];
        assert_eq!(fold_target(&rows, &rows[1]), Some(0));
        assert_eq!(fold_target(&rows, &rows[0]), None, "a calm row never folds");
        assert_eq!(fold_target(&rows, &rows[2]), None);
    }

    // parity: DIX-004: an urgent-only app keeps ONE slot, the lowest index
    #[test]
    fn urgent_only_windows_of_one_app_keep_the_lowest_index() {
        let rows = vec![urgent(row(0, "kitty")), urgent(row(1, "kitty")), urgent(row(2, "kitty"))];
        assert_eq!(fold_target(&rows, &rows[0]), None, "the first keeps its slot");
        assert_eq!(fold_target(&rows, &rows[1]), Some(0));
        assert_eq!(fold_target(&rows, &rows[2]), Some(0));
        // a launcher row of the app is not a window: it is no target
        let rows = vec![launcher(0, "kitty"), urgent(row(1, "kitty"))];
        assert_eq!(fold_target(&rows, &rows[1]), None);
    }

    // parity: DIX-005
    #[test]
    fn the_attention_count_is_the_urgent_rows_folded_onto_the_slot() {
        let rows = vec![row(0, "kitty"), urgent(row(1, "kitty")), urgent(row(2, "kitty")), urgent(row(3, "gimp"))];
        assert_eq!(attention_count(&rows, 0), 2);
        assert_eq!(attention_count(&rows, 3), 0, "the lone urgent gimp keeps its own slot and counts nothing on it");
        assert_eq!(attention_count(&rows, 9), 0);
    }

    // parity: DCK-004
    #[test]
    fn the_hidden_list_is_a_substring_of_the_lower_cased_app_id_and_url() {
        let s = Settings::new(1.0);
        assert!(s.is_hidden("org.telegram.desktop", "applications:org.telegram.desktop.desktop"));
        assert!(s.is_hidden("", "applications:Telegram.desktop"));
        assert!(!s.is_hidden("kitty", "applications:kitty.desktop"));
        let none = Settings { hidden: vec![String::new()], on_bar: vec![String::new()], scale: 1.0 };
        assert!(!none.is_hidden("anything", "applications:x.desktop"), "an empty entry never matches");
        assert!(!none.is_hidden("", "applications:.desktop"));
    }

    #[test]
    fn a_telegram_slot_uses_the_same_desktop_id_rule_when_shown() {
        let mut settings = Settings::new(1.0);
        settings.hidden.clear();
        let telegram = launcher(0, "org.telegram.desktop");
        assert!(slot_states(std::slice::from_ref(&telegram), &settings)[0].shown);
        let mut unity = UnityState::new();
        unity.apply(UnityEvent::Update {
            desktop_id: "org.telegram.desktop.desktop".into(), sender: ":1.8".into(),
            properties: UnityProperties { count: Some(4), count_visible: Some(true), ..UnityProperties::default() },
        });
        assert_eq!(launcher_state(&telegram, &unity).and_then(LauncherState::badge), Some(4));
        assert_eq!(unity.count(), 4, "the dedicated Telegram item reads that same entry");
    }

    #[test]
    fn dock_badge_caps_at_999_plus() {
        assert_eq!(badge_label(999), "999");
        assert_eq!(badge_label(1000), "999+");
    }

    // parity: DCK-005 DCK-006 DCK-007
    #[test]
    fn a_slot_is_shown_unless_hidden_folded_or_an_unpinned_startup() {
        let s = Settings::new(1.0);
        let mut tg = row(4, "org.telegram.desktop");
        tg.launcher_url = "applications:org.telegram.desktop.desktop".into();
        let rows = vec![row(0, "kitty"), urgent(row(1, "kitty")), startup(2, "gimp", false), startup(3, "firefox", true), tg];
        let shown: Vec<bool> = slot_states(&rows, &s).iter().map(|x| x.shown).collect();
        assert_eq!(shown, [true, false, false, true, false], "kitty, folded urgent kitty, unpinned startup, pinned startup, telegram");
        assert_eq!(shown_count(&rows, &s), 2);
    }

    // parity: DCK-008
    #[test]
    fn the_window_count_is_children_or_one_plus_the_folded_urgent_windows() {
        let s = Settings::new(1.0);
        let rows = vec![group(0, "kitty", 3), urgent(row(1, "kitty")), row(2, "gimp"), launcher(3, "dolphin")];
        let st = slot_states(&rows, &s);
        assert_eq!((st[0].base_window_count, st[0].extra_attention, st[0].window_count), (3, 1, 4));
        assert_eq!(st[2].window_count, 1, "a plain window row counts one");
        assert_eq!(st[3].window_count, 0, "a launcher row has no windows");
    }

    // parity: DCK-009 DCK-013
    #[test]
    fn the_slots_sit_at_the_right_edge_index_zero_rightmost_and_hidden_ones_take_no_room() {
        let s = Settings::new(1.0);
        let dock = LRect { x: 334.0, y: 4.0, w: 589.0, h: 39.0 };
        let mut hidden = row(1, "org.telegram.desktop");
        hidden.launcher_url = "applications:org.telegram.desktop.desktop".into();
        let rows = vec![launcher(0, "kitty"), hidden, launcher(2, "firefox"), launcher(3, "dolphin")];
        let rects = slot_rects(&dock, &rows, &s);
        assert_eq!(rects.iter().map(|r| (r.row, r.rect.x, r.rect.y, r.rect.w, r.rect.h)).collect::<Vec<_>>(), vec![(0, 879.0, 2.0, 44.0, 44.0), (2, 835.0, 2.0, 44.0, 44.0), (3, 791.0, 2.0, 44.0, 44.0)], "the 0.5 oracle: first mouse area x 879, y 2, 44 x 44");
        // at item scale 1.4 the slot is round(44 * 1.4) = 62 wide and the icon box 62
        let s14 = Settings::new(1.4);
        assert_eq!((s14.px(44.0), s14.icon_size()), (62.0, 62.0));
    }

    // parity: DIX-009 DIX-027
    #[test]
    fn the_list_of_a_slot_has_the_children_of_the_selected_group_and_the_folded_urgent_windows_sorted_by_desktop() {
        let mut g = group(0, "kitty", 2);
        g.children[0].desktops = vec!["d2".into()];
        g.children[1].desktops = vec!["d1".into()];
        let mut u = urgent(row(1, "kitty"));
        u.desktops = vec!["d3".into()];
        let rows = vec![g, u];
        let ids: Vec<String> = ["d1", "d2", "d3"].iter().map(|s| s.to_string()).collect();
        let listed = windows_of(&rows, 0, Some(0), &ids);
        assert_eq!(listed.iter().map(|w| (w.child, w.uuid.as_str())).collect::<Vec<_>>(), vec![(Some(1), "{0.1}"), (Some(0), "{0.0}"), (None, "{1}")], "d1, d2, then the urgent window of d3");
        // a group that is not the selected one is listed as one window row (the original does the same: IsWindow of a group is the first child's)
        let listed = windows_of(&rows, 0, None, &ids);
        assert_eq!(listed.iter().map(|w| w.child).collect::<Vec<_>>(), vec![None, None]);
        // a launcher row has no windows
        assert!(windows_of(&[launcher(0, "kitty")], 0, None, &ids).is_empty());
        // a window on no desktop sorts first (-1)
        let mut a = row(0, "a");
        a.desktops = vec!["d2".into()];
        let b = row(1, "b");
        assert_eq!(windows_of(&[a, urgent(b)], 0, None, &ids).len(), 1, "an urgent row of another app is not folded here");
    }

    // parity: DCK-022 / DIX-002: the delegate signature changes with every role the QML watches
    #[test]
    fn a_role_change_changes_the_signature() {
        let a = row(0, "kitty");
        let mut b = a.clone();
        assert_eq!(a.signature(), b.signature());
        b.title = "other".into();
        assert_ne!(a.signature(), b.signature());
        let mut c = a.clone();
        c.minimized = true;
        assert_ne!(a.signature(), c.signature());
        let mut d = a.clone();
        d.index = 3;
        assert_ne!(a.signature(), d.signature());
    }

    #[test]
    fn the_theme_colours_come_from_light_and_muted() {
        let c = DockColours::from_theme(r##"{"light":"#112233","muted":"#445566","accent":"#778899"}"##);
        assert_eq!((c.light, c.muted, c.accent), ([0x11, 0x22, 0x33], [0x44, 0x55, 0x66], [0x77, 0x88, 0x99]));
        assert_eq!(DockColours::from_theme("{}"), DockColours { light: [0x48, 0xda, 0xf9], muted: [0x5b, 0x6b, 0x76], accent: [0x0d, 0x8e, 0xcb] });
    }

    #[test]
    fn dock_item_caches_slot_rects_and_publishes_no_strip_cells() {
        let rows = vec![launcher(0, "kitty"), launcher(1, "firefox")];
        let mut feed = DockFeed::default();
        feed.views.insert("Virtual-0".into(), rows);
        let res = Rc::new(DockResources::new(IconThemes::with_bases(vec![]), vec![], DockColours::from_theme("{}"), None));
        let mut it = DockItem::new(Geometry { dock: LRect { x: 100.0, y: 4.0, w: 300.0, h: 39.0 }, view: View::Uniform(1.0), dpr: 1.0, size: (600, 47) }, Settings::new(1.0), res, Some("Virtual-0".into()), 2);
        it.feed(&Feed::Dock(Box::new(feed)), 0);
        assert!(it.cells().is_none(), "the dock has no strip cells: `Scene::strip_cells` must not pick it up");
        assert_eq!(it.slot_rects().len(), 2, "the slot rectangles are kept from `select`");
    }

    #[test]
    fn an_application_on_the_bar_hides_its_own_rows_only() {
        let theme = crate::settings::pyvalue::Value::Object(Vec::new());
        let mut items = crate::settings::effective(&crate::settings::Config::defaults(), &theme, &crate::settings::DesktopDirs { dirs: vec![] }).expect("effective");
        for id in ["steam", "Steam.desktop"] {
            items.iter_mut().find(|i| i.kind == "sni").expect("sni").app = Some(id.into());
            let s = Settings::for_items(1.0, &items);
            assert!(s.is_hidden("steam", ""), "{id}: by the app id");
            assert!(s.is_hidden("", "applications:Steam.desktop?iconData=x"), "{id}: by the launcher");
            for other in ["steam_app_730", "steamwebhelper", "com.example.steam"] {
                assert!(!s.is_hidden(other, &format!("applications:{other}.desktop")), "{id}: {other} is another program");
            }
            assert!(!s.is_hidden("", "file:///opt/steam/game"), "{id}: a place is not a program");
            assert!(s.is_hidden("org.telegram.desktop", "applications:org.telegram.desktop.desktop"), "Telegram as ever");
        }
        // an id that ends in `.desktop` itself
        items.iter_mut().find(|i| i.kind == "sni").expect("sni").app = Some("org.chat.desktop".into());
        let s = Settings::for_items(1.0, &items);
        assert!(s.is_hidden("org.chat.desktop", "") && s.is_hidden("", "applications:org.chat.desktop.desktop"));
        items.iter_mut().find(|i| i.kind == "sni").expect("sni").visible = false;
        assert!(!Settings::for_items(1.0, &items).is_hidden("steam", "applications:steam.desktop"), "not on the bar: in the dock");
    }
}
