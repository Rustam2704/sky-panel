//! Generated client bindings for the protocols no crate provides in the version the original uses.
//! XML: `protocols/` (see `protocols/SOURCES.txt`). The standard ones (fractional scale, viewporter, cursor shape, background
//! effect) come from the `wayland-protocols` crate.

macro_rules! protocol(
    ($path:expr, [$($imports:path),*]) => {
        #[allow(dead_code, non_camel_case_types, unused_unsafe, unused_variables, non_upper_case_globals, non_snake_case, unused_imports, missing_docs, clippy::all)]
        pub mod client {
            use wayland_client;
            use wayland_client::protocol::*;
            $(use $imports::{client::*};)*

            pub mod __interfaces {
                use wayland_client::protocol::__interfaces::*;
                $(use $imports::{client::__interfaces::*};)*
                wayland_scanner::generate_interfaces!($path);
            }
            use self::__interfaces::*;

            wayland_scanner::generate_client_code!($path);
        }
    }
);

/// `zwlr_layer_shell_v1` / `zwlr_layer_surface_v1` version 5 (KWin 6.8.2's XML; sctk 0.21 stops at 4).
pub mod layer_shell {
    protocol!("./protocols/wlr-layer-shell-unstable-v1.xml", [wayland_protocols::xdg::shell]);
}

/// `org_kde_kwin_shadow_manager` v2 / `org_kde_kwin_shadow` v2.
pub mod shadow {
    protocol!("./protocols/shadow.xml", []);
}

/// `org_kde_kwin_slide_manager` v1 / `org_kde_kwin_slide` v1.
pub mod slide {
    protocol!("./protocols/slide.xml", []);
}

/// `org_kde_plasma_shell` v8 / `org_kde_plasma_surface` v8 (declared for the tooltip/popup steps; not bound in 1.1).
pub mod plasma_shell {
    protocol!("./protocols/plasma-shell.xml", []);
}

/// `org_kde_kwin_dpms_manager` v1 / `org_kde_kwin_dpms` v1: KWin pushes the DPMS mode of an output on creation and on every
/// change (`KWin/src/wayland/dpms.cpp:79-85`): the screen-off event source (step 1.7, M2).
pub mod dpms {
    protocol!("./protocols/dpms.xml", []);
}

/// `kde_output_device_registry_v2` / `kde_output_device_v2` / `kde_output_device_mode_v2` (26): every output KWin knows, the
/// switched-off ones included (`wl_output` lists the enabled ones only). Listened to only; see `output_devices.rs`.
pub mod output_device {
    protocol!("./protocols/kde-output-device-v2.xml", []);
}
