//! The popup of another program (`settingswin::popup_wl`), for the bench (`bench/scenarios/popup-client.sh`): one box of 200 x 100
//! that ends with code 1 at a left click (or Enter) in it and with 0 when it is dismissed. Prints the code and the token.
use sky_panel::settingswin::geom::Rect;
use sky_panel::settingswin::input::{Ev, Key};
use sky_panel::settingswin::kit::Gui;
use sky_panel::settingswin::popup_wl::{PopupContent, run_popup_activating};

#[derive(Default)]
struct Box1 {
    down: bool,
    done: Option<i32>,
}

impl PopupContent for Box1 {
    fn size(&mut self, _: &mut Gui) -> (u32, u32) {
        (200, 100)
    }
    fn frame(&mut self, g: &mut Gui, rect: Rect) {
        match g.ev {
            Some(Ev::Down(..)) => self.down = true,
            Some(Ev::Up(..)) if self.down => self.done = Some(1),
            Some(Ev::Key(Key::Enter, _)) => self.done = Some(1),
            _ => {}
        }
        g.fill(rect, 0.0, [40, 90, 160, 255]);
    }
    fn done(&self) -> Option<i32> {
        self.done
    }
    fn dismissed(&mut self) -> i32 {
        0
    }
}

fn main() {
    match run_popup_activating(|_| Box::new(Box1::default())) {
        Ok((code, token)) => println!("code={code} token={}", token.as_deref().unwrap_or("none")),
        Err(e) => println!("error={e}"),
    }
}
