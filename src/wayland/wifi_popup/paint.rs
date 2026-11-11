//! Software picture for the Wi-Fi popup. Text is shaped and drawn through the panel text engine.
use super::*;
use crate::render::text::{Raster, TextStyle};
use tiny_skia::{Color, Paint, Rect};

fn fill(pm: &mut Pixmap, dpr: f64, rect: (f64, f64, f64, f64), rgba: [u8; 4]) {
    let Some(r) = Rect::from_xywh(
        (rect.0 * dpr) as f32,
        (rect.1 * dpr) as f32,
        (rect.2 * dpr) as f32,
        (rect.3 * dpr) as f32,
    ) else {
        return;
    };
    let mut p = Paint::default();
    p.set_color(Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]));
    pm.fill_rect(r, &p, tiny_skia::Transform::identity(), None);
}
fn line(ui: &mut Ui, pm: &mut Pixmap, text: &str, x: f64, y: f64, style: &TextStyle, max: f64) {
    let mut s = text.to_string();
    if ui.shape(&s, style).width > max {
        while !s.is_empty() && ui.shape(&format!("{s}…"), style).width > max {
            s.pop();
        }
        s.push('…');
    }
    let run = ui.shape(&s, style);
    ui.engine.draw(pm, &run, style, x, y, Raster::Freetype);
}
fn row_state(row: &WifiRow) -> String {
    match &row.state {
        WifiState::Connecting => "Connecting…".into(),
        WifiState::Connected => "Connected".into(),
        WifiState::Failed(reason) => format!("Failed: {reason}"),
        WifiState::Disconnected => row.last_error.as_ref().map_or_else(
            || {
                if row.saved_connection_path.is_some() {
                    "Saved · Connect".into()
                } else {
                    "Available · Connect".into()
                }
            },
            |e| format!("Failed: {e}"),
        ),
    }
}
#[allow(clippy::too_many_arguments)]
pub(super) fn render(
    ui: &mut Ui,
    pm: &mut Pixmap,
    snapshot: &WifiSnapshot,
    lay: &Layout,
    editing: Option<&WifiRowKey>,
    edit: &Edit,
    filter: &Edit,
    filter_focused: bool,
    hover: Option<&Hit>,
    dpr: f64,
) {
    let mut title = ui.style(1.1, dpr);
    title.bold = true;
    let base = ui.style(1.0, dpr);
    let mut secondary = ui.style(0.84, dpr);
    secondary.colour = [164, 179, 191, 255];
    let mut accent = ui.style(0.85, dpr);
    accent.colour = [96, 195, 239, 255];
    if snapshot.rows.is_empty() {
        let message = if let Some(e) = &snapshot.error {
            e.as_str()
        } else if snapshot.airplane == Some(true) {
            "Airplane mode is enabled"
        } else if !snapshot.hardware_enabled {
            "Wi-Fi hardware is disabled"
        } else if !snapshot.wireless_enabled {
            "Wi-Fi is deactivated"
        } else if !filter.value.is_empty() {
            "No matches"
        } else {
            "Looking for Wi-Fi networks"
        };
        line(
            ui,
            pm,
            message,
            PAD + 8.0,
            LIST_TOP + 22.0,
            &secondary,
            WIDTH as f64 - 44.0,
        );
    }
    for (key, y, height) in &lay.rows {
        let Some(row) = snapshot.rows.iter().find(|r| &r.key == key) else {
            continue;
        };
        if *y >= LIST_BOTTOM || y + height <= LIST_TOP {
            continue;
        }
        let hovered = matches!(hover, Some(Hit::Row(k)) if k == key);
        if hovered {
            fill(
                pm,
                dpr,
                (PAD, *y, WIDTH as f64 - PAD * 2.0, *height),
                [26, 54, 70, 255],
            );
        }
        // Four bars are the signal icon; the small dot represents security.
        for i in 0..4 {
            let bar_h = 4.0 + i as f64 * 4.0;
            let strong = (i + 1) * 25 <= row.signal as usize;
            fill(
                pm,
                dpr,
                (23.0 + i as f64 * 5.0, y + 26.0 - bar_h, 3.0, bar_h),
                if strong {
                    [89, 190, 235, 255]
                } else {
                    [65, 80, 89, 255]
                },
            );
        }
        if row.security != SecurityType::Open {
            line(ui, pm, "•", 40.0, y + 18.0, &accent, 10.0);
        }
        let name = if row.name.is_empty() {
            row.ssid.as_str()
        } else {
            row.name.as_str()
        };
        if y + 8.0 >= LIST_TOP && y + 43.0 < LIST_BOTTOM {
            line(ui, pm, name, 52.0, y + 7.0, &base, 220.0);
            line(
                ui,
                pm,
                if row.is_active || row.state == WifiState::Connecting {
                    "Disconnect"
                } else {
                    "Connect"
                },
                292.0,
                y + 8.0,
                &accent,
                70.0,
            );
            line(ui, pm, &row_state(row), 52.0, y + 31.0, &secondary, 305.0);
        }
        if editing == Some(key) {
            let fy = y + ROW + 2.0;
            if fy >= LIST_TOP && fy + 36.0 < LIST_BOTTOM {
                fill(pm, dpr, (48.0, fy, 204.0, 36.0), [15, 25, 33, 255]);
                let shown = edit.shown();
                line(
                    ui,
                    pm,
                    if edit.value.is_empty() {
                        "Password"
                    } else {
                        &shown
                    },
                    57.0,
                    fy + 8.0,
                    if edit.value.is_empty() {
                        &secondary
                    } else {
                        &base
                    },
                    185.0,
                );
                let before: String = shown.chars().take(edit.cursor).collect();
                let caret_x = (57.0 + ui.shape(&before, &base).width).min(243.0);
                fill(pm, dpr, (caret_x, fy + 7.0, 1.0, 20.0), [96, 195, 239, 255]);
                fill(pm, dpr, (254.0, fy, 42.0, 36.0), [31, 51, 63, 255]);
                line(
                    ui,
                    pm,
                    if edit.show { "Hide" } else { "Show" },
                    258.0,
                    fy + 9.0,
                    &secondary,
                    37.0,
                );
                fill(
                    pm,
                    dpr,
                    (300.0, fy, 66.0, 36.0),
                    if edit.valid(row.security) {
                        [13, 142, 203, 255]
                    } else {
                        [59, 71, 80, 255]
                    },
                );
                line(ui, pm, "Connect", 305.0, fy + 9.0, &base, 59.0);
            }
        }
        fill(
            pm,
            dpr,
            (PAD, y + height - 1.0, WIDTH as f64 - PAD * 2.0, 1.0),
            [45, 60, 70, 255],
        );
    }
    // Rows are drawn first; repaint the fixed header and bottom margin to clip scrolling content.
    fill(pm, dpr, (0.0, LIST_BOTTOM, WIDTH as f64, HEIGHT as f64 - LIST_BOTTOM), [0, 0, 0, 255]);
    line(ui, pm, "Wi-Fi", 18.0, 12.0, &title, 260.0);
    let enabled =
        snapshot.wireless_enabled && snapshot.hardware_enabled && snapshot.airplane != Some(true);
    fill(
        pm,
        dpr,
        (WIDTH as f64 - 68.0, 13.0, 52.0, 27.0),
        if enabled {
            [13, 142, 203, 255]
        } else {
            [62, 69, 76, 255]
        },
    );
    fill(
        pm,
        dpr,
        (
            if enabled {
                WIDTH as f64 - 41.0
            } else {
                WIDTH as f64 - 66.0
            },
            15.0,
            23.0,
            23.0,
        ),
        [240, 247, 251, 255],
    );
    if snapshot.scanning {
        line(ui, pm, "Scanning…", 90.0, 16.0, &secondary, 180.0);
    }
    fill(
        pm,
        dpr,
        (PAD, HEADER + 3.0, WIDTH as f64 - PAD * 2.0, 34.0),
        [19, 29, 37, 255],
    );
    let search = if filter.value.is_empty() {
        "Search networks".into()
    } else {
        filter.value.clone()
    };
    line(
        ui,
        pm,
        &search,
        PAD + 10.0,
        HEADER + 8.0,
        if filter.value.is_empty() {
            &secondary
        } else {
            &base
        },
        WIDTH as f64 - 50.0,
    );
    if filter_focused {
        fill(
            pm,
            dpr,
            (PAD, HEADER + 37.0, WIDTH as f64 - PAD * 2.0, 2.0),
            [13, 142, 203, 255],
        );
    }
    fill(
        pm,
        dpr,
        (PAD, LIST_TOP - 1.0, WIDTH as f64 - PAD * 2.0, 1.0),
        [63, 79, 91, 255],
    );
    if lay.total > LIST_BOTTOM - LIST_TOP {
        let viewport = LIST_BOTTOM - LIST_TOP;
        let bar_h = (viewport * viewport / lay.total).max(24.0);
        let scroll = LIST_TOP - lay.rows.first().map_or(LIST_TOP, |r| r.1);
        let bar_y = LIST_TOP + (viewport - bar_h) * scroll / (lay.total - viewport);
        fill(
            pm,
            dpr,
            (WIDTH as f64 - 7.0, bar_y, 3.0, bar_h),
            [100, 133, 150, 255],
        );
    }
}
