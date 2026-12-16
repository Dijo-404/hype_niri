use super::{FADE_OUT, Story};
use gtk::cairo;

const ROWS: usize = 18;
const COLS: usize = 25;
const STACK: f64 = 0.9;
const DROP: f64 = 0.35;
const TYPE_AT: f64 = STACK + 0.9;
const OUTRO: f64 = 0.7;

const CAP: &str = "........BBBBB............";
const CROWN: &str = "......BBBBBBBBB..........";
const BROW: &str = ".....BBBBBBBBBBB.........";
const TEMPLE: &str = "....BBBBBBBBBBBBS........";
const MANTLE: &str = "...BBBBBBBBBBBBBBS.......";
const SIDE: &str = "..BBBBBBBBBBBBBBBBS......";
const EYES: &str = "..BBBB..BBBBB..BBBS......";
const CHEEKS: &str = "..BBPPBBBBBBBBBPPBS......";
const WAIST: &str = "...BBBBBBBBBBBBBBS.......";
const LID: &str = "..BLLLLLLLLLLLLLLLS......";
const LOGO: &str = "..BLLLLLLLoLLLLLLLS......";
const KEYS: &str = "..KKKKKKKKKKKKKKKKK......";
const ARM: &str = "..AA...AA...AA...AA......";
const TIPS: &str = "..A....A.....A....A......";
const ARMS: [&str; 6] = [ARM, ARM, ARM, ARM, ARM, TIPS];
const DESK: [&str; 6] = [KEYS, ARM, ARM, ARM, ARM, TIPS];

type Frame = [&'static str; ROWS];

const fn octopus(mid: [&'static str; 6], arms: [&'static str; 6]) -> Frame {
    [
        CAP, CROWN, BROW, TEMPLE, MANTLE, MANTLE, mid[0], mid[1], mid[2], mid[3], mid[4], mid[5],
        arms[0], arms[1], arms[2], arms[3], arms[4], arms[5],
    ]
}

const IDLE: usize = 0;
const WINK: usize = 1;
const HAPPY: usize = 2;
const RAISE: usize = 3;
const CLOSED: usize = 4;
const HALF: usize = 5;
const TYPE_L: usize = 6;
const TYPE_R: usize = 7;

const FRAMES: [Frame; 8] = [
    octopus([EYES, EYES, EYES, CHEEKS, SIDE, WAIST], ARMS),
    octopus(
        [
            "..BBBB..BBBBBBBBBBS......",
            EYES,
            "..BBBB..BBBB.BB.BBS......",
            CHEEKS,
            SIDE,
            WAIST,
        ],
        ARMS,
    ),
    octopus(
        [SIDE, EYES, "..BBB.BB.BBB.BB.BBS......", CHEEKS, SIDE, WAIST],
        ARMS,
    ),
    [
        CAP,
        CROWN,
        BROW,
        TEMPLE,
        "...BBBBBBBBBBBBBBS.LLLLLL",
        "...BBBBBBBBBBBBBBS.KKKKKK",
        "..BBBB..BBBBB..BBBS.BB...",
        "..BBBB..BBBBB..BBBS.BB...",
        "..BBBB..BBBBB..BBBS.BB...",
        "..BBPPBBBBBBBBBPPBS.BB...",
        "..BBBBBBBBBBBBBBBBSBB....",
        "...BBBBBBBBBBBBBBBB......",
        "..AA...AA...AA...........",
        "..AA...AA...AA...........",
        "..AA...AA...AA...........",
        "..AA...AA...AA...........",
        "..AA...AA...AA...........",
        "..A....A.....A...........",
    ],
    octopus(
        [EYES, EYES, EYES, CHEEKS, SIDE, "..LLLLLLLLLLLLLLLLL......"],
        DESK,
    ),
    octopus([EYES, EYES, EYES, CHEEKS, LID, LID], DESK),
    octopus(
        [SIDE, EYES, EYES, "..BLBBLLLLLLBBLLLLS......", LID, LOGO],
        DESK,
    ),
    octopus(
        [SIDE, EYES, EYES, "..BLLLLLBBLLLLLBBLS......", LID, LOGO],
        DESK,
    ),
];

const INTRO: [usize; 9] = [WINK, WINK, WINK, WINK, IDLE, RAISE, RAISE, CLOSED, HALF];
const TYPING: [usize; 4] = [TYPE_L, TYPE_L, TYPE_R, TYPE_R];
const BYE: [usize; 7] = [HALF, CLOSED, RAISE, IDLE, HAPPY, HAPPY, HAPPY];

const PAINT: &[u8] = b"BSAPLKo";
const BODY: [f64; 3] = [0.8, 0.651, 0.902];
const ACCENT: [f64; 3] = [0.596, 0.765, 0.475];

fn hash(mut x: u64) -> f64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    (x >> 11) as f64 / (1u64 << 53) as f64
}

fn outro_at(ready: Option<f64>) -> f64 {
    ready.map_or(f64::INFINITY, |ready| ready.max(TYPE_AT + 0.6))
}

pub(super) fn end(ready: f64) -> f64 {
    outro_at(Some(ready)) + OUTRO
}

fn pose(c: f64, ready: Option<f64>) -> usize {
    let tick = |from: f64| ((c - from) * 10.0) as usize;
    let outro = outro_at(ready);
    match c {
        c if c < STACK => IDLE,
        c if c < TYPE_AT => INTRO[tick(STACK).min(INTRO.len() - 1)],
        c if c < outro => TYPING[tick(TYPE_AT) % TYPING.len()],
        _ => BYE[tick(outro).min(BYE.len() - 1)],
    }
}

fn blink(pose: usize, c: f64) -> bool {
    matches!(pose, TYPE_L | TYPE_R) && (c * 4.0) as u64 % 2 == 1
}

fn sway(c: f64) -> usize {
    if c < STACK { 0 } else { (c * 8.0) as usize }
}

pub(super) fn key(story: &Story) -> Option<usize> {
    let c = story.now();
    if c < STACK || story.left.get().is_some() {
        return None;
    }
    let pose = pose(c, story.ready.get());
    Some(sway(c) * 16 + pose * 2 + usize::from(blink(pose, c)))
}

pub(super) fn draw(cr: &cairo::Context, w: f64, h: f64, side: f64, story: &Story, animate: bool) {
    let px = (0.42 * side / 24.0).floor().max(1.0);
    let (x0, y0) = (
        (w / 2.0 - 10.5 * px).round(),
        (h / 2.0 - 0.05 * side - 9.0 * px).round(),
    );
    let (c, pose, leave) = if animate {
        let c = story.now();
        let leave = story.left.get().map_or(0.0, |left| {
            ((c - left) / FADE_OUT.as_secs_f64()).clamp(0.0, 1.0)
        });
        (c, pose(c, story.ready.get()), leave)
    } else {
        (f64::INFINITY, IDLE, 0.0)
    };
    let phase = if animate { sway(c) as f64 * 0.75 } else { 0.0 };
    let mut cells: [Vec<(f64, f64, f64)>; 8] = Default::default();
    for (row, line) in FRAMES[pose].iter().enumerate() {
        let depth = (row as f64 - 12.0).clamp(0.0, 2.0) / 2.0;
        let wave = if phase > 0.0 {
            ((phase + row as f64 * 0.9).sin() * depth).round()
        } else {
            0.0
        };
        for (col, ch) in line.bytes().enumerate() {
            let Some(paint) = PAINT.iter().position(|p| *p == ch) else {
                continue;
            };
            let cell = hash((row * COLS + col) as u64);
            let order = 0.97 * (0.75 * (1.0 - row as f64 / (ROWS - 1) as f64) + 0.25 * cell);
            let land = ((c - order * 0.55) / DROP).clamp(0.0, 1.0);
            let shift = if ch == b'A' { wave } else { 0.0 };
            let (x, y) = (x0 + (col as f64 + shift) * px, y0 + row as f64 * px);
            if land <= 0.0 {
                cells[7].push((x + px * 0.4, y + px * 0.4, px * 0.2));
            } else {
                let fall = leave * leave * (180.0 + 320.0 * cell);
                cells[paint].push((x, -px + (y + px) * land * land + fall, px));
            }
        }
    }
    let light = if blink(pose, c) { 0.35 } else { 1.0 };
    let colors = [
        [BODY[0], BODY[1], BODY[2], 1.0],
        [0.62, 0.478, 0.741, 1.0],
        [BODY[0], BODY[1], BODY[2], 1.0],
        [0.941, 0.498, 0.682, 1.0],
        [0.36, 0.36, 0.36, 1.0],
        [0.235, 0.235, 0.235, 1.0],
        [ACCENT[0], ACCENT[1], ACCENT[2], light],
        [BODY[0], BODY[1], BODY[2], 0.22],
    ];
    for (rects, [red, green, blue, alpha]) in cells.iter().zip(colors) {
        cr.set_source_rgba(red, green, blue, alpha);
        for (x, y, size) in rects {
            cr.rectangle(*x, *y, *size, *size);
        }
        let _ = cr.fill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn octopus_stacks_winks_types_until_ready_then_closes_the_laptop() {
        assert!(FRAMES.iter().flatten().all(|row| row.len() == COLS));
        assert_eq!(pose(0.5, None), IDLE);
        assert_eq!(pose(STACK + 0.05, None), WINK);
        assert!(matches!(pose(30.0, None), TYPE_L | TYPE_R));
        assert_eq!(pose(TYPE_AT + 0.65, Some(0.3)), HALF);
        assert_eq!(pose(end(0.3) - 0.05, Some(0.3)), HAPPY);
        assert_eq!(pose(5.05, Some(5.0)), HALF);
        assert_eq!(end(5.0), 5.0 + OUTRO);
    }
}
