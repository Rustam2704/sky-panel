//! Live check of the power menu's own backlights: prints the displays the menu would show, then sets the ScreenPad to the value
//! it already has (logind's `SetBrightness`, no visible change).
use sky_panel::data::power_menu::{PowerBus, SystemPowerBus};

fn main() {
    let bus = SystemPowerBus::new();
    let displays = match bus.displays() {
        Ok(displays) => displays,
        Err(error) => { eprintln!("displays error: {error}"); return; }
    };
    for d in &displays {
        println!("name={:?} label={:?} internal={} brightness={} max={}", d.name, d.label, d.internal, d.brightness, d.max);
    }
    let Some(pad) = displays.iter().find(|d| d.name.starts_with("backlight:")) else { eprintln!("no own backlight listed"); return; };
    match bus.set_brightness(&pad.name, pad.brightness) {
        Ok(()) => println!("set {} to {} (its current value): ok", pad.name, pad.brightness),
        Err(error) => eprintln!("set_brightness error: {error}"),
    }
    match bus.displays() {
        Ok(after) => println!("after: {:?}", after.iter().map(|d| (d.name.as_str(), d.brightness)).collect::<Vec<_>>()),
        Err(error) => eprintln!("displays error: {error}"),
    }
}
