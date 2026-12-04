//! The screens, painted as the prototype's FlipSDR draws them (fake-flipctl2,
//! js/apps/flipsdr_demo.js): the title strip, the spectrum, the frequency strip with the
//! cursor's pill, and the waterfall fading out under the soft keys; the Edit modal, the
//! dolphin's hint and the decoder's window over it.
//!
//! The prototype's `textWidth` is one more than `BitmapFont::text_width`, which leaves
//! out the last glyph's spacing column: `pw` is the prototype's, so its arithmetic is
//! ported as it stands.

use flipctl_app::font::{self, BitmapFont, HELVB08, ROW_ACTIVE, TITLE};
use flipctl_app::paint::{Corners, Surface};
use flipctl_app::pixel::Gray8;
use flipctl_app::theme::{color, metric};

use crate::band::{self, View, COLUMNS};
use crate::sprites::{self, Sprite};

pub const W: i32 = 256;
pub const H: i32 = 144;
const TY: i32 = metric::STATUS_BAR_H;
const TITLE_H: i32 = 16;
pub const SPEC_TOP: i32 = 29;
pub const SPEC_BOT: i32 = 78;
const SCALE_Y: i32 = 79;
const SCALE_H: i32 = 9;
pub const WF_Y: i32 = 88;
pub const WF_H: i32 = H - WF_Y;
const FADE_Y: i32 = 123;
const PILL_W: i32 = 49;
const PILL_Y: i32 = SCALE_Y;
const PILL_H: i32 = 9;
const PILL_BIG_W: i32 = 57;
const PILL_BIG_H: i32 = 19;
const PILL_EDIT_W: i32 = 61;
const PILL_EDIT_H: i32 = 21;
/// The spectrum: the noise floor's row and how far a dB moves it.
const FLOOR_Y: f32 = 65.0;
const PX_PER_DB: f32 = 0.75;
/// The waterfall: dB over the floor below which a pixel stays white, and grey levels a dB.
const WF_T0_DB: f32 = 5.0;
const WF_GAIN: f32 = 18.0;
const FLAG_Y: i32 = SPEC_TOP + 1;
const FLAG_H: i32 = 9;
const FLAG_PAD: i32 = 8;
const FLAG_PTR_H: i32 = 3;
const FLAG_GAP: i32 = 2;
const MODAL_HEAD_H: i32 = 16;
const MODAL_ROW_H: i32 = 14;
const MODAL_PITCH: i32 = 16;
const MODAL_R: i32 = 4;
/// White over everything behind a modal: the 75% the render tests allow.
pub const MODAL_SCRIM: u8 = 191;
/// White over the screen behind the dolphin and the decoder's window.
pub const WASH: u8 = 128;

/// The greys the waterfall dithers onto, all of them tokens.
const TONES: [Gray8; 6] = [color::BLACK, color::CHEVRON_FLASH, color::CHEVRON_BAR, color::STATUS_DIM, color::DIVIDER, color::WHITE];
const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

pub fn text(s: &mut Surface, f: &BitmapFont, t: &str, x: i32, y: i32, c: Gray8) {
    s.text(f, &font::ascii(t), x, y, c);
}

pub fn width(f: &BitmapFont, t: &str) -> i32 {
    i32::from(f.text_width(&font::ascii(t)))
}

/// The prototype's textWidth.
fn pw(f: &BitmapFont, t: &str) -> i32 {
    width(f, t) + 1
}

/// One grey onto the tokens, ordered-dithered at `x`, `y`.
fn dither(v: u8, x: i32, y: i32) -> Gray8 {
    let hi = TONES.iter().position(|l| l.0 >= v).unwrap_or(TONES.len() - 1).max(1);
    let (a, b) = (TONES[hi - 1].0, TONES[hi].0);
    let t = u32::from(v.saturating_sub(a)) * 16;
    let threshold = u32::from(BAYER[(y & 3) as usize][(x & 3) as usize]) * u32::from(b - a) + u32::from(b - a) / 2;
    if t > threshold {
        TONES[hi]
    } else {
        TONES[hi - 1]
    }
}

/// A sprite of greys, 255 transparent.
fn sprite(s: &mut Surface, sp: &Sprite) {
    for y in 0..sp.h {
        for x in 0..sp.w {
            let v = sp.px[(y * sp.w + x) as usize];
            if v != 255 {
                s.pixel(sp.x + x, sp.y + y, Gray8(v));
            }
        }
    }
}

/// A coverage sprite in black over what is there, at `x`, `y`.
fn coverage(s: &mut Surface, sp: &Sprite, x: i32, y: i32) {
    for dy in 0..sp.h {
        for dx in 0..sp.w {
            let a = sp.px[(dy * sp.w + dx) as usize];
            if a > 0 && x + dx >= 0 && y + dy >= 0 {
                let under = s.get((x + dx) as u16, (y + dy) as u16);
                s.pixel(x + dx, y + dy, under.blend(color::BLACK, a));
            }
        }
    }
}

/// What the main screen shows.
#[derive(Clone, Debug, Default)]
pub struct Scene {
    pub name: String,
    pub preset: String,
    pub view: Option<View>,
    pub cursor: f64,
    /// The cursor's pill, and whether it can move further down and up.
    pub pill: String,
    pub can_down: bool,
    pub can_up: bool,
    /// dB over the noise floor per column.
    pub spectrum: Vec<Option<f32>>,
    /// The waterfall's rows the same way, newest first.
    pub rows: Vec<Vec<Option<f32>>>,
    /// Bookmarks: where, and their names.
    pub bookmarks: Vec<(f64, String)>,
    /// Left and Right go from bookmark to bookmark, and the one under the cursor is
    /// selected rather than the frequency.
    pub bookmark_mode: bool,
    /// How far the pill has grown while push-to-talk is held, 0 to 1.
    pub grow: f32,
    /// Set Frequency's digit, and whether it can step up and down.
    pub entry: Option<(usize, bool, bool)>,
    /// The band Locate measures, Hz wide.
    pub band_hz: f64,
    /// A line in the waterfall's place while there is nothing to show.
    pub message: Option<String>,
}

/// The rounded pill, 2 px corners, centred on column `cx`: selected black, else the
/// grey; `<` `>` and `^` `v` where asked; white text.
#[allow(clippy::too_many_arguments)]
fn pill(s: &mut Surface, cx: i32, y: i32, w: i32, h: i32, t: &str, selected: bool, left: bool, right: bool, ud: bool) {
    let x = cx - (w - 1) / 2;
    let mid = y + (h - 1) / 2;
    let fill = if selected { color::BLACK } else { color::SDR_PILL_OFF };
    s.rect(x + 2, y, w - 4, h, fill);
    s.rect(x + 1, y + 1, w - 2, h - 2, fill);
    s.rect(x, y + 2, w, h - 4, fill);
    for k in 0..3 {
        if left {
            s.pixel(x + 1 + k, mid - k, color::WHITE);
            s.pixel(x + 1 + k, mid + k, color::WHITE);
        }
        if right {
            s.pixel(x + w - 2 - k, mid - k, color::WHITE);
            s.pixel(x + w - 2 - k, mid + k, color::WHITE);
        }
        if ud {
            s.pixel(cx - k, y + 1 + k, color::WHITE);
            s.pixel(cx + k, y + 1 + k, color::WHITE);
            s.pixel(cx - k, y + h - 2 - k, color::WHITE);
            s.pixel(cx + k, y + h - 2 - k, color::WHITE);
        }
    }
    let ink = pw(&TITLE, t) - 1;
    text(s, &TITLE, t, cx - 1 - (ink - 1).div_euclid(2), mid - 5, color::WHITE);
}

/// The centre for something `w` wide meant to be centred on `cx`, moved as little as
/// keeps it whole on the screen: the cursor goes to the edge, its pill stops short.
fn on_screen(cx: i32, w: i32) -> i32 {
    cx.clamp((w - 1) / 2, W - 1 - (w - 1) / 2)
}

fn odd(w: i32) -> i32 {
    if w % 2 == 0 {
        w + 1
    } else {
        w
    }
}

/// The main screen.
pub fn main(sc: &Scene) -> Surface {
    let mut s = Surface::panel();
    s.clear(color::WHITE);

    // Title strip: icon, name, the preset on the right and the span between them
    s.rect(0, TY, W, TITLE_H, color::APP_BAR);
    coverage(&mut s, &sprites::ICON, 2, TY + 1);
    text(&mut s, &ROW_ACTIVE, &sc.name, 19, TY, color::BLACK);
    let preset_x = W - 2 - pw(&TITLE, &sc.preset);
    text(&mut s, &TITLE, &sc.preset, preset_x, TY + 3, color::BLACK);
    let Some(view) = sc.view else {
        message(&mut s, sc.message.as_deref().unwrap_or(""));
        return s;
    };
    let label = band::span_text(&view);
    let name_end = 19 + pw(&ROW_ACTIVE, &sc.name);
    let lw = pw(&TITLE, &label);
    // Centred in the room the name and the preset leave
    let room_mid = (name_end + preset_x) / 2;
    text(&mut s, &TITLE, &label, room_mid - lw / 2, TY + 3, color::BLACK);

    let cx = view.x(sc.cursor) as i32;

    // Spectrum: the fill under the line, the band's edges, the squelch, the line
    let ys: Vec<Option<i32>> = sc
        .spectrum
        .iter()
        .map(|v| v.map(|db| ((FLOOR_Y - db * PX_PER_DB).round() as i32).clamp(SPEC_TOP, SPEC_BOT)))
        .collect();
    for (x, y) in ys.iter().enumerate() {
        if let Some(y) = y {
            s.rect(x as i32, *y, 1, SPEC_BOT - y + 1, color::SDR_FILL);
        }
    }
    let half = (sc.band_hz / 2.0 * view.px_per_hz()).round() as i32;
    if half >= 2 {
        s.rect(cx - half, SPEC_TOP, 1, SPEC_BOT - SPEC_TOP + 1, color::SDR_SCALE);
        s.rect(cx + half, SPEC_TOP, 1, SPEC_BOT - SPEC_TOP + 1, color::SDR_SCALE);
    }
    let sq = (FLOOR_Y - crate::locate::HEARD_DB * PX_PER_DB).round() as i32;
    for x in (0..W).step_by(4) {
        s.rect(x, sq, 2, 1, color::BLACK);
    }
    for x in 0..ys.len() {
        let Some(y) = ys[x] else { continue };
        let prev = if x > 0 { ys[x - 1].unwrap_or(y) } else { y };
        let (top, bot) = (prev.min(y), prev.max(y));
        if bot - top > 1 {
            s.rect(x as i32, top + 1, 1, bot - top, color::BLACK);
        }
        s.pixel(x as i32, y, color::BLACK);
    }

    // Bookmarks, then the cursor's line down to its pointer
    let below = bookmarks(&mut s, sc, &view, cx);
    let top = SPEC_TOP.max(below);
    let ptr = PILL_Y - 3;
    s.rect(cx, top, 1, ptr - top, color::BLACK);
    s.rect(cx, ptr, 1, 1, color::BLACK);
    s.rect(cx - 1, ptr + 1, 3, 1, color::BLACK);
    s.rect(cx - 2, ptr + 2, 5, 1, color::BLACK);

    // Frequency strip
    s.rect(0, SCALE_Y, W, SCALE_H, color::SDR_SCALE);
    for (x, l) in band::labels(&view) {
        let lw = pw(&TITLE, &l);
        text(&mut s, &TITLE, &l, x as i32 - lw / 2 - 1, SCALE_Y - 1, color::WHITE);
    }

    // Waterfall, newest on top
    for (r, row) in sc.rows.iter().enumerate().take(WF_H as usize) {
        let y = WF_Y + r as i32;
        for (x, v) in row.iter().enumerate().take(COLUMNS as usize) {
            let g = match v {
                Some(db) => (255.0 - (db - WF_T0_DB) * WF_GAIN).clamp(0.0, 255.0) as u8,
                None => 255,
            };
            if g < 255 {
                s.pixel(x as i32, y, dither(g, x as i32, y));
            }
        }
    }

    // The pill on top of strip and waterfall
    if let Some((digit, up, down)) = sc.entry {
        entry_pill(&mut s, cx, &sc.pill, digit, up, down);
    } else {
        let p = sc.grow.clamp(0.0, 1.0);
        let e = p * p * (3.0 - 2.0 * p);
        let gx = (e * (PILL_BIG_W - PILL_W) as f32 / 2.0).round() as i32;
        let gy = (e * (PILL_BIG_H - PILL_H) as f32 / 2.0).round() as i32;
        let w = odd(PILL_W.max(pw(&TITLE, &sc.pill) - 1 + 2 * FLAG_PAD)) + 2 * gx;
        let full = gy == (PILL_BIG_H - PILL_H) / 2;
        let sel = !sc.bookmark_mode || gy > 0;
        pill(&mut s, on_screen(cx, w), PILL_Y - gy, w, PILL_H + 2 * gy, &sc.pill, sel, sel && sc.can_down, sel && sc.can_up, full);
    }

    // White fade over the bottom of the waterfall, the rows dissolving under the keys
    for y in FADE_Y..H {
        let a = ((y - FADE_Y) as f32 / (H - FADE_Y) as f32 * 255.0).round() as u8;
        for x in 0..W {
            let v = s.get(x as u16, y as u16);
            s.pixel(x, y, v.blend(color::WHITE, a));
        }
    }
    if let Some(m) = &sc.message {
        message(&mut s, m);
    }
    s
}

/// A line of text in the middle of the waterfall, on white.
fn message(s: &mut Surface, m: &str) {
    let mw = width(&TITLE, m);
    let (x, y) = (W / 2 - mw / 2, WF_Y + 8);
    s.rect(x - 4, y - 1, mw + 8, 14, color::WHITE);
    text(s, &TITLE, m, x, y, color::BLACK);
}

/// The bookmark pills along the top of the spectrum, the nearest to the cursor winning
/// where two would overlap. Returns the first row under a pill on the cursor.
fn bookmarks(s: &mut Surface, sc: &Scene, view: &View, cx: i32) -> i32 {
    let mut flags: Vec<(i32, i32, usize)> = sc
        .bookmarks
        .iter()
        .enumerate()
        .map(|(i, (hz, name))| (view.x(*hz) as i32, odd(pw(&TITLE, name) - 1 + 2 * FLAG_PAD), i))
        .filter(|(x, w, _)| x + w / 2 >= 0 && x - w / 2 < W)
        .collect();
    flags.sort_by_key(|(x, _, _)| (x - cx).abs());
    let mut placed: Vec<(i32, i32, i32, usize)> = Vec::new();
    for (x, w, i) in flags {
        let (l, r) = (x - (w - 1) / 2, x + (w - 1) / 2);
        if placed.iter().any(|(pl, pr, _, _)| l <= pr + FLAG_GAP && r >= pl - FLAG_GAP) {
            continue;
        }
        placed.push((l, r, x, i));
    }
    let mut below = SPEC_TOP;
    let last = sc.bookmarks.len().saturating_sub(1);
    for (l, r, x, i) in placed {
        let sel = sc.bookmark_mode && x == cx;
        pill(s, x, FLAG_Y, r - l + 1, FLAG_H, &sc.bookmarks[i].1, sel, sel && i > 0, sel && i < last, false);
        let c = if sel { color::BLACK } else { color::SDR_PILL_OFF };
        for k in 0..FLAG_PTR_H {
            s.rect(x - (2 - k), FLAG_Y + FLAG_H + k, 5 - 2 * k, 1, c);
        }
        if x == cx {
            below = FLAG_Y + FLAG_H + FLAG_PTR_H;
        }
    }
    below
}

/// Set Frequency's pill: the digits, and a triangle over and under the chosen one
/// where it can still step.
fn entry_pill(s: &mut Surface, cx: i32, t: &str, digit: usize, up: bool, down: bool) {
    let mid = PILL_Y + 4;
    let w = odd(PILL_EDIT_W.max(pw(&TITLE, t) + 20));
    let cx = on_screen(cx, w);
    pill(s, cx, mid - (PILL_EDIT_H - 1) / 2, w, PILL_EDIT_H, "", true, false, false, false);
    let ink = pw(&TITLE, t) - 1;
    let x0 = cx - 1 - (ink - 1).div_euclid(2);
    text(s, &TITLE, t, x0, PILL_Y - 1, color::WHITE);
    let ci = band::DIGIT_CHARS[digit];
    let gx = x0 + pw(&TITLE, &t[..ci]);
    let gw = pw(&TITLE, &t[ci..ci + 1]) - 1;
    let dx = gx + 1 + (gw - 1).div_euclid(2);
    for k in 0..3 {
        if up {
            s.rect(dx - k, mid - 7 + k, 2 * k + 1, 1, color::WHITE);
        }
        if down {
            s.rect(dx - k, mid + 7 - k, 2 * k + 1, 1, color::WHITE);
        }
    }
}

/// The Edit modal over `under`: a grey header with `title`, then `items`, the
/// `selected` one framed and bold.
pub fn modal(mut s: Surface, title: &str, items: &[String], selected: usize) -> Surface {
    let widest = items.iter().map(|i| pw(&HELVB08, i)).max().unwrap_or(0).max(pw(&TITLE, title));
    let mw = 120.max(widest + 24);
    let mh = MODAL_HEAD_H + 1 + 3 + items.len() as i32 * MODAL_PITCH + 1;
    let (mx, my) = ((W - mw) / 2, (H - mh) / 2);
    s.scrim(color::WHITE, MODAL_SCRIM);
    s.round_rect(mx, my, mw, mh, MODAL_R, color::WHITE);
    s.round_rect(mx, my, mw, MODAL_HEAD_H + 1, MODAL_R, color::APP_BAR);
    s.rect(mx, my + MODAL_R, mw, MODAL_HEAD_H + 1 - MODAL_R, color::APP_BAR);
    s.round_frame(mx, my, mw, mh, MODAL_R, color::BLACK);
    text(&mut s, &TITLE, title, mx + (mw - pw(&TITLE, title)) / 2, my + 3, color::BLACK);
    rows(&mut s, mx + 3, mw - 6, my + MODAL_HEAD_H + 1 + 3, items, selected);
    s
}

/// Modal rows: the selected one in bold in the menu's selector frame.
fn rows(s: &mut Surface, x: i32, w: i32, y: i32, items: &[String], selected: usize) {
    for (r, item) in items.iter().enumerate() {
        let ry = y + r as i32 * MODAL_PITCH;
        let sel = r == selected;
        let f = if sel { &HELVB08 } else { &TITLE };
        text(s, f, item, x + (w - pw(f, item)) / 2, ry + if sel { 2 } else { 1 }, color::BLACK);
        if sel {
            s.selector_frame(x, ry, w, MODAL_ROW_H, 3, Corners::default(), None, color::BLACK);
        }
    }
}

/// The dolphin's hint over `under`: the wash, the dolphin talking, and the bubble
/// with its two choices.
pub fn dolphin(mut s: Surface, title: &str, body: &str, items: &[String], selected: usize, open: bool) -> Surface {
    const BX: i32 = 119;
    const BW: i32 = 124;
    const BY: i32 = 13;
    const PAD: i32 = 6;
    const TAIL_Y: i32 = 56;
    const TAIL_H: i32 = 9;
    s.scrim(color::WHITE, WASH);
    sprite(&mut s, if open { &sprites::DOLPHIN_OPEN } else { &sprites::DOLPHIN_CLOSE });
    let lines = font::wrap(body, BW - 2 * PAD, 4);
    let title_y = BY + PAD - 1;
    let body_y = title_y + 13;
    let rows_y = body_y + lines.len() as i32 * 10 + 5;
    let bh = rows_y - BY + items.len() as i32 * 16 + 1;
    s.round_rect(BX, BY, BW, bh, 4, color::WHITE);
    s.round_frame(BX, BY, BW, bh, 4, color::BLACK);
    for k in 0..TAIL_H - 1 {
        s.rect(BX - k, TAIL_Y + k, k + 1, 1, color::WHITE);
        s.pixel(BX - 1 - k, TAIL_Y + k, color::BLACK);
    }
    s.rect(BX - TAIL_H, TAIL_Y + TAIL_H - 1, TAIL_H + 1, 1, color::BLACK);
    text(&mut s, &HELVB08, title, BX + PAD, title_y, color::BLACK);
    for (i, l) in lines.iter().enumerate() {
        text(&mut s, &TITLE, l, BX + PAD, body_y + i as i32 * 10, color::BLACK);
    }
    rows(&mut s, BX + 3, BW - 6, rows_y, items, selected);
    s
}

/// One decoded message, wrapped.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub head: String,
    pub body: String,
}

pub const LOG_X: i32 = 4;
pub const LOG_W: i32 = 248;
pub const LOG_Y: i32 = 26;
pub const LOG_H: i32 = 96;
const LOG_TAB_H: i32 = 24;
const LOG_TAB_OVERLAP: i32 = 6;
const LOG_TAB_PAD: i32 = 6;
const LOG_R: i32 = 4;
const LOG_PAD: i32 = 6;
pub const LOG_LINE: i32 = 10;
const LOG_GAP: i32 = 4;
const LOG_HEAD_H: i32 = 16;
const LOG_AREA_TOP: i32 = LOG_Y + 1 + LOG_HEAD_H;
const LOG_INK_TOP: i32 = LOG_AREA_TOP + 3;
const LOG_INK_BOT: i32 = LOG_Y + LOG_H - 5;
const LOG_VIEW_H: i32 = LOG_INK_BOT - LOG_INK_TOP + 1;
const LOG_TEXT_W: i32 = LOG_W - LOG_PAD - 5 - 1 - 4;

fn entry_lines(e: &Entry) -> Vec<String> {
    let mut l = font::wrap(&e.head, LOG_TEXT_W, 3);
    l.extend(font::wrap(&e.body, LOG_TEXT_W, 3));
    l
}

fn entry_h(e: &Entry) -> i32 {
    entry_lines(e).len() as i32 * LOG_LINE + LOG_GAP
}

/// How far the log scrolls back, px.
pub fn log_max_scroll(log: &[Entry]) -> i32 {
    let ink: i32 = log.iter().map(entry_h).sum::<i32>() - if log.is_empty() { 0 } else { LOG_GAP + LOG_LINE - 7 };
    (ink - LOG_VIEW_H).max(0)
}

/// The decoder's window: a black tab with the frequency or bookmark over a framed log,
/// newest at the bottom, scrolled `scroll` px back.
#[allow(clippy::too_many_arguments)]
pub fn log(mut s: Surface, cx: i32, tab: &str, head: &str, empty: &str, log: &[Entry], scroll: i32, left: bool, right: bool) -> Surface {
    s.scrim(color::WHITE, WASH);
    let tab_y = LOG_Y - (LOG_TAB_H - LOG_TAB_OVERLAP);
    let arrow = 1 + 3 + 3;
    let tab_w = odd(pw(&ROW_ACTIVE, tab) + 2 * (LOG_TAB_PAD + arrow));
    let tab_x = (cx - (tab_w - 1) / 2).clamp(0, W - tab_w);
    let tcx = tab_x + (tab_w - 1) / 2;
    s.round_rect(tab_x, tab_y, tab_w, LOG_TAB_H, LOG_R, color::BLACK);
    text(&mut s, &ROW_ACTIVE, tab, tcx - pw(&ROW_ACTIVE, tab) / 2, tab_y + 1, color::WHITE);
    let mid = tab_y + 8;
    for k in 0..3 {
        if left {
            s.pixel(tab_x + 3 + k, mid - k, color::WHITE);
            s.pixel(tab_x + 3 + k, mid + k, color::WHITE);
        }
        if right {
            s.pixel(tab_x + tab_w - 4 - k, mid - k, color::WHITE);
            s.pixel(tab_x + tab_w - 4 - k, mid + k, color::WHITE);
        }
    }
    s.round_rect(LOG_X, LOG_Y, LOG_W, LOG_H, LOG_R, color::WHITE);
    s.round_rect(LOG_X, LOG_Y, LOG_W, LOG_HEAD_H + 1, LOG_R, color::APP_BAR);
    s.rect(LOG_X, LOG_Y + LOG_R, LOG_W, LOG_HEAD_H + 1 - LOG_R, color::APP_BAR);
    s.round_frame(LOG_X, LOG_Y, LOG_W, LOG_H, LOG_R, color::BLACK);
    text(&mut s, &TITLE, head, LOG_X + (LOG_W - pw(&TITLE, head)) / 2, LOG_Y + 3, color::BLACK);

    // The messages, clipped under the band: painted on a strip of their own
    let max = log_max_scroll(log);
    let scroll = scroll.clamp(0, max);
    let ink: i32 = if log.is_empty() { 0 } else { log.iter().map(entry_h).sum::<i32>() - LOG_GAP - (LOG_LINE - 7) };
    let mut y = if ink <= LOG_VIEW_H { LOG_INK_TOP } else { LOG_INK_TOP - (ink - LOG_VIEW_H - scroll) };
    let (clip_top, clip_bot) = (LOG_AREA_TOP, LOG_Y + LOG_H - 2);
    let mut strip = Surface::panel();
    strip.clear(color::WHITE);
    if log.is_empty() {
        text(&mut strip, &TITLE, empty, LOG_X + LOG_PAD, LOG_INK_TOP - 2, color::SCAN_TEXT);
    }
    for e in log {
        let h = entry_h(e);
        if y + h >= clip_top && y <= clip_bot {
            for (j, l) in entry_lines(e).iter().enumerate() {
                text(&mut strip, &TITLE, l, LOG_X + LOG_PAD, y - 2 + j as i32 * LOG_LINE, color::BLACK);
            }
        }
        y += h;
    }
    for yy in clip_top..clip_bot {
        for xx in LOG_X + 2..LOG_X + LOG_W - 2 {
            s.pixel(xx, yy, strip.get(xx as u16, yy as u16));
        }
    }
    // The scrollbar, only when there is more than fits
    if max > 0 {
        let (track_top, track_h) = (LOG_AREA_TOP + 2, LOG_Y + LOG_H - 4 - LOG_AREA_TOP - 2);
        let total = (ink).max(1);
        let thumb = (track_h * LOG_VIEW_H / total).max(4);
        let at = track_top + (track_h - thumb) * (max - scroll) / max;
        s.rect(LOG_X + LOG_W - 5, at, 1, thumb, color::BLACK);
        s.rect(LOG_X + LOG_W - 5, track_top, 1, track_h, color::DIVIDER);
        s.rect(LOG_X + LOG_W - 5, at, 1, thumb, color::BLACK);
    }
    s
}

/// Where the sprites sit, for the render test's exemptions: the title icon and the
/// dolphin.
pub fn sprite_boxes() -> Vec<(i32, i32, i32, i32)> {
    let d = &sprites::DOLPHIN_OPEN;
    vec![(2, TY + 1, 16, TY + 15), (d.x, d.y, d.x + d.w, d.y + d.h)]
}

#[cfg(test)]
pub fn fade_top() -> i32 {
    FADE_Y
}
