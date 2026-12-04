//! The receiver: a reader thread that hands BirriaSDR's sample blocks on, and a worker
//! that measures them for whatever the screen wants now.
//!
//! What the screen wants is one of three things, and the worker follows a change at the
//! next block:
//!
//! - The spectrum of the view. A view narrower than 64 MHz is one capture at the
//!   smallest rate that holds it in the inner 80% of its span, which is the part the
//!   chip's filters leave flat, and on one side of the tuned centre where the rate
//!   allows, so the chip's DC notch falls outside it; a wider one is a sweep at 80
//!   Msps, 64 MHz a step, and a row of the waterfall is one sweep. Each step waits out the retune, then keeps the
//!   strongest of a few averaged FFTs per bin, so a burst a few hundred microseconds
//!   long still shows.
//! - Locate: the power in a narrow band around one frequency, fifty times a second.
//!   The gain is held, opens at `LOCATE_GAIN` and is stepped by hand (or by Locate
//!   itself, when `LOCATE_AUTO_GAIN` is on: down near full scale, up again while
//!   quiet). The readings are moved by each step from the gain held, so the figure
//!   means the same at any gain and goes on climbing near the target.
//! - The Bluetooth decoder on one advertising channel.
//! - The Wi-Fi decoder on one 20 MHz channel, at 20 Msps centred on it: the chip's
//!   own channel filter keeps the neighbours out, and OFDM leaves its DC carrier empty.
//!
//! Locate and the decoder put the frequency a quarter of the rate off the tuned centre,
//! away from the chip's DC notch, where moving it to zero costs only signs and swaps.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver, Sender, TrySendError};
use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

use crate::band::{Band, View, COLUMNS};
use crate::birria::{Device, Gain, GainTable, ANTENNA_AUTO, BUSY, UNSUPPORTED};
use crate::ble;
use crate::pin;
use crate::spectrum::Line;
use crate::wifi;

/// What the worker measures.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Want {
    /// The view's spectrum, tuned within `tunable`.
    Spectrum { view: View, tunable: Band },
    /// The power within `bw` around `hz`.
    Locate { hz: f64, bw: f64, tunable: Band },
    /// Bluetooth advertising on channel `ch` at `hz`.
    Ble { ch: u8, hz: f64 },
    /// Wi-Fi beacons on the 20 MHz channel centred at `hz`; `dsss` on 2.4 GHz.
    Wifi { hz: f64, dsss: bool },
}

/// One Locate reading: when, microseconds from the radio's start, the band's power and
/// the noise under it, in dB of full scale at the gain Locate started with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    pub t: u64,
    pub db: f32,
    pub floor: f32,
}

/// What the worker has for the screen, taken by it each tick.
#[derive(Default)]
pub struct Out {
    /// Finished waterfall rows, oldest first.
    pub lines: Vec<Line>,
    /// The sweep under way, for the spectrum line while a row is slow to finish.
    pub partial: Option<Line>,
    pub readings: VecDeque<Reading>,
    pub packets: Vec<ble::Packet>,
    pub beacons: Vec<wifi::Beacon>,
}

pub struct Shared {
    want: Mutex<Option<Want>>,
    pub out: Mutex<Out>,
    rate: AtomicU32,
    quit: AtomicBool,
    pub error: Mutex<Option<String>>,
    started: Instant,
    /// The codes `hold_gain` held, for putting back after Locate changed them.
    held: Mutex<Option<Gain>>,
    gain: Mutex<HeldGain>,
}

/// The gain while held: the band's table, the total when it was held and now, tenths
/// of a dB, and a count of the changes since, for the worker to notice them by.
#[derive(Clone, Copy, Default)]
struct HeldGain {
    table: Option<GainTable>,
    start: i32,
    now: i32,
    changes: u32,
    /// Set by hand: the worker steps it no more.
    manual: bool,
}

impl HeldGain {
    /// Step to the nearest total to `want` the table reaches; whether it moved.
    fn set(&mut self, device: &Device, want: i32) -> Result<bool, String> {
        let Some(table) = self.table else { return Ok(false) };
        device.set_tuner_gain(want).map_err(|e| format!("Gain: {e}"))?;
        let total = device.gain_codes().map(|g| table.total(g)).map_err(|e| format!("Gain: {e}"))?;
        if total == self.now {
            return Ok(false);
        }
        self.now = total;
        self.changes = self.changes.wrapping_add(1);
        Ok(true)
    }
}

impl Shared {
    fn fail(&self, e: String) {
        eprintln!("radio-detector: {e}");
        *self.error.lock().unwrap() = Some(e);
    }

    /// Microseconds since the radio started.
    pub fn now(&self) -> u64 {
        self.started.elapsed().as_micros() as u64
    }
}

/// Rates the chip delivers. Below 10 Msps the library halves 10 on the host.
const RATES: [u32; 8] = [625_000, 1_250_000, 2_500_000, 5_000_000, 10_000_000, 20_000_000, 40_000_000, 80_000_000];
const SWEEP_RATE: u32 = 80_000_000;
/// The part of a capture's span that is flat: the chip's filters and the library's
/// half-bands both roll off past it.
const USABLE: f64 = 0.8;
/// How far a view keeps from the tuned centre when it can: the chip notches DC like a
/// high-pass with its corner near 50 kHz, 1.4 dB down still at 100 kHz.
const DC_CLEAR: f64 = 200e3;
/// Locate and the decoder: 5 Msps, the target a quarter of it off the centre.
const NARROW_RATE: u32 = 5_000_000;
/// The Wi-Fi decoder's: a 20 MHz channel, and a 1 Mbps bit twenty samples long.
const WIFI_RATE: u32 = 20_000_000;
/// Time to let pass after a retune or a restart: the samples queued from before it,
/// the PLL, and the automatic antenna's 40 ms of choosing.
const SETTLE_S: f64 = 0.05;
/// A step's measurement: the mean of `GROUP` FFTs per bin, the strongest of `GROUPS`.
const GROUP: usize = 8;
const GROUPS: usize = 4;
/// A live row this often: the page's own tick, so each frame drawn moves the
/// waterfall on. The prototype's eight a second read as slow on the device.
const ROW_MS: u64 = 40;
/// Locate: a reading per this many samples, 20 ms at 5 Msps, the strongest frame's.
const READING_SAMPLES: usize = 100_000;
/// One press of Locate's gain, tenths of a dB.
const GAIN_STEP: i32 = 30;
/// Locate's own steps, off at the user's request: the gain stays where Locate opened
/// it, and Up and Down move it.
const LOCATE_AUTO_GAIN: bool = false;
/// The gain Locate opens at, tenths of a dB over all codes 0.
const LOCATE_GAIN: i32 = 0;
/// Locate's own steps, tenths of a dB, and how far under the starting gain they go.
const AUTO_STEP: i32 = 60;
const AUTO_RANGE: i32 = 300;
/// Down a step when a sample comes this near full scale; up one, back towards the
/// starting gain, after `QUIET_READINGS` with none over `QUIET`, a step and more under.
const CLIP: f32 = 0.9;
const QUIET: f32 = 0.25;
const QUIET_READINGS: u32 = 50;
const LOCATE_N: usize = 256;
const READINGS_KEPT: usize = 4000;
const IQ_BLOCKS: usize = 16;

struct Block {
    rate: u32,
    iq: Vec<i16>,
}

pub struct Radio {
    pub shared: Arc<Shared>,
    pub device: Arc<Device>,
    threads: Vec<JoinHandle<()>>,
}

impl Radio {
    pub fn start(want: Want) -> Result<Radio, String> {
        if Device::count() <= 0 {
            return Err("The Wi-Fi chip was not found.".into());
        }
        let device = Arc::new(
            Device::open(0).map_err(|e| format!("Could not open the Wi-Fi chip: {e}. Is another SDR app running?"))?,
        );
        device.set_auto_gain().map_err(|e| e.to_string())?;
        learn_limits(&device);
        let shared = Arc::new(Shared {
            want: Mutex::new(Some(want)),
            out: Mutex::new(Out::default()),
            rate: AtomicU32::new(plan_rate(&want)),
            quit: AtomicBool::new(false),
            error: Mutex::new(None),
            started: Instant::now(),
            held: Mutex::new(None),
            gain: Mutex::new(HeldGain::default()),
        });
        let (tx, rx) = bounded::<Block>(IQ_BLOCKS);
        let (pool_tx, pool_rx) = bounded::<Block>(IQ_BLOCKS + 2);
        for _ in 0..IQ_BLOCKS + 2 {
            let _ = pool_tx.send(Block { rate: 0, iq: Vec::with_capacity(2 * 16384) });
        }
        let mut threads = Vec::new();
        {
            let (device, shared, old, pool_tx, pool_rx) = (device.clone(), shared.clone(), rx.clone(), pool_tx.clone(), pool_rx.clone());
            threads.push(
                std::thread::Builder::new()
                    .name("rd-usb".into())
                    .spawn(move || reader(&device, &shared, &tx, &old, &pool_tx, &pool_rx))
                    .unwrap(),
            );
        }
        {
            let (device, shared) = (device.clone(), shared.clone());
            threads.push(
                std::thread::Builder::new()
                    .name("rd-work".into())
                    .spawn(move || {
                        // A fast core, apart from BirriaSDR's USB threads on 6 and 7
                        pin::pin(4);
                        Worker::new(&device, &shared).run(&rx, &pool_tx)
                    })
                    .unwrap(),
            );
        }
        Ok(Radio { shared, device, threads })
    }

    pub fn want(&self, want: Want) {
        *self.shared.want.lock().unwrap() = Some(want);
    }

    /// Manual gain at the codes in force, or the library's AGC again.
    pub fn hold_gain(&self, hold: bool) {
        let r = if hold {
            self.device.gain_codes().and_then(|g: Gain| {
                *self.shared.held.lock().unwrap() = Some(g);
                let table = self.device.gain_table().ok();
                let total = table.map_or(0, |t| t.total(g));
                let mut held = self.shared.gain.lock().unwrap();
                *held = HeldGain { table, start: total, now: total, changes: held.changes.wrapping_add(1), manual: false };
                self.device.set_gain(g)
            })
        } else {
            self.device.set_auto_gain()
        };
        let r = r.map_err(|e| format!("Gain: {e}"));
        // Then down to Locate's own, with the figure still at the gain held
        let r = r.and_then(|()| if hold { self.shared.gain.lock().unwrap().set(&self.device, LOCATE_GAIN).map(|_| ()) } else { Ok(()) });
        if let Err(e) = r {
            self.shared.fail(e);
        }
    }

    /// The held gain, dB over all codes 0; `None` for a band without a table.
    pub fn gain_db(&self) -> Option<f32> {
        let held = *self.shared.gain.lock().unwrap();
        held.table.map(|_| held.now as f32 / 10.0)
    }

    /// The held gain a step up or down, as far as the band's table reaches.
    /// By hand, which ends Locate's own stepping until it is opened again.
    pub fn step_gain(&self, up: bool) {
        let mut held = self.shared.gain.lock().unwrap();
        held.manual = true;
        let want = held.now + if up { GAIN_STEP } else { -GAIN_STEP };
        let r = held.set(&self.device, want);
        drop(held);
        if let Err(e) = r {
            self.shared.fail(e);
        }
    }

    /// Manual gain at the codes last held, as they were before Locate changed them.
    pub fn restore_gain(&self) {
        let held = *self.shared.held.lock().unwrap();
        if let Some(Err(e)) = held.map(|g| self.device.set_gain(g)) {
            self.shared.fail(format!("Gain: {e}"));
        }
    }
}

impl Drop for Radio {
    fn drop(&mut self) {
        self.shared.quit.store(true, Relaxed);
        self.device.cancel();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

/// The rate `want` is measured at.
fn plan_rate(want: &Want) -> u32 {
    match want {
        Want::Spectrum { view, .. } => {
            let span = view.col_hz * COLUMNS as f64;
            let beside = RATES.iter().copied().find(|r| f64::from(*r) * USABLE / 2.0 >= span + DC_CLEAR);
            beside.or_else(|| RATES.iter().copied().find(|r| f64::from(*r) * USABLE >= span)).unwrap_or(SWEEP_RATE)
        }
        Want::Locate { .. } | Want::Ble { .. } => NARROW_RATE,
        Want::Wifi { .. } => WIFI_RATE,
    }
}

/// The centres a spectrum is measured at: one just below a view half the usable span
/// holds, or just above it at the bottom of the band, so its DC notch is outside the
/// view; else one as low as a view the rate holds lets it, so the notch is left of the
/// middle where the cursor is; else steps of the usable span across it, each kept where
/// the chip tunes.
pub fn plan_centres(view: &View, tunable: Band, rate: u32) -> Vec<f64> {
    let usable = f64::from(rate) * USABLE;
    let (lo, hi) = (view.lo().max(tunable.lo), view.hi().min(tunable.hi));
    if usable / 2.0 >= hi - lo + DC_CLEAR {
        if let Some(c) = [lo - DC_CLEAR, hi + DC_CLEAR].into_iter().find(|c| tunable.contains(*c)) {
            return vec![c];
        }
    }
    let steps = (((hi - lo) / usable).ceil() as usize).max(1);
    (0..steps)
        .map(|i| (lo + usable / 2.0 + i as f64 * usable).clamp(tunable.lo, tunable.hi))
        .map(|c| if steps == 1 { (hi - usable / 2.0).clamp(tunable.lo, tunable.hi) } else { c })
        .collect()
}

/// The tuned centre for Locate or the decoder at `hz`: a quarter of the rate below it,
/// or above near the bottom of a band. Returns the centre and the target's offset.
pub fn narrow_centre(hz: f64, tunable: Band) -> (f64, f64) {
    let q = f64::from(NARROW_RATE) / 4.0;
    if tunable.contains(hz - q) {
        (hz - q, q)
    } else {
        (hz + q, -q)
    }
}

/// Take this chip's tuning bands from the library, which narrows the top of 2.4 GHz
/// when it finds the oscillator's rail below it.
fn learn_limits(device: &Device) {
    let bands: Vec<Band> = device.tuning_bands().into_iter().map(|(lo, hi)| Band { lo: lo as f64, hi: hi as f64 }).collect();
    crate::band::set_limits(&bands);
}

/// Stream at the shared rate until told to quit; a cancel without quit restarts at the
/// new rate.
fn reader(device: &Device, shared: &Shared, tx: &Sender<Block>, old: &Receiver<Block>, pool_tx: &Sender<Block>, pool_rx: &Receiver<Block>) {
    if let Err(e) = device.set_antenna(ANTENNA_AUTO) {
        shared.fail(format!("Antenna: {e}"));
    }
    while !shared.quit.load(Relaxed) {
        let rate = shared.rate.load(Relaxed);
        if let Err(e) = device.set_sample_rate(rate) {
            shared.fail(format!("Sample rate {} Msps: {e}", f64::from(rate) / 1e6));
            return;
        }
        let result = device.read(
            |iq| {
                let Ok(mut block) = pool_rx.try_recv() else { return };
                block.rate = rate;
                block.iq.clear();
                block.iq.extend_from_slice(iq);
                // Full: the oldest goes, not this one
                if let Err(TrySendError::Full(block)) = tx.try_send(block) {
                    if let Ok(o) = old.try_recv() {
                        let _ = pool_tx.try_send(o);
                    }
                    if let Err(TrySendError::Full(block)) = tx.try_send(block) {
                        let _ = pool_tx.try_send(block);
                    }
                }
            },
            |_| {},
        );
        if let Err(e) = result {
            if shared.quit.load(Relaxed) {
                return;
            }
            // A centre past the rail: the narrower range moves the view, and the next
            // read starts within it
            if e.code == UNSUPPORTED {
                learn_limits(device);
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            shared.fail(format!("The stream stopped: {e}"));
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

/// One spectrum measurement under way: the centres, the step at, and the row.
struct Scan {
    view: View,
    tunable: Band,
    rate: u32,
    centres: Vec<f64>,
    at: usize,
    line: Line,
    fft: Spectra,
}

/// FFTs of one size with their window, and the running mean and peak per bin.
struct Spectra {
    n: usize,
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    buf: Vec<Complex32>,
    /// Samples into `buf`, frames in the group, groups so far.
    fill: usize,
    frames: usize,
    groups: usize,
    sum: Vec<f32>,
    peak: Vec<f32>,
    scale: f32,
}

impl Spectra {
    fn new(planner: &mut FftPlanner<f32>, n: usize) -> Spectra {
        let window: Vec<f32> = (0..n).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos()).collect();
        let gain: f32 = window.iter().sum();
        Spectra {
            n,
            fft: planner.plan_fft_forward(n),
            window,
            buf: vec![Complex32::new(0.0, 0.0); n],
            fill: 0,
            frames: 0,
            groups: 0,
            sum: vec![0.0; n],
            peak: vec![0.0; n],
            // A tone's power relative to full scale, so a full-scale tone reads 0 dBFS
            scale: 1.0 / (gain * gain * 32768.0 * 32768.0),
        }
    }

    fn reset(&mut self) {
        self.fill = 0;
        self.frames = 0;
        self.groups = 0;
        self.sum.fill(0.0);
        self.peak.fill(0.0);
    }

    fn done(&self) -> bool {
        self.groups >= GROUPS
    }

    /// Take samples until the measurement is done, or all of them while `more`, the
    /// peak going on growing; returns how many were used.
    fn feed(&mut self, iq: &[i16], more: bool) -> usize {
        let mut used = 0;
        for s in iq.chunks_exact(2) {
            if self.done() && !more {
                break;
            }
            self.buf[self.fill] = Complex32::new(f32::from(s[0]), f32::from(s[1])) * self.window[self.fill];
            self.fill += 1;
            used += 1;
            if self.fill == self.n {
                self.fill = 0;
                self.fft.process(&mut self.buf);
                for (acc, x) in self.sum.iter_mut().zip(&self.buf) {
                    *acc += x.norm_sqr();
                }
                self.frames += 1;
                if self.frames == GROUP {
                    for (p, s) in self.peak.iter_mut().zip(&mut self.sum) {
                        *p = p.max(*s / GROUP as f32);
                        *s = 0.0;
                    }
                    self.frames = 0;
                    self.groups += 1;
                }
            }
        }
        used
    }

    /// Bin `k`'s power, relative to full scale. The bins next to DC are put back from
    /// their neighbours: the chip notches DC, which would read as a hole.
    fn power(&self, k: usize) -> f32 {
        let n = self.n as isize;
        let at = |d: isize| self.peak[d.rem_euclid(n) as usize];
        let d = if k as isize >= n / 2 { k as isize - n } else { k as isize };
        let p = if d.abs() <= 1 { 0.5 * (at(-2) + at(2)) } else { self.peak[k] };
        p * self.scale
    }

    /// Bin `k`'s offset from the centre, as a fraction of the rate.
    fn offset(&self, k: usize) -> f64 {
        let k = if k >= self.n / 2 { k as isize - self.n as isize } else { k as isize };
        k as f64 / self.n as f64
    }
}

/// The FFT size for columns `col_hz` wide at `rate`: two bins or more to a column.
fn fft_size(rate: u32, col_hz: f64) -> usize {
    (2.0 * f64::from(rate) / col_hz).ceil().max(1.0) as usize
}

struct Worker<'a> {
    device: &'a Device,
    shared: &'a Shared,
    planner: FftPlanner<f32>,
    current: Option<Want>,
    scan: Option<Scan>,
    /// Samples still to let pass after a retune or restart.
    settle: usize,
    locate: Option<Locate>,
    ble: Option<(ble::Demod, u32)>,
    wifi: Option<wifi::Demod>,
    last_row: Instant,
}

/// Locate's measurement: FFTs of `LOCATE_N`, the band's bins summed in each, the
/// strongest frame of a reading kept, and the noise beside it.
struct Locate {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    buf: Vec<Complex32>,
    fill: usize,
    bins: Vec<usize>,
    samples: usize,
    best: f32,
    /// Sets of as many bins as the band's, outside it and away from DC, and the
    /// strongest frame of each: the noise measured as the band is.
    groups: Vec<Vec<usize>>,
    group_best: Vec<f32>,
    /// Every frame's power in the band this reading: their median is the noise under
    /// a signal that comes in bursts and covers the sets beside the band too, as a
    /// Wi-Fi channel wider than the capture does.
    frames: Vec<f32>,
    /// The reading's strongest sample, and that of the last finished one.
    peak: i16,
    last_peak: i16,
    /// Readings in a row with every sample under `QUIET` of full scale.
    quiet: u32,
    scale: f32,
    /// What the readings are moved by for the gain, dB, and the gain change seen last.
    up: f32,
    changes: u32,
}

impl Locate {
    fn new(planner: &mut FftPlanner<f32>, offset: f64, bw: f64) -> Locate {
        let n = LOCATE_N;
        let window: Vec<f32> = (0..n).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos()).collect();
        let energy: f32 = window.iter().map(|w| w * w).sum();
        let bin_hz = f64::from(NARROW_RATE) / n as f64;
        let half = ((bw / 2.0) / bin_hz).round().max(1.0) as isize;
        let mid = (offset / bin_hz).round() as isize;
        let bins: Vec<usize> = (mid - half..=mid + half).map(|k| k.rem_euclid(n as isize) as usize).collect();
        // Clear of the band and of DC by a few bins, in neighbouring runs, so a signal
        // beside the band falls in as few sets as it can
        let gap = |a: usize, b: usize| (a as isize - b as isize).rem_euclid(n as isize).min((b as isize - a as isize).rem_euclid(n as isize));
        let clear: Vec<usize> = (0..n).filter(|k| gap(*k, 0) > 3 && bins.iter().all(|b| gap(*k, *b) > 3)).collect();
        let groups: Vec<Vec<usize>> = clear.chunks_exact(bins.len()).map(<[usize]>::to_vec).collect();
        Locate {
            fft: planner.plan_fft_forward(n),
            window,
            buf: vec![Complex32::new(0.0, 0.0); n],
            fill: 0,
            bins,
            samples: 0,
            best: 0.0,
            group_best: vec![0.0; groups.len()],
            frames: Vec::with_capacity(READING_SAMPLES / n + 1),
            peak: 0,
            last_peak: 0,
            quiet: 0,
            groups,
            scale: 1.0 / (energy * n as f32 * 32768.0 * 32768.0),
            up: 0.0,
            changes: 0,
        }
    }

    /// Start the reading under way again, as after a gain change.
    fn restart(&mut self) {
        self.fill = 0;
        self.samples = 0;
        self.best = 0.0;
        self.group_best.fill(0.0);
        self.frames.clear();
        self.peak = 0;
        self.quiet = 0;
    }

    /// Take samples; a reading when one is due.
    fn feed(&mut self, iq: &[i16], now: impl Fn() -> u64) -> Option<Reading> {
        let mut reading = None;
        for s in iq.chunks_exact(2) {
            self.peak = self.peak.max(s[0].saturating_abs()).max(s[1].saturating_abs());
            self.buf[self.fill] = Complex32::new(f32::from(s[0]), f32::from(s[1])) * self.window[self.fill];
            self.fill += 1;
            self.samples += 1;
            if self.fill == LOCATE_N {
                self.fill = 0;
                self.fft.process(&mut self.buf);
                let band: f32 = self.bins.iter().map(|k| self.buf[*k].norm_sqr()).sum();
                self.best = self.best.max(band * self.scale);
                self.frames.push(band * self.scale);
                // The noise taken the same way: the strongest frame of each stretch.
                // Against the median bin instead, the strongest of a reading's frames of
                // noise alone stood out as heard
                for (g, b) in self.groups.iter().zip(&mut self.group_best) {
                    let p: f32 = g.iter().map(|k| self.buf[*k].norm_sqr()).sum();
                    *b = b.max(p * self.scale);
                }
            }
            if self.samples >= READING_SAMPLES {
                // The middle stretch, so a signal in one or two of them does not count
                let mut noise = self.group_best.clone();
                noise.sort_by(f32::total_cmp);
                let beside = noise.get(noise.len() / 2).copied().unwrap_or(0.0);
                // Whichever is lower: the band's own median for bursts that cover the
                // capture, the sets beside it for a signal that never stops
                self.frames.sort_by(f32::total_cmp);
                let under = self.frames.get(self.frames.len() / 2).copied().unwrap_or(beside);
                let floor = beside.min(under);
                let up = self.up;
                reading = Some(Reading { t: now(), db: db(self.best) + up, floor: db(floor) + up });
                self.samples = 0;
                self.best = 0.0;
                self.group_best.fill(0.0);
                self.frames.clear();
                self.last_peak = std::mem::take(&mut self.peak);
            }
        }
        reading
    }
}

fn db(p: f32) -> f32 {
    10.0 * p.max(1e-14).log10()
}

impl<'a> Worker<'a> {
    fn new(device: &'a Device, shared: &'a Shared) -> Self {
        Worker { device, shared, planner: FftPlanner::new(), current: None, scan: None, settle: 0, locate: None, ble: None, wifi: None, last_row: Instant::now() }
    }

    fn run(mut self, rx: &Receiver<Block>, pool: &Sender<Block>) {
        while !self.shared.quit.load(Relaxed) {
            let want = *self.shared.want.lock().unwrap();
            if want != self.current {
                if let Some(w) = want {
                    self.follow(w, rx, pool);
                }
            }
            let block = match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(b) => b,
                Err(_) => continue,
            };
            if block.rate == self.shared.rate.load(Relaxed) {
                self.take(&block.iq);
            }
            let _ = pool.try_send(block);
        }
    }

    /// Retune, waiting out the device's BUSY while a stream starts. What arrives in the
    /// settle time after it is let pass.
    fn retune(&mut self, hz: f64) {
        for _ in 0..150 {
            match self.device.set_center_freq(hz as u64) {
                Err(e) if e.code == BUSY => std::thread::sleep(Duration::from_millis(20)),
                // Past the rail: the library rolled back and narrowed the band, and the
                // screen follows the narrower one
                Err(e) if e.code == UNSUPPORTED => return learn_limits(self.device),
                Err(e) => return self.shared.fail(format!("Tuning to {:.1} MHz: {e}", hz / 1e6)),
                Ok(()) => {
                    self.settle = (SETTLE_S * f64::from(self.shared.rate.load(Relaxed))) as usize;
                    return;
                }
            }
        }
        self.shared.fail(format!("Tuning to {:.1} MHz: the device stayed busy", hz / 1e6));
    }

    fn set_rate(&mut self, rate: u32) {
        if self.shared.rate.swap(rate, Relaxed) != rate {
            self.device.cancel();
            self.settle = (SETTLE_S * f64::from(rate)) as usize;
        }
    }

    fn follow(&mut self, want: Want, rx: &Receiver<Block>, pool: &Sender<Block>) {
        let before = self.current.replace(want);
        // What is queued was measured for what came before
        while let Ok(b) = rx.try_recv() {
            let _ = pool.try_send(b);
        }
        let rate = plan_rate(&want);
        self.set_rate(rate);
        match want {
            Want::Spectrum { view, tunable } => {
                self.locate = None;
                self.ble = None;
                self.wifi = None;
                // The same grid moved along: the sweep goes on, its next steps from the
                // new view. Anything else starts again.
                if let Some(scan) = self.scan.as_mut().filter(|s| s.view.col_hz == view.col_hz && s.rate == rate && s.tunable == tunable) {
                    scan.view = view;
                    let centres = plan_centres(&view, tunable, rate);
                    if centres.len() == 1 && scan.centres.len() == 1 {
                        if (centres[0] - scan.centres[0]).abs() >= 1.0 {
                            scan.centres = centres;
                            let c = scan.centres[0];
                            self.retune(c);
                        }
                    } else {
                        scan.centres = centres;
                    }
                    return;
                }
                let n = fft_size(rate, view.col_hz).next_power_of_two().clamp(256, 4096);
                let centres = plan_centres(&view, tunable, rate);
                let first = centres[0];
                self.scan = Some(Scan { view, tunable, rate, centres, at: 0, line: Line::empty(&view), fft: Spectra::new(&mut self.planner, n) });
                self.retune(first);
            }
            Want::Locate { hz, bw, tunable } => {
                self.scan = None;
                self.ble = None;
                self.wifi = None;
                if matches!(before, Some(Want::Locate { hz: h, bw: b, .. }) if h == hz && b == bw) {
                    return;
                }
                let (centre, offset) = narrow_centre(hz, tunable);
                self.locate = Some(Locate::new(&mut self.planner, offset, bw));
                self.retune(centre);
            }
            Want::Ble { ch, hz } => {
                self.scan = None;
                self.locate = None;
                self.wifi = None;
                let (centre, offset) = narrow_centre(hz, crate::band::Range::Low.tunable());
                self.ble = Some((ble::Demod::new(ch, offset > 0.0), 0));
                self.retune(centre);
            }
            Want::Wifi { hz, dsss } => {
                self.scan = None;
                self.locate = None;
                self.ble = None;
                self.wifi = Some(wifi::Demod::new(dsss));
                self.retune(hz);
            }
        }
    }

    fn take(&mut self, iq: &[i16]) {
        let mut iq = iq;
        if self.settle > 0 {
            let skip = self.settle.min(iq.len() / 2);
            self.settle -= skip;
            iq = &iq[2 * skip..];
            if iq.is_empty() {
                return;
            }
        }
        if self.scan.is_some() {
            self.take_scan(iq);
        } else if self.locate.is_some() {
            self.take_locate(iq);
        } else if let Some((demod, _)) = self.ble.as_mut() {
            let found = demod.feed(iq);
            if !found.is_empty() {
                self.shared.out.lock().unwrap().packets.extend(found);
            }
        } else if let Some(demod) = self.wifi.as_mut() {
            let found = demod.feed(iq);
            if !found.is_empty() {
                self.shared.out.lock().unwrap().beacons.extend(found);
            }
        }
    }

    fn take_scan(&mut self, iq: &[i16]) {
        let scan = self.scan.as_mut().unwrap();
        // A live row measures all of its time, so a burst between rows still shows,
        // and goes out when its time is up; a sweep's step takes `GROUPS` and moves on
        let live = scan.centres.len() == 1;
        scan.fft.feed(iq, live);
        let due = self.last_row.elapsed() >= Duration::from_millis(ROW_MS);
        if !scan.fft.done() || (live && !due) {
            return;
        }
        // Into the row's columns: each takes the strongest of its bins in the flat part
        let centre = scan.centres[scan.at.min(scan.centres.len() - 1)];
        let (rate, n) = (f64::from(scan.rate), scan.fft.n);
        for k in 0..n {
            let off = scan.fft.offset(k);
            if off.abs() > USABLE / 2.0 {
                continue;
            }
            let hz = centre + off * rate;
            let col = (hz / scan.line.col_hz).floor() as i64 - scan.line.first;
            if let Some(v) = usize::try_from(col).ok().and_then(|c| scan.line.db.get_mut(c)) {
                let db = db(scan.fft.power(k));
                *v = if v.is_nan() { db } else { v.max(db) };
            }
        }
        scan.fft.reset();
        scan.at += 1;
        let finished = scan.at >= scan.centres.len();
        let mut out = self.shared.out.lock().unwrap();
        if finished {
            let line = std::mem::replace(&mut scan.line, Line::empty(&scan.view));
            out.lines.push(line);
            out.partial = None;
            scan.at = 0;
            self.last_row = Instant::now();
        } else {
            out.partial = Some(scan.line.clone());
        }
        drop(out);
        if scan.centres.len() > 1 {
            let next = scan.centres[scan.at];
            self.retune(next);
        }
    }

    fn take_locate(&mut self, iq: &[i16]) {
        let shared = self.shared;
        let locate = self.locate.as_mut().unwrap();
        let held = *shared.gain.lock().unwrap();
        if held.changes != locate.changes {
            locate.changes = held.changes;
            locate.up = (held.start - held.now) as f32 / 10.0;
            // What is queued and the transition were at the old gain
            locate.restart();
            self.settle = (SETTLE_S * f64::from(NARROW_RATE)) as usize;
            return;
        }
        let Some(r) = locate.feed(iq, || shared.now()) else { return };
        // Its own steps: down near full scale, back up towards the start while quiet
        let peak = f32::from(locate.last_peak) / 32768.0;
        locate.quiet = if peak < QUIET { locate.quiet + 1 } else { 0 };
        let want = if peak >= CLIP && held.now > held.start - AUTO_RANGE {
            Some((held.now - AUTO_STEP).max(held.start - AUTO_RANGE))
        } else if locate.quiet >= QUIET_READINGS && held.now < held.start {
            Some((held.now + AUTO_STEP).min(held.start))
        } else {
            None
        };
        if let (Some(want), false, true) = (want, held.manual, LOCATE_AUTO_GAIN) {
            locate.quiet = 0;
            let mut g = shared.gain.lock().unwrap();
            if let Err(e) = g.set(self.device, want) {
                drop(g);
                shared.fail(e);
            }
        }
        let mut out = shared.out.lock().unwrap();
        out.readings.push_back(r);
        while out.readings.len() > READINGS_KEPT {
            out.readings.pop_front();
        }
        drop(out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::band::{Preset, Range};

    #[test]
    fn a_narrow_view_is_one_capture_a_wide_one_a_sweep() {
        let band = Range::Low.band(Preset::WiFi);
        let tunable = Range::Low.tunable();
        // 20 MHz on one side of the centre takes 80 Msps; the notch is below the view
        let v = View::new(band, 20e6, 2440e6);
        let w = Want::Spectrum { view: v, tunable };
        assert_eq!(plan_rate(&w), 80_000_000);
        assert_eq!(plan_centres(&v, tunable, 80_000_000), vec![v.lo() - DC_CLEAR]);
        // At the bottom of the band it goes above
        let t = Range::Low.tunable();
        let v = View::new(t, 20e6, t.lo);
        assert_eq!(plan_centres(&v, t, 80_000_000), vec![v.hi() + DC_CLEAR]);
        let v = View::new(band, 1e6, 2440e6);
        assert_eq!(plan_rate(&Want::Spectrum { view: v, tunable }), 5_000_000);
        // 50 MHz holds the notch, as far left as the span allows: 18 MHz in
        let v = View::new(band, 50e6, 2440e6);
        assert_eq!(plan_rate(&Want::Spectrum { view: v, tunable }), 80_000_000);
        assert_eq!(plan_centres(&v, tunable, 80_000_000), vec![v.hi() - 32e6]);
        let v = View::new(band, 100e6, 2440e6);
        assert_eq!(plan_rate(&Want::Spectrum { view: v, tunable }), SWEEP_RATE);
        let c = plan_centres(&v, tunable, SWEEP_RATE);
        assert_eq!(c.len(), 2);
        // The steps cover the view
        assert!(c[0] - 32e6 <= v.lo() + 1.0 && c[1] + 32e6 >= v.hi() - 1.0, "{c:?}");
        // The whole 5 GHz range
        let high = Range::High.tunable();
        let v = View::new(high, high.width(), 5800e6);
        let c = plan_centres(&v, high, SWEEP_RATE);
        assert_eq!(c.len(), 43);
        assert!(c.iter().all(|h| high.contains(*h)));
    }

    #[test]
    fn narrow_measurements_sit_off_the_centre() {
        let t = Range::Low.tunable();
        assert_eq!(narrow_centre(2402e6, t), (2400.75e6, 1.25e6));
        assert_eq!(narrow_centre(2156.5e6, t), (2157.75e6, -1.25e6));
    }

    #[test]
    fn a_tone_lands_in_its_column() {
        // A tone 3 MHz above the centre of a 20 MHz view at 40 Msps
        let band = Range::Low.band(Preset::WiFi);
        let view = View::new(band, 20e6, 2440e6);
        let rate = 40_000_000u32;
        let mut planner = FftPlanner::new();
        let n = fft_size(rate, view.col_hz).next_power_of_two().clamp(256, 4096);
        let mut s = Spectra::new(&mut planner, n);
        let iq: Vec<i16> = (0..n * GROUP * GROUPS)
            .flat_map(|i| {
                let ph = std::f64::consts::TAU * 3e6 * i as f64 / f64::from(rate);
                [(8000.0 * ph.cos()) as i16, (8000.0 * ph.sin()) as i16]
            })
            .collect();
        s.feed(&iq, false);
        assert!(s.done());
        let best = (0..n).max_by(|a, b| s.power(*a).total_cmp(&s.power(*b))).unwrap();
        let hz = 2440e6 + s.offset(best) * f64::from(rate);
        assert!((hz - 2443e6).abs() < 2.0 * f64::from(rate) / n as f64, "{hz}");
        // A quarter of full scale: -12 dBFS
        let db = 10.0 * s.power(best).log10();
        assert!((db + 12.0).abs() < 1.5, "{db}");
    }

    /// Noise of `rms` per component, and a tone `tone` of full scale at `hz`.
    fn capture(rms: f32, tone: f32, hz: f64, n: usize) -> Vec<i16> {
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut normal = || {
            // Box-Muller from a xorshift
            let mut u = || {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                ((x >> 11) as f32 + 0.5) / (1u64 << 53) as f32
            };
            let (a, b) = (u(), u());
            (-2.0 * a.ln()).sqrt() * (std::f32::consts::TAU * b).cos()
        };
        let w = std::f64::consts::TAU * hz / f64::from(NARROW_RATE);
        (0..n)
            .flat_map(|i| {
                let p = w * i as f64;
                let a = tone * 32768.0;
                [(a * p.cos() as f32 + rms * normal()) as i16, (a * p.sin() as f32 + rms * normal()) as i16]
            })
            .collect()
    }

    #[test]
    fn noise_alone_is_not_heard() {
        let mut planner = FftPlanner::new();
        let offset = f64::from(NARROW_RATE) / 4.0;
        let mut heard = |iq: &[i16]| {
            let mut l = Locate::new(&mut planner, offset, 1e6);
            let r: Vec<Reading> = iq.chunks(32768).filter_map(|c| l.feed(c, || 0)).collect();
            assert!(r.len() >= 10);
            r.iter().filter(|r| r.db >= r.floor + crate::locate::HEARD_DB).count() as f32 / r.len() as f32
        };
        assert_eq!(heard(&capture(300.0, 0.0, 0.0, 20 * READING_SAMPLES)), 0.0);
        // A tone level with the noise of the whole capture is 7 dB over the band's
        assert_eq!(heard(&capture(300.0, 0.013, offset + 2e5, 20 * READING_SAMPLES)), 1.0);
        // Frames of a Wi-Fi channel wider than the capture: 40 us bursts 20 dB up every
        // 10 ms, over the band and everything beside it alike
        let mut iq = capture(300.0, 0.0, 0.0, 20 * READING_SAMPLES);
        let burst = capture(3000.0, 0.0, 0.0, 200);
        for start in (0..20 * READING_SAMPLES).step_by(50_000) {
            iq[2 * start..2 * start + 400].copy_from_slice(&burst);
        }
        assert!(heard(&iq) >= 0.9);
    }
}
