//! Locate: one station's signal, read fast enough to walk towards it. A large dBm
//! figure in a level bar over the last second, the best seen, and the strongest reading
//! of each fifth of a second across the graph.

use flipctl_app::font::{ascii, ROW_ACTIVE, TITLE};
use flipctl_app::paint::Surface;
use flipctl_app::pixel::Gray8;
use flipctl_app::theme::{color, metric, PANEL_H, PANEL_W};
use flipctl_app::Page;

use crate::model::Model;
use crate::ui::{fit, text, width};

/// The span the large figure and the beep take the median of: short enough to follow
/// a walk. It reaches further back for at least `MIN_SAMPLES`, up to `REACH_US`,
/// since a level read from two or three frames jumps by itself.
const NOW_US: u64 = 500_000;
const MIN_SAMPLES: usize = 5;
const REACH_US: u64 = 1_000_000;
/// The beep moves in steps of this many dB, and only once the signal is this far past
/// the middle of its step, so it holds still while the Flipper does.
const STEP_DB: f32 = 3.0;
const HOLD_DB: f32 = 3.5;
/// Nothing for this long and the figure goes dim and the beep stops. A client asleep in
/// power save says nothing for a second or more at a time, and stopping at once made
/// the beep stutter; the "ago" line still says when it was last heard.
const HEARD_US: u64 = 3_000_000;
/// One graph column: longer than an AP's 102.4 ms beacon interval, so each column of
/// an AP holds a beacon. At 100 ms one in forty came out empty.
const BIN_US: u64 = 200_000;
/// The level bar and the graph run from this weak to this strong.
const FLOOR: f32 = -100.0;
const CEILING: f32 = -20.0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reading {
    /// The mean of the last second, dBm.
    pub now: Option<f32>,
    /// The newest sample: how long ago, microseconds, and dBm.
    pub last: Option<(u64, i8)>,
    pub best: Option<i8>,
    /// The strongest sample of each column, newest first.
    pub bins: Vec<Option<i8>>,
}

pub fn reading(m: &Model, columns: usize) -> Reading {
    let now = m.now;
    let mut recent: Vec<i8> = m
        .samples
        .iter()
        .rev()
        .enumerate()
        .take_while(|(i, (at, _))| now - at <= NOW_US || (*i < MIN_SAMPLES && now - at <= REACH_US))
        .map(|(_, (_, d))| *d)
        .collect();
    // Quiet for longer, the newest frame holds the figure until `HEARD_US`
    if let Some((_, d)) =
        m.samples.back().filter(|(at, _)| recent.is_empty() && now - at <= HEARD_US)
    {
        recent.push(*d);
    }
    recent.sort_unstable();
    let mut bins = vec![None; columns];
    // Columns on fixed fifths of the clock: counted from `now` instead, every frame
    // moved each column's edges and regrouped its samples, and the graph flickered
    for (at, dbm) in &m.samples {
        let i = (now / BIN_US - at / BIN_US) as usize;
        if let Some(b) = bins.get_mut(i) {
            *b = Some(b.map_or(*dbm, |old: i8| old.max(*dbm)));
        }
    }
    Reading {
        now: recent.get(recent.len() / 2).map(|d| f32::from(*d)),
        last: m.samples.back().map(|(at, d)| (now - at, *d)),
        best: m.samples.iter().map(|(_, d)| *d).max(),
        bins,
    }
}

impl Reading {
    /// The figure to show and beep by, while anything has been heard lately.
    pub fn current(&self) -> Option<f32> {
        self.now
    }
}

/// The beep's level, held to steps.
#[derive(Default)]
pub struct Steady {
    step: Option<f32>,
}

impl Steady {
    /// The stepped level for `dbm`, which moves only when `dbm` leaves its step.
    pub fn update(&mut self, dbm: Option<f32>) -> Option<f32> {
        let Some(d) = dbm else {
            self.step = None;
            return None;
        };
        let held = self.step.filter(|s| (d - s).abs() <= HOLD_DB);
        let step = held.unwrap_or_else(|| (d / STEP_DB).round() * STEP_DB);
        self.step = Some(step);
        Some(step)
    }
}

/// Where `dbm` sits between the floor and the ceiling, 0 to 1.
pub fn level(dbm: f32) -> f32 {
    ((dbm - FLOOR) / (CEILING - FLOOR)).clamp(0.0, 1.0)
}

/// `t` in the title face at `scale` times its size, in `over` left of `split` and in
/// `under` from it on, so the part over the bar's fill reads in reverse.
#[allow(clippy::too_many_arguments)]
fn ink(s: &mut Surface, t: &str, x: i32, y: i32, scale: i32, split: i32, over: Gray8, under: Gray8) {
    let mut dots = Vec::new();
    TITLE.for_each_pixel(&ascii(t), 0, 0, |px, py| dots.push((px, py)));
    for (px, py) in dots {
        for dx in 0..scale {
            let at = x + scale * px + dx;
            s.rect(at, y + scale * py, 1, scale, if at < split { over } else { under });
        }
    }
}

/// A 14px row icon, `#` in black.
fn icon(s: &mut Surface, art: &[&str], x: i32, y: i32) {
    for (dy, row) in art.iter().enumerate() {
        for (dx, c) in row.bytes().enumerate() {
            if c == b'#' {
                s.pixel(x + dx as i32, y + dy as i32, color::BLACK);
            }
        }
    }
}

/// The page for one station: its kind's icon, its maker in bold when the MAC names
/// one, and its MAC.
pub fn page(m: &Model, art: &[&str], brand: &str, mac: &str) -> Page {
    let (left, right) = (2, i32::from(PANEL_W) - 3);
    let top = metric::STATUS_BAR_H;
    let bottom = i32::from(PANEL_H) - metric::BUTTON_H - 2;
    let columns = (right - left - 1) as usize;
    let r = reading(m, columns);
    let mut s = Surface::panel();

    let best = r.best.map_or(String::new(), |b| format!("Best {b}"));
    let bw = width(&TITLE, &best);
    text(&mut s, &TITLE, &best, right - bw, top + 5, color::BLACK);
    icon(&mut s, art, left, top + 1);
    let mut lx = left + 17;
    let room = right - lx - bw - 8 - width(&TITLE, mac);
    if !brand.is_empty() {
        let brand = fit(&ROW_ACTIVE, brand, room - 4);
        text(&mut s, &ROW_ACTIVE, &brand, lx, top + 1, color::BLACK);
        lx += width(&ROW_ACTIVE, &brand) + 4;
    }
    text(&mut s, &TITLE, mac, lx, top + 5, color::BLACK);

    // The level bar with the figure in it, dim once nothing has been heard for a second
    let (figure, tone) = match (r.current(), r.last) {
        (Some(now), _) => (format!("{now:.0}"), color::BLACK),
        (None, Some((_, d))) => (d.to_string(), color::STATUS_DIM),
        (None, None) => ("-".into(), color::STATUS_DIM),
    };
    let bar_y = top + 19;
    let bar_h = 36;
    s.frame(left, bar_y, right - left + 1, bar_h, color::BLACK);
    let mut split = left;
    if let Some(now) = r.current().or(r.last.map(|(_, d)| f32::from(d))) {
        let w = ((right - left - 3) as f32 * level(now)).round() as i32;
        s.rect(left + 2, bar_y + 2, w, bar_h - 4, tone);
        split = left + 2 + w;
    }
    let fx = left + 6;
    ink(&mut s, &figure, fx, bar_y + 7, 2, split, color::WHITE, tone);
    let fw = 2 * width(&TITLE, &figure);
    ink(&mut s, "dBm", fx + fw + 5, bar_y + 16, 1, split, color::WHITE, tone);

    // Strongest of each fifth of a second, newest at the right
    let graph_top = bar_y + bar_h + 4;
    let h = bottom - graph_top;
    s.frame(left, graph_top, right - left + 1, h, color::DIVIDER);
    let inner = h - 2;
    for (i, bin) in r.bins.iter().enumerate() {
        let Some(dbm) = bin else { continue };
        let bh = ((inner as f32) * level(f32::from(*dbm))).round().max(1.0) as i32;
        s.vline(right - 1 - i as i32, graph_top + 1 + inner - bh, bh, color::BLACK);
    }
    // When it was last heard, in the corner over a clearing in the columns
    let heard = match r.last {
        Some((age, _)) if age < 1_000_000 => "Now".to_string(),
        Some((age, _)) => format!("{}s ago", age / 1_000_000),
        None => "Not heard yet".into(),
    };
    let hw = width(&TITLE, &heard);
    s.rect(right - hw - 4, graph_top + 1, hw + 3, 12, color::WHITE);
    text(&mut s, &TITLE, &heard, right - hw - 2, graph_top + 1, color::BLACK);
    Page::canvas(flipctl_app::picture(&s), vec![])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::tests::{data, AP, STA};

    #[test]
    fn the_last_second_the_best_and_one_column_a_fifth() {
        let mut m = Model::new(AP);
        m.locate(Some(STA));
        // Uplink frames at -60 for two seconds, then one at -40 now
        for at in (0..2_000_000).step_by(100_000) {
            let f = data(true, 0, 10, 0);
            m.frame(at, f.len(), &f);
        }
        let r = reading(&m, 30);
        assert_eq!(r.best, r.last.map(|(_, d)| d));
        assert!(r.now.is_some());
        assert_eq!(r.bins.iter().filter(|b| b.is_some()).count(), 10);
        // A frame from someone else is not the target's
        let before = m.samples.len();
        let f = data(false, 0, 10, 0);
        m.frame(2_100_000, f.len(), &f);
        assert_eq!(m.samples.len(), before);
    }

    #[test]
    fn the_beep_holds_its_step_through_jitter_and_moves_on_a_change() {
        let mut s = Steady::default();
        let first = s.update(Some(-60.0));
        for d in [-57.0, -63.0, -62.5, -58.0, -61.0] {
            assert_eq!(s.update(Some(d)), first, "{d}");
        }
        assert_ne!(s.update(Some(-56.0)), first);
        assert_eq!(s.update(None), None);
    }

    #[test]
    fn the_median_of_at_least_five_frames_within_a_second() {
        let mut m = Model::new(AP);
        m.now = 2_000_000;
        // Three in the last half second, two more before: the median of all five
        for (at, d) in [
            (1_100_000, -70),
            (1_200_000, -60),
            (1_700_000, -50),
            (1_800_000, -90),
            (1_900_000, -55),
        ] {
            m.samples.push_back((at, d));
        }
        assert_eq!(reading(&m, 0).now, Some(-60.0));
        // Older than a second counts no more, and two seconds of silence hold the newest
        m.samples.push_front((600_000, -30));
        assert_eq!(reading(&m, 0).now, Some(-60.0));
        m.now = 3_800_000;
        assert_eq!(reading(&m, 0).now, Some(-55.0));
        m.now = 5_000_000;
        assert_eq!(reading(&m, 0).now, None);
    }
}
