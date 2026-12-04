//! What the radio measured, kept for the screen: each waterfall row as power per column
//! of the grid it was measured on, newest first.
//!
//! A row keeps its own grid, so a zoom or a move redraws the history at the new scale
//! instead of throwing it away: each screen column takes the strongest of the measured
//! columns it covers, and shows nothing where none was measured.

use std::collections::VecDeque;

use crate::band::{View, COLUMNS};

/// One sweep or one live interval: dBFS per column from grid column `first` on, NaN
/// where nothing was measured.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub first: i64,
    pub col_hz: f64,
    pub db: Vec<f32>,
}

impl Line {
    pub fn empty(view: &View) -> Line {
        Line { first: view.first, col_hz: view.col_hz, db: vec![f32::NAN; COLUMNS as usize] }
    }

    /// The strongest measured column under `[lo, hi)`, Hz.
    fn max_in(&self, lo: f64, hi: f64) -> Option<f32> {
        let a = (lo / self.col_hz).floor() as i64 - self.first;
        let b = ((hi / self.col_hz).ceil() as i64 - self.first).max(a + 1);
        let (a, b) = (a.max(0) as usize, (b.max(0) as usize).min(self.db.len()));
        self.db.get(a..b)?.iter().copied().filter(|v| !v.is_nan()).reduce(f32::max)
    }

    /// The line on `view`'s grid.
    pub fn on(&self, view: &View) -> Vec<Option<f32>> {
        if self.first == view.first && self.col_hz == view.col_hz {
            return self.db.iter().map(|v| (!v.is_nan()).then_some(*v)).collect();
        }
        (0..COLUMNS).map(|x| self.max_in(view.hz(x), view.hz(x + 1))).collect()
    }

    /// The noise floor: a low quantile of the measured columns, which stays on the
    /// noise however many of them hold signals.
    pub fn floor(&self) -> Option<f32> {
        let mut v: Vec<f32> = self.db.iter().copied().filter(|v| !v.is_nan()).collect();
        if v.is_empty() {
            return None;
        }
        v.sort_by(f32::total_cmp);
        Some(v[v.len() / 5])
    }
}

/// The waterfall's rows, newest first, as many as it has room for, each in dB over the
/// floor when it was measured: a later change of gain moves the floor, and a row
/// shaded against the floor of the moment would change with it.
pub struct History {
    rows: VecDeque<Line>,
    keep: usize,
    /// The floor, smoothed across rows so the picture does not pump.
    floor: Option<f32>,
}

/// A floor this far from the smoothed one is a change of gain, taken at once rather
/// than eased into over rows shaded wrongly meanwhile.
const FLOOR_JUMP_DB: f32 = 3.0;

impl History {
    pub fn new(keep: usize) -> History {
        History { rows: VecDeque::new(), keep, floor: None }
    }

    pub fn push(&mut self, mut line: Line) {
        if let Some(f) = line.floor() {
            self.floor = Some(self.floor.filter(|old| (f - old).abs() <= FLOOR_JUMP_DB).map_or(f, |old| 0.8 * old + 0.2 * f));
        }
        let Some(floor) = self.floor else { return };
        line.db.iter_mut().for_each(|v| *v -= floor);
        self.rows.push_front(line);
        self.rows.truncate(self.keep);
    }

    pub fn clear(&mut self) {
        self.rows.clear();
        self.floor = None;
    }

    pub fn rows(&self) -> impl Iterator<Item = &Line> {
        self.rows.iter()
    }

    pub fn newest(&self) -> Option<&Line> {
        self.rows.front()
    }

    /// The floor now, dBFS: what the live spectrum line is measured against.
    pub fn floor(&self) -> Option<f32> {
        self.floor
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::band::{Preset, Range};

    #[test]
    fn a_line_redraws_at_a_wider_view_by_its_strongest() {
        let band = Range::Low.band(Preset::WiFi);
        let fine = View::new(band, 20e6, 2450e6);
        let mut line = Line::empty(&fine);
        line.db.iter_mut().for_each(|v| *v = -90.0);
        line.db[128] = -40.0;
        let wide = View::new(band, 100e6, 2450e6);
        let shown = line.on(&wide);
        assert_eq!(shown.iter().filter(|v| **v == Some(-40.0)).count(), 1);
        assert_eq!(shown[wide.x(2450e6) as usize], Some(-40.0));
        // Outside the 20 MHz it covered: nothing
        assert_eq!(shown[0], None);
        assert_eq!(line.on(&fine)[128], Some(-40.0));
    }

    #[test]
    fn the_floor_ignores_the_signals() {
        let v = View::new(Range::Low.band(Preset::WiFi), 100e6, 2450e6);
        let mut line = Line::empty(&v);
        for (i, d) in line.db.iter_mut().enumerate() {
            *d = if i % 3 == 0 { -40.0 } else { -90.0 };
        }
        assert_eq!(line.floor(), Some(-90.0));
        assert_eq!(Line::empty(&v).floor(), None);
    }

    #[test]
    fn history_keeps_the_newest_and_a_row_keeps_its_shade() {
        let v = View::new(Range::Low.band(Preset::WiFi), 100e6, 2450e6);
        let row = |noise: f32, signal: f32| {
            let mut l = Line::empty(&v);
            l.db.iter_mut().for_each(|d| *d = noise);
            l.db[0] = signal;
            l
        };
        let mut h = History::new(2);
        h.push(row(-90.0, -60.0));
        assert_eq!(h.newest().unwrap().db[0], 30.0);
        // The gain drops 12 dB: the old row stays 30 over its floor, the new one is
        // measured against the new floor at once
        h.push(row(-102.0, -62.0));
        let firsts: Vec<f32> = h.rows().map(|l| l.db[0]).collect();
        assert_eq!(firsts, [40.0, 30.0]);
        h.push(row(-102.0, -92.0));
        assert_eq!(h.rows().count(), 2);
    }
}
