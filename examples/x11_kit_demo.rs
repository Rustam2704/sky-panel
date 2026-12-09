//! A small window process on the kit's X11 runner (`settingswin::x11::run_app`), for `tests/x11/run.sh`: a main window with a text
//! field, a "Dialog" button (a second toplevel over the main one, with its own field; Escape closes it) and a "Menu" button (a
//! grabbing popup list under it), and a tooltip over the field. Every change of a field's text is printed as `field <name> <text>`,
//! every popup dismissal as `popup-done <id>`, so the script can check what the keys typed. Not part of the library.
//!
//! `cargo run --example x11_kit_demo` (needs `DISPLAY`; feature `x11`, on by default).

use std::time::Instant;

use sky_panel::settingswin::geom::Rect;
use sky_panel::settingswin::input::{Ev, Key};
use sky_panel::settingswin::kit::{Align, Gui, Pal, T};
use sky_panel::settingswin::popover::{self, PopoverLook, Tooltip};
use sky_panel::settingswin::surface::{App, Role, SurfaceId, SurfaceSpec};
use sky_panel::settingswin::ui::Ui;

const MAIN: SurfaceId = 0;
const DIALOG: SurfaceId = 1;
const MENU: SurfaceId = 2;
const TIP: SurfaceId = 3;
const APP_ID: &str = "sky-kit-demo";
const ITEMS: [&str; 4] = ["First", "Second", "Third", "Fourth"];

#[derive(Default)]
struct Demo {
    main: String,
    dialog: Option<String>,
    menu_open: bool,
    menu_button: Rect,
    cursor: usize,
    chosen: String,
    tip: Tooltip,
}

fn say(what: &str) {
    println!("{what}");
}

impl App for Demo {
    fn log_name(&self) -> &'static str {
        "kit-demo"
    }

    fn palette(&self, theme: &str) -> Pal {
        Pal::sky_menu(theme)
    }

    fn surfaces(&mut self) -> Vec<SurfaceSpec> {
        let mut out = vec![SurfaceSpec { id: MAIN, role: Role::Toplevel { parent: None }, title: "Sky kit demo".into(), app_id: APP_ID }];
        if self.menu_open {
            out.push(SurfaceSpec { id: MENU, role: popover::below_popup(MAIN, self.menu_button), title: String::new(), app_id: APP_ID });
        }
        if self.dialog.is_some() {
            out.push(SurfaceSpec { id: DIALOG, role: Role::Toplevel { parent: Some(MAIN) }, title: "Demo dialog".into(), app_id: APP_ID });
        } else if let Some(role) = self.tip.role(MAIN) {
            out.push(SurfaceSpec { id: TIP, role, title: String::new(), app_id: APP_ID });
        }
        out
    }

    fn size(&self, id: SurfaceId, _: Option<(u32, u32)>) -> (u32, u32) {
        match id {
            DIALOG => (420, 160),
            MENU => (160, 4 * 30 + 8),
            TIP => (1, 1),
            _ => (640, 400),
        }
    }

    fn min_size(&mut self, id: SurfaceId, ui: &mut Ui, _: u32) -> Option<(u32, u32)> {
        match id {
            TIP => self.tip.text().map(|t| popover::tooltip_size(ui, t)),
            MAIN => Some((480, 300)),
            _ => None,
        }
    }

    fn frame(&mut self, id: SurfaceId, g: &mut Gui, win: Rect) {
        if g.paint {
            g.fill(win, 0.0, g.pal.window);
        }
        match id {
            MAIN => {
                g.blocked = self.dialog.is_some();
                g.label(Rect::new(20.0, 16.0, 400.0, 24.0), "Title", T::NORMAL);
                let field = Rect::new(20.0, 44.0, 400.0, 34.0);
                if g.text_field("demo.main", field, &mut self.main, "Type here", true).changed {
                    say(&format!("field main {}", self.main));
                }
                self.tip.offer(g, g.id("demo.tip"), field, "A tooltip of the demo field");
                if g.button("demo.dialog", Rect::new(20.0, 100.0, 140.0, 34.0), None, "Dialog", true) {
                    self.dialog = Some(String::new());
                    say("dialog open");
                }
                self.menu_button = Rect::new(180.0, 100.0, 140.0, 34.0);
                let menu_clicked = g.button("demo.menu", self.menu_button, None, "Menu", true);
                if menu_clicked || matches!(g.ev, Some(Ev::Key(Key::F(2), _))) {
                    self.menu_open = !self.menu_open;
                }
                g.text_in(Rect::new(20.0, 150.0, 400.0, 24.0), &format!("Chosen: {}", self.chosen), T::NORMAL, Align::Left);
                // a band of colour so a picture of the window is never one colour
                if g.paint {
                    g.fill(Rect::new(20.0, 190.0, win.w - 40.0, 40.0), 6.0, g.pal.accent);
                }
                self.tip.end_pass(g, Instant::now());
                g.blocked = false;
            }
            DIALOG => {
                let escape = matches!(g.ev, Some(Ev::Key(Key::Escape, _)));
                g.label(Rect::new(20.0, 16.0, 380.0, 24.0), "Dialog field", T::NORMAL);
                if let Some(text) = self.dialog.as_mut()
                    && g.text_field("demo.dialog.field", Rect::new(20.0, 44.0, 380.0, 34.0), text, "", true).changed
                {
                    say(&format!("field dialog {text}"));
                }
                if escape && !g.consumed_already() {
                    g.consume();
                    self.dialog = None;
                    say("dialog closed");
                }
            }
            MENU => {
                let out = g.menu_list(win, &ITEMS, &mut self.cursor, &PopoverLook::kit(g.pal));
                if let Some(i) = out.chosen {
                    self.chosen = ITEMS[i].to_string();
                    self.menu_open = false;
                    say(&format!("menu chose {}", self.chosen));
                }
                if out.close {
                    self.menu_open = false;
                    say("menu closed");
                }
            }
            TIP => {
                if let Some(t) = self.tip.text() {
                    g.tooltip(win, t, &PopoverLook::kit(g.pal));
                }
            }
            _ => {}
        }
    }

    fn request_close(&mut self, id: SurfaceId) {
        if id == DIALOG {
            self.dialog = None;
        } else {
            std::process::exit(0);
        }
    }

    fn popup_done(&mut self, id: SurfaceId) {
        say(&format!("popup-done {id}"));
        match id {
            MENU => self.menu_open = false,
            TIP => self.tip.hide(),
            _ => {}
        }
    }

    fn focus_out(&mut self, id: SurfaceId) {
        if id == MAIN {
            self.tip.hide();
        }
    }

    fn deadline(&self) -> Option<Instant> {
        self.tip.deadline()
    }

    fn timer(&mut self) {
        self.tip.timer(Instant::now());
    }

    fn repaint_all(&mut self) -> bool {
        true
    }

    fn exit_code(&self) -> Option<i32> {
        None
    }
}

fn main() {
    // stdout is read line by line by the test script
    match sky_panel::settingswin::x11::run_app(|_| Box::new(Demo::default())) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("x11_kit_demo: {e}");
            std::process::exit(1);
        }
    }
}
