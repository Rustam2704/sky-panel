//! The X11 test helper of `tests/x11/run.sh` (and light-year's): what xdotool, xwininfo and xwd would give, through x11rb, so the
//! scripts need no tool the machine may lack. Keys go by keycode through XTEST, so the active XKB group decides what they type, as
//! for a real keyboard (xdotool picks keycodes by keysym and switches the group itself).
//!
//! - `x11_probe tree` — every top-level window and its children one level down: `id or=<0|1> map=<0|1> x y w h class="…"
//!   title="…" transient=<id|0> type=<atom name>`;
//! - `x11_probe shot <file.png> [<window id>]` — the root (or the window) as an RGB PNG; prints `colours=<n distinct>`;
//! - `x11_probe key <keycode>... [--ctrl] [--shift]` — presses and releases each key with the modifiers held;
//! - `x11_probe input-rects <window id>` — the number of rectangles of the window's SHAPE input region (0 = no input);
//! - `x11_probe group <n>` — locks XKB group `n` (0 = the first layout);
//! - `x11_probe panel <h>` — a dock window `h` px high along the top with its `_NET_WM_STRUT_PARTIAL`, until killed;
//! - `x11_probe hold-pointer` — holds a pointer grab until killed; `grab-keyboard` probes and releases a keyboard grab;
//! - `x11_probe click <x> <y> [button]` / `x11_probe move <x> <y>` — the pointer on the root, by XTEST.

use std::collections::HashSet;
use std::error::Error;

use x11rb::connection::Connection;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{self, AtomEnum, ConnectionExt as _, ImageFormat};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

type R<T> = Result<T, Box<dyn Error>>;

fn prop_text(c: &RustConnection, w: xproto::Window, atom: xproto::Atom) -> String {
    let r = c.get_property(false, w, atom, AtomEnum::ANY, 0, 1024).ok().and_then(|k| k.reply().ok());
    r.map(|r| String::from_utf8_lossy(&r.value).replace('\0', ",").trim_end_matches(',').to_string()).unwrap_or_default()
}

fn prop32(c: &RustConnection, w: xproto::Window, atom: xproto::Atom) -> Vec<u32> {
    c.get_property(false, w, atom, AtomEnum::ANY, 0, 64)
        .ok()
        .and_then(|k| k.reply().ok())
        .and_then(|r| r.value32().map(|v| v.collect()))
        .unwrap_or_default()
}

fn atom(c: &RustConnection, name: &str) -> R<xproto::Atom> {
    Ok(c.intern_atom(false, name.as_bytes())?.reply()?.atom)
}

fn atom_name(c: &RustConnection, a: xproto::Atom) -> String {
    c.get_atom_name(a).ok().and_then(|k| k.reply().ok()).map(|r| String::from_utf8_lossy(&r.name).into_owned()).unwrap_or_default()
}

fn tree(c: &RustConnection, root: xproto::Window) -> R<()> {
    let (name, ty) = (atom(c, "_NET_WM_NAME")?, atom(c, "_NET_WM_WINDOW_TYPE")?);
    let mut wins = Vec::new();
    for w in c.query_tree(root)?.reply()?.children {
        wins.push(w);
        wins.extend(c.query_tree(w)?.reply()?.children);
    }
    for w in wins {
        let Ok(attr) = c.get_window_attributes(w)?.reply() else { continue };
        let Ok(geo) = c.get_geometry(w)?.reply() else { continue };
        let Ok(abs) = c.translate_coordinates(w, root, 0, 0)?.reply() else { continue };
        let class = prop_text(c, w, AtomEnum::WM_CLASS.into());
        let title = prop_text(c, w, name);
        if class.is_empty() && title.is_empty() && !attr.override_redirect {
            continue;
        }
        let transient = prop32(c, w, AtomEnum::WM_TRANSIENT_FOR.into()).first().copied().unwrap_or(0);
        let kind = prop32(c, w, ty).first().map(|a| atom_name(c, *a)).unwrap_or_default();
        println!(
            "0x{w:x} or={} map={} {} {} {} {} class=\"{class}\" title=\"{title}\" transient=0x{transient:x} type={kind}",
            u8::from(attr.override_redirect),
            u8::from(attr.map_state == xproto::MapState::VIEWABLE),
            abs.dst_x,
            abs.dst_y,
            geo.width,
            geo.height
        );
    }
    Ok(())
}

fn shot(c: &RustConnection, root: xproto::Window, file: &str, win: Option<xproto::Window>) -> R<()> {
    let target = win.unwrap_or(root);
    let geo = c.get_geometry(target)?.reply()?;
    let (w, h) = (geo.width, geo.height);
    let mut rgb = Vec::with_capacity(usize::from(w) * usize::from(h) * 3);
    // in bands, so no reply is larger than the connection allows
    let band = (4 << 20) / (u32::from(w) * 4).max(1);
    let mut y = 0u32;
    while y < u32::from(h) {
        let n = band.min(u32::from(h) - y) as u16;
        let img = c.get_image(ImageFormat::Z_PIXMAP, target, 0, y as i16, w, n, !0)?.reply()?;
        for px in img.data.as_chunks::<4>().0 {
            rgb.extend_from_slice(&[px[2], px[1], px[0]]);
        }
        y += u32::from(n);
    }
    let colours: HashSet<[u8; 3]> = rgb.as_chunks::<3>().0.iter().copied().collect();
    let mut enc = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(file)?), u32::from(w), u32::from(h));
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&rgb)?;
    println!("colours={} size={}x{}", colours.len(), w, h);
    Ok(())
}

fn fake(c: &RustConnection, kind: u8, detail: u8, root: xproto::Window, x: i16, y: i16) -> R<()> {
    c.xtest_fake_input(kind, detail, x11rb::CURRENT_TIME, root, x, y, 0)?;
    c.sync()?;
    Ok(())
}

fn main() -> R<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (c, screen) = x11rb::connect(None)?;
    let root = c.setup().roots[screen].root;
    let num = |i: usize| -> R<i32> { Ok(args.get(i).ok_or("missing argument")?.parse::<i32>()?) };
    match args.first().map(String::as_str) {
        Some("tree") => tree(&c, root)?,
        Some("shot") => {
            let win = args.get(2).map(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16)).transpose()?;
            shot(&c, root, args.get(1).ok_or("no file")?, win)?;
        }
        Some("key") => {
            let ctrl = args.iter().any(|a| a == "--ctrl");
            let shift = args.iter().any(|a| a == "--shift");
            let codes: Vec<u8> = args[1..].iter().filter(|a| !a.starts_with("--")).map(|a| a.parse()).collect::<Result<_, _>>()?;
            // keycodes of Control_L and Shift_L on the evdev keymap
            let held: Vec<u8> = [(ctrl, 37u8), (shift, 50u8)].into_iter().filter(|m| m.0).map(|m| m.1).collect();
            for &m in &held {
                fake(&c, xproto::KEY_PRESS_EVENT, m, root, 0, 0)?;
            }
            for code in codes {
                fake(&c, xproto::KEY_PRESS_EVENT, code, root, 0, 0)?;
                fake(&c, xproto::KEY_RELEASE_EVENT, code, root, 0, 0)?;
            }
            for &m in held.iter().rev() {
                fake(&c, xproto::KEY_RELEASE_EVENT, m, root, 0, 0)?;
            }
        }
        Some("group") => {
            let g = xkb::Group::from(u8::try_from(num(1)?)?);
            c.xkb_use_extension(1, 0)?.reply()?;
            let core = xkb::DeviceSpec::from(u16::from(xkb::ID::USE_CORE_KBD));
            c.xkb_latch_lock_state(core, 0u16.into(), 0u16.into(), true, g, 0u16.into(), false, 0)?;
            c.sync()?;
        }
        Some("input-rects") => {
            let win = u32::from_str_radix(args.get(1).ok_or("no window")?.trim_start_matches("0x"), 16)?;
            let r = c.shape_get_rectangles(win, shape::SK::INPUT)?.reply()?;
            println!("input-rects={}", r.rectangles.len());
        }
        Some("panel") => {
            // a stand-in for the owner's top panel: a dock window `h` px high across the screen, with its strut
            let h = u32::try_from(num(1)?)?;
            let screen = &c.setup().roots[screen];
            let w = u32::from(screen.width_in_pixels);
            let win = c.generate_id()?;
            let aux = xproto::CreateWindowAux::new().background_pixel(0x0012_171a);
            c.create_window(0, win, root, 0, 0, w as u16, h as u16, 0, xproto::WindowClass::INPUT_OUTPUT, 0, &aux)?;
            let (ty, dock, strut) = (atom(&c, "_NET_WM_WINDOW_TYPE")?, atom(&c, "_NET_WM_WINDOW_TYPE_DOCK")?, atom(&c, "_NET_WM_STRUT_PARTIAL")?);
            c.change_property32(xproto::PropMode::REPLACE, win, ty, AtomEnum::ATOM, &[dock])?;
            c.change_property32(xproto::PropMode::REPLACE, win, strut, AtomEnum::CARDINAL, &[0, 0, h, 0, 0, 0, 0, 0, 0, w - 1, 0, 0])?;
            c.change_property8(xproto::PropMode::REPLACE, win, AtomEnum::WM_CLASS, AtomEnum::STRING, b"test-panel\0test-panel\0")?;
            c.map_window(win)?;
            c.flush()?;
            println!("panel=0x{win:x}");
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        }
        Some("hold-pointer") => {
            let status = c.grab_pointer(false, root, xproto::EventMask::BUTTON_PRESS, xproto::GrabMode::ASYNC, xproto::GrabMode::ASYNC,
                x11rb::NONE, x11rb::NONE, x11rb::CURRENT_TIME)?.reply()?.status;
            println!("pointer={status:?}");
            std::io::Write::flush(&mut std::io::stdout())?;
            if status != xproto::GrabStatus::SUCCESS { return Err("pointer grab failed".into()) }
            loop { std::thread::sleep(std::time::Duration::from_secs(3600)); }
        }
        Some("grab-keyboard") => {
            let status = c.grab_keyboard(false, root, x11rb::CURRENT_TIME, xproto::GrabMode::ASYNC, xproto::GrabMode::ASYNC)?.reply()?.status;
            println!("keyboard={status:?}");
            if status == xproto::GrabStatus::SUCCESS {
                c.ungrab_keyboard(x11rb::CURRENT_TIME)?;
                c.flush()?;
            }
        }
        Some("move") => fake(&c, xproto::MOTION_NOTIFY_EVENT, 0, root, num(1)? as i16, num(2)? as i16)?,
        Some("click") => {
            let button = if args.len() > 3 { num(3)? as u8 } else { 1 };
            fake(&c, xproto::MOTION_NOTIFY_EVENT, 0, root, num(1)? as i16, num(2)? as i16)?;
            // a hand rests a moment between moving and pressing
            std::thread::sleep(std::time::Duration::from_millis(50));
            fake(&c, xproto::BUTTON_PRESS_EVENT, button, root, 0, 0)?;
            fake(&c, xproto::BUTTON_RELEASE_EVENT, button, root, 0, 0)?;
        }
        _ => return Err("usage: x11_probe tree | shot <file> [win] | key <codes> [--ctrl] [--shift] | group <n> | move <x> <y> | click <x> <y> [b] | hold-pointer | grab-keyboard".into()),
    }
    Ok(())
}
