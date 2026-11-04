//! Outputs: one panel per `wl_output`, created when the output is announced and destroyed when it goes away.
//! (Hotplug beyond this, clamshell and the re-roling dance of the original are step 1.2; this is the per-output rule.)

use smithay_client_toolkit::output::{OutputHandler, OutputState};
use wayland_client::protocol::wl_output;
use wayland_client::{Connection, QueueHandle};

use super::app::App;

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.add_panel(qh, output);
    }

    /// Mode/scale/geometry changes need nothing here: the logical size comes with `configure`, the scale with
    /// `preferred_scale`.
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.remove_panel_of(&output);
    }
}
