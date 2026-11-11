//! Read-only Wi-Fi model diagnostic for W4 sampling.
use sky_panel::data::wifi_menu::SystemNmBus;

fn main() {
    match SystemNmBus::read_once() {
        Ok(snapshot) => {
            println!("enabled={} hardware={}", snapshot.wireless_enabled, snapshot.hardware_enabled);
            for row in snapshot.rows {
                println!("name={:?} ssid={:?} state={:?} active={} signal={} ap={} connection={}", row.name, row.ssid, row.state, row.is_active, row.signal, row.ap_path, row.key.connection_path);
            }
        }
        Err(error) => eprintln!("read_once error: {error}"),
    }
}
