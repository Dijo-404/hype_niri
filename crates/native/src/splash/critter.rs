use super::{FADE_OUT, Story};
use gtk::cairo;

const ROWS: usize = 18;
const COLS: usize = 25;
const STACK: f64 = 0.9;
const DROP: f64 = 0.35;
const TYPE_AT: f64 = STACK + 0.9;
const OUTRO: f64 = 0.7;

const TIP: &str = ".........TTT.............";
const STALK: &str = "..........S..............";
const CROWN: &str = ".....BBBBBBBBBBB.........";
const SHOULDERS: &str = "...BBBBBBBBBBBBBBB.......";
const SIDE: &str = "..BBBBBBBBBBBBBBBBS......";
const EYES: &str = "..BBBB..BBBBB..BBBS......";
const ARMS: &str = "BBBBPPBBBBBBBBBPPBSBB....";
const HANDS: &str = "BBBBBBBBBBBBBBBBBBSBB....";
const BELLY: &str = "..SSSSSSSSSSSSSSSSS......";
const CHEEKS: &str = "..BBPPBBBBBBBBBPPBS......";
const LID: &str = "..BBLLLLLLLLLLLLLBS......";
const LOGO: &str = "..BBLLLLLLoLLLLLLBS......";
const KEYS: &str = "..SKKKKKKKKKKKKKKKS......";
const FEET: &str = "....SSS.......SSS........";

type Frame = [&'static str; ROWS];

const fn body(rows: [&'static str; 11]) -> Frame {
    [
        TIP, TIP, STALK, STALK, CROWN, rows[0], rows[1], rows[2], rows[3], rows[4], rows[5],
        rows[6], rows[7], rows[8], rows[9], rows[10], FEET, FEET,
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
    body([
        SHOULDERS, SIDE, SIDE, EYES, EYES, EYES, ARMS, HANDS, SIDE, SIDE, BELLY,
    ]),
    body([
        SHOULDERS,
        SIDE,
        SIDE,
        "..BBBB..BBBBBBBBBBS......",
        EYES,
        "..BBBB..BBBB.BB.BBS......",
        ARMS,
        HANDS,
        SIDE,
        SIDE,
        BELLY,
    ]),
    body([
        SHOULDERS,
        SIDE,
        SIDE,
        SIDE,
        EYES,
        "..BBB.BB.BBB.BB.BBS......",
        ARMS,
        HANDS,
        SIDE,
        SIDE,
        BELLY,
    ]),
    body([
        "...BBBBBBBBBBBBBBB..LLLLL",
        "..BBBBBBBBBBBBBBBBS.KKKKK",
        "..BBBBBBBBBBBBBBBBS..BB..",
        "..BBBB..BBBBB..BBBS..BB..",
        "..BBBB..BBBBB..BBBS..BB..",
        "..BBBB..BBBBB..BBBS.BB...",
        ARMS,
        "BBBBBBBBBBBBBBBBBBS......",
        SIDE,
        SIDE,
        BELLY,
    ]),
    body([
        SHOULDERS, SIDE, SIDE, EYES, EYES, EYES, CHEEKS, SIDE, SIDE, LID, KEYS,
    ]),
    body([
        SHOULDERS, SIDE, SIDE, EYES, EYES, EYES, CHEEKS, SIDE, LID, LID, KEYS,
    ]),
    body([
        SHOULDERS,
        SIDE,
        SIDE,
        SIDE,
        EYES,
        EYES,
        "..BBLBBLLLLLLLLLLBS......",
        LID,
        LOGO,
        LID,
        KEYS,
    ]),
    body([
        SHOULDERS,
        SIDE,
        SIDE,
        SIDE,
        EYES,
        EYES,
        "..BBLLLLLLLLLLBBLBS......",
        LID,
        LOGO,
        LID,
        KEYS,
    ]),
];

const INTRO: [usize; 9] = [WINK, WINK, WINK, WINK, IDLE, RAISE, RAISE, CLOSED, HALF];
const TYPING: [usize; 4] = [TYPE_L, TYPE_L, TYPE_R, TYPE_R];
const BYE: [usize; 7] = [HALF, CLOSED, RAISE, IDLE, HAPPY, HAPPY, HAPPY];

const PAINT: &[u8] = b"BSTPLKo";
const BODY: [f64; 3] = [0.91, 0.902, 0.89];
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

pub(super) fn key(story: &Story) -> Option<usize> {
    let c = story.now();
    if c < STACK || story.left.get().is_some() {
        return None;
    }
    let pose = pose(c, story.ready.get());
    Some(pose * 2 + usize::from(blink(pose, c)))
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
    let mut cells: [Vec<(f64, f64, f64)>; 8] = Default::default();
    for (row, line) in FRAMES[pose].iter().enumerate() {
        for (col, ch) in line.bytes().enumerate() {
            let Some(paint) = PAINT.iter().position(|p| *p == ch) else {
                continue;
            };
            let cell = hash((row * COLS + col) as u64);
            let order = 0.97 * (0.75 * (1.0 - row as f64 / (ROWS - 1) as f64) + 0.25 * cell);
            let land = ((c - order * 0.55) / DROP).clamp(0.0, 1.0);
            let (x, y) = (x0 + col as f64 * px, y0 + row as f64 * px);
            if land <= 0.0 {
                cells[7].push((x + px * 0.4, y + px * 0.4, px * 0.2));
            } else {
                let fall = leave * leave * (180.0 + 320.0 * cell);
                cells[paint].push((x, -px + (y + px) * land * land + fall, px));
            }
        }
    }
    let glow = if matches!(pose, TYPE_L | TYPE_R) {
        0.08
    } else {
        0.0
    };
    let tip = if blink(pose, c) { 0.35 } else { 1.0 };
    let colors = [
        [
            BODY[0] + (ACCENT[0] - BODY[0]) * glow,
            BODY[1] + (ACCENT[1] - BODY[1]) * glow,
            BODY[2] + (ACCENT[2] - BODY[2]) * glow,
            1.0,
        ],
        [0.663, 0.651, 0.635, 1.0],
        [ACCENT[0], ACCENT[1], ACCENT[2], tip],
        [0.91, 0.541, 0.588, 1.0],
        [0.36, 0.36, 0.36, 1.0],
        [0.235, 0.235, 0.235, 1.0],
        [ACCENT[0], ACCENT[1], ACCENT[2], 1.0],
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
    fn critter_stacks_winks_types_until_ready_then_closes_the_laptop() {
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
