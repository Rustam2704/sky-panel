//! Shared layout for painting and hit testing.
use crate::wayland::kit::{R, inside};

pub const WIDTH: i32 = 520;
pub const ROW_HEIGHT: f64 = 48.0;
pub const VISIBLE: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page { Main, Add }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit { Launch(usize), Autostart(usize), Workspace(usize), Remove(usize), Add, All, Back, Search, Candidate(usize), Choose(u32) }

#[derive(Clone, Debug)]
pub struct Item { pub hit: Hit, pub rect: R, pub icon: Option<R>, pub label: R }

#[derive(Clone, Debug)]
pub struct Scene { pub items: Vec<Item>, pub chooser: Vec<Item>, pub height: i32, pub page: Page }

impl Scene {
    pub fn hit(&self, pos: (f64, f64)) -> Option<Hit> {
        self.chooser.iter().rev().chain(self.items.iter().rev()).find(|item| inside(item.rect, pos)).map(|item| item.hit)
    }
}

fn item(hit: Hit, rect: R, icon: Option<R>, label: R) -> Item { Item { hit, rect, icon, label } }

pub fn build(page: Page, count: usize, scroll: usize, chooser: Option<usize>, desktops: u32) -> Scene {
    let visible = count.saturating_sub(scroll).min(VISIBLE);
    let mut items = Vec::new();
    let mut choices = Vec::new();
    match page {
        Page::Main => {
            for slot in 0..visible {
                let i = scroll + slot;
                let y = 52.0 + slot as f64 * ROW_HEIGHT;
                items.push(item(Hit::Launch(i), (16.0, y, 250.0, 42.0), Some((26.0, y + 7.0, 28.0, 28.0)), (64.0, y, 192.0, 42.0)));
                items.push(item(Hit::Autostart(i), (270.0, y + 4.0, 91.0, 34.0), None, (270.0, y, 91.0, 42.0)));
                items.push(item(Hit::Workspace(i), (374.0, y + 4.0, 70.0, 34.0), None, (374.0, y + 4.0, 70.0, 34.0)));
                items.push(item(Hit::Remove(i), (464.0, y + 4.0, 40.0, 34.0), None, (464.0, y + 4.0, 40.0, 34.0)));
            }
            let y = 58.0 + visible as f64 * ROW_HEIGHT;
            items.push(item(Hit::Add, (16.0, y, 488.0, 42.0), None, (28.0, y, 464.0, 42.0)));
            items.push(item(Hit::All, (16.0, y + 48.0, 488.0, 42.0), None, (28.0, y + 48.0, 464.0, 42.0)));
            // the drop-down opens under the row's chooser (above the row when it would not fit and there is room)
            let mut bottom = y + 106.0;
            if let Some(row) = chooser {
                let slot = row.saturating_sub(scroll).min(visible.saturating_sub(1)) as f64;
                let list = (f64::from(desktops) + 1.0) * 32.0;
                let below = 52.0 + slot * ROW_HEIGHT + 40.0;
                let above = 52.0 + slot * ROW_HEIGHT + 2.0 - list;
                let top = if below + list + 12.0 > bottom && above >= 8.0 { above } else { below };
                for n in 0..=desktops {
                    let y = top + f64::from(n) * 32.0;
                    choices.push(item(Hit::Choose(n), (374.0, y, 70.0, 32.0), None, (374.0, y, 70.0, 32.0)));
                }
                bottom = bottom.max(top + list + 12.0);
            }
            let height = bottom.ceil() as i32;
            Scene { items, chooser: choices, height, page }
        }
        Page::Add => {
            items.push(item(Hit::Search, (16.0, 52.0, 488.0, 40.0), None, (28.0, 52.0, 464.0, 40.0)));
            for slot in 0..visible {
                let i = scroll + slot;
                let y = 102.0 + slot as f64 * ROW_HEIGHT;
                items.push(item(Hit::Candidate(i), (16.0, y, 488.0, 42.0), Some((26.0, y + 7.0, 28.0, 28.0)), (64.0, y, 430.0, 42.0)));
            }
            let y = 108.0 + visible as f64 * ROW_HEIGHT;
            items.push(item(Hit::Back, (16.0, y, 488.0, 42.0), None, (28.0, y, 464.0, 42.0)));
            Scene { items, chooser: choices, height: (y + 58.0) as i32, page }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn main_page_has_every_control_and_chooser() {
        let s = build(Page::Main, 2, 0, Some(0), 3);
        for hit in [Hit::Launch(0), Hit::Autostart(0), Hit::Workspace(0), Hit::Remove(0), Hit::Add, Hit::All, Hit::Choose(0), Hit::Choose(3)] {
            assert!(s.items.iter().chain(&s.chooser).any(|i| i.hit == hit), "{hit:?}");
        }
        // the drop-down opens under row 0's chooser and covers what is below it
        assert_eq!(s.hit((390.0, 100.0)), Some(Hit::Choose(0)));
        assert_eq!(s.hit((390.0, 60.0)), Some(Hit::Workspace(0)));
        assert!(s.chooser.iter().all(|c| c.rect.1 + c.rect.3 <= f64::from(s.height)));
    }
    #[test]
    fn add_page_has_search_candidates_and_back() {
        let s = build(Page::Add, 20, 2, None, 4);
        assert_eq!(s.items.iter().filter(|i| matches!(i.hit, Hit::Candidate(_))).count(), VISIBLE);
        assert_eq!(s.hit((35.0, 70.0)), Some(Hit::Search));
        assert!(s.items.iter().any(|i| i.hit == Hit::Candidate(2)));
        assert!(s.items.iter().any(|i| i.hit == Hit::Back));
    }
}
