//! Lists every screen KWin knows (enabled or not) through `kde_output_device_registry_v2`. Read-only.
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::{delegate_dispatch2, delegate_registry, registry_handlers};
use wayland_client::globals::registry_queue_init;
use wayland_client::Connection;

use sky_panel::wayland::output_devices::{OutputDevices, OutputDevicesHost};

struct State {
    registry_state: RegistryState,
    devices: Option<OutputDevices>,
}

delegate_registry!(State);
delegate_dispatch2!(State);

impl ProvidesRegistryState for State {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![];
}

impl OutputDevicesHost for State {
    fn output_devices(&mut self) -> Option<&mut OutputDevices> {
        self.devices.as_mut()
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let conn = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
    let qh = queue.handle();
    let mut state = State { registry_state: RegistryState::new(&globals), devices: OutputDevices::bind::<State>(&globals, &qh) };
    if state.devices.is_none() {
        eprintln!("kde_output_device_registry_v2 is not advertised");
        return Ok(());
    }
    queue.roundtrip(&mut state)?;
    queue.roundtrip(&mut state)?;
    for d in state.devices.as_ref().map(OutputDevices::devices).unwrap_or_default() {
        println!(
            "{} {} {} {} physical {}x{} mm at {},{} size {}x{}",
            d.name,
            if d.enabled { "enabled" } else { "disabled" },
            d.make,
            d.model,
            d.physical_mm.0,
            d.physical_mm.1,
            d.position.0,
            d.position.1,
            d.logical_size.0,
            d.logical_size.1
        );
    }
    Ok(())
}
