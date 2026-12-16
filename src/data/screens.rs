//! The role of each screen in the layout, for the power menu's icons: the upper and lower halves of a dual-screen laptop, a
//! plain laptop panel, an external monitor. Pure: the facts of the outputs in, the roles out; no Wayland types.

/// What the compositor tells about one output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputFacts {
    pub name: String,
    pub description: String,
    /// Physical size in millimetres (0 when unknown).
    pub physical_mm: (i32, i32),
    /// Position in the layout, logical px.
    pub position: (i32, i32),
    /// Size in the layout, logical px.
    pub size: (i32, i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Upper,
    Lower,
    Laptop,
    Monitor,
}

/// Connector names of built-in panels.
pub fn is_internal(name: &str) -> bool {
    ["eDP", "LVDS", "DSI"].iter().any(|p| name.starts_with(p))
}

/// The role of every output, in the order given. The main screen is the first internal output by name; the lower one is
/// another output of about the same physical width placed below it; with both, the pair is Upper/Lower, with only the main
/// screen it is a Laptop; everything else is a Monitor.
pub fn roles(outputs: &[OutputFacts]) -> Vec<(String, Role)> {
    let mut by_name: Vec<&OutputFacts> = outputs.iter().collect();
    by_name.sort_by(|a, b| a.name.cmp(&b.name));
    let main = by_name.iter().copied().find(|o| is_internal(&o.name));
    let lower = main.and_then(|m| {
        let width = m.physical_mm.0;
        by_name.iter().copied().find(|o| {
            o.name != m.name
                && width > 0
                && o.physical_mm.0 > 0
                && f64::from((o.physical_mm.0 - width).abs()) <= f64::from(width) * 0.1
                && o.position.1 >= m.position.1 + m.size.1
        })
    });
    outputs
        .iter()
        .map(|o| {
            let role = match (main, lower) {
                (Some(m), Some(_)) if m.name == o.name => Role::Upper,
                (Some(m), None) if m.name == o.name => Role::Laptop,
                (_, Some(l)) if l.name == o.name => Role::Lower,
                _ => Role::Monitor,
            };
            (o.name.clone(), role)
        })
        .collect()
}

/// The strings key of the screen's name; a monitor has none (its own description is used).
pub fn name_key(role: Role, screenpad_backlight: bool) -> Option<&'static str> {
    match role {
        Role::Upper | Role::Laptop => Some("power.screen.main"),
        Role::Lower if screenpad_backlight => Some("power.screen.screenpad"),
        Role::Lower => Some("power.screen.lower"),
        Role::Monitor => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(name: &str, mm: (i32, i32), position: (i32, i32), size: (i32, i32)) -> OutputFacts {
        OutputFacts { name: name.into(), description: format!("{name} description"), physical_mm: mm, position, size }
    }

    fn of(list: &[OutputFacts]) -> Vec<Role> {
        roles(list).into_iter().map(|(_, r)| r).collect()
    }

    #[test]
    fn the_owners_set() {
        let set = [out("DP-2", (476, 268), (0, 0), (1920, 1080)), out("eDP-1", (340, 190), (213, 1080), (1707, 960)), out("DP-1", (340, 100), (213, 2040), (1707, 489))];
        let got = roles(&set);
        assert_eq!(got, vec![("DP-2".to_string(), Role::Monitor), ("eDP-1".to_string(), Role::Upper), ("DP-1".to_string(), Role::Lower)]);
    }

    #[test]
    fn a_single_laptop_is_a_laptop() {
        assert_eq!(of(&[out("eDP-1", (340, 190), (0, 0), (1920, 1080))]), vec![Role::Laptop]);
    }

    #[test]
    fn a_monitor_below_the_laptop_of_another_width_stays_a_monitor() {
        let set = [out("eDP-1", (340, 190), (0, 0), (1920, 1080)), out("DP-1", (600, 340), (0, 1080), (2560, 1440))];
        assert_eq!(of(&set), vec![Role::Laptop, Role::Monitor]);
    }

    #[test]
    fn a_duo_is_upper_and_lower() {
        let set = [out("eDP-2", (300, 190), (0, 1080), (1920, 1080)), out("eDP-1", (300, 190), (0, 0), (1920, 1080))];
        assert_eq!(of(&set), vec![Role::Lower, Role::Upper]);
    }

    #[test]
    fn a_twin_to_the_right_is_not_the_lower_half() {
        let set = [out("eDP-1", (300, 190), (0, 0), (1920, 1080)), out("eDP-2", (300, 190), (1920, 0), (1920, 1080))];
        assert_eq!(of(&set), vec![Role::Laptop, Role::Monitor]);
    }

    #[test]
    fn no_internal_panel_means_monitors_and_unknown_width_is_no_match() {
        assert_eq!(of(&[out("DP-1", (300, 190), (0, 0), (10, 10)), out("DP-2", (300, 190), (0, 10), (10, 10))]), vec![Role::Monitor, Role::Monitor]);
        assert_eq!(of(&[out("eDP-1", (0, 0), (0, 0), (10, 10)), out("DP-2", (0, 0), (0, 10), (10, 10))]), vec![Role::Laptop, Role::Monitor]);
    }

    #[test]
    fn name_keys() {
        assert_eq!(name_key(Role::Upper, false), Some("power.screen.main"));
        assert_eq!(name_key(Role::Laptop, true), Some("power.screen.main"));
        assert_eq!(name_key(Role::Lower, false), Some("power.screen.lower"));
        assert_eq!(name_key(Role::Lower, true), Some("power.screen.screenpad"));
        assert_eq!(name_key(Role::Monitor, false), None);
    }
}
