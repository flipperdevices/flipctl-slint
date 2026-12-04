//! Radio Detector: what is on the air from 2.2 to 7.2 GHz, through the Flipper One's
//! Wi-Fi chip, which BirriaSDR turns into a receiver.
//!
//! The screen is the prototype's FlipSDR (fake-flipctl2, js/apps/flipsdr_demo.js): a
//! spectrum over a waterfall, the cursor's frequency in a pill on the strip between
//! them. Left and Right step the cursor 0.1 MHz, or a round step a column or wider on a
//! wide view, faster while held; Up and Down zoom,
//! from the whole band to a megahertz. The soft keys switch between the 2.4 and the 5
//! GHz range, and between all of it and the Wi-Fi channels in it; Bookmark makes Left
//! and Right go from bookmark to bookmark.
//!
//! OK opens the frequency's menu: Locate, which reads the power there fast enough to
//! walk towards it, beeping like a metal detector; Set Frequency, digit by digit;
//! bookmarks; the gain; and on Bluetooth's advertising channels the decoder, whose
//! window lists the advertisers heard. With push-to-talk held the touchpad tunes and
//! zooms.
//!
//! The radio is `radio.rs`, the geometry `band.rs`, the pictures `draw.rs`.

mod band;
mod beep;
mod birria;
mod ble;
mod chip;
mod draw;
mod locate;
mod pin;
mod radio;
mod spectrum;
mod sprites;
mod wifi;

use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use band::{Preset, Range, View};
use flipctl_app::paint::Surface;
use flipctl_app::pixel::Gray8;
use flipctl_app::theme;
use flipctl_app::{App, Haptic, Key, Page, Touch, TouchpadSource, Ui};
use radio::{Radio, Want};
use spectrum::{History, Line};

/// The band Locate measures, and the decoder's edges drawn the same way.
const LOCATE_BW: f64 = 1e6;
/// A held key steps this many columns after this many repeats.
const FAST_AFTER: u32 = 6;
const FASTER_AFTER: u32 = 20;
/// Repeats closer together than this are one hold.
const REPEAT_MS: u128 = 250;
/// The touchpad, raw units: what decides a drag from a zoom, a column of drag, a level
/// of zoom.
const TP_AXIS_LOCK: i32 = 24;
const TP_PER_COLUMN: i32 = 2;
const TP_ZOOM: i32 = 120;
/// Motor effects: the press of push-to-talk, and a tick.
const PTT_BUZZ: i16 = 2;
const TICK: i16 = 3;
/// The span a range opens at, and goes back to when the preset changes: Full shows
/// much of the chip's range, Wi-Fi a channel or so.
const FULL_SPAN: f64 = 400e6;
const WIFI_SPAN: f64 = 20e6;
/// The dolphin's "Looks like" hint, off at the user's request.
const DOLPHIN_HINT: bool = false;
/// The dolphin's mouth: open and closed for a while each, in turn.
const TALK_MS: [u64; 2] = [120, 160];
const LOG_MAX: usize = 40;
const NAME: &str = "Radio Detector";

enum State {
    /// Taking the chip and opening the radio, on a thread: the claim takes seconds.
    Starting(Receiver<Result<Radio, String>>),
    Running(Radio),
    Failed(String),
    /// Running with no radio behind it, for the render tests.
    #[cfg(test)]
    Still,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Menu {
    Edit,
    Decoder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View2 {
    Main,
    /// The Edit menu, its row under the cursor.
    Menu(Menu, usize),
    /// Set Frequency, on a digit.
    Entry(usize),
    Locate,
    /// The dolphin's hint, its row under the cursor.
    Dolphin(usize),
}

/// The decoders, by what they listen to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Ble,
    Wifi,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Ble => "BLE",
            Kind::Wifi => "Wi-Fi",
        }
    }

    fn at(hz: f64) -> Option<Kind> {
        if band::ble_channel(hz).is_some() {
            Some(Kind::Ble)
        } else if band::wifi_channel(hz).is_some() {
            Some(Kind::Wifi)
        } else {
            None
        }
    }
}

/// A decoder's log: one entry per sender, and how often each was heard.
#[derive(Default)]
struct Log {
    entries: Vec<draw::Entry>,
    heard: Vec<([u8; 6], usize)>,
}

impl Log {
    /// A sender heard again updates its entry where it is; a new one goes at the
    /// bottom. Returns whether one was added.
    fn add(&mut self, who: [u8; 6], make: impl Fn(usize) -> draw::Entry) -> bool {
        if let Some(i) = self.heard.iter().position(|(a, _)| *a == who) {
            self.heard[i].1 += 1;
            self.entries[i] = make(self.heard[i].1);
            return false;
        }
        self.heard.push((who, 1));
        self.entries.push(make(1));
        if self.entries.len() > LOG_MAX {
            self.entries.remove(0);
            self.heard.remove(0);
        }
        true
    }
}

/// The name of the channel a decoder listens to at `hz`.
fn channel_at(hz: f64) -> Option<String> {
    band::ble_channel(hz).map(|(ch, _)| format!("BLE {ch}")).or_else(|| band::wifi_channel(hz).map(|c| c.0))
}

struct Detector {
    state: State,
    view: View2,
    range: Range,
    preset: Preset,
    /// The zoom, an index into the band's spans, and the cursor, per range.
    zoom: [usize; 2],
    cursor: [f64; 2],
    history: History,
    /// The spectrum line: the newest row, smoothed, and the sweep under way.
    spectrum: Option<Line>,
    partial: Option<Line>,
    bookmarks: Vec<(f64, String)>,
    bookmark_mode: bool,
    hold_gain: bool,
    /// Which decoders are on, BLE and Wi-Fi.
    decoders: [bool; 2],
    dolphin_dismissed: bool,
    log_closed: bool,
    logs: [Log; 2],
    scroll: i32,
    readings: VecDeque<radio::Reading>,
    beep: Option<beep::Beep>,
    muted: bool,
    steady: locate::Steady,
    /// The key held and how many times it has repeated.
    held: Option<(Key, u32, Instant)>,
    ptt: bool,
    grow: f32,
    grown_at: Instant,
    pad: Option<Receiver<Touch>>,
    drag: Option<Drag>,
    buzz: Option<Haptic>,
    talk: (bool, Instant),
    ticks: usize,
}

/// A touchpad stroke: where it started, the axis it locked to, and how far it has
/// acted.
struct Drag {
    x0: i32,
    y0: i32,
    axis: Option<bool>,
    cursor0: f64,
    zooms: i32,
}

impl Detector {
    fn new() -> Self {
        // BirriaSDR reads these when it opens: the burst birria_burst patched in, and its
        // USB threads on fast cores of their own. Set here, before any thread exists.
        for (k, v) in [("BIRRIA_BURST", "3"), ("BIRRIA_CPUS", "6-7")] {
            if std::env::var_os(k).is_none() {
                std::env::set_var(k, v);
            }
        }
        // The window on the slow cores, leaving the fast ones to the radio
        pin::pin_to(&[0, 1, 2, 3]);
        let mut d = Detector::idle();
        d.bookmarks = load_bookmarks();
        d.state = State::Starting(start(d.want()));
        d
    }

    fn idle() -> Self {
        Detector {
            state: State::Failed(String::new()),
            view: View2::Main,
            range: Range::Low,
            preset: Preset::WiFi,
            zoom: Self::default_zoom(Preset::WiFi),
            cursor: [2437e6, 5800e6],
            history: History::new(draw::WF_H as usize),
            spectrum: None,
            partial: None,
            bookmarks: Vec::new(),
            bookmark_mode: false,
            hold_gain: false,
            decoders: [false, false],
            dolphin_dismissed: false,
            log_closed: false,
            logs: [Log::default(), Log::default()],
            scroll: 0,
            readings: VecDeque::new(),
            beep: None,
            muted: false,
            steady: locate::Steady::default(),
            held: None,
            ptt: false,
            grow: 0.0,
            grown_at: Instant::now(),
            pad: None,
            drag: None,
            buzz: None,
            talk: (false, Instant::now()),
            ticks: 0,
        }
    }

    fn r(&self) -> usize {
        self.range as usize
    }

    fn band(&self) -> band::Band {
        self.range.band(self.preset)
    }

    fn spans(&self) -> Vec<f64> {
        band::spans(self.band())
    }

    fn span(&self) -> f64 {
        let s = self.spans();
        s[self.zoom[self.r()].min(s.len() - 1)]
    }

    fn cursor(&self) -> f64 {
        self.cursor[self.r()]
    }

    fn grid(&self) -> View {
        View::new(self.band(), self.span(), self.cursor())
    }

    fn radio(&self) -> Option<&Radio> {
        match &self.state {
            State::Running(r) => Some(r),
            _ => None,
        }
    }

    /// Locate's gain, dB, when the band has a table to measure it by.
    fn held_gain(&self) -> Option<f32> {
        match &self.state {
            State::Running(r) => r.gain_db(),
            // The renders show one
            #[cfg(test)]
            State::Still => Some(42.0),
            _ => None,
        }
    }

    /// The decoder for the channel under the cursor, while it is on.
    fn decoding(&self) -> Option<Kind> {
        Kind::at(self.cursor()).filter(|k| self.decoders[*k as usize])
    }

    fn log_open(&self) -> bool {
        self.decoding().is_some() && !self.log_closed && matches!(self.view, View2::Main)
    }

    fn want(&self) -> Want {
        let tunable = self.range.tunable();
        if self.view == View2::Locate {
            return Want::Locate { hz: self.cursor(), bw: LOCATE_BW, tunable };
        }
        if self.log_open() {
            match self.decoding() {
                Some(Kind::Ble) => {
                    if let Some((ch, hz)) = band::ble_channel(self.cursor()) {
                        return Want::Ble { ch, hz };
                    }
                }
                Some(Kind::Wifi) => {
                    if let Some((_, hz)) = band::wifi_channel(self.cursor()) {
                        return Want::Wifi { hz, dsss: self.range == Range::Low };
                    }
                }
                None => {}
            }
        }
        Want::Spectrum { view: self.grid(), tunable }
    }

    fn follow(&self) {
        if let Some(r) = self.radio() {
            r.want(self.want());
        }
    }

    fn buzz(&mut self, effect: i16, ms: u16) {
        if let Some(h) = self.buzz.as_mut() {
            h.play(effect, ms);
        }
    }

    /// Move the cursor to `hz`, within the band. False when the edge stopped it.
    fn set_cursor(&mut self, hz: f64) -> bool {
        let b = self.band();
        let to = hz.clamp(b.lo, b.hi);
        let moved = to != self.cursor();
        let r = self.r();
        let was = channel_at(self.cursor[r]);
        self.cursor[r] = to;
        if channel_at(to) != was {
            self.dolphin_dismissed = false;
            self.log_closed = false;
        }
        moved
    }

    /// A press of Left or Right: a column, more while the key is held.
    fn step(&mut self, key: Key, dir: f64) {
        let now = Instant::now();
        let n = match self.held {
            Some((k, n, at)) if k == key && now.duration_since(at).as_millis() < REPEAT_MS => n + 1,
            _ => 0,
        };
        self.held = Some((key, n, now));
        let steps = if n >= FASTER_AFTER {
            16.0
        } else if n >= FAST_AFTER {
            4.0
        } else {
            1.0
        };
        let step = band::tuning_step(self.grid().col_hz);
        // Onto the step's grid, so the frequency stays round
        let at = ((self.cursor() / step).round() + dir * steps) * step;
        if !self.set_cursor(at) && n == 0 {
            self.buzz(TICK, 0);
        }
    }

    fn zoom_by(&mut self, dir: i32) -> bool {
        let n = self.spans().len() as i32;
        let r = self.r();
        let to = self.zoom[r] as i32 + dir;
        if !(0..n).contains(&to) {
            return false;
        }
        self.zoom[r] = to as usize;
        self.spectrum = None;
        true
    }

    fn switch_range(&mut self) {
        self.range = self.range.other();
        self.after_band_change();
    }

    fn switch_preset(&mut self) {
        self.preset = self.preset.other();
        self.zoom = Self::default_zoom(self.preset);
        self.after_band_change();
    }

    /// The zoom both ranges open at under `preset`.
    fn default_zoom(preset: Preset) -> [usize; 2] {
        let span = match preset {
            Preset::Full => FULL_SPAN,
            Preset::WiFi => WIFI_SPAN,
        };
        let at = |range: Range| band::spans(range.band(preset)).iter().position(|s| *s == span).unwrap_or(0);
        [at(Range::Low), at(Range::High)]
    }

    fn after_band_change(&mut self) {
        let b = self.band();
        let r = self.r();
        // The cursor keeps its frequency, or the nearest the band has
        self.cursor[r] = self.cursor[r].clamp(b.lo, b.hi);
        self.zoom[r] = self.zoom[r].min(self.spans().len() - 1);
        self.history.clear();
        self.spectrum = None;
        self.partial = None;
    }

    /// The bookmark under the cursor: within half a column.
    fn bookmark_here(&self) -> Option<usize> {
        let half = self.grid().col_hz / 2.0;
        self.bookmarks.iter().position(|(hz, _)| (hz - self.cursor()).abs() <= half.max(500.0))
    }

    fn jump_bookmark(&mut self, dir: f64) {
        let c = self.cursor();
        let half = self.grid().col_hz / 2.0;
        let b = self.band();
        let next = if dir > 0.0 {
            self.bookmarks.iter().map(|(h, _)| *h).filter(|h| *h > c + half && b.contains(*h)).reduce(f64::min)
        } else {
            self.bookmarks.iter().map(|(h, _)| *h).filter(|h| *h < c - half && b.contains(*h)).reduce(f64::max)
        };
        match next {
            Some(h) => {
                self.set_cursor(h);
            }
            None => self.buzz(TICK, 0),
        }
    }

    fn toggle_bookmark_mode(&mut self) {
        self.bookmark_mode = !self.bookmark_mode;
        if self.bookmark_mode && self.bookmark_here().is_none() {
            let c = self.cursor();
            let b = self.band();
            if let Some(h) = self.bookmarks.iter().map(|(h, _)| *h).filter(|h| b.contains(*h)).min_by(|a, b| (a - c).abs().total_cmp(&(b - c).abs())) {
                self.set_cursor(h);
            }
        }
    }

    /// What the cursor is called: its bookmark, else its frequency.
    fn here_name(&self) -> String {
        match self.bookmark_here() {
            Some(i) => self.bookmarks[i].1.clone(),
            None => band::entry_text(self.cursor()),
        }
    }

    /// The radio's clock, or the newest reading's without one.
    fn now(&self) -> u64 {
        self.radio().map_or_else(|| self.readings.back().map_or(0, |r| r.t), |r| r.shared.now())
    }

    fn menu_items(&self, menu: Menu) -> Vec<String> {
        match menu {
            Menu::Decoder => vec!["Off".into(), Kind::at(self.cursor()).map_or("", Kind::name).into()],
            Menu::Edit => {
                let mut items = vec!["Locate".to_string(), "Set Frequency".into()];
                items.push(if self.bookmark_here().is_some() { "Delete Bookmark".into() } else { "Add to Bookmarks".into() });
                if let Some(k) = Kind::at(self.cursor()) {
                    items.push(format!("Decoder: {}", if self.decoders[k as usize] { k.name() } else { "Off" }));
                }
                items.push(format!("Gain: {}", if self.hold_gain { "Manual" } else { "Auto" }));
                items
            }
        }
    }

    fn menu_title(&self, menu: Menu) -> String {
        let base = self.here_name();
        match menu {
            Menu::Edit => base,
            Menu::Decoder => format!("{base} > Decoder"),
        }
    }

    fn pick(&mut self, menu: Menu, row: usize) {
        let items = self.menu_items(menu);
        let Some(item) = items.get(row) else { return };
        match menu {
            Menu::Decoder => {
                if let Some(k) = Kind::at(self.cursor()) {
                    self.decoders[k as usize] = row == 1;
                }
                self.log_closed = false;
                self.scroll = 0;
                self.view = View2::Main;
            }
            Menu::Edit => match item.as_str() {
                "Locate" => self.open_locate(),
                "Set Frequency" => self.view = View2::Entry(band::FIRST_DIGIT),
                "Add to Bookmarks" => {
                    let hz = self.cursor();
                    self.bookmarks.push((hz, band::channel_name(hz)));
                    self.bookmarks.sort_by(|a, b| a.0.total_cmp(&b.0));
                    save_bookmarks(&self.bookmarks);
                    self.view = View2::Main;
                }
                "Delete Bookmark" => {
                    if let Some(i) = self.bookmark_here() {
                        self.bookmarks.remove(i);
                        save_bookmarks(&self.bookmarks);
                    }
                    self.view = View2::Main;
                }
                i if i.starts_with("Decoder") => self.view = View2::Menu(Menu::Decoder, usize::from(self.decoding().is_some())),
                i if i.starts_with("Gain") => {
                    self.hold_gain = !self.hold_gain;
                    if let Some(r) = self.radio() {
                        r.hold_gain(self.hold_gain);
                    }
                }
                _ => {}
            },
        }
    }

    fn open_locate(&mut self) {
        // The gain held, so a step towards the signal reads as a step up
        if let Some(r) = self.radio() {
            r.hold_gain(true);
        }
        self.readings.clear();
        self.steady = locate::Steady::default();
        self.beep = (!self.muted).then(beep::Beep::start);
        self.view = View2::Locate;
    }

    fn close_locate(&mut self) {
        self.beep = None;
        // Locate may have lowered the gain: Manual gets its codes back
        if let Some(r) = self.radio() {
            if self.hold_gain {
                r.restore_gain();
            } else {
                r.hold_gain(false);
            }
        }
        self.view = View2::Main;
    }

    /// Set Frequency: can digit `d` step in `dir` and stay in the band?
    fn can_step(&self, d: usize, dir: f64) -> bool {
        self.band().contains(self.entry_hz() + dir * band::DIGIT_HZ[d])
    }

    fn entry_hz(&self) -> f64 {
        (self.cursor() / 1e3).round() * 1e3
    }

    /// The scene for the main screen.
    fn scene(&self) -> draw::Scene {
        let grid = self.grid();
        let floor = self.history.floor();
        let rel = |v: Vec<Option<f32>>| -> Vec<Option<f32>> { v.into_iter().map(|x| x.zip(floor).map(|(d, f)| d - f)).collect() };
        // The spectrum: the sweep under way where it has measured, the last row elsewhere
        let mut spec = self.spectrum.as_ref().map(|l| l.on(&grid)).unwrap_or_else(|| vec![None; band::COLUMNS as usize]);
        if let Some(p) = &self.partial {
            for (s, v) in spec.iter_mut().zip(p.on(&grid)) {
                if v.is_some() {
                    *s = v;
                }
            }
        }
        let rows: Vec<Vec<Option<f32>>> = self.history.rows().map(|l| l.on(&grid)).collect();
        let b = self.band();
        let message = match &self.state {
            State::Starting(_) => Some(format!("Configuring the Wi-Fi device{}", &"..."[..self.ticks / 4 % 4])),
            State::Failed(e) => Some(e.clone()),
            State::Running(_) if rows.is_empty() && self.partial.is_none() => Some("Listening...".into()),
            State::Running(_) => None,
            #[cfg(test)]
            State::Still => None,
        };
        draw::Scene {
            name: NAME.into(),
            preset: format!("{} {}", self.range.label(), self.preset.label()),
            view: (!matches!(self.state, State::Failed(_))).then_some(grid),
            cursor: self.cursor(),
            pill: match self.view {
                View2::Entry(_) => band::entry_text(self.entry_hz()),
                _ => band::cursor_text(self.cursor(), grid.col_hz),
            },
            can_down: if self.bookmark_mode { self.bookmarks.iter().any(|(h, _)| *h < self.cursor() && b.contains(*h)) } else { self.cursor() > b.lo },
            can_up: if self.bookmark_mode { self.bookmarks.iter().any(|(h, _)| *h > self.cursor() && b.contains(*h)) } else { self.cursor() < b.hi },
            spectrum: rel(spec),
            rows,
            bookmarks: self.bookmarks.iter().filter(|(h, _)| b.contains(*h)).cloned().collect(),
            bookmark_mode: self.bookmark_mode && !self.ptt,
            grow: self.grow,
            entry: match self.view {
                View2::Entry(d) => Some((d, self.can_step(d, 1.0), self.can_step(d, -1.0))),
                _ => None,
            },
            band_hz: LOCATE_BW,
            message,
        }
    }

    fn main_surface(&self) -> Surface {
        draw::main(&self.scene())
    }

    /// A modal over the main screen, the status bar dimmed with it and whatever the
    /// modal draws up there put over the bar.
    fn modal(&self, paint: impl Fn(Surface) -> Surface, dim: u8) -> Page {
        let shown = paint(self.main_surface());
        let mut blank = Surface::panel();
        blank.clear(Gray8(1));
        let probe = paint(blank);
        let ground = probe.get(0, 0);
        let bar = theme::metric::STATUS_BAR_H as u16;
        let over = flipctl_app::overlay(&shown, |x, y| y < bar && probe.get(x, y) != ground);
        Page::canvas(flipctl_app::picture(&shown), vec![]).dim_status(dim).over_status(over)
    }

    fn surface_page(s: &Surface) -> Page {
        Page::canvas(flipctl_app::picture(s), vec![])
    }

    fn take_radio(&mut self) {
        let Some(r) = self.radio() else { return };
        let mut out = r.shared.out.lock().unwrap();
        let lines = std::mem::take(&mut out.lines);
        let partial = out.partial.take();
        let readings: Vec<_> = out.readings.drain(..).collect();
        let packets = std::mem::take(&mut out.packets);
        let beacons = std::mem::take(&mut out.beacons);
        drop(out);
        let error = r.shared.error.lock().unwrap().take();
        if let Some(e) = error {
            eprintln!("radio-detector: {e}");
        }
        for line in lines {
            self.spectrum = Some(match self.spectrum.take() {
                Some(old) if old.first == line.first && old.col_hz == line.col_hz => {
                    let db = old.db.iter().zip(&line.db).map(|(a, b)| if a.is_nan() { *b } else { 0.55 * a + 0.45 * b }).collect();
                    Line { db, ..line.clone() }
                }
                _ => line.clone(),
            });
            self.history.push(line);
            self.partial = None;
        }
        if partial.is_some() {
            self.partial = partial;
        }
        self.readings.extend(readings);
        while self.readings.len() > 4000 {
            self.readings.pop_front();
        }
        for p in packets {
            self.add_packet(p);
        }
        for b in beacons {
            self.add_beacon(b);
        }
    }

    fn add_packet(&mut self, p: ble::Packet) {
        let stamp = clock();
        self.add_entry(Kind::Ble, p.addr, |n| entry(&p, &stamp, n));
    }

    fn add_beacon(&mut self, b: wifi::Beacon) {
        let stamp = clock();
        self.add_entry(Kind::Wifi, b.bssid, |n| beacon_entry(&b, &stamp, n));
    }

    fn add_entry(&mut self, kind: Kind, who: [u8; 6], make: impl Fn(usize) -> draw::Entry) {
        let shown = self.decoding() == Some(kind);
        let pinned = self.scroll == 0;
        let log = &mut self.logs[kind as usize];
        let h = draw::log_max_scroll(&log.entries);
        // Scrolled back, the text stays where it is
        if log.add(who, make) && shown && !pinned {
            self.scroll += draw::log_max_scroll(&log.entries) - h;
        }
    }

    /// Raise the dolphin: on an advertising channel, the decoder off, something over the
    /// squelch in the newest row at the cursor.
    fn maybe_dolphin(&mut self) {
        if !DOLPHIN_HINT || self.view != View2::Main || self.dolphin_dismissed || self.ptt {
            return;
        }
        match Kind::at(self.cursor()) {
            Some(k) if !self.decoders[k as usize] => {}
            _ => return,
        }
        let grid = self.grid();
        let x = grid.x(self.cursor());
        let Some(row) = self.history.newest() else { return };
        let row = row.on(&grid);
        let lit = (x - 1..=x + 1).filter_map(|i| usize::try_from(i).ok().and_then(|i| row.get(i).copied().flatten())).any(|v| v >= locate::HEARD_DB);
        if lit {
            self.view = View2::Dolphin(0);
            self.talk = (true, Instant::now());
        }
    }

    fn drain_pad(&mut self) {
        let Some(rx) = &self.pad else { return };
        let touches: Vec<Touch> = rx.try_iter().collect();
        for t in touches {
            self.touch(t);
        }
    }

    /// The touchpad with push-to-talk held: across tunes, with the finger; along zooms.
    fn touch(&mut self, t: Touch) {
        if !t.down || !self.ptt || self.view != View2::Main {
            self.drag = None;
            return;
        }
        let Some(d) = self.drag.as_mut() else {
            self.drag = Some(Drag { x0: t.x, y0: t.y, axis: None, cursor0: self.cursor(), zooms: 0 });
            return;
        };
        let (dx, dy) = (t.x - d.x0, t.y - d.y0);
        if d.axis.is_none() {
            if dx.abs().max(dy.abs()) < TP_AXIS_LOCK {
                return;
            }
            d.axis = Some(dx.abs() >= dy.abs());
        }
        let (across, cursor0) = (d.axis == Some(true), d.cursor0);
        if across {
            // The band follows the finger: drag right, lower frequencies come in
            let col = self.grid().col_hz;
            let to = ((cursor0 / col).round() - f64::from(dx / TP_PER_COLUMN)) * col;
            let before = self.cursor();
            if !self.set_cursor(to) && to != before {
                self.buzz(TICK, 0);
            } else if (self.cursor() / col).round() != (before / col).round() {
                self.buzz(TICK, 10);
            }
        } else {
            let want = -dy / TP_ZOOM;
            let d = self.drag.as_mut().unwrap();
            let dir = (want - d.zooms).signum();
            if dir != 0 {
                d.zooms += dir;
                if self.zoom_by(dir) {
                    self.buzz(TICK, 10);
                } else {
                    self.buzz(TICK, 0);
                }
            }
        }
    }
}

/// A log entry for packet `p`: who and what, then the name and maker and how often.
fn entry(p: &ble::Packet, stamp: &str, count: usize) -> draw::Entry {
    let mut body = Vec::new();
    if let Some(n) = &p.name {
        body.push(format!("\"{n}\""));
    }
    if let Some(m) = p.maker {
        body.push(m.to_string());
    }
    body.push(format!("{:.0} dB", p.db));
    if count > 1 {
        body.push(format!("x{count}"));
    }
    let addr = if p.kind == "ADV_EXT" { "-".to_string() } else { p.addr_text() };
    draw::Entry { head: format!("{addr}  {}  [{stamp}]", p.kind), body: body.join("  ") }
}

/// A log entry for beacon `b`: the network's BSSID and rate, then its name and how it
/// is reached.
fn beacon_entry(b: &wifi::Beacon, stamp: &str, count: usize) -> draw::Entry {
    let mut body = vec![if b.ssid.is_empty() { "(hidden)".to_string() } else { format!("\"{}\"", b.ssid) }];
    if let Some(ch) = b.channel {
        body.push(format!("Ch {ch}"));
    }
    body.push(if b.secured { "Secured" } else { "Open" }.into());
    body.push(format!("{:.0} dB", b.db));
    if count > 1 {
        body.push(format!("x{count}"));
    }
    draw::Entry { head: format!("{}  {}M  [{stamp}]", b.bssid_text(), b.mbps), body: body.join("  ") }
}

/// The wall clock, hh:mm:ss local time.
fn clock() -> String {
    let t = unsafe { libc::time(std::ptr::null_mut()) };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec)
}

impl App for Detector {
    fn page(&self) -> Page {
        match self.view {
            View2::Locate => {
                let r = locate::reading(&self.readings, self.now(), locate::columns());
                let name = self.bookmark_here().map(|i| self.bookmarks[i].1.clone()).unwrap_or_default();
                let gain = self.held_gain();
                Self::surface_page(&locate::page(&r, &format!("{} MHz", band::entry_text(self.cursor())), &name, gain))
            }
            View2::Menu(menu, row) => {
                let (title, items) = (self.menu_title(menu), self.menu_items(menu));
                self.modal(|under| draw::modal(under, &title, &items, row), draw::MODAL_SCRIM)
            }
            View2::Dolphin(row) => {
                let kind = Kind::at(self.cursor()).unwrap_or(Kind::Ble);
                let items = [format!("Enable {}", kind.name()), "Dismiss".into()];
                let title = match kind {
                    Kind::Ble => "Looks like Bluetooth",
                    Kind::Wifi => "Looks like Wi-Fi",
                };
                let open = self.talk.0;
                self.modal(|under| draw::dolphin(under, title, "Try to enable decoder for this frequency", &items, row, open), draw::WASH)
            }
            View2::Main if self.log_open() => {
                let grid = self.grid();
                let b = self.band();
                let (left, right) = (self.cursor() > b.lo, self.cursor() < b.hi);
                let tab = self.here_name();
                let cx = grid.x(self.cursor()) as i32;
                let kind = self.decoding().unwrap_or(Kind::Ble);
                let (head, empty) = match kind {
                    Kind::Ble => ("BLE decoder", "Waiting for packets..."),
                    Kind::Wifi => ("Wi-Fi decoder", "Waiting for beacons..."),
                };
                let log = &self.logs[kind as usize].entries;
                self.modal(|under| draw::log(under, cx, &tab, head, empty, log, self.scroll, left, right), draw::WASH)
            }
            View2::Main | View2::Entry(_) => Self::surface_page(&self.main_surface()),
        }
    }

    fn buttons(&self) -> [&str; 5] {
        match (&self.state, self.view) {
            (State::Failed(_), _) => ["Close", "Retry", "", "", ""],
            (_, View2::Entry(_)) => ["", "", "", "", "Select"],
            (_, View2::Locate) => ["", if self.muted { "Unmute" } else { "Mute" }, "", "Gain -", "Gain +"],
            (_, View2::Menu(..) | View2::Dolphin(_)) => ["", "", "", "", ""],
            _ => ["Close", self.range.other().label(), "", self.preset.other().label(), "Bookmark"],
        }
    }

    fn key(&mut self, key: Key, _: &mut Ui) -> bool {
        if let State::Failed(_) = self.state {
            if key == Key::View {
                self.state = State::Starting(start(self.want()));
                return true;
            }
            return false;
        }
        if key == Key::Ptt {
            self.ptt = true;
            self.buzz(PTT_BUZZ, 0);
            return true;
        }
        let used = match self.view {
            View2::Entry(d) => {
                match key {
                    Key::Left => self.view = View2::Entry(d.saturating_sub(1)),
                    Key::Right => self.view = View2::Entry((d + 1).min(band::DIGIT_HZ.len() - 1)),
                    Key::Up | Key::Down => {
                        let dir = if key == Key::Up { 1.0 } else { -1.0 };
                        if self.can_step(d, dir) {
                            let to = self.entry_hz() + dir * band::DIGIT_HZ[d];
                            self.set_cursor(to);
                            self.buzz(TICK, 10);
                        } else {
                            self.buzz(TICK, 0);
                        }
                    }
                    Key::Ok | Key::Run | Key::Back | Key::Escape => self.view = View2::Main,
                    _ => return false,
                }
                true
            }
            View2::Menu(menu, row) => {
                let n = self.menu_items(menu).len();
                match key {
                    Key::Up => self.view = View2::Menu(menu, (row + n - 1) % n),
                    Key::Down => self.view = View2::Menu(menu, (row + 1) % n),
                    Key::Ok | Key::Run => self.pick(menu, row),
                    Key::Back | Key::Escape if menu == Menu::Decoder => {
                        let last = self.menu_items(Menu::Edit).len();
                        let at = self.menu_items(Menu::Edit).iter().position(|i| i.starts_with("Decoder")).unwrap_or(last - 1);
                        self.view = View2::Menu(Menu::Edit, at);
                    }
                    Key::Back | Key::Escape => self.view = View2::Main,
                    _ => return false,
                }
                true
            }
            View2::Dolphin(row) => {
                match key {
                    Key::Up | Key::Down => self.view = View2::Dolphin(1 - row),
                    Key::Ok | Key::Run if row == 0 => {
                        if let Some(k) = Kind::at(self.cursor()) {
                            self.decoders[k as usize] = true;
                        }
                        self.log_closed = false;
                        self.scroll = 0;
                        self.view = View2::Main;
                    }
                    Key::Ok | Key::Run | Key::Back | Key::Escape => {
                        self.dolphin_dismissed = true;
                        self.view = View2::Main;
                    }
                    _ => return false,
                }
                true
            }
            View2::Locate => {
                match key {
                    Key::View => {
                        self.muted = !self.muted;
                        if self.muted {
                            self.beep = None;
                        } else {
                            self.beep = Some(beep::Beep::start());
                        }
                    }
                    Key::Up | Key::Down | Key::Edit | Key::Run => {
                        if let Some(r) = self.radio() {
                            r.step_gain(matches!(key, Key::Up | Key::Run));
                        }
                    }
                    Key::Back | Key::Escape => self.close_locate(),
                    _ => return false,
                }
                true
            }
            View2::Main => {
                let log = self.log_open();
                match key {
                    Key::Back | Key::Escape if log => {
                        self.log_closed = true;
                        true
                    }
                    Key::Up if log => {
                        self.scroll = (self.scroll + draw::LOG_LINE).min(draw::log_max_scroll(&self.logs[self.decoding().unwrap_or(Kind::Ble) as usize].entries));
                        true
                    }
                    Key::Down if log => {
                        self.scroll = (self.scroll - draw::LOG_LINE).max(0);
                        true
                    }
                    Key::Left | Key::Right => {
                        let dir = if key == Key::Left { -1.0 } else { 1.0 };
                        if self.bookmark_mode && !self.ptt {
                            self.jump_bookmark(dir);
                        } else {
                            self.step(key, dir);
                        }
                        true
                    }
                    Key::Up => {
                        if !self.zoom_by(1) {
                            self.buzz(TICK, 0);
                        }
                        true
                    }
                    Key::Down => {
                        if !self.zoom_by(-1) {
                            self.buzz(TICK, 0);
                        }
                        true
                    }
                    Key::Ok => {
                        self.view = View2::Menu(Menu::Edit, 0);
                        true
                    }
                    Key::View => {
                        self.switch_range();
                        true
                    }
                    Key::Edit => {
                        self.switch_preset();
                        true
                    }
                    Key::Run => {
                        self.toggle_bookmark_mode();
                        true
                    }
                    _ => false,
                }
            }
        };
        self.follow();
        used
    }

    fn key_up(&mut self, key: Key, _: &mut Ui) {
        if key == Key::Ptt {
            self.ptt = false;
            self.drag = None;
        }
    }

    fn every(&self) -> Option<Duration> {
        Some(Duration::from_millis(40))
    }

    fn tick(&mut self, _: &mut Ui) {
        self.ticks += 1;
        // The range can narrow while running, when the radio finds the oscillator's rail
        let (b, r) = (self.band(), self.r());
        self.cursor[r] = self.cursor[r].clamp(b.lo, b.hi);
        if let State::Starting(rx) = &self.state {
            match rx.try_recv() {
                Ok(Ok(r)) => {
                    self.state = State::Running(r);
                    self.pad = Some(read_pad());
                    self.buzz = Haptic::open().ok();
                    self.follow();
                }
                Ok(Err(e)) => self.state = State::Failed(e),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.state = State::Failed("The radio did not start".into()),
            }
        }
        self.take_radio();
        self.drain_pad();
        self.follow();
        self.maybe_dolphin();
        // The pill grows while push-to-talk is held
        let dt = self.grown_at.elapsed().as_secs_f32() / 0.12;
        self.grown_at = Instant::now();
        self.grow = if self.ptt { (self.grow + dt).min(1.0) } else { (self.grow - dt).max(0.0) };
        if let View2::Dolphin(_) = self.view {
            let (open, at) = self.talk;
            if at.elapsed() >= Duration::from_millis(TALK_MS[usize::from(open)]) {
                self.talk = (!open, Instant::now());
            }
        }
        if self.view == View2::Locate {
            let r = locate::reading(&self.readings, self.now(), 0);
            if let Some(b) = &self.beep {
                b.set(self.steady.update(r.now).map(locate::beep_level));
            }
        }
    }

    fn close(&mut self) {
        // The radio closed before the chip goes back: powering it off under a reader
        // leaves it stuck. A start still running is waited for, so it cannot take the
        // chip after the app has given it back.
        self.beep = None;
        match std::mem::replace(&mut self.state, State::Failed(String::new())) {
            State::Starting(rx) => drop(rx.recv()),
            State::Running(r) => drop(r),
            _ => {}
        }
        chip::release();
    }
}

/// Take the chip if it is not held yet and start the radio on a thread of its own.
fn start(want: Want) -> Receiver<Result<Radio, String>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let opened = (|| {
            birria::load()?;
            chip::claim()?;
            Radio::start(want)
        })();
        let _ = tx.send(opened);
        flipctl_app::redraw();
    });
    rx
}

/// The touchpad, on a thread of its own that sleeps until the finger moves.
fn read_pad() -> Receiver<Touch> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        use std::os::fd::AsRawFd;
        let Ok(mut pad) = TouchpadSource::open() else { return };
        loop {
            let mut fd = libc::pollfd { fd: pad.fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
            if unsafe { libc::poll(&mut fd, 1, -1) } < 0 {
                continue;
            }
            if fd.revents & (libc::POLLERR | libc::POLLHUP) != 0 {
                return;
            }
            while let Some(t) = pad.poll() {
                if tx.send(t).is_err() {
                    return;
                }
            }
        }
    });
    rx
}

/// Where the bookmarks are kept: the app's own file under the user's config.
fn bookmarks_path() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".config")))?;
    Some(base.join("radio-detector").join("bookmarks"))
}

/// The file's first line once the channels are in it, so they are added once and a
/// channel deleted stays deleted.
const CHANNELS_ADDED: &str = "# channels";

/// One bookmark a line: Hz, a tab, the name. A file from before the channels, or none,
/// gets them, each where nothing is bookmarked within half a megahertz.
fn load_bookmarks() -> Vec<(f64, String)> {
    let text = bookmarks_path().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    let mut out: Vec<(f64, String)> =
        text.lines().filter_map(|l| l.split_once('\t')).filter_map(|(hz, name)| Some((hz.parse().ok()?, flipctl_app::font::ascii(name)))).collect();
    if text.lines().next() != Some(CHANNELS_ADDED) {
        for (hz, name) in band::channel_bookmarks() {
            if !out.iter().any(|(h, _)| (h - hz).abs() < 0.5e6) {
                out.push((hz, name));
            }
        }
        out.sort_by(|a, b| a.0.total_cmp(&b.0));
        save_bookmarks(&out);
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

fn save_bookmarks(list: &[(f64, String)]) {
    let Some(path) = bookmarks_path() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text: String = std::iter::once(format!("{CHANNELS_ADDED}\n")).chain(list.iter().map(|(hz, name)| format!("{hz}\t{name}\n"))).collect();
    if let Err(e) = std::fs::write(&path, text) {
        eprintln!("radio-detector: {}: {e}", path.display());
    }
}

flipctl_app::main!(Detector::new());

#[cfg(test)]
mod tests;
