//! The fonts, colours, frame and icons of the kit's windows ([`Ui`]) under a backend-neutral path. The type lives with the panel's
//! own menus (`wayland::surfaces`, fontconfig + FreeType, nothing of Wayland in it); the kit and its runners name it from here.

pub use crate::wayland::surfaces::Ui;
