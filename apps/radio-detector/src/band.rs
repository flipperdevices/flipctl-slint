//! The bands, the zoom and the view: which frequencies the 256 columns show and where
//! the cursor sits among them. Plain numbers, so every position the screen draws is
//! worked out and tested here.
//!
//! Columns sit on a fixed grid in absolute frequency, as in the prototype: column `k`
//! covers `k * col_hz` up to `(k + 1) * col_hz`. Moving the view moves it by whole
//! columns, so a waterfall row taken earlier lines up with a new one exactly.

/// The panel's width in columns.
pub const COLUMNS: i64 = 256;

/// The two halves of what the chip tunes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Range {
    Low,
    High,
}

/// The whole of a range, or only where Wi-Fi is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    Full,
    WiFi,
}

/// A span of frequencies, Hz.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub lo: f64,
    pub hi: f64,
}

impl Band {
    pub fn width(&self) -> f64 {
        self.hi - self.lo
    }

    pub fn contains(&self, hz: f64) -> bool {
        hz >= self.lo && hz <= self.hi
    }
}

/// What BirriaSDR tunes: its software limits, just inside the synthesizer's
/// calibration edges (MT_RF_MIN_HZ..MT_RF_5G_MAX_HZ in its mt7921.h).
pub const TUNABLE: [Band; 2] = [Band { lo: 2156e6, hi: 2610e6 }, Band { lo: 4500e6, hi: 7200e6 }];

/// What this chip tunes, as the library reports it: inside `TUNABLE`, and lower at
/// the top of 2.4 GHz on a chip whose oscillator reaches its rail first.
static LIMITS: std::sync::RwLock<[Band; 2]> = std::sync::RwLock::new(TUNABLE);

/// Narrow the ranges to the library's `bands`.
pub fn set_limits(bands: &[Band]) {
    *LIMITS.write().unwrap() = narrowed(bands);
}

/// Each range within the band of `bands` it overlaps, or as it is without one.
fn narrowed(bands: &[Band]) -> [Band; 2] {
    TUNABLE.map(|t| bands.iter().find(|b| b.lo < t.hi && b.hi > t.lo).map_or(t, |b| Band { lo: t.lo.max(b.lo), hi: t.hi.min(b.hi) }))
}

impl Range {
    pub fn other(self) -> Range {
        match self {
            Range::Low => Range::High,
            Range::High => Range::Low,
        }
    }

    /// As the title strip and the soft key name it.
    pub fn label(self) -> &'static str {
        match self {
            Range::Low => "2.4 GHz",
            Range::High => "5 GHz",
        }
    }

    pub fn tunable(self) -> Band {
        match self {
            Range::Low => LIMITS.read().unwrap()[0],
            Range::High => LIMITS.read().unwrap()[1],
        }
    }

    pub fn band(self, preset: Preset) -> Band {
        match (self, preset) {
            (_, Preset::Full) => self.tunable(),
            // 2.4 GHz Wi-Fi with Bluetooth's 2402..2480 inside it
            (Range::Low, Preset::WiFi) => Band { lo: 2400e6, hi: 2500e6 },
            // UNII-1 to UNII-8: 5 GHz and Wi-Fi 6E's 6 GHz
            (Range::High, Preset::WiFi) => Band { lo: 5150e6, hi: 7125e6 },
        }
    }
}

impl Preset {
    pub fn other(self) -> Preset {
        match self {
            Preset::Full => Preset::WiFi,
            Preset::WiFi => Preset::Full,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Preset::Full => "Full",
            Preset::WiFi => "Wi-Fi",
        }
    }
}

/// The spans narrower than a whole band, widest first.
const SPANS_MHZ: [f64; 10] = [1000.0, 400.0, 200.0, 100.0, 50.0, 20.0, 10.0, 5.0, 2.0, 1.0];

/// The spans `band` can be shown at, widest first: the whole of it, then every
/// round span narrower than that.
pub fn spans(band: Band) -> Vec<f64> {
    let mut out = vec![band.width()];
    out.extend(SPANS_MHZ.iter().map(|m| m * 1e6).filter(|s| *s < band.width()));
    out
}

/// What the columns show: the first column's grid index and each column's width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub first: i64,
    pub col_hz: f64,
}

impl View {
    /// `span` wide around `cursor`, kept inside `band`: near an edge the view stops
    /// and the cursor leaves the middle, so the whole band fits when the span is all of
    /// it.
    pub fn new(band: Band, span: f64, cursor: f64) -> View {
        let col_hz = span / COLUMNS as f64;
        let lo = (band.lo / col_hz).floor() as i64;
        let hi = (band.hi / col_hz).ceil() as i64 - COLUMNS;
        let want = (cursor / col_hz).round() as i64 - COLUMNS / 2;
        View { first: want.clamp(lo, hi.max(lo)), col_hz }
    }

    /// The low edge of column `x`.
    pub fn hz(&self, x: i64) -> f64 {
        (self.first + x) as f64 * self.col_hz
    }

    /// The middle of column `x`.
    pub fn mid(&self, x: i64) -> f64 {
        self.hz(x) + self.col_hz / 2.0
    }

    /// The column `hz` falls in, which may be off screen.
    pub fn x(&self, hz: f64) -> i64 {
        (hz / self.col_hz).round() as i64 - self.first
    }

    pub fn lo(&self) -> f64 {
        self.hz(0)
    }

    pub fn hi(&self) -> f64 {
        self.hz(COLUMNS)
    }

    pub fn px_per_hz(&self) -> f64 {
        1.0 / self.col_hz
    }
}

/// The frequency labels' interval: the smallest round one that keeps them this far
/// apart.
const LABEL_STEPS_MHZ: [f64; 17] =
    [0.1, 0.2, 0.25, 0.5, 1.0, 2.0, 2.5, 5.0, 10.0, 20.0, 25.0, 50.0, 100.0, 200.0, 250.0, 500.0, 1000.0];
const LABEL_MIN_PX: f64 = 50.0;

/// The frequency strip's labels: each one's column and text.
pub fn labels(view: &View) -> Vec<(i64, String)> {
    let px = view.px_per_hz();
    let step = LABEL_STEPS_MHZ.iter().map(|m| m * 1e6).find(|s| s * px >= LABEL_MIN_PX).unwrap_or(1e9);
    // A little past each edge, so a label half off the panel still shows its half
    let (lo, hi) = (view.lo() - 30.0 * view.col_hz, view.hi() + 30.0 * view.col_hz);
    let mut out = Vec::new();
    let mut f = (lo / step).ceil() * step;
    while f <= hi {
        out.push((view.x(f), mhz(f, decimals_for(step))));
        f += step;
    }
    out
}

fn decimals_for(step: f64) -> usize {
    if step >= 1e6 {
        0
    } else if step >= 0.1e6 && (step / 0.1e6).fract() == 0.0 {
        1
    } else {
        2
    }
}

/// `hz` in MHz with `decimals` places.
pub fn mhz(hz: f64, decimals: usize) -> String {
    format!("{:.*}", decimals, hz / 1e6)
}

/// The span in the title strip, in whole MHz.
pub fn span_text(view: &View) -> String {
    format!("Span {} MHz", (view.col_hz * COLUMNS as f64 / 1e6).round())
}

/// One press of Left or Right: 0.1 MHz, or on a view too wide for that to move the
/// cursor a column, the smallest round step that does.
pub fn tuning_step(col_hz: f64) -> f64 {
    const STEPS_MHZ: [f64; 10] = [0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0];
    STEPS_MHZ.iter().map(|m| m * 1e6).find(|s| *s >= col_hz).unwrap_or(100e6)
}

/// The cursor as the pill shows it: in MHz, with as many places as a column can tell
/// apart.
pub fn cursor_text(hz: f64, col_hz: f64) -> String {
    let decimals = if col_hz >= 1e6 {
        0
    } else if col_hz >= 100e3 {
        1
    } else if col_hz >= 10e3 {
        2
    } else {
        3
    };
    mhz(hz, decimals)
}

/// The digits Set Frequency steps, as offsets into "dddd.ddd" and what one step of
/// each is worth.
pub const DIGIT_CHARS: [usize; 7] = [0, 1, 2, 3, 5, 6, 7];
pub const DIGIT_HZ: [f64; 7] = [1e9, 100e6, 10e6, 1e6, 100e3, 10e3, 1e3];
/// The one Set Frequency starts on: whole megahertz.
pub const FIRST_DIGIT: usize = 3;

/// The cursor as Set Frequency edits it, to the kilohertz.
pub fn entry_text(hz: f64) -> String {
    format!("{:08.3}", (hz / 1e3).round() / 1e3)
}

/// Bluetooth's advertising channels, as (channel index, Hz): where the decoder
/// listens.
pub const BLE_ADV: [(u8, f64); 3] = [(37, 2402e6), (38, 2426e6), (39, 2480e6)];

/// The advertising channel the cursor sits on: within half a channel of it.
pub fn ble_channel(hz: f64) -> Option<(u8, f64)> {
    BLE_ADV.iter().copied().find(|(_, f)| (hz - f).abs() <= 0.5e6)
}

/// A Wi-Fi channel a beacon can be on, by its centre: 2.4 GHz channels 1 to 14, the
/// 20 MHz channels of 5 GHz and of 6 GHz. Returns the channel's name and centre when
/// `hz` is within half a megahertz of one.
pub fn wifi_channel(hz: f64) -> Option<(String, f64)> {
    let mhz = (hz / 1e6).round() as i64;
    if (hz / 1e6 - mhz as f64).abs() > 0.5 {
        return None;
    }
    let name = if mhz == 2484 {
        "CH14".to_string()
    } else if (2412..=2472).contains(&mhz) && (mhz - 2412) % 5 == 0 {
        format!("CH{}", (mhz - 2407) / 5)
    } else if [(5180, 5320), (5500, 5720), (5745, 5885)].iter().any(|(a, b)| (*a..=*b).contains(&mhz) && (mhz - a) % 20 == 0) {
        format!("CH{}", (mhz - 5000) / 5)
    } else if (5955..=7115).contains(&mhz) && (mhz - 5955) % 20 == 0 {
        format!("6G CH{}", (mhz - 5950) / 5)
    } else {
        return None;
    };
    Some((name, mhz as f64 * 1e6))
}

/// A bookmark on every Wi-Fi channel `wifi_channel` knows and on Bluetooth's
/// advertising channels, by their names, in order.
pub fn channel_bookmarks() -> Vec<(f64, String)> {
    let centres = (2412..=2472).step_by(5).chain([2484]).chain((5180..=5720).step_by(20)).chain((5745..=5885).step_by(20)).chain((5955..=7115).step_by(20));
    let wifi = centres.filter_map(|mhz| wifi_channel(f64::from(mhz) * 1e6)).map(|(name, hz)| (hz, name));
    let mut out: Vec<(f64, String)> = wifi.chain(BLE_ADV.iter().map(|(ch, hz)| (*hz, format!("BLE {ch}")))).collect();
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

/// A name for a bookmark made at `hz`: the Wi-Fi or Bluetooth channel there, else the
/// frequency.
pub fn channel_name(hz: f64) -> String {
    if let Some((ch, _)) = ble_channel(hz) {
        return format!("BLE {ch}");
    }
    let mhz = (hz / 1e6).round() as i64;
    let near = |centre: i64| (hz / 1e6 - centre as f64).abs() <= 0.5;
    // 2.4 GHz: channels 1 to 13 every 5 MHz from 2412, and 14 on its own
    if near(2484) {
        return "CH14".into();
    }
    if (2412..=2472).contains(&mhz) && (mhz - 2412) % 5 == 0 && near(mhz) {
        return format!("CH{}", (mhz - 2407) / 5);
    }
    // 5 GHz channels every 5 MHz from 5000, 6 GHz from 5950
    if (5150..=5895).contains(&mhz) && mhz % 5 == 0 && near(mhz) {
        return format!("CH{}", (mhz - 5000) / 5);
    }
    if (5955..=7115).contains(&mhz) && (mhz - 5955) % 20 == 0 && near(mhz) {
        return format!("6G CH{}", (mhz - 5950) / 5);
    }
    format!("{mhz}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_wifi_and_advertising_channel_has_a_bookmark() {
        let b = channel_bookmarks();
        // 14 at 2.4 GHz, 28 at 5 GHz, 59 at 6 GHz, and Bluetooth's three
        assert_eq!(b.len(), 104);
        assert_eq!(b[0], (2402e6, "BLE 37".into()));
        assert_eq!(b[1], (2412e6, "CH1".into()));
        assert!(b.contains(&(2480e6, "BLE 39".into())));
        assert!(b.contains(&(5745e6, "CH149".into())) && b.contains(&(6695e6, "6G CH149".into())));
    }

    #[test]
    fn the_cursor_steps_a_tenth_of_a_megahertz_or_a_column() {
        assert_eq!(tuning_step(20e6 / COLUMNS as f64), 0.1e6);
        assert_eq!(tuning_step(1e6 / COLUMNS as f64), 0.1e6);
        assert_eq!(tuning_step(50e6 / COLUMNS as f64), 0.2e6);
        assert_eq!(tuning_step(400e6 / COLUMNS as f64), 2e6);
    }

    #[test]
    fn the_library_narrows_the_ranges() {
        let n = narrowed(&[Band { lo: 2156e6, hi: 2603e6 }, Band { lo: 4500e6, hi: 7200e6 }]);
        assert_eq!(n, [Band { lo: 2156e6, hi: 2603e6 }, TUNABLE[1]]);
        assert_eq!(narrowed(&[]), TUNABLE);
    }

    #[test]
    fn the_widest_span_is_the_whole_band() {
        let band = Range::High.band(Preset::Full);
        let s = spans(band);
        assert_eq!(s[0], 2700e6);
        assert_eq!(s[1], 1000e6);
        assert_eq!(*s.last().unwrap(), 1e6);
        let wifi = Range::Low.band(Preset::WiFi);
        assert_eq!(spans(wifi)[..2], [100e6, 50e6]);
    }

    #[test]
    fn the_view_stays_in_the_band_and_the_cursor_leaves_the_middle() {
        let band = Range::Low.band(Preset::WiFi);
        let v = View::new(band, band.width(), 2402e6);
        // The whole band: the view does not move whatever the cursor
        assert_eq!(v, View::new(band, band.width(), 2480e6));
        assert!(v.lo() <= band.lo && v.lo() > band.lo - v.col_hz);
        assert!(v.hi() >= band.hi - v.col_hz);
        assert_eq!(v.x(2402e6), ((2402e6 - v.lo()) / v.col_hz).round() as i64);
        // Narrower, in the middle: the cursor is the middle column
        let v = View::new(band, 20e6, 2450e6);
        assert_eq!(v.x(2450e6), COLUMNS / 2);
        // Narrower, at the edge: held
        let v = View::new(band, 20e6, 2401e6);
        assert!(v.lo() <= band.lo && v.lo() > band.lo - v.col_hz);
        assert!(v.x(2401e6) < COLUMNS / 2);
    }

    #[test]
    fn moving_by_a_column_moves_the_grid_by_one() {
        let band = Range::High.band(Preset::Full);
        let a = View::new(band, 100e6, 5800e6);
        let b = View::new(band, 100e6, 5800e6 + a.col_hz);
        assert_eq!(b.first, a.first + 1);
        assert_eq!(b.col_hz, a.col_hz);
    }

    #[test]
    fn labels_are_round_and_far_enough_apart() {
        let band = Range::Low.band(Preset::WiFi);
        let v = View::new(band, band.width(), 2450e6);
        let l = labels(&v);
        assert!(l.iter().any(|(_, t)| t == "2420"), "{l:?}");
        for w in l.windows(2) {
            assert!(w[1].0 - w[0].0 >= 50, "{l:?}");
        }
        let v = View::new(band, 1e6, 2450e6);
        let l = labels(&v);
        assert!(l.iter().any(|(_, t)| t == "2450.0"), "{l:?}");
    }

    #[test]
    fn the_title_gives_the_span() {
        let v = View::new(Range::Low.band(Preset::WiFi), 20e6, 2450e6);
        assert_eq!(span_text(&v), "Span 20 MHz");
        let v = View::new(Range::High.band(Preset::Full), Range::High.tunable().width(), 5800e6);
        assert_eq!(span_text(&v), "Span 2700 MHz");
    }

    #[test]
    fn the_cursor_shows_what_a_column_can_tell() {
        assert_eq!(cursor_text(2437.2e6, 10.5e6), "2437");
        assert_eq!(cursor_text(2437.2e6, 0.39e6), "2437.2");
        assert_eq!(cursor_text(2437.25e6, 39e3), "2437.25");
        assert_eq!(cursor_text(2437.2501e6, 3.9e3), "2437.250");
        assert_eq!(entry_text(2437.2501e6), "2437.250");
        assert_eq!(entry_text(5800e6), "5800.000");
        for (i, c) in DIGIT_CHARS.iter().enumerate() {
            assert!(entry_text(2437e6).as_bytes()[*c].is_ascii_digit(), "{i}");
        }
    }

    #[test]
    fn bookmarks_are_named_after_their_channel() {
        assert_eq!(channel_name(2402e6), "BLE 37");
        assert_eq!(channel_name(2437e6), "CH6");
        assert_eq!(channel_name(2484e6), "CH14");
        assert_eq!(channel_name(5745e6), "CH149");
        assert_eq!(channel_name(5955e6), "6G CH1");
        assert_eq!(channel_name(5800e6), "CH160");
        assert_eq!(channel_name(5802.3e6), "5802");
        assert_eq!(channel_name(2440e6), "2440");
    }

    #[test]
    fn beacons_are_looked_for_on_channel_centres() {
        assert_eq!(wifi_channel(2437.3e6), Some(("CH6".into(), 2437e6)));
        assert_eq!(wifi_channel(5745e6).map(|c| c.0), Some("CH149".into()));
        assert_eq!(wifi_channel(5955e6).map(|c| c.0), Some("6G CH1".into()));
        // A 5 GHz channel number that is not a 20 MHz centre, and BLE's
        assert_eq!(wifi_channel(5800e6), None);
        for (_, hz) in BLE_ADV {
            assert_eq!(wifi_channel(hz), None);
        }
    }
}
