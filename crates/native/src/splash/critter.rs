use super::{FADE_OUT, Story};
use gtk::cairo;
use std::f64::consts::{PI, TAU};

const COLS: usize = 60;
const ROWS: usize = 50;
const K: f64 = 2.0;
const STACK: f64 = 0.9;
const DROP: f64 = 0.35;
const LID_AT: f64 = 1.4;
const TYPE_AT: f64 = 1.8;
const OUTRO: f64 = 0.8;
const REST: f64 = 1.3;
const TONES: [f64; 4] = [1.0, 0.824, 0.541, 0.243];

#[derive(Clone, Copy)]
struct Pose {
    t: f64,
    bob: f64,
    sx: f64,
    sy: f64,
    lid: f64,
    typing: bool,
    tap: bool,
    logo: bool,
    open: [f64; 2],
    look: f64,
    happy: bool,
    wave: f64,
}

fn hash(mut x: u64) -> f64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    (x >> 11) as f64 / (1u64 << 53) as f64
}

fn smooth(p: f64) -> f64 {
    let p = p.clamp(0.0, 1.0);
    p * p * (3.0 - 2.0 * p)
}

fn center(i: usize) -> f64 {
    (i as f64 + 0.5) / K
}

fn outro_at(ready: Option<f64>) -> f64 {
    ready.map_or(f64::INFINITY, |ready| ready.max(TYPE_AT + 0.6))
}

pub(super) fn end(ready: f64) -> f64 {
    outro_at(Some(ready)) + OUTRO
}

fn pose(c: f64, ready: Option<f64>) -> Pose {
    let outro = outro_at(ready);
    let land = c - (STACK - 0.12);
    let sy = if (0.0..0.36).contains(&land) {
        1.0 - 0.08 * (PI * land / 0.36).sin()
    } else {
        1.0
    };
    let typing = (TYPE_AT..outro).contains(&c);
    let lid = if c < outro {
        smooth((c - LID_AT) / 0.4)
    } else {
        1.0 - smooth((c - outro) / 0.3)
    };
    let mut open = [1.0; 2];
    if (0.95..1.25).contains(&c) {
        open[0] = 0.1;
    }
    if typing && (1.9..2.03).contains(&((c - TYPE_AT) % 2.2)) {
        open = [0.1; 2];
    }
    Pose {
        t: c,
        bob: if c < STACK {
            0.0
        } else {
            0.35 * (TAU * 0.9 * (c - STACK)).sin()
        },
        sx: 2.0 - sy,
        sy,
        lid,
        typing,
        tap: ((c * 6.0) as u64).is_multiple_of(2),
        logo: !((c * 2.0) as u64).is_multiple_of(2),
        open,
        look: if lid > 0.5 { 0.45 } else { 0.0 },
        happy: c >= outro + 0.3,
        wave: smooth((c - outro - 0.2) / 0.2),
    }
}

fn tentacle(x: f64, y: f64, curve: [(f64, f64); 3], out: Option<usize>) -> Option<usize> {
    let [(x0, y0), (x1, y1), (x2, y2)] = curve;
    let (mut best, mut at) = (f64::MAX, 0.0);
    for i in 0..=24 {
        let s = f64::from(i) / 24.0;
        let q = 1.0 - s;
        let d = (x - (q * q * x0 + 2.0 * q * s * x1 + s * s * x2))
            .hypot(y - (q * q * y0 + 2.0 * q * s * y1 + s * s * y2));
        if d < best {
            (best, at) = (d, s);
        }
    }
    if best <= 0.8 * (1.0 - at) + 0.3 {
        Some(if at > 0.86 { 2 } else { 1 })
    } else {
        out
    }
}

fn tone(x: f64, y: f64, p: &Pose) -> Option<usize> {
    let mut out = None;
    let by = 13.6 + p.bob;
    for i in 0..6 {
        let edge = i == 0 || i == 5;
        if (edge && (p.typing || p.lid > 0.3)) || (i == 5 && p.wave > 0.0) {
            continue;
        }
        let lean = i as f64 - 2.5;
        let s = (y - by) / if edge { 6.5 } else { 7.5 };
        if !(0.0..=1.0).contains(&s) {
            continue;
        }
        let cx = 15.0
            + lean * 2.35
            + lean * 1.1 * s
            + 0.9 * s * (p.t * 5.0 - s * 3.2 + i as f64 * 1.3).sin();
        let hw = 0.85 * (1.0 - s) + 0.28;
        if (x - cx).abs() <= hw {
            out = Some(if x - cx > hw * 0.3 || s > 0.88 { 2 } else { 1 });
        }
    }

    let (u, v) = ((x - 15.0) / (6.8 * p.sx), (y - 8.5 - p.bob) / (6.4 * p.sy));
    let r2 = u * u + v * v;
    let head = r2 <= 1.0;
    let skirt = ((x - 15.0) / (7.8 * p.sx)).powi(2) + ((y - 13.0 - p.bob) / 2.8).powi(2) <= 1.0
        && y < 14.4 + p.bob;
    if head || skirt {
        let shine = (u + 0.42).powi(2) + (v + 0.52).powi(2) < 0.06
            || (-0.5 * u - 0.7 * v > 0.5 && r2 < 0.8);
        let shade = (head && r2 > 0.74 && 0.6 * u + 0.8 * v > 0.2) || (!head && y > 13.7 + p.bob);
        out = Some(match (head && shine, shade) {
            (true, _) => 0,
            (_, true) => 2,
            _ => 1,
        });
        let ey = 11.0 + p.bob + p.look;
        for (ex, open, side) in [(12.0, p.open[0], -1.0), (18.0, p.open[1], 1.0)] {
            let dx = x - ex;
            if ((dx - side * 2.3) / 0.85).powi(2) + ((y - ey - 1.5) / 0.4).powi(2) <= 1.0 {
                out = Some(2);
            }
            if p.happy {
                if dx.abs() < 1.25 && (y - (ey - 0.75 + dx.abs() * 0.8)).abs() < 0.42 {
                    out = Some(3);
                }
            } else if open < 0.3 {
                if dx.abs() < 1.1 && (y - ey).abs() < 0.3 {
                    out = Some(3);
                }
            } else if (dx / 1.05).powi(2) + ((y - ey) / (1.45 * open)).powi(2) <= 1.0 {
                let glint = (dx + 0.35).powi(2) + (y - ey + 0.55).powi(2) < 0.16;
                out = Some(if glint { 0 } else { 3 });
            }
        }
    }

    if p.typing {
        for (i, side) in [(0.0, -1.0), (5.0, 1.0)] {
            let bx = 15.0 + (i - 2.5) * 2.35;
            let lift = if (side < 0.0) == p.tap { 0.7 } else { 0.0 };
            out = tentacle(
                x,
                y,
                [
                    (bx, by),
                    (bx + side * 4.6, by + 3.4),
                    (15.0 + side * 7.5, 19.0 - lift),
                ],
                out,
            );
        }
    }

    if p.lid > 0.0 {
        let top = 19.4 - 5.6 * p.lid;
        let (side, rim) = (!(9.1..=20.9).contains(&x), y < top + 0.5);
        if (8.6..21.4).contains(&x) && (top..19.4).contains(&y) && !(side && rim) {
            out = Some(if side || rim { 3 } else { 2 });
            if !side && !rim && (x - 15.0).hypot(y - 19.4 + 2.8 * p.lid) < 0.75 {
                out = Some(if p.typing && p.logo { 0 } else { 1 });
            }
        }
        let highlight = y < 19.9;
        if (6.6..23.4).contains(&x)
            && (19.4..20.4).contains(&y)
            && !(highlight && !(7.1..=22.9).contains(&x))
        {
            out = Some(if highlight { 1 } else { 3 });
        }
    }

    if p.wave > 0.0 {
        let bx = 15.0 + 2.5 * 2.35;
        out = tentacle(
            x,
            y,
            [
                (bx, by),
                (bx + 3.5, by + 1.0),
                (bx + 3.2 + 0.7 * (p.t * 16.0).sin(), by - 4.2 * p.wave),
            ],
            out,
        );
    }
    out
}

pub(super) fn key(story: &Story) -> Option<usize> {
    let c = story.now();
    if c < STACK || story.left.get().is_some() {
        return None;
    }
    Some((c * 30.0) as usize)
}

pub(super) fn draw(cr: &cairo::Context, w: f64, h: f64, side: f64, story: &Story, animate: bool) {
    let px = (0.42 * side / 48.0).floor().max(1.0);
    let (x0, y0) = (
        (w / 2.0 - 30.0 * px).round(),
        (h / 2.0 - 0.05 * side - 24.0 * px).round(),
    );
    let (c, pose, leave) = if animate {
        let c = story.now();
        let leave = story.left.get().map_or(0.0, |left| {
            ((c - left) / FADE_OUT.as_secs_f64()).clamp(0.0, 1.0)
        });
        (c, pose(c, story.ready.get()), leave)
    } else {
        (f64::INFINITY, pose(REST, None), 0.0)
    };
    let mut cells: [Vec<(f64, f64, f64)>; 5] = Default::default();
    for row in 0..ROWS {
        for col in 0..COLS {
            let Some(tone) = tone(center(col), center(row), &pose) else {
                continue;
            };
            let cell = hash((row * COLS + col) as u64);
            let order = 0.97 * (0.75 * (1.0 - row as f64 / (ROWS - 1) as f64) + 0.25 * cell);
            let land = ((c - order * 0.55) / DROP).clamp(0.0, 1.0);
            let (x, y) = (x0 + col as f64 * px, y0 + row as f64 * px);
            if land <= 0.0 {
                cells[4].push((x + px * 0.4, y + px * 0.4, px * 0.2));
            } else {
                let fall = leave * leave * (180.0 + 320.0 * cell);
                cells[tone].push((x, -px + (y + px) * land * land + fall, px));
            }
        }
    }
    let paints = TONES.map(|level| (level, 1.0));
    for (rects, (level, alpha)) in cells.iter().zip(paints.iter().chain([&(0.925, 0.22)])) {
        cr.set_source_rgba(*level, *level, *level, *alpha);
        for (x, y, size) in rects {
            cr.rectangle(*x, *y, *size, *size);
        }
        let _ = cr.fill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(p: &Pose) -> impl Iterator<Item = (usize, usize, Option<usize>)> + '_ {
        (0..ROWS).flat_map(move |row| {
            (0..COLS).map(move |col| (col, row, tone(center(col), center(row), p)))
        })
    }

    fn folder_svg() -> String {
        let pose = pose(REST, None);
        let mut layers: [[String; 4]; 2] = Default::default();
        for (col, row, tone) in grid(&pose) {
            let Some(tone) = tone else {
                continue;
            };
            let layer = match row {
                0..27 => 0,
                27..34 => 1,
                _ => continue,
            };
            layers[layer][tone] += &format!("M{} {row}h1v1h-1z", col + 2);
        }
        let [behind, over] = layers.map(|layer| {
            let paths: String = layer
                .iter()
                .zip(TONES)
                .filter(|(d, _)| !d.is_empty())
                .map(|(d, level)| {
                    let hex = format!("{:02x}", (level * 255.0).round() as u8).repeat(3);
                    format!("<path fill=\"#{hex}\" d=\"{d}\"/>")
                })
                .collect();
            format!("<g shape-rendering=\"crispEdges\">{paths}</g>")
        });
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"64\" height=\"64\" viewBox=\"0 0 64 64\">\
             <path fill=\"#727272\" d=\"M4 49V10a3 3 0 0 1 3-3h14l5 5h31a3 3 0 0 1 3 3v34z\"/>\
             {behind}\
             <rect x=\"4\" y=\"26\" width=\"56\" height=\"31\" rx=\"3\" opacity=\".2\"/>\
             <rect x=\"4\" y=\"27\" width=\"56\" height=\"30\" rx=\"3\" fill=\"#8e8e8e\"/>\
             {over}</svg>\n"
        )
    }

    #[test]
    fn octopus_winks_opens_the_laptop_types_until_ready_then_waves() {
        assert_eq!(pose(1.0, None).open, [0.1, 1.0]);
        assert_eq!(pose(REST, None).lid, 0.0);
        let typing = pose(TYPE_AT, None);
        assert!(typing.typing && typing.lid == 1.0);
        assert!(pose(30.0, None).typing);
        let bye = pose(end(5.0) - 0.05, Some(5.0));
        assert!(bye.happy && bye.wave > 0.0 && bye.lid == 0.0 && !bye.typing);
        assert_eq!(end(5.0), 5.0 + OUTRO);
        assert_eq!(end(0.3), TYPE_AT + 0.6 + OUTRO);
    }

    #[test]
    fn laptop_is_a_rectangle_with_rounded_top_corners() {
        let p = pose(TYPE_AT + 0.5, None);
        let top = 19.4 - 5.6;
        for (col, row, tone) in grid(&p) {
            let (x, y) = (center(col), center(row));
            if !(8.6..21.4).contains(&x) || !(top..19.4).contains(&y) {
                continue;
            }
            let (side, rim) = (!(9.1..=20.9).contains(&x), y < top + 0.5);
            if side && rim {
                assert_ne!(tone, Some(3), "corner {x},{y}");
            } else if side || rim {
                assert_eq!(tone, Some(3), "border {x},{y}");
            } else if (x - 15.0).hypot(y - 16.6) >= 0.75 {
                assert_eq!(tone, Some(2), "lid {x},{y}");
            }
        }
    }

    #[test]
    fn octopus_fits_the_grid_in_every_phase() {
        for c in [0.2, REST, TYPE_AT + 0.5, 7.5] {
            let p = pose(c, Some(7.0));
            for (col, row, tone) in grid(&p) {
                if row == 0 || col == 0 || row == ROWS - 1 || col == COLS - 1 {
                    assert_eq!(tone, None, "{c}s at {col},{row}");
                }
            }
        }
    }

    #[test]
    fn folder_icon_matches_the_octopus() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../config/icons/hype-niri-folder.svg"
        );
        let svg = folder_svg();
        if std::env::var_os("HYPE_WRITE_ICON").is_some() {
            std::fs::write(path, &svg).unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(path).unwrap_or_default(),
            svg,
            "run with HYPE_WRITE_ICON=1 to refresh"
        );
    }
}
