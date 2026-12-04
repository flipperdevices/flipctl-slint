//! Locate: the power at one frequency, read fast enough to walk towards it. Wi-Fi
//! Scanner's page, measured by the radio instead of from frames: a large figure in a
//! level bar, the best seen, and the strongest reading of each fifth of a second across
//! the graph.
//!
//! The figure is dB of full scale at the gain Locate opened with. Up and Down, or Gain -
//! and Gain +, step the gain, and the radio moves the readings by each step, so the
//! figure means the same throughout and goes past 0 close in. The bar and the beep run
//! from the noise to 0, where they are at their fullest and fastest, as
//! Wi-Fi Scanner's are at its ceiling, and the signal counts as heard while it is
//! `HEARD_DB` over the noise.

use std::collections::VecDeque;

use flipctl_app::font::{ascii, ROW_ACTIVE, TITLE};
use flipctl_app::paint::Surface;
use flipctl_app::pixel::Gray8;
use flipctl_app::theme::{color, metric, PANEL_H, PANEL_W};

use crate::draw::{text, width};
use crate::radio;

/// The span the large figure and the beep take the median of: short enough to follow
/// a walk.
const NOW_US: u64 = 500_000;
/// A signal heard stays heard this long, so one at the edge of the noise, or one that
/// comes and goes, does not flip the page and the beep on and off.
const HOLD_US: u64 = 1_000_000;
/// The beep moves in steps of this many dB, and only once the signal is this far past
/// the middle of its step, so it holds still while the Flipper does.
const STEP_DB: f32 = 3.0;
const HOLD_DB: f32 = 3.5;
/// The beep at its slowest at this figure and under, and at its fastest from this one
/// on: sparse while far, busy well before the target is reached.
const BEEP_SLOW_DB: f32 = -65.0;
const BEEP_FAST_DB: f32 = -25.0;
/// Over the noise by this much is heard: the squelch line on the spectrum.
pub const HEARD_DB: f32 = 5.0;
/// One graph column, as Wi-Fi Scanner's.
const BIN_US: u64 = 200_000;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reading {
    /// The median of the last half second, when that is heard, dBFS.
    pub now: Option<f32>,
    /// The newest heard reading: how long ago, microseconds, and dBFS.
    pub last: Option<(u64, f32)>,
    pub best: Option<f32>,
    /// The noise beside the band, dBFS.
    pub floor: Option<f32>,
    /// The strongest reading of each column, newest first.
    pub bins: Vec<Option<f32>>,
}

/// What `readings` say at `now`, with `columns` graph columns.
pub fn reading(readings: &VecDeque<radio::Reading>, now: u64, columns: usize) -> Reading {
    let mut floors: Vec<f32> = readings.iter().rev().take(50).map(|r| r.floor).collect();
    floors.sort_by(f32::total_cmp);
    let floor = floors.get(floors.len() / 2).copied();
    let heard = |r: &&radio::Reading| r.db >= r.floor + HEARD_DB;
    // Heard when the middle reading of a half second is: one reading of noise that
    // cleared it would otherwise beep. The newest such half second ending within the
    // hold counts
    let span: Vec<&radio::Reading> = readings.iter().rev().take_while(|r| now.saturating_sub(r.t) <= HOLD_US + NOW_US).collect();
    let middle = |end: u64| {
        let mut w: Vec<&radio::Reading> = span.iter().copied().filter(|r| r.t <= end && end - r.t <= NOW_US).collect();
        w.sort_by(|a, b| (a.db - a.floor).total_cmp(&(b.db - b.floor)));
        w.get(w.len() / 2).copied().filter(heard).map(|r| r.db)
    };
    let held = std::iter::once(now)
        .chain(span.iter().map(|r| r.t).filter(|t| *t <= now))
        .take_while(|t| now - t <= HOLD_US)
        .find_map(middle);
    let mut bins = vec![None; columns];
    // Columns on fixed fifths of the clock, so a column's readings do not regroup
    for r in readings {
        let i = (now / BIN_US).saturating_sub(r.t / BIN_US) as usize;
        if let Some(b) = bins.get_mut(i) {
            *b = Some(b.map_or(r.db, |old: f32| old.max(r.db)));
        }
    }
    Reading {
        now: held,
        last: readings.iter().rev().find(heard).map(|r| (now.saturating_sub(r.t), r.db)),
        best: readings.iter().filter(heard).map(|r| r.db).reduce(f32::max),
        floor,
        bins,
    }
}

impl Reading {
    /// Where `db` sits on the bar, between the noise and full scale at the starting
    /// gain, 0 to 1.
    pub fn level(&self, db: f32) -> f32 {
        let floor = self.floor.unwrap_or(-100.0).min(-HEARD_DB);
        ((db - floor) / -floor).clamp(0.0, 1.0)
    }
}

/// The beep's level for the figure `db`, 0 to 1.
pub fn beep_level(db: f32) -> f32 {
    ((db - BEEP_SLOW_DB) / (BEEP_FAST_DB - BEEP_SLOW_DB)).clamp(0.0, 1.0)
}

/// The beep's level, held to steps.
#[derive(Default)]
pub struct Steady {
    step: Option<f32>,
}

impl Steady {
    /// The stepped level for `db`, which moves only when `db` leaves its step.
    pub fn update(&mut self, db: Option<f32>) -> Option<f32> {
        let Some(d) = db else {
            self.step = None;
            return None;
        };
        let held = self.step.filter(|s| (d - s).abs() <= HOLD_DB);
        let step = held.unwrap_or_else(|| (d / STEP_DB).round() * STEP_DB);
        self.step = Some(step);
        Some(step)
    }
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

/// The page for one frequency: its figure in bold, the bookmark's name when there is
/// one, the gain held and the best seen.
pub fn page(r: &Reading, what: &str, name: &str, gain: Option<f32>) -> Surface {
    let (left, right) = (2, i32::from(PANEL_W) - 3);
    let top = metric::STATUS_BAR_H;
    let bottom = i32::from(PANEL_H) - metric::BUTTON_H - 2;
    let mut s = Surface::panel();

    let best = r.best.map_or(String::new(), |b| format!("Best {b:.0}"));
    let bw = width(&TITLE, &best);
    text(&mut s, &TITLE, &best, right - bw, top + 5, color::BLACK);
    if let Some(g) = gain {
        let g = format!("Gain {g:.0} dB");
        let gw = width(&TITLE, &g);
        let at = if best.is_empty() { right - gw } else { right - bw - 8 - gw };
        text(&mut s, &TITLE, &g, at, top + 5, color::BLACK);
    }
    text(&mut s, &ROW_ACTIVE, what, left, top + 1, color::BLACK);
    if !name.is_empty() {
        text(&mut s, &TITLE, name, left + width(&ROW_ACTIVE, what) + 5, top + 5, color::BLACK);
    }

    // The level bar with the figure in it, dim once nothing has been heard lately
    let (figure, tone) = match (r.now, r.last) {
        (Some(now), _) => (format!("{now:.0}"), color::BLACK),
        (None, Some((_, d))) => (format!("{d:.0}"), color::STATUS_DIM),
        (None, None) => ("-".into(), color::STATUS_DIM),
    };
    let bar_y = top + 19;
    let bar_h = 36;
    s.frame(left, bar_y, right - left + 1, bar_h, color::BLACK);
    let mut split = left;
    if let Some(now) = r.now.or(r.last.map(|(_, d)| d)) {
        let w = ((right - left - 3) as f32 * r.level(now)).round() as i32;
        s.rect(left + 2, bar_y + 2, w, bar_h - 4, tone);
        split = left + 2 + w;
    }
    let fx = left + 6;
    ink(&mut s, &figure, fx, bar_y + 7, 2, split, color::WHITE, tone);
    let fw = 2 * width(&TITLE, &figure);
    ink(&mut s, "dB", fx + fw + 5, bar_y + 16, 1, split, color::WHITE, tone);

    // Strongest of each fifth of a second, newest at the right
    let graph_top = bar_y + bar_h + 4;
    let h = bottom - graph_top;
    s.frame(left, graph_top, right - left + 1, h, color::DIVIDER);
    let inner = h - 2;
    for (i, bin) in r.bins.iter().enumerate() {
        let Some(db) = bin else { continue };
        let bh = ((inner as f32) * r.level(*db)).round().max(1.0) as i32;
        s.vline(right - 1 - i as i32, graph_top + 1 + inner - bh, bh, color::BLACK);
    }
    let heard = match r.last {
        Some((age, _)) if age < 1_000_000 => "Now".to_string(),
        Some((age, _)) => format!("{}s ago", age / 1_000_000),
        None => "Not heard yet".into(),
    };
    let hw = width(&TITLE, &heard);
    s.rect(right - hw - 4, graph_top + 1, hw + 3, 12, color::WHITE);
    text(&mut s, &TITLE, &heard, right - hw - 2, graph_top + 1, color::BLACK);
    s
}

/// The columns the graph has.
pub fn columns() -> usize {
    (i32::from(PANEL_W) - 3 - 2 - 1) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(t: u64, db: f32) -> radio::Reading {
        radio::Reading { t, db, floor: -90.0 }
    }

    #[test]
    fn only_what_clears_the_noise_is_heard() {
        let readings: VecDeque<_> = [r(0, -88.0), r(100_000, -60.0), r(900_000, -58.0), r(950_000, -89.0)].into();
        let x = reading(&readings, 1_000_000, 10);
        assert_eq!(x.now, Some(-58.0));
        assert_eq!(x.best, Some(-58.0));
        assert_eq!(x.last, Some((100_000, -58.0)));
        assert_eq!(x.floor, Some(-90.0));
        // The bar and the beep top out at full scale, and stay there past it
        assert_eq!(x.level(-90.0), 0.0);
        assert_eq!(x.level(-45.0), 0.5);
        assert_eq!(x.level(0.0), 1.0);
        assert_eq!(x.level(12.0), 1.0);
        // The beep goes by the figure alone
        assert_eq!(beep_level(-70.0), 0.0);
        assert_eq!(beep_level(-35.0), 0.75);
        assert_eq!(beep_level(-20.0), 1.0);
        // The current fifth of a second has nothing yet; the one before holds both
        assert_eq!(x.bins[0], None);
        assert_eq!(x.bins[1], Some(-58.0));
        // Held for a second after the last half second it was heard in
        let x = reading(&readings, 1_900_000, 10);
        assert_eq!(x.now, Some(-58.0));
        // Then the figure is gone and the age says so
        let x = reading(&readings, 2_500_000, 10);
        assert_eq!(x.now, None);
        assert_eq!(x.last.map(|l| l.0), Some(1_600_000));
    }

    #[test]
    fn the_beep_holds_its_step() {
        let mut s = Steady::default();
        assert_eq!(s.update(Some(-60.0)), Some(-60.0));
        assert_eq!(s.update(Some(-58.0)), Some(-60.0));
        assert_eq!(s.update(Some(-55.0)), Some(-54.0));
        assert_eq!(s.update(None), None);
    }
}
