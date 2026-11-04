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
use super::app::{PanelData, Plain};
use crate::geometry::{self, Placement};
use crate::log;
use crate::render;
use crate::theme::Rgb;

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
    pub fn configure(
        &mut self,
        serial: u32,
        width: u32,
        height: u32,
        env: &mut DrawEnv<'_>,
    ) {
        self.layer.ack_configure(serial);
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

    /// Placement of the surface now (logical size from configure, scale from the compositor).
    pub fn placement(&self) -> Option<Placement> {
        self.logical.map(|logical| Placement { logical, scale120: self.scale120 })
    }

    /// Viewport destination, regions, one buffer of `ceil(logical * scale)`, damage, commit.
    fn present(&mut self, env: &mut DrawEnv<'_>) {
        let Some(placement) = self.placement() else { return };
        let (dw, dh) = placement.viewport_destination();
        self.viewport.set_destination(dw, dh);
        if self.regions_for != Some(placement.logical) {
            self.set_regions(placement, env.compositor);
            self.regions_for = Some(placement.logical);
        }
        let (bw, bh) = placement.buffer_size();
        let (Ok(wi), Ok(hi)) = (i32::try_from(bw), i32::try_from(bh)) else { return };
        let stride = wi.saturating_mul(4);
        let (buffer, canvas) = match env.pool.create_buffer(wi, hi, stride, wl_shm::Format::Argb8888) {
            Ok(b) => b,
            Err(e) => {
                log::error("buffer-failed", &[("output", self.label()), ("size", &format!("{bw}x{bh}")), ("error", &e.to_string())]);
                return;
            }
        };
        if !render::paint_background(canvas, bw, bh, stride as usize, env.background) {
            log::error("paint-failed", &[("output", self.label()), ("size", &format!("{bw}x{bh}"))]);
            return;
        }
        if buffer.attach_to(&self.surface).is_err() {
            return;
        }
        self.surface.damage_buffer(0, 0, wi, hi);
        self.surface.commit();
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

/// What drawing needs from the application, borrowed for one call.
pub struct DrawEnv<'a> {
    pub compositor: &'a CompositorState,
    pub pool: &'a mut SlotPool,
    pub background: Rgb,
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

    #[test]
    fn generated_enums_carry_the_r5_numbers() {
        assert_eq!((Anchor::Top | Anchor::Left | Anchor::Right).bits(), geometry::ANCHOR);
        assert_eq!(u32::from(Layer::Top), geometry::LAYER);
        assert_eq!(Anchor::Top.bits(), geometry::EXCLUSIVE_EDGE);
    }
}
