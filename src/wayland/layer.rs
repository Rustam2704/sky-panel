//! One panel layer surface per output with the exact values of the original (geometry.rs, R5 2.1) and the surface extras:
//! fractional scale + viewport, blur region, shadow, slide.
//!
//! The first request of every object is already final: layer 2 "dock", anchor top|left|right, size (0, 47), exclusive zone 47,
//! exclusive edge top, margin 0, keyboard none, then one buffer-less commit. (Qt in the original creates the surface
//! bottom-anchored and flips it; R5 2.2. The only time the original is already final is the re-plug case, R5 3 +229 ms.)
//! Ported from: cosmic-panel `wp_fractional_scaling.rs` / `wp_viewporter.rs` (themselves winit's) for the scale objects,
//! lnp-dock `main.rs:135-180` for the layer sequence; blur/shadow/slide/cursor-shape have no ready crate here
//! («готовой поддержки не нашёл»), the requests are the ones in the original's wire trace.

use smithay_client_toolkit::compositor::{CompositorState, Region};
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use wayland_client::protocol::{wl_output::WlOutput, wl_shm, wl_surface::WlSurface};
use wayland_client::{Proxy, QueueHandle};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::WpFractionalScaleV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::ext::background_effect::v1::client::ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1;

use super::app::{App, Globals};
use super::output::Role;
use super::protocols::layer_shell::client::zwlr_layer_shell_v1::Layer;
use super::protocols::layer_shell::client::zwlr_layer_surface_v1::{Anchor, ZwlrLayerSurfaceV1};
use super::protocols::shadow::client::org_kde_kwin_shadow::OrgKdeKwinShadow;
use super::protocols::slide::client::org_kde_kwin_slide::OrgKdeKwinSlide;
use super::app::{FrameData, PanelData, Plain};
use crate::geometry::{self, Placement};
use crate::items::{Feed, FireAssets, Scene, SceneInputs};
use crate::log;
use crate::dbus::popupstate;
use crate::render::frame::{BufferError, Canvas, Damage, IRect};
use super::surfaces::{AreaInfo, AreaRef};
use super::input::{opacity, press_flips_underline, Area, Button, Effect, Ev, HitTable, Interaction, Source};
use crate::items::tray::{chosen_item, TrayChange, TrayEntry, TrayEvent};
use crate::tray::ctl::TrayClick;

/// What a panel asks the application to do after an input event (the application owns the bus).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelAction {
    /// a click on digit `n` of the workspace strip (1-based)
    SwitchDesktop(u32),
}

/// Who a panel is: the connector name of its output (if known) and the role derived from it.
pub struct Identity {
    pub name: Option<String>,
    pub role: Role,
}

/// The layer surface that carries the panel on one output, with its helper objects.
pub struct Panel {
    pub id: u32,
    pub output: WlOutput,
    /// Connector name the compositor sent on this `wl_output` (`None` until it is known); never guessed.
    pub output_name: Option<String>,
    pub role: Role,
    surface: WlSurface,
    layer: ZwlrLayerSurfaceV1,
    viewport: WpViewport,
    fractional: Option<WpFractionalScaleV1>,
    blur: Option<ExtBackgroundEffectSurfaceV1>,
    shadow: Option<OrgKdeKwinShadow>,
    slide: Option<OrgKdeKwinSlide>,
    /// Preferred scale times 120; 120 until a `preferred_scale` event arrives (the original gets none at scale 1.0).
    scale120: u32,
    /// Logical size of the last `configure`, `None` before the first one.
    logical: Option<(u32, u32)>,
    /// The size for which the input/blur regions were last set (they follow the surface size, R5 2.1).
    regions_for: Option<(u32, u32)>,
    /// Step 1.4: the picture of this surface, the items drawn into it and what is still to be committed.
    draw: Draw,
}

/// The drawing state of one panel (step 1.4).
struct Draw {
    /// `(logical size, scale120)` the canvas and scene were built for
    built_for: Option<((u32, u32), u32)>,
    canvas: Option<Canvas>,
    scene: Option<Scene>,
    /// damage (device px) painted into the canvas's future, not yet committed
    pending: Damage,
    /// commits paced by the compositor's `wl_surface.frame` callbacks (review A1)
    pacer: Pacer,
    /// the last `take` failed (all buffers busy or the pool failed): logged once on the way in, not on every retry
    buffer_failed: bool,
    /// `fireVisible` of step 1.7 for this panel: false = it is not on screen (locked, screen off, or under a fullscreen window:
    /// `data::state`); everything it draws waits for the verdict to turn
    visible: bool,
    /// commits made (observable in the bench log: `commit` events are counted by the checker from the wire, this one is for tests)
    commits: u64,
    /// Step 1.5: hover / press / underline state of every input source on this panel (built with the scene)
    interaction: Option<Interaction>,
    /// Step 2.4b: the published popup state and where this panel sits (set by `Panel::popup`); the underline is derived from it again
    /// whenever the layout changes (the original's `popupOpen` binding follows the item geometry)
    popup: Option<(popupstate::Active, popupstate::PanelGeometry)>,
    /// Step 3.5: the strip's cells may have moved (scene rebuilt, output named): the app publishes `digits.<output>.json` again
    strip_dirty: bool,
}

/// One redraw request per surface: after a commit the next one waits for the `wl_surface.frame` callback of the previous one
/// (damage added meanwhile stays pending = the surface is dirty); a commit that could not get a buffer leaves the damage pending too
/// and asks for a callback, so the callback serves the retry (review A1).
#[derive(Default)]
struct Pacer {
    /// generation of the outstanding `wl_surface.frame` request; `None` = no callback is expected
    wait: Option<u32>,
    generation: u32,
}

impl Pacer {
    /// The compositor has not yet shown the previous commit: new damage waits for its callback.
    fn must_wait(&self) -> bool {
        self.wait.is_some()
    }

    /// A commit is going out: the generation of the frame request to make with it (`None` = one is outstanding already).
    fn ask(&mut self) -> Option<u32> {
        if self.wait.is_some() {
            return None;
        }
        self.generation = self.generation.wrapping_add(1);
        self.wait = Some(self.generation);
        Some(self.generation)
    }

    /// A frame callback: true = it is the outstanding one, the dirty surface is drawn now.
    fn done(&mut self, wait: u32) -> bool {
        if self.wait != Some(wait) {
            return false; // a callback of an earlier wait that was reset
        }
        self.wait = None;
        true
    }

    /// An explicit full repaint or a hidden surface: no callback is waited for (the compositor may never send it).
    fn reset(&mut self) {
        self.wait = None;
    }
}

impl Draw {
    fn new() -> Draw {
        Draw { built_for: None, canvas: None, scene: None, pending: Damage::new(), pacer: Pacer::default(), buffer_failed: false, visible: true, commits: 0, interaction: None, popup: None, strip_dirty: false }
    }
}

impl Panel {
    /// Create the surface and every object on it, with final values, and commit once without a buffer.
    pub fn create(
        g: &Globals,
        compositor: &CompositorState,
        shadow_buffer: Option<&Buffer>,
        qh: &QueueHandle<App>,
        id: u32,
        output: WlOutput,
        who: Identity,
    ) -> Panel {
        let Identity { name: output_name, role } = who;
        let surface = compositor.create_surface(qh);
        let viewport = g.viewporter.get_viewport(&surface, qh, Plain);
        let fractional = g.fractional.as_ref().map(|m| m.get_fractional_scale(&surface, qh, PanelData { id }));
        let blur = g.blur.as_ref().map(|m| m.get_background_effect(&surface, qh, Plain));

        let layer = g.layer_shell.get_layer_surface(
            &surface,
            Some(&output),
            Layer::Top,
            geometry::NAMESPACE.to_string(),
            qh,
            PanelData { id },
        );
        layer.set_anchor(Anchor::Top | Anchor::Left | Anchor::Right);
        if layer.version() >= 5 {
            layer.set_exclusive_edge(geometry::EXCLUSIVE_EDGE);
        }
        layer.set_margin(geometry::MARGIN.0, geometry::MARGIN.1, geometry::MARGIN.2, geometry::MARGIN.3);
        layer.set_keyboard_interactivity(geometry::KEYBOARD_INTERACTIVITY);
        layer.set_size(geometry::SIZE.0, geometry::SIZE.1);
        layer.set_exclusive_zone(geometry::EXCLUSIVE_ZONE);

        let shadow = match (g.shadow.as_ref(), shadow_buffer) {
            (Some(m), Some(buf)) => {
                let s = m.create(&surface, qh, Plain);
                s.attach_bottom(buf.wl_buffer());
                let (l, t, r, b) = geometry::SHADOW_OFFSETS;
                s.set_left_offset(l);
                s.set_top_offset(t);
                s.set_right_offset(r);
                s.set_bottom_offset(b);
                s.commit();
                Some(s)
            }
            _ => None,
        };
        let slide = g.slide.as_ref().map(|m| {
            let s = m.create(&surface, qh, Plain);
            s.set_location(geometry::SLIDE_LOCATION);
            s.set_offset(geometry::SLIDE_OFFSET);
            s.commit();
            s
        });

        surface.commit();
        Panel {
            id,
            output,
            output_name,
            role,
            surface,
            layer,
            viewport,
            fractional,
            blur,
            shadow,
            slide,
            scale120: geometry::SCALE_DENOMINATOR,
            logical: None,
            regions_for: None,
            draw: Draw::new(),
        }
    }

    /// Name for messages: the connector, or `?` while it is unknown.
    pub fn label(&self) -> &str {
        self.output_name.as_deref().unwrap_or("?")
    }

    pub fn surface(&self) -> &WlSurface {
        &self.surface
    }

    /// `zwlr_layer_surface_v1.configure`: remember the size, acknowledge, draw.
    ///
    /// Width 0 is not a size: the panel asks for `geometry::SIZE` = (0, 47), anchored left and right, so it has no width of its own and
    /// the compositor's width is all there is (wlr-layer-shell-unstable-v1.xml, `set_size`/`configure`: "If the width or height
    /// arguments are zero, it means the client should decide its own window dimension"). Such a configure is acknowledged and nothing
    /// is laid out, drawn or committed for it; the panel stays unsized (or keeps its last real size) until a real one comes. Height 0
    /// is a real answer: the panel decides its own height.
    pub fn configure(
        &mut self,
        serial: u32,
        width: u32,
        height: u32,
        env: &mut DrawEnv<'_>,
    ) {
        self.layer.ack_configure(serial);
        if width == 0 {
            log::info("configure-unsized", &[("output", self.label()), ("width", "0"), ("height", &height.to_string())]);
            return;
        }
        let height = if height == 0 { geometry::HEIGHT } else { height };
        self.logical = Some((width, height));
        self.present(env);
    }

    /// `wp_fractional_scale_v1.preferred_scale`: the compositor may flap (168, 120, 168 within 100 ms in the original's
    /// trace, R5 2.1) — every event is applied; the destination is set again after each, as the original does.
    pub fn set_scale(&mut self, scale120: u32, env: &mut DrawEnv<'_>) {
        if scale120 == 0 || scale120 == self.scale120 {
            return;
        }
        self.scale120 = scale120;
        self.present(env);
    }

    /// Draw and commit again with the current size and scale (the screen came back, step 1.7: `screen_on` re-runs the items).
    pub fn redraw(&mut self, env: &mut DrawEnv<'_>) {
        self.present(env);
    }

    /// Placement of the surface once it is ON SCREEN: it has a real size from `configure` and a frame with a buffer was committed at
    /// that size (`None` before: the compositor has not sized it, or its first frame found no buffer). The popups, the dock and the
    /// tray place themselves against this, and so does the readiness for systemd: `Some` means the zone is in force.
    pub fn placement(&self) -> Option<Placement> {
        self.sized().filter(|_| self.draw.commits > 0)
    }

    /// The size and scale the surface is drawn at, known from the first real `configure` (a frame may not have been committed yet).
    fn sized(&self) -> Option<Placement> {
        self.logical.map(|logical| Placement { logical, scale120: self.scale120 })
    }

    /// Viewport destination, regions, the picture of `ceil(logical * scale)` px (the scene is rebuilt when the size or the scale
    /// changed), every item brought to now, then ONE commit with the whole surface as damage.
    fn present(&mut self, env: &mut DrawEnv<'_>) {
        let Some(placement) = self.sized() else { return };
        let (dw, dh) = placement.viewport_destination();
        self.viewport.set_destination(dw, dh);
        if self.regions_for != Some(placement.logical) {
            self.set_regions(placement, env.compositor);
            self.regions_for = Some(placement.logical);
        }
        let size = placement.buffer_size();
        let key = (placement.logical, placement.scale120);
        if self.draw.built_for != Some(key) && !self.rebuild(&placement, size, env) {
            return;
        }
        let now = env.inputs.now();
        if let Some(scene) = self.draw.scene.as_mut() {
            // every item shows the present: the clock's colon belongs to this second
            scene.on_second(now);
        }
        // an explicit full repaint: whatever deferred damage there was is part of it, and a frame callback that may never come
        // (the screen was off) is not waited for
        self.draw.pending.clear();
        self.draw.pending.add(IRect::full(size));
        self.draw.pacer.reset();
        self.flush(env);
    }

    /// New canvas and scene for a new size or scale (all shm buffers of the old size go with the old canvas).
    fn rebuild(&mut self, placement: &Placement, size: (u32, u32), env: &mut DrawEnv<'_>) -> bool {
        let dpr = f64::from(placement.scale120) / f64::from(geometry::SCALE_DENOMINATOR);
        // step 3.2: the dock's model is per output: the scene is laid out with this panel's rows
        env.inputs.build_output.clone_from(&self.output_name);
        let (Some(canvas), Some(mut scene)) = (Canvas::new(size), Scene::build_with_sni(env.inputs, placement.logical, size, dpr, env.tray_items)) else {
            log::error("paint-failed", &[("output", self.label()), ("size", &format!("{}x{}", size.0, size.1))]);
            return false;
        };
        scene.set_fire_visible(self.draw.visible);
        // step 3.5: the strip looks its desktop up by this panel's real output name (the replayed facts were applied before it was known)
        scene.set_output(self.output_name.as_deref());
        scene.repaint_static(env.inputs.text.as_mut());
        self.draw.strip_dirty = true;
        for entry in env.tray_entries {
            scene.tray_apply(TrayEvent::Added(entry.clone()));
        }
        // the new layout: hover is derived again from the pointer positions, the popup underline is carried by item key, and the fresh
        // scene is brought to that state before its first picture
        let table: HitTable = scene.hit_table().clone();
        let restore = match self.draw.interaction.as_mut() {
            Some(i) => i.replace_table(table),
            None => {
                self.draw.interaction = Some(Interaction::new(table));
                Vec::new()
            }
        };
        if let Some(i) = &self.draw.interaction {
            for e in &restore {
                visual(&mut scene, i, e);
            }
            for a in (0..i.table().areas.len()).filter(|a| i.under_pointer(*a)) {
                scene.set_hover(a, true);
            }
        }
        // 2.4b: the span of an item moved with the new layout: the published popup is looked at again
        if let (Some((active, geometry)), Some(i)) = (self.draw.popup, self.draw.interaction.as_mut()) {
            let target = popupstate::underline_target(active, &geometry, &i.underline_spans());
            for e in &i.popup_state(target) {
                // a real change of the underline (the layout moved the item under a published centre): logged like any other
                log_effect(i, e);
                visual(&mut scene, i, e);
            }
        }
        self.draw.canvas = Some(canvas);
        self.draw.scene = Some(scene);
        self.draw.built_for = Some((placement.logical, placement.scale120));
        self.draw.pending.clear();
        self.log_scene();
        true
    }

    /// One log line with the rectangles the bench checks damage against (and the size of the picture).
    fn log_scene(&self) {
        let (Some(canvas), Some(scene)) = (&self.draw.canvas, &self.draw.scene) else { return };
        let (w, h) = canvas.size();
        log::info(
            "scene",
            &[
                ("surface", &self.surface.id().protocol_id().to_string()),
                ("output", self.label()),
                ("buffer", &format!("{w}x{h}")),
                ("dpr", &format!("{:.4}", scene.dpr())),
                ("items", &scene.kinds().len().to_string()),
                ("rects", &scene.describe()),
            ],
        );
        self.log_hit_table();
    }

    /// The mouse areas in logical panel px (the bench aims its fake pointer at them): `key=x,y,w,h`. Logged with every scene and when the
    /// table changes without one (the tray chevron appears and goes with the icons).
    fn log_hit_table(&self) {
        let Some(scene) = &self.draw.scene else { return };
        let areas: Vec<String> =
            scene.hit_table().areas.iter().map(|a| format!("{}={:.2},{:.2},{:.2},{:.2}", a.key, a.rect.x, a.rect.y, a.rect.w, a.rect.h)).collect();
        log::info("hit-table", &[("surface", &self.surface.id().protocol_id().to_string()), ("output", self.label()), ("areas", &areas.join(" "))]);
    }

    /// Paint the pending rectangle into the canvas, write it into a buffer, attach, damage, commit with a frame request: the next
    /// commit waits for its callback. No buffer: the damage stays pending and an empty commit carries the frame request, so the
    /// callback draws the surface again (nothing else would).
    fn flush(&mut self, env: &mut DrawEnv<'_>) {
        let label = self.output_name.as_deref().unwrap_or("?");
        let (Some(canvas), Some(scene)) = (self.draw.canvas.as_mut(), self.draw.scene.as_mut()) else { return };
        let damage = self.draw.pending.clipped(canvas.size());
        if damage.is_empty() {
            self.draw.pending.clear();
            return;
        }
        for rect in damage.rects() {
            scene.paint_rect(&mut canvas.pixmap, *rect);
        }
        let index = match canvas.take(env.pool, &damage) {
            Ok(i) => i,
            Err(e) => {
                // every buffer is still held (or the pool failed): the damage stays pending, the next commit carries it
                let what = match &e {
                    BufferError::Busy => "buffers-busy".to_string(),
                    BufferError::Create(m) => m.clone(),
                };
                // a journal line on the way into the failed state only; the retries on the frame callbacks are silent, a take that
                // works (a buffer was released) ends the state
                if !std::mem::replace(&mut self.draw.buffer_failed, true) {
                    log::error("buffer-failed", &[("output", label), ("error", &what)]);
                }
                if let Some(wait) = self.draw.pacer.ask() {
                    self.surface.frame(env.qh, FrameData { id: self.id, wait });
                    self.surface.commit();
                }
                return;
            }
        };
        self.draw.buffer_failed = false;
        if canvas.buffer(index).attach_to(&self.surface).is_err() {
            return;
        }
        self.draw.pending.clear();
        for r in damage.rects() {
            self.surface.damage_buffer(r.x0, r.y0, r.width(), r.height());
        }
        if let Some(wait) = self.draw.pacer.ask() {
            self.surface.frame(env.qh, FrameData { id: self.id, wait });
        }
        self.surface.commit();
        self.draw.commits += 1;
    }

    /// Record damage and commit it; a commit waits for the frame callback of the previous one.
    fn commit_damage(&mut self, damage: IRect, env: &mut DrawEnv<'_>) {
        self.commit_damages(&Damage::of(damage), env);
    }

    /// The same for a set of rectangles (kept apart, not merged into their bounding box).
    fn commit_damages(&mut self, damage: &Damage, env: &mut DrawEnv<'_>) {
        self.draw.pending.add_all(damage);
        if self.draw.pacer.must_wait() {
            return;
        }
        self.flush(env);
    }

    /// One 60 ms step of the fire: damage of the sprites only.
    pub fn fire_tick(&mut self, env: &mut DrawEnv<'_>) {
        if !self.draw.visible {
            return;
        }
        if let Some(d) = self.draw.scene.as_mut().map(Scene::on_fire_tick).filter(|d| !d.is_empty()) {
            self.commit_damages(&d, env);
        }
    }

    /// A wall second: damage of each clock-driven picture that changed.
    pub fn clock_tick(&mut self, now: f64, env: &mut DrawEnv<'_>) {
        if !self.draw.visible {
            return;
        }
        if let Some(d) = self.draw.scene.as_mut().map(|s| s.on_second(now)).filter(|d| !d.is_empty()) {
            self.commit_damages(&d, env);
        }
        // a new day can change the date's width: the panel is laid out again
        self.relayout_if_needed(env);
    }

    /// The items' own tick (the battery's bolt and blink): damage of the pictures that changed.
    pub fn item_tick(&mut self, now_ms: i64, env: &mut DrawEnv<'_>) {
        if !self.draw.visible {
            return;
        }
        if let Some(d) = self.draw.scene.as_mut().map(|s| s.on_tick(now_ms)).filter(|d| !d.is_empty()) {
            self.commit_damages(&d, env);
        }
    }

    /// A fact from a data source (the caller has already given it to `env.inputs.live`). The pictures that changed are committed; a
    /// hidden panel (screen off, fullscreen) keeps the damage for when it is shown. When the fact changes a natural picture the
    /// panel is laid out again and drawn whole.
    pub fn feed(&mut self, feed: &Feed, now_ms: i64, env: &mut DrawEnv<'_>) {
        let Some(scene) = self.draw.scene.as_mut() else { return };
        let mut damage = scene.feed(feed, now_ms);
        damage.add_all(&scene.repaint_static(env.inputs.text.as_mut()));
        if scene.needs_relayout(&env.inputs.live) {
            self.draw.built_for = None;
            self.present(env);
            return;
        }
        // the same number of slots, other rows in them: what is held and hovered follows its row
        let rows = matches!(feed, Feed::Dock(_)).then(|| env.inputs.live.dock_slots(self.output_name.as_deref(), &env.inputs.items));
        let table = rows.filter(|rows| scene.dock_rows_changed(rows)).map(|_| scene.hit_table().clone());
        if !damage.is_empty() {
            if self.draw.visible {
                self.commit_damages(&damage, env);
            } else {
                self.draw.pending.add_all(&damage);
            }
        }
        if let (Some(table), Some(i)) = (table, self.draw.interaction.as_mut()) {
            let lit = i.lit();
            let mut fx = i.replace_table(table);
            // the scene is the old one: a place that was lit for a row that moved away goes dark
            let now = i.lit();
            fx.extend(lit.iter().enumerate().filter(|(a, was)| **was && !now.get(*a).copied().unwrap_or(false)).map(|(area, _)| Effect::Lit { area, on: false }));
            let _ = self.apply_input(&fx, env);
        }
    }

    /// The date changed width (a new day): lay out again like for a fact.
    pub fn relayout_if_needed(&mut self, env: &mut DrawEnv<'_>) {
        if self.draw.scene.as_ref().is_some_and(|s| s.needs_relayout(&env.inputs.live)) {
            self.draw.built_for = None;
            self.present(env);
        }
    }

    /// F5a: `panel.json` changed (the caller has already replaced `env.inputs.items` and the looks): the scene is laid out and built again
    /// for the same layer surface (the surface, its size and its scale stay) and drawn whole.
    pub fn settings_changed(&mut self, env: &mut DrawEnv<'_>) {
        self.draw.built_for = None;
        self.present(env);
    }

    /// The compositor says the frame was shown: deferred animation damage goes out now.
    pub fn frame_done(&mut self, wait: u32, env: &mut DrawEnv<'_>) {
        if !self.draw.pacer.done(wait) {
            return;
        }
        if !self.draw.pending.is_empty() && self.draw.visible {
            self.flush(env);
        }
    }

    /// The fire verdict of step 1.7. Hidden: no frame callback is expected any more (the compositor may never send it). Shown again:
    /// deferred damage and a clock that moved on go out in one commit.
    pub fn set_visible(&mut self, visible: bool, env: &mut DrawEnv<'_>) {
        if self.draw.visible == visible {
            return;
        }
        self.draw.visible = visible;
        if let Some(scene) = self.draw.scene.as_mut() {
            scene.set_fire_visible(visible);
        }
        if !visible {
            self.draw.pacer.reset();
            return;
        }
        let now = env.inputs.now();
        let moved = self.draw.scene.as_mut().map(|s| s.on_second(now));
        if let Some(d) = moved {
            self.draw.pending.add_all(&d);
        }
        if !self.draw.pending.is_empty() {
            self.flush(env);
        }
    }

    /// A new fire index / directory: sprites that were drawn may be gone, new ones may appear.
    pub fn set_fire(&mut self, assets: &FireAssets, env: &mut DrawEnv<'_>) {
        let Some(scene) = self.draw.scene.as_mut() else { return };
        let mut damage = scene.set_fire(assets);
        damage.add_all(&scene.repaint_static(env.inputs.text.as_mut()));
        if !damage.is_empty() {
            self.log_scene();
            self.commit_damages(&damage, env);
        }
    }

    /// One event of one input source over this panel (step 1.5): the model decides, the effects are logged and drawn.
    pub fn input(&mut self, src: Source, ev: Ev, env: &mut DrawEnv<'_>) -> (Vec<Effect>, Vec<PanelAction>, Option<TrayClick>) {
        let Some(i) = self.draw.interaction.as_mut() else { return (Vec::new(), Vec::new(), None) };
        let fx = i.handle(src, ev);
        let actions = self.apply_input(&fx, env);
        // step 4.1: a left click on the chevron; `open` is the underline after the press (the original's optimistic press)
        let click = self.draw.interaction.as_ref().and_then(|i| {
            fx.iter().find_map(|e| match e {
                Effect::Click { area, button: Button::Left, .. } => i.table().areas.get(*area).filter(|a| a.key == "tray").map(|a| TrayClick { open: i.underline() == Some(*area), slot: a.rect }),
                _ => None,
            })
        });
        (fx, actions, click)
    }

    /// The mouse areas of this panel (indices as in [`Effect`]); empty before the first scene.
    pub fn areas(&self) -> &[Area] {
        self.draw.interaction.as_ref().map_or(&[], |i| i.table().areas.as_slice())
    }

    /// The kind of the item under `pos` (`apple`, `wifi`, ...), none over a gap.
    pub fn kind_at(&self, pos: (f64, f64)) -> Option<&str> {
        let table = self.draw.interaction.as_ref()?.table();
        table.at(pos).map(|a| table.areas[a].kind.as_str())
    }

    /// Whether this press should flip the currently underlined item before its own menu reports closing.
    pub fn press_on_underlined_item(&self, button: Button, pos: (f64, f64)) -> bool {
        self.draw.interaction.as_ref().is_some_and(|i| i.press_on_underlined_item(button, pos))
    }

    /// Whether a button that went down on this panel is still down.
    pub fn pressed(&self) -> bool {
        self.draw.interaction.as_ref().is_some_and(super::input::Interaction::pressed)
    }

    /// Whether this button of this source is down on this panel.
    pub fn held(&self, source: Source, button: Button) -> bool {
        self.draw.interaction.as_ref().is_some_and(|i| i.held(source, button))
    }

    /// Logical height of the surface (the last `configure`), 47 on the owner's panel.
    pub fn logical_height(&self) -> Option<u32> {
        self.logical.map(|l| l.1)
    }

    /// Step 2.5: what the own windows ask of an area: its key, the item's rectangle and its `<tool>` text (by index of the hit table or by key).
    pub fn area_info(&self, which: AreaRef<'_>, now: f64) -> Option<AreaInfo> {
        let (i, scene) = (self.draw.interaction.as_ref()?, self.draw.scene.as_ref()?);
        let table = i.table();
        let index = match which {
            AreaRef::Index(n) => n,
            AreaRef::Key(k) => table.areas.iter().position(|a| a.key == k)?,
        };
        let a = table.areas.get(index)?;
        Some(AreaInfo { key: a.key.clone(), kind: a.kind.clone(), slot: a.slot, tooltip: scene.tooltip_of(index, now) })
    }

    /// The area with this [`super::input::Area::id`] in the table that stands now (indices as in [`Effect`]).
    pub(crate) fn area_of(&self, id: &str) -> Option<usize> {
        self.draw.interaction.as_ref()?.table().areas.iter().position(|a| a.id() == id)
    }

    /// The hover moves of this panel's table replacements since the last call (review R-15).
    pub fn take_rehover(&mut self) -> Vec<super::input::HoverMove> {
        self.draw.interaction.as_mut().map(Interaction::take_rehover).unwrap_or_default()
    }

    /// A source is gone (capability or tool removed): its hover and held button end. The effects go back to the caller (the tooltip
    /// model must hear a hover that ended with the device).
    pub fn input_reset(&mut self, src: Source, env: &mut DrawEnv<'_>) -> Vec<Effect> {
        let Some(i) = self.draw.interaction.as_mut() else { return Vec::new() };
        let fx = i.reset(src);
        let _ = self.apply_input(&fx, env);
        fx
    }

    /// Step 2.4b: the published popup state (`PopupClicks.setJson`): the underline goes to the item whose span holds the centre on this
    /// panel's output, or off.
    pub fn popup(&mut self, active: popupstate::Active, geometry: popupstate::PanelGeometry, env: &mut DrawEnv<'_>) {
        self.draw.popup = Some((active, geometry));
        let Some(i) = self.draw.interaction.as_mut() else { return };
        let target = popupstate::underline_target(active, &geometry, &i.underline_spans());
        let fx = i.popup_state(target);
        let _ = self.apply_input(&fx, env);
    }

    /// The layer surface the tray's popup hangs from.
    pub fn layer(&self) -> &ZwlrLayerSurfaceV1 {
        &self.layer
    }

    /// Step 4.1: a fact of the SNI host for this panel's chevron; the hit table follows (an empty tray has no area).
    pub fn tray_event(&mut self, event: TrayEvent, env: &mut DrawEnv<'_>) -> TrayChange {
        let selected = env.inputs.items.iter().find(|i| i.kind == "sni" && i.visible).and_then(|i| i.sni_id.as_deref());
        let data = selected.and_then(|id| chosen_item(env.tray_items, id));
        let has_slot = env.inputs.items.iter().any(|i| i.kind == "sni" && i.visible && i.app.is_some()) || data.is_some();
        if self.draw.scene.as_ref().is_some_and(|scene| scene.sni_present() != has_slot) {
            self.draw.built_for = None;
            self.present(env);
            return TrayChange::default();
        }
        let Some(scene) = self.draw.scene.as_mut() else { return TrayChange::default() };
        let (change, table_changed) = scene.tray_apply(event);
        let icon_damage = scene.sni_update(data);
        if table_changed {
            let table = scene.hit_table().clone();
            self.log_hit_table();
            if let Some(i) = self.draw.interaction.as_mut() {
                let fx = i.replace_table(table);
                self.apply_input(&fx, env);
            }
        }
        if let Some(d) = change.damage {
            self.commit_damage(d, env);
        }
        if let Some(d) = icon_damage {
            self.commit_damage(d, env);
        }
        change
    }

    /// popupd says the popup of this panel's underlined item starts closing (seam of step 2.4b).
    pub fn popup_closed(&mut self, env: &mut DrawEnv<'_>) {
        let Some(i) = self.draw.interaction.as_mut() else { return };
        let fx = i.popup_closed();
        let _ = self.apply_input(&fx, env);
    }

    fn apply_input(&mut self, fx: &[Effect], env: &mut DrawEnv<'_>) -> Vec<PanelAction> {
        let (Some(i), Some(scene)) = (self.draw.interaction.as_ref(), self.draw.scene.as_mut()) else { return Vec::new() };
        let mut damage = Damage::new();
        let mut actions = Vec::new();
        for e in fx {
            log_effect(i, e);
            damage.add_all(&visual(scene, i, e));
            // step 3.5: a click on a digit asks for that desktop (`QueueSwitch(<this output>, n)`, IND:714)
            if let Effect::Click { area, button: Button::Left, .. } = e
                && let Some(a) = i.table().areas.get(*area)
                && a.kind == "cell"
                && let Some(n) = a.key.strip_prefix("cell-").and_then(|n| n.parse::<u32>().ok())
            {
                actions.push(PanelAction::SwitchDesktop(n));
            }
        }
        damage.add_all(&scene.repaint_static(env.inputs.text.as_mut()));
        if !damage.is_empty() {
            self.commit_damages(&damage, env);
        }
        actions
    }

    /// Step 3.5: the compositor named (or renamed) this panel's output: the strip looks its desktop up again.
    pub fn output_named(&mut self, env: &mut DrawEnv<'_>) {
        self.draw.strip_dirty = true;
        let Some(scene) = self.draw.scene.as_mut() else { return };
        let mut damage = scene.set_output(self.output_name.as_deref());
        damage.add_all(&scene.repaint_static(env.inputs.text.as_mut()));
        if !damage.is_empty() {
            self.commit_damages(&damage, env);
        }
    }

    /// Step 3.5: the output's geometry may have changed: publish the strip again.
    pub fn mark_strip_dirty(&mut self) {
        self.draw.strip_dirty = true;
    }

    /// Step 3.5: the cells of the strip if the panel is drawn (a panel without a scene is invisible: nothing to publish), and whether
    /// they need publishing; asking clears the flag.
    pub fn take_strip(&mut self) -> Option<Vec<crate::layout::Rect>> {
        if !self.draw.strip_dirty {
            return None;
        }
        let scene = self.draw.scene.as_ref()?;
        self.draw.strip_dirty = false;
        scene.strip_cells()
    }

    /// The panel's device pixel ratio (the fractional scale of its surface).
    pub fn dpr(&self) -> f64 {
        f64::from(self.scale120) / f64::from(geometry::SCALE_DENOMINATOR)
    }

    /// Which timers this panel needs right now: (fire, clock). Hidden panels need none.
    pub fn wants(&self) -> (bool, bool) {
        let Some(scene) = &self.draw.scene else { return (false, false) };
        (self.draw.visible && scene.fire_running(), self.draw.visible && scene.wants_clock())
    }

    /// The smallest period (ms) an item of this panel wants its own tick at; none while the panel is hidden.
    pub fn item_period(&self) -> Option<u32> {
        self.draw.scene.as_ref().filter(|_| self.draw.visible).and_then(Scene::tick_period_ms)
    }

    pub fn commits(&self) -> u64 {
        self.draw.commits
    }

    /// Input region = blur region = the whole surface, in logical coordinates (R5 2.1: (0,0,1440,47) / (0,0,1029,47)).
    fn set_regions(&self, placement: Placement, compositor: &CompositorState) {
        let (x, y, w, h) = placement.region_rect();
        if let Ok(input) = Region::new(compositor) {
            input.add(x, y, w, h);
            self.surface.set_input_region(Some(input.wl_region()));
        }
        if let Some(blur) = &self.blur
            && let Ok(region) = Region::new(compositor)
        {
            region.add(x, y, w, h);
            blur.set_blur_region(Some(region.wl_region()));
        }
    }

    /// Destroy every object, children first, the layer surface before its wl_surface.
    pub fn destroy(self, g: &Globals) {
        if let Some(s) = self.slide {
            if let Some(m) = &g.slide {
                m.unset(&self.surface);
            }
            s.release();
        }
        if let Some(s) = self.shadow {
            if let Some(m) = &g.shadow {
                m.unset(&self.surface);
            }
            s.destroy();
        }
        if let Some(b) = self.blur {
            b.destroy();
        }
        if let Some(f) = self.fractional {
            f.destroy();
        }
        self.viewport.destroy();
        self.layer.destroy();
        self.surface.destroy();
    }
}

/// What an effect changes in the picture (the light of an item, its look under the pointer, the popup underline); everything else is only logged.
fn visual(scene: &mut Scene, i: &Interaction, e: &Effect) -> Damage {
    match e {
        Effect::Lit { area, on } => scene.set_lit(*area, *on).map_or_else(Damage::new, Damage::of),
        // what is under any pointer, not what this event says: two sources can be over one item
        Effect::Hover { area, .. } => scene.set_hover(*area, i.under_pointer(*area)).map_or_else(Damage::new, Damage::of),
        Effect::Underline { area, on: true } => scene.set_underline(Some(*area)),
        Effect::Underline { area, on: false } if scene.underline() == Some(*area) => scene.set_underline(None),
        _ => Damage::new(),
    }
}

/// One log line per effect: `sky-panel: event=click item=<id> button=<b> source=<pointer|touch|pen>` is what the bench asserts; the
/// action behind a click is the seam of Stage 2.
fn log_effect(i: &Interaction, e: &Effect) {
    let area = |a: usize| i.table().areas.get(a);
    match e {
        Effect::Hover { area: a, enter, source } => {
            if let Some(a) = area(*a) {
                log::debug("hover", &[("item", &a.key), ("state", if *enter { "enter" } else { "exit" }), ("source", source.as_str())]);
            }
        }
        Effect::Lit { area: a, on } => {
            if let Some(a) = area(*a) {
                log::debug("light", &[("item", &a.key), ("opacity", &format!("{:.2}", opacity(*on)))]);
            }
        }
        Effect::Underline { area: a, on } => {
            if let Some(a) = area(*a) {
                log::info("underline", &[("item", &a.key), ("on", &on.to_string())]);
            }
        }
        Effect::Press { area: a_idx, button, source } => {
            if let Some(a) = area(*a_idx) {
                // the underline after this press (the flip happened in the model in the same event)
                let underline = match (press_flips_underline(&a.kind, *button), i.underline() == Some(*a_idx)) {
                    (false, _) => "-",
                    (true, true) => "on",
                    (true, false) => "off",
                };
                log::info("press", &[("item", &a.key), ("button", button.as_str()), ("source", source.as_str()), ("underline", underline)]);
            }
        }
        Effect::PressLost { button, source } => {
            log::info("press-lost", &[("button", button.as_str()), ("source", source.as_str())]);
        }
        Effect::Click { area: a, button, source } => {
            if let Some(a) = area(*a) {
                log::info("click", &[("item", &a.key), ("button", button.as_str()), ("source", source.as_str())]);
            }
        }
        Effect::Unaccepted { area: a, button, source } => {
            if let Some(a) = area(*a) {
                log::info("unaccepted", &[("item", &a.key), ("button", button.as_str()), ("source", source.as_str()), ("goes-to", "stock-context-menu")]);
            }
        }
        Effect::Background { button, source } => {
            log::info("unaccepted", &[("item", "panel"), ("button", button.as_str()), ("source", source.as_str()), ("goes-to", "stock-context-menu")]);
        }
        Effect::Wheel { area: a, steps } => {
            if let Some(a) = area(*a) {
                log::info("wheel", &[("item", &a.key), ("steps", &steps.to_string()), ("direction", if *steps > 0.0 { "up" } else { "down" })]);
            }
        }
    }
}

/// What drawing needs from the application, borrowed for one call.
pub struct DrawEnv<'a> {
    pub compositor: &'a CompositorState,
    pub pool: &'a mut SlotPool,
    pub inputs: &'a mut SceneInputs,
    pub qh: &'a QueueHandle<App>,
    /// Step 4.1: the icons the hidden tray holds now (a scene built for a new size or scale starts from them)
    pub tray_entries: &'a [TrayEntry],
    pub tray_items: &'a std::collections::HashMap<String, crate::tray::ItemData>,
}

/// The shadow edge picture shared by every panel surface (the original shares one `wl_buffer` between its panels too).
pub fn make_shadow_buffer(pool: &mut SlotPool) -> Option<Buffer> {
    let (w, h) = geometry::SHADOW_PICTURE;
    let stride = (w * 4) as i32;
    let (buffer, canvas) = pool.create_buffer(w as i32, h as i32, stride, wl_shm::Format::Argb8888).ok()?;
    canvas.copy_from_slice(&geometry::shadow_pixels());
    Some(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// review A1: one frame request per surface; damage meanwhile waits; only the outstanding callback releases the draw
    #[test]
    fn a_commit_waits_for_the_frame_callback_of_the_previous_one() {
        let mut p = Pacer::default();
        assert!(!p.must_wait());
        let first = p.ask().expect("the first commit asks for a callback");
        assert!(p.must_wait(), "the surface is dirty-and-waiting until the callback");
        assert_eq!(p.ask(), None, "one request per surface");
        assert!(!p.done(first.wrapping_add(1)), "a callback of another wait does nothing");
        assert!(p.must_wait());
        assert!(p.done(first));
        assert!(!p.must_wait());
        assert!(!p.done(first), "a callback is served once");
    }

    /// review A1: a commit without a buffer (all busy) still has a callback outstanding, which serves the retry; a reset (hidden,
    /// full repaint) forgets the wait and a late callback of the old wait is ignored
    #[test]
    fn busy_leaves_a_callback_that_serves_the_retry_and_a_reset_forgets_it() {
        let mut p = Pacer::default();
        let w = p.ask().unwrap();
        p.reset();
        assert!(!p.must_wait());
        let w2 = p.ask().unwrap();
        assert_ne!(w, w2);
        assert!(!p.done(w));
        assert!(p.done(w2));
    }

    #[test]
    fn generated_enums_carry_the_r5_numbers() {
        assert_eq!((Anchor::Top | Anchor::Left | Anchor::Right).bits(), geometry::ANCHOR);
        assert_eq!(u32::from(Layer::Top), geometry::LAYER);
        assert_eq!(Anchor::Top.bits(), geometry::EXCLUSIVE_EDGE);
    }
}
