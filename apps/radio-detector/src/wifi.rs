//! The Wi-Fi decoder: beacons on one 20 MHz channel, from 20 Msps samples centred on
//! it, in either of the two forms beacons take.
//!
//! - 802.11b DSSS at 1 Mbps, long preamble (Std 802.11 clause 16): eleven Barker chips
//!   a microsecond, which at 20 Msps is twenty samples a bit exactly. The chips are
//!   correlated from prefix sums (only the chip edges count), each of the twenty sample
//!   phases differentially decoded and descrambled (x^7 + x^4 + 1, self-synchronizing),
//!   and searched for the start-of-frame delimiter; the header then gives the length.
//! - OFDM, the legacy rates of 6 to 54 Mbps (clause 17): the short training field
//!   found by its 16-sample repetition, the frequency error from it and the long
//!   training field, the channel from the long one, then SIGNAL and DATA symbol by
//!   symbol: equalized, the pilots' phase taken out, demapped soft, deinterleaved,
//!   depunctured, through one Viterbi decoder (K = 7, 133 and 171 octal), descrambled.
//!
//! Either way a frame counts only when its FCS holds, so a beacon shown was really
//! sent. Only beacons and probe responses are parsed: the network's name, its BSSID,
//! the channel it says it is on, and whether it is open.

use std::f32::consts::PI;
use std::sync::Arc;

use rustfft::num_complex::{Complex32, Complex64};
use rustfft::{Fft, FftPlanner};

#[derive(Clone, Debug, PartialEq)]
pub struct Beacon {
    pub bssid: [u8; 6],
    pub ssid: String,
    pub channel: Option<u8>,
    pub secured: bool,
    /// The rate it was sent at, Mbps.
    pub mbps: u8,
    /// Its power, dBFS.
    pub db: f32,
}

impl Beacon {
    pub fn bssid_text(&self) -> String {
        self.bssid.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
    }
}

/// Samples kept: a 1600-byte frame at 1 Mbps and its preamble.
const KEEP: usize = 280_000;
/// Frames longer than this are not beacons and are not waited for.
const MAX_LEN: usize = 1600;

// ---- Shared pieces ----

/// The scrambler, x^7 + x^4 + 1: the next bit of the sequence from `state`.
fn scramble_bit(state: &mut u8) -> u8 {
    let b = ((*state >> 6) ^ (*state >> 3)) & 1;
    *state = ((*state << 1) | b) & 0x7f;
    b
}

/// The FCS: CRC-32, reflected, as Ethernet's.
pub fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xffff_ffffu32;
    for b in data {
        c ^= u32::from(*b);
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xedb8_8320 } else { c >> 1 };
        }
    }
    !c
}

/// An MPDU with its FCS: the frame when the FCS holds.
fn checked(mpdu: &[u8]) -> Option<&[u8]> {
    let (body, fcs) = mpdu.split_at(mpdu.len().checked_sub(4)?);
    (crc32(body) == u32::from_le_bytes(fcs.try_into().ok()?)).then_some(body)
}

/// A beacon or probe response: who, what it is called, and how it is reached.
pub fn parse(frame: &[u8], mbps: u8, db: f32) -> Option<Beacon> {
    let fc = u16::from_le_bytes([*frame.first()?, *frame.get(1)?]);
    let (kind, sub) = ((fc >> 2) & 3, (fc >> 4) & 0xf);
    if kind != 0 || !(sub == 8 || sub == 5) {
        return None;
    }
    let bssid: [u8; 6] = frame.get(16..22)?.try_into().ok()?;
    let cap = u16::from_le_bytes([*frame.get(34)?, *frame.get(35)?]);
    let (mut ssid, mut channel) = (String::new(), None);
    let mut ies = frame.get(36..)?;
    while ies.len() >= 2 {
        let (id, len) = (ies[0], usize::from(ies[1]));
        let Some(data) = ies.get(2..2 + len) else { break };
        match id {
            0 if data.iter().any(|b| *b != 0) => ssid = flipctl_app::font::ascii(&String::from_utf8_lossy(data)),
            3 if len == 1 => channel = Some(data[0]),
            _ => {}
        }
        ies = &ies[2 + len..];
    }
    Some(Beacon { bssid, ssid, channel, secured: cap & 0x0010 != 0, mbps, db })
}

fn power_db(x: &[Complex32]) -> f32 {
    let p = x.iter().map(|v| v.norm_sqr()).sum::<f32>() / x.len().max(1) as f32;
    10.0 * (p / (32768.0 * 32768.0)).max(1e-14).log10()
}

// ---- DSSS ----

const BARKER: [f64; 11] = [1.0, -1.0, 1.0, 1.0, -1.0, 1.0, 1.0, 1.0, -1.0, -1.0, -1.0];
/// A bit's samples at 20 Msps.
const SPB: usize = 20;
/// The start-of-frame delimiter, 0xF3A0, sent least significant bit first.
const SFD: u16 = 0xF3A0;

/// The Barker correlation as weights on the prefix sum: chip `c` spans samples
/// `round(c * 20 / 11)` to the next chip's, and only where two chips differ does a
/// boundary count.
fn barker_taps() -> Vec<(usize, f64)> {
    let edge = |c: usize| ((c * SPB) as f64 / 11.0).round() as usize;
    (0..=11)
        .map(|c| {
            let before = if c > 0 { BARKER[c - 1] } else { 0.0 };
            let after = if c < 11 { BARKER[c] } else { 0.0 };
            (edge(c), before - after)
        })
        .filter(|(_, w)| *w != 0.0)
        .collect()
}

// ---- OFDM ----

/// The long training field, subcarriers -26 to 26.
const LTF: [i8; 53] = [
    1, 1, -1, -1, 1, 1, -1, 1, -1, 1, 1, 1, 1, 1, 1, -1, -1, 1, 1, -1, 1, -1, 1, 1, 1, 1, 0, 1, -1, -1, 1, 1, -1, 1, -1, 1, -1, -1,
    -1, -1, -1, 1, 1, -1, -1, 1, -1, 1, -1, 1, 1, 1, 1,
];
const PILOTS: [(i32, f32); 4] = [(-21, 1.0), (-7, 1.0), (7, 1.0), (21, -1.0)];

/// Subcarrier `k` as an FFT bin.
fn bin(k: i32) -> usize {
    k.rem_euclid(64) as usize
}

/// The 48 data subcarriers in order.
fn data_carriers() -> Vec<i32> {
    (-26..=26).filter(|k| *k != 0 && !PILOTS.iter().any(|(p, _)| p == k)).collect()
}

/// The pilots' polarity, the scrambler's sequence from all ones.
fn polarity() -> [f32; 127] {
    let mut s = 0x7f;
    let mut p = [0f32; 127];
    for v in &mut p {
        *v = if scramble_bit(&mut s) == 0 { 1.0 } else { -1.0 };
    }
    p
}

/// A legacy rate: Mbps, bits per subcarrier, coding (numerator, denominator), data
/// bits a symbol; from SIGNAL's four rate bits, R1 first.
fn rate(bits: [u8; 4]) -> Option<(u8, usize, (usize, usize), usize)> {
    Some(match bits {
        [1, 1, 0, 1] => (6, 1, (1, 2), 24),
        [1, 1, 1, 1] => (9, 1, (3, 4), 36),
        [0, 1, 0, 1] => (12, 2, (1, 2), 48),
        [0, 1, 1, 1] => (18, 2, (3, 4), 72),
        [1, 0, 0, 1] => (24, 4, (1, 2), 96),
        [1, 0, 1, 1] => (36, 4, (3, 4), 144),
        [0, 0, 0, 1] => (48, 6, (2, 3), 192),
        [0, 0, 1, 1] => (54, 6, (3, 4), 216),
        _ => return None,
    })
}

/// Where coded bit `k` of a symbol goes after interleaving.
fn interleave(k: usize, ncbps: usize, nbpsc: usize) -> usize {
    let s = (nbpsc / 2).max(1);
    let i = (ncbps / 16) * (k % 16) + k / 16;
    s * (i / s) + (i + ncbps - (16 * i / ncbps)) % s
}

/// Which coded bits a puncturing pattern keeps, as (A, B) per input bit over its period.
fn puncture(code: (usize, usize)) -> &'static [(bool, bool)] {
    match code {
        (2, 3) => &[(true, true), (true, false)],
        (3, 4) => &[(true, true), (true, false), (false, true)],
        _ => &[(true, true)],
    }
}

fn parity(x: u32) -> u8 {
    (x.count_ones() & 1) as u8
}

/// The encoder's outputs (A, B) for state `s` (the last six bits, newest at bit 5) and
/// input `u`, and the next state.
fn trellis(s: usize, u: usize) -> (u8, u8, usize) {
    let reg = ((u << 6) | s) as u32;
    (parity(reg & 0o133), parity(reg & 0o171), (reg >> 1) as usize)
}

/// Soft Viterbi: pairs of LLRs (positive for 1) in, the bits out, from state 0 and
/// traced back from the best state at the end: after the tail a frame's pad bits leave
/// the encoder anywhere.
fn viterbi(llr: &[(f32, f32)]) -> Vec<u8> {
    let mut metric = [f32::NEG_INFINITY; 64];
    metric[0] = 0.0;
    let mut from: Vec<[u8; 64]> = Vec::with_capacity(llr.len());
    for (la, lb) in llr {
        let mut next = [f32::NEG_INFINITY; 64];
        let mut came = [0u8; 64];
        for s in 0..64 {
            if metric[s] == f32::NEG_INFINITY {
                continue;
            }
            for u in 0..2 {
                let (a, b, ns) = trellis(s, u);
                let m = metric[s] + if a == 1 { *la } else { -la } + if b == 1 { *lb } else { -lb };
                if m > next[ns] {
                    next[ns] = m;
                    came[ns] = s as u8;
                }
            }
        }
        metric = next;
        from.push(came);
    }
    let mut s = (0..64).max_by(|a, b| metric[*a].total_cmp(&metric[*b])).unwrap_or(0);
    let mut out = vec![0u8; llr.len()];
    for t in (0..llr.len()).rev() {
        // The input that led into s is its newest bit
        out[t] = ((s >> 5) & 1) as u8;
        s = from[t][s] as usize;
    }
    out
}

/// Soft bits of one subcarrier's value, positive for 1, `nbpsc` of them.
fn demap(z: Complex32, nbpsc: usize, out: &mut Vec<f32>) {
    match nbpsc {
        1 => out.push(z.re),
        2 => {
            let s = std::f32::consts::SQRT_2;
            out.extend([z.re * s, z.im * s]);
        }
        4 => {
            let s = 10f32.sqrt();
            for v in [z.re * s, z.im * s] {
                out.extend([v, 2.0 - v.abs()]);
            }
        }
        _ => {
            let s = 42f32.sqrt();
            for v in [z.re * s, z.im * s] {
                out.extend([v, 4.0 - v.abs(), 2.0 - (v.abs() - 4.0).abs()]);
            }
        }
    }
}

/// What a candidate frame came to.
enum Decoded {
    Wait,
    Bad,
    Good(Beacon, u64),
}

pub struct Demod {
    dsss: bool,
    /// The samples, and their prefix sums, from sample index `base` on.
    x: Vec<Complex32>,
    pre: Vec<Complex64>,
    base: u64,
    /// Samples searched so far, by either search.
    searched: u64,
    // OFDM search: the running autocorrelation at lag 16 over 48 samples and its power
    ac: Complex64,
    pw: f64,
    plateau: usize,
    ofdm_quiet: u64,
    // DSSS search, per sample phase: the last correlation, descrambler and SFD registers
    taps: Vec<(usize, f64)>,
    last: [Complex32; SPB],
    scr: [u8; SPB],
    sfd: [u16; SPB],
    dsss_quiet: u64,
    pending: Vec<Cand>,
    fft: Arc<dyn Fft<f32>>,
    ltf_time: Vec<Complex32>,
    carriers: Vec<i32>,
    polarity: [f32; 127],
    /// The noise power per sample, for the search's threshold.
    noise: f64,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Cand {
    /// The short training field began about here.
    Ofdm(u64),
    /// The SFD's last bit ended at this sample.
    Dsss(u64),
}

impl Demod {
    /// `dsss`: search for 802.11b too, which only 2.4 GHz carries.
    pub fn new(dsss: bool) -> Demod {
        let mut planner = FftPlanner::new();
        let fft = planner.plan_fft_forward(64);
        let ifft = planner.plan_fft_inverse(64);
        let mut ltf = vec![Complex32::new(0.0, 0.0); 64];
        for (i, v) in LTF.iter().enumerate() {
            ltf[bin(i as i32 - 26)] = Complex32::new(f32::from(*v), 0.0);
        }
        ifft.process(&mut ltf);
        Demod {
            dsss,
            x: Vec::new(),
            pre: vec![Complex64::new(0.0, 0.0)],
            base: 0,
            searched: 0,
            ac: Complex64::new(0.0, 0.0),
            pw: 0.0,
            plateau: 0,
            ofdm_quiet: 0,
            taps: barker_taps(),
            last: [Complex32::new(0.0, 0.0); SPB],
            scr: [0; SPB],
            sfd: [0; SPB],
            dsss_quiet: 0,
            pending: Vec::new(),
            fft,
            ltf_time: ltf,
            carriers: data_carriers(),
            polarity: polarity(),
            noise: 0.0,
        }
    }

    fn at(&self, n: u64) -> Option<Complex32> {
        n.checked_sub(self.base).and_then(|i| self.x.get(i as usize)).copied()
    }

    fn end(&self) -> u64 {
        self.base + self.x.len() as u64
    }

    /// Interleaved I,Q samples in; the beacons they completed out.
    pub fn feed(&mut self, iq: &[i16]) -> Vec<Beacon> {
        for s in iq.chunks_exact(2) {
            let v = Complex32::new(f32::from(s[0]), f32::from(s[1]));
            let last = *self.pre.last().unwrap();
            self.pre.push(last + Complex64::new(f64::from(v.re), f64::from(v.im)));
            self.x.push(v);
        }
        self.search();
        let mut found = Vec::new();
        let mut still = Vec::new();
        for c in std::mem::take(&mut self.pending) {
            let d = match c {
                Cand::Ofdm(at) => self.decode_ofdm(at),
                Cand::Dsss(at) => self.decode_dsss(at),
            };
            match d {
                Decoded::Wait => still.push(c),
                Decoded::Bad => {}
                Decoded::Good(b, end) => {
                    match c {
                        Cand::Ofdm(_) => self.ofdm_quiet = self.ofdm_quiet.max(end),
                        Cand::Dsss(_) => self.dsss_quiet = self.dsss_quiet.max(end),
                    }
                    found.push(b);
                }
            }
        }
        self.pending = still;
        // Keep what a pending frame or the search may still need
        let keep = self.pending.iter().map(|c| match c {
            Cand::Ofdm(a) | Cand::Dsss(a) => a.saturating_sub(4000),
        });
        let from = keep.min().unwrap_or(u64::MAX).min(self.searched.saturating_sub(200)).max(self.end().saturating_sub(KEEP as u64));
        if from > self.base + 65_536 {
            let drop = (from - self.base) as usize;
            self.x.drain(..drop);
            self.pre.drain(..drop);
            let origin = self.pre[0];
            for p in &mut self.pre {
                *p -= origin;
            }
            self.base = from;
        }
        found
    }

    /// Run both searches over what has arrived.
    fn search(&mut self) {
        let end = self.end();
        // Each search needs this far past the sample it looks at
        while self.searched + 64 < end {
            let n = self.searched;
            let i = (n - self.base) as usize;
            // OFDM: the autocorrelation over x[n..n+48] against x[n+16..n+64]
            let prod = |k: usize| -> Complex64 {
                let (a, b) = (self.x[k], self.x[k + 16]);
                let p = a * b.conj();
                Complex64::new(f64::from(p.re), f64::from(p.im))
            };
            let pw = |k: usize| f64::from(self.x[k + 16].norm_sqr());
            if i >= 1 && i + 63 < self.x.len() {
                self.ac += prod(i + 47) - prod(i - 1);
                self.pw += pw(i + 47) - pw(i - 1);
            } else {
                self.ac = (0..48).filter(|k| i + k + 16 < self.x.len()).map(|k| prod(i + k)).sum();
                self.pw = (0..48).filter(|k| i + k + 16 < self.x.len()).map(|k| pw(i + k)).sum();
            }
            let level = self.pw / 48.0;
            // The noise: down at once, up only slowly, so traffic does not lift it
            self.noise = if self.noise == 0.0 { level } else { level.min(self.noise * (1.0 + 2e-6)) };
            let strong = level > 4.0 * self.noise.max(1.0);
            if strong && self.ac.norm() > 0.8 * self.pw {
                self.plateau += 1;
                if self.plateau == 80 && n >= self.ofdm_quiet {
                    let start = n - 79;
                    self.pending.push(Cand::Ofdm(start));
                    self.ofdm_quiet = start + 400;
                }
            } else {
                self.plateau = 0;
            }
            if self.dsss {
                self.search_dsss(n, i);
            }
            self.searched += 1;
        }
    }

    /// The Barker correlation of the bit starting at local index `i`.
    fn barker(&self, i: usize) -> Option<Complex32> {
        if i + SPB >= self.pre.len() {
            return None;
        }
        let mut y = Complex64::new(0.0, 0.0);
        for (at, w) in &self.taps {
            y += self.pre[i + at] * *w;
        }
        Some(Complex32::new(y.re as f32, y.im as f32))
    }

    fn search_dsss(&mut self, n: u64, i: usize) {
        let Some(d) = self.barker(i) else { return };
        let p = (n % SPB as u64) as usize;
        let raw = u8::from((d * self.last[p].conj()).re < 0.0);
        self.last[p] = d;
        let z = self.scr[p];
        let bit = raw ^ ((z >> 3) & 1) ^ ((z >> 6) & 1);
        self.scr[p] = ((z << 1) | raw) & 0x7f;
        self.sfd[p] = (self.sfd[p] >> 1) | (u16::from(bit) << 15);
        if self.sfd[p] == SFD && n >= self.dsss_quiet {
            self.pending.push(Cand::Dsss(n));
            self.dsss_quiet = n + 40 * SPB as u64;
        }
    }

    /// The 802.11b frame whose SFD's last bit started at sample `at`.
    fn decode_dsss(&self, at: u64) -> Decoded {
        // The best phase near the one that matched: the strongest over the last 16 bits
        let energy = |q: u64| -> f32 {
            (0..16u64).filter_map(|k| q.checked_sub(k * SPB as u64)).filter_map(|m| m.checked_sub(self.base)).filter_map(|m| self.barker(m as usize)).map(|y| y.norm_sqr()).sum()
        };
        let Some(start) = (at.saturating_sub(2)..=at + 2).max_by(|a, b| energy(*a).total_cmp(&energy(*b))) else { return Decoded::Bad };
        let corr = |k: i64| -> Option<Complex32> {
            let m = (start as i64 + k * SPB as i64) as u64;
            self.barker(m.checked_sub(self.base)? as usize)
        };
        // Warm the descrambler up on the bits before, then read on
        let mut z = 0u8;
        let mut prev = match corr(-8) {
            Some(c) => c,
            None => return Decoded::Bad,
        };
        let mut bits = Vec::new();
        let mut k = -7i64;
        let mut need = 48usize;
        let mut len = None;
        while bits.len() < need {
            let Some(c) = corr(k) else { return Decoded::Wait };
            let raw = u8::from((c * prev.conj()).re < 0.0);
            prev = c;
            let bit = raw ^ ((z >> 3) & 1) ^ ((z >> 6) & 1);
            z = ((z << 1) | raw) & 0x7f;
            if k > 0 {
                bits.push(bit);
            }
            k += 1;
            if bits.len() == 48 && len.is_none() {
                let byte = |o: usize| (0..8).fold(0u8, |a, j| a | (bits[o + j] << j));
                // SIGNAL 0x0A is 1 Mbps; LENGTH is in microseconds, a byte each 8
                if byte(0) != 0x0a {
                    return Decoded::Bad;
                }
                let us = usize::from(byte(16)) | (usize::from(byte(24)) << 8);
                let bytes = us / 8;
                if !(28..=MAX_LEN).contains(&bytes) {
                    return Decoded::Bad;
                }
                len = Some(bytes);
                need = 48 + 8 * bytes;
            }
        }
        let bytes: Vec<u8> = bits[48..].chunks(8).map(|c| c.iter().enumerate().fold(0u8, |a, (j, b)| a | (b << j))).collect();
        let Some(frame) = checked(&bytes) else { return Decoded::Bad };
        let end = (start as i64 + k * SPB as i64) as u64;
        let s = start.saturating_sub(192 * SPB as u64).max(self.base) - self.base;
        let db = power_db(&self.x[s as usize..((end - self.base) as usize).min(self.x.len())]);
        match parse(frame, 1, db) {
            Some(b) => Decoded::Good(b, end),
            None => Decoded::Bad,
        }
    }

    /// The OFDM frame whose short training field began about `at`.
    fn decode_ofdm(&self, at: u64) -> Decoded {
        // Coarse frequency from the short field's repetition
        let span = |a: u64, n: usize| -> Option<Vec<Complex32>> {
            let i = a.checked_sub(self.base)? as usize;
            self.x.get(i..i + n).map(|s| s.to_vec())
        };
        let Some(stf) = span(at + 16, 112) else { return Decoded::Wait };
        let c: Complex32 = (0..96).map(|k| stf[k] * stf[k + 16].conj()).sum();
        let w1 = -c.arg() / 16.0;
        // The long field: the strongest match to it after the short one
        let Some(win) = span(at + 120, 260) else { return Decoded::Wait };
        let rot = |v: &[Complex32], w: f32, t0: f32| -> Vec<Complex32> { v.iter().enumerate().map(|(k, x)| x * Complex32::from_polar(1.0, -w * (t0 + k as f32))).collect() };
        let win = rot(&win, w1, 0.0);
        let score = |t: usize| -> f32 { (0..64).map(|k| win[t + k] * self.ltf_time[k].conj()).sum::<Complex32>().norm() };
        let Some(mut t) = (0..win.len() - 64).max_by(|a, b| score(*a).total_cmp(&score(*b))) else { return Decoded::Bad };
        if t >= 64 && score(t - 64) > 0.7 * score(t) {
            t -= 64;
        }
        let ltf_at = at + 120 + t as u64;
        // Fine frequency from the long field's two copies
        let Some(two) = span(ltf_at, 128) else { return Decoded::Wait };
        let two = rot(&two, w1, 0.0);
        let c2: Complex32 = (0..64).map(|k| two[k] * two[k + 64].conj()).sum();
        let w = w1 - c2.arg() / 64.0;
        // From two samples before the long field, so each window starts inside a
        // cyclic prefix; the channel takes up the phase that costs
        let origin = ltf_at - 2;
        let sym = |start: u64| -> Option<Vec<Complex32>> {
            let raw = span(start, 64)?;
            let mut v = rot(&raw, w, (start - origin) as f32);
            self.fft.process(&mut v);
            Some(v)
        };
        let (Some(l1), Some(l2)) = (sym(origin), sym(origin + 64)) else { return Decoded::Wait };
        let mut h = vec![Complex32::new(0.0, 0.0); 64];
        for (i, v) in LTF.iter().enumerate() {
            if *v != 0 {
                let b = bin(i as i32 - 26);
                h[b] = (l1[b] + l2[b]) * 0.5 / f32::from(*v);
            }
        }
        // Symbol n (0 is SIGNAL), equalized and its pilots' phase taken out
        let carriers = &self.carriers;
        let symbol = |n: usize| -> Option<Vec<Complex32>> {
            let y = sym(origin + 128 + 80 * n as u64 + 16)?;
            let eq = |k: i32| {
                let hk = h[bin(k)];
                if hk.norm_sqr() > 0.0 { y[bin(k)] / hk } else { Complex32::new(0.0, 0.0) }
            };
            let pol = self.polarity[n % 127];
            let ph: Complex32 = PILOTS.iter().map(|(k, v)| eq(*k) * (v * pol)).sum();
            let fix = Complex32::from_polar(1.0, -ph.arg());
            Some(carriers.iter().map(|k| eq(*k) * fix).collect())
        };
        let soft = |n: usize, nbpsc: usize| -> Option<Vec<f32>> {
            let z = symbol(n)?;
            let mut s = Vec::with_capacity(48 * nbpsc);
            for v in z {
                demap(v, nbpsc, &mut s);
            }
            let ncbps = 48 * nbpsc;
            let mut out = vec![0f32; ncbps];
            for k in 0..ncbps {
                out[k] = s[interleave(k, ncbps, nbpsc)];
            }
            Some(out)
        };
        let Some(sig) = soft(0, 1) else { return Decoded::Wait };
        let sig_bits = viterbi(&sig.chunks(2).map(|c| (c[0], c[1])).collect::<Vec<_>>());
        if sig_bits[..18].iter().fold(0, |a, b| a ^ b) != 0 || sig_bits[18..].iter().any(|b| *b != 0) {
            return Decoded::Bad;
        }
        let Some((mbps, nbpsc, code, ndbps)) = rate([sig_bits[0], sig_bits[1], sig_bits[2], sig_bits[3]]) else { return Decoded::Bad };
        let len = (5..17).fold(0usize, |a, i| a | (usize::from(sig_bits[i]) << (i - 5)));
        if !(28..=MAX_LEN).contains(&len) {
            return Decoded::Bad;
        }
        let nsym = (16 + 8 * len + 6).div_ceil(ndbps);
        let mut coded = Vec::with_capacity(nsym * 48 * nbpsc);
        for n in 1..=nsym {
            let Some(s) = soft(n, nbpsc) else { return Decoded::Wait };
            coded.extend(s);
        }
        // Depuncture: the dropped bits come back as no opinion
        let pattern = puncture(code);
        let mut pairs = Vec::with_capacity(nsym * ndbps);
        let mut it = coded.into_iter();
        'fill: for j in 0.. {
            let (ka, kb) = pattern[j % pattern.len()];
            let a = if ka { match it.next() { Some(v) => v, None => break 'fill } } else { 0.0 };
            let b = if kb { match it.next() { Some(v) => v, None => break 'fill } } else { 0.0 };
            pairs.push((a, b));
        }
        let bits = viterbi(&pairs);
        // The SERVICE field's first seven bits are zero before scrambling: the state
        // that makes them so is the scrambler's
        let Some(seed) = (1..128u8).find(|s| {
            let mut st = *s;
            (0..7).all(|i| bits[i] ^ scramble_bit(&mut st) == 0)
        }) else {
            return Decoded::Bad;
        };
        let mut st = seed;
        let plain: Vec<u8> = bits.iter().map(|b| b ^ scramble_bit(&mut st)).collect();
        let Some(psdu) = plain.get(16..16 + 8 * len) else { return Decoded::Bad };
        let bytes: Vec<u8> = psdu.chunks(8).map(|c| c.iter().enumerate().fold(0u8, |a, (j, b)| a | (b << j))).collect();
        let Some(frame) = checked(&bytes) else { return Decoded::Bad };
        let end = origin + 128 + 80 * (nsym as u64 + 1);
        let Some(all) = span(at, (end - at) as usize) else { return Decoded::Wait };
        match parse(frame, mbps, power_db(&all)) {
            Some(b) => Decoded::Good(b, end),
            None => Decoded::Bad,
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A beacon frame for `ssid` from `bssid`, with its FCS.
    pub fn beacon(ssid: &str, bssid: [u8; 6], channel: u8, secured: bool) -> Vec<u8> {
        let mut f = vec![0x80, 0x00, 0, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];
        f.extend(bssid);
        f.extend(bssid);
        f.extend([0x10, 0x00]);
        f.extend([0; 8]);
        f.extend([0x64, 0x00]);
        f.extend(if secured { [0x11, 0x04] } else { [0x01, 0x04] });
        f.extend([0, ssid.len() as u8]);
        f.extend(ssid.as_bytes());
        f.extend([1, 4, 0x82, 0x84, 0x8b, 0x96]);
        f.extend([3, 1, channel]);
        let fcs = crc32(&f);
        f.extend(fcs.to_le_bytes());
        f
    }

    fn bits_of(bytes: &[u8]) -> Vec<u8> {
        bytes.iter().flat_map(|b| (0..8).map(move |i| (b >> i) & 1)).collect()
    }

    fn encode(bits: &[u8]) -> Vec<(u8, u8)> {
        let mut s = 0usize;
        bits.iter()
            .map(|u| {
                let (a, b, ns) = trellis(s, usize::from(*u));
                s = ns;
                (a, b)
            })
            .collect()
    }

    fn map(bits: &[u8], nbpsc: usize) -> Complex32 {
        let pam = |b: &[u8]| -> f32 {
            match b.len() {
                1 => if b[0] == 1 { 1.0 } else { -1.0 },
                2 => [-3.0, -1.0, 3.0, 1.0][usize::from(b[0]) * 2 + usize::from(b[1])],
                _ => [-7.0, -5.0, -1.0, -3.0, 7.0, 5.0, 1.0, 3.0][usize::from(b[0]) * 4 + usize::from(b[1]) * 2 + usize::from(b[2])],
            }
        };
        match nbpsc {
            1 => Complex32::new(pam(&bits[..1]), 0.0),
            2 => Complex32::new(pam(&bits[..1]), pam(&bits[1..2])) / std::f32::consts::SQRT_2,
            4 => Complex32::new(pam(&bits[..2]), pam(&bits[2..4])) / 10f32.sqrt(),
            _ => Complex32::new(pam(&bits[..3]), pam(&bits[3..6])) / 42f32.sqrt(),
        }
    }

    /// An OFDM PPDU at `mbps` carrying `psdu`, at 20 Msps.
    pub fn ofdm(psdu: &[u8], mbps: u8) -> Vec<Complex32> {
        let rates = [(6u8, [1u8, 1, 0, 1]), (9, [1, 1, 1, 1]), (12, [0, 1, 0, 1]), (18, [0, 1, 1, 1]), (24, [1, 0, 0, 1]), (36, [1, 0, 1, 1]), (48, [0, 0, 0, 1]), (54, [0, 0, 1, 1])];
        let rbits = rates.iter().find(|r| r.0 == mbps).unwrap().1;
        let (_, nbpsc, code, ndbps) = rate(rbits).unwrap();
        let mut planner = FftPlanner::new();
        let ifft = planner.plan_fft_inverse(64);
        let carriers = data_carriers();
        let pol = polarity();
        let ofdm_symbol = |data: &[Complex32], n: usize| -> Vec<Complex32> {
            let mut f = vec![Complex32::new(0.0, 0.0); 64];
            for (k, v) in carriers.iter().zip(data) {
                f[bin(*k)] = *v;
            }
            for (k, v) in PILOTS {
                f[bin(k)] = Complex32::new(v * pol[n % 127], 0.0);
            }
            ifft.process(&mut f);
            let mut out: Vec<Complex32> = f[48..].to_vec();
            out.extend(&f);
            out
        };
        let modulate = |coded: &[u8], nbpsc: usize| -> Vec<Complex32> {
            let ncbps = 48 * nbpsc;
            let mut inter = vec![0u8; ncbps];
            for k in 0..ncbps {
                inter[interleave(k, ncbps, nbpsc)] = coded[k];
            }
            inter.chunks(nbpsc).map(|b| map(b, nbpsc)).collect()
        };
        let mut out = Vec::new();
        // Short field: subcarriers every 4, ten 16-sample periods
        let s_tf = [(-24, 1.0), (-20, -1.0), (-16, 1.0), (-12, -1.0), (-8, -1.0), (-4, 1.0), (4, -1.0), (8, -1.0), (12, 1.0), (16, 1.0), (20, 1.0), (24, 1.0)];
        let mut f = vec![Complex32::new(0.0, 0.0); 64];
        for (k, v) in s_tf {
            f[bin(k)] = Complex32::new(v, v) * (13f32 / 6.0).sqrt();
        }
        ifft.process(&mut f);
        for i in 0..160 {
            out.push(f[i % 64]);
        }
        let mut l = vec![Complex32::new(0.0, 0.0); 64];
        for (i, v) in LTF.iter().enumerate() {
            l[bin(i as i32 - 26)] = Complex32::new(f32::from(*v), 0.0);
        }
        ifft.process(&mut l);
        out.extend(&l[32..]);
        out.extend(&l);
        out.extend(&l);
        // SIGNAL
        let len = psdu.len();
        let mut sig: Vec<u8> = rbits.to_vec();
        sig.push(0);
        sig.extend((0..12).map(|i| ((len >> i) & 1) as u8));
        let p = sig.iter().fold(0, |a, b| a ^ b);
        sig.push(p);
        sig.extend([0; 6]);
        let coded: Vec<u8> = encode(&sig).into_iter().flat_map(|(a, b)| [a, b]).collect();
        out.extend(ofdm_symbol(&modulate(&coded, 1), 0));
        // DATA: SERVICE, PSDU, tail, pad; scrambled but for the tail
        let nsym = (16 + 8 * len + 6).div_ceil(ndbps);
        let mut data = vec![0u8; 16];
        data.extend(bits_of(psdu));
        data.resize(nsym * ndbps, 0);
        let mut st = 0x5d;
        for b in &mut data {
            *b ^= scramble_bit(&mut st);
        }
        for b in &mut data[16 + 8 * len..16 + 8 * len + 6] {
            *b = 0;
        }
        let pattern = puncture(code);
        let coded: Vec<u8> = encode(&data)
            .into_iter()
            .enumerate()
            .flat_map(|(j, (a, b))| {
                let (ka, kb) = pattern[j % pattern.len()];
                ka.then_some(a).into_iter().chain(kb.then_some(b))
            })
            .collect();
        for (n, chunk) in coded.chunks(48 * nbpsc).enumerate() {
            out.extend(ofdm_symbol(&modulate(chunk, nbpsc), n + 1));
        }
        out
    }

    /// An 802.11b PPDU at 1 Mbps, long preamble, at 20 Msps.
    pub fn dsss(psdu: &[u8]) -> Vec<Complex32> {
        let mut bits = vec![1u8; 128];
        bits.extend((0..16).map(|i| ((SFD >> i) & 1) as u8));
        let mut header = vec![0x0a, 0x00];
        let us = (psdu.len() * 8) as u16;
        header.extend(us.to_le_bytes());
        header.extend([0x12, 0x34]);
        bits.extend(bits_of(&header));
        bits.extend(bits_of(psdu));
        // Scramble: out = in ^ z[-4] ^ z[-7] of the scrambled bits
        let mut z = 0x1bu8;
        let mut phase = 0f32;
        let mut out = Vec::new();
        for b in bits {
            let s = b ^ ((z >> 3) & 1) ^ ((z >> 6) & 1);
            z = ((z << 1) | s) & 0x7f;
            if s == 1 {
                phase += PI;
            }
            for n in 0..SPB {
                let chip = BARKER[(n * 11 / SPB).min(10)] as f32;
                out.push(Complex32::from_polar(chip, phase));
            }
        }
        out
    }

    /// Samples at `amp`, turned by `cfo` Hz, with a little noise, as i16 pairs.
    pub fn air(x: &[Complex32], amp: f32, cfo: f32, lead: usize) -> Vec<i16> {
        let mut seed = 7u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            ((seed >> 16) % 61) as f32 - 30.0
        };
        let mut out = Vec::new();
        for _ in 0..lead {
            out.extend([noise() as i16, noise() as i16]);
        }
        for (n, v) in x.iter().enumerate() {
            let v = v * amp * Complex32::from_polar(1.0, 2.0 * PI * cfo * n as f32 / 20e6);
            out.extend([(v.re + noise()) as i16, (v.im + noise()) as i16]);
        }
        for _ in 0..2000 {
            out.extend([noise() as i16, noise() as i16]);
        }
        out
    }

    #[test]
    fn the_polarity_sequence_starts_as_the_standard_has_it() {
        let p = polarity();
        assert_eq!(p[..8], [1.0, 1.0, 1.0, 1.0, -1.0, -1.0, -1.0, 1.0]);
    }

    #[test]
    fn viterbi_undoes_the_encoder() {
        let mut bits: Vec<u8> = (0..200).map(|i| ((i * 7 + i / 3) % 2) as u8).collect();
        bits.extend([0; 6]);
        let soft: Vec<(f32, f32)> = encode(&bits).into_iter().map(|(a, b)| (if a == 1 { 1.0 } else { -1.0 }, if b == 1 { 1.0 } else { -1.0 })).collect();
        assert_eq!(viterbi(&soft), bits);
    }

    #[test]
    fn the_interleaver_is_a_permutation() {
        for nbpsc in [1, 2, 4, 6] {
            let n = 48 * nbpsc;
            let mut seen = vec![false; n];
            for k in 0..n {
                seen[interleave(k, n, nbpsc)] = true;
            }
            assert!(seen.iter().all(|s| *s), "{nbpsc}");
        }
    }

    #[test]
    fn an_ofdm_beacon_is_decoded_at_every_rate() {
        let frame = beacon("FlipperNet", [0x02, 0x11, 0x22, 0x33, 0x44, 0x55], 149, true);
        for (mbps, cfo) in [(6, 0.0), (6, 150e3), (9, -80e3), (12, 40e3), (18, 0.0), (24, -120e3), (36, 60e3), (48, 0.0), (54, 0.0)] {
            let iq = air(&ofdm(&frame, mbps), 400.0, cfo, 3000);
            let mut d = Demod::new(false);
            let mut got = Vec::new();
            for chunk in iq.chunks(2 * 4321) {
                got.extend(d.feed(chunk));
            }
            assert_eq!(got.len(), 1, "{mbps} Mbps, {cfo} Hz: {got:?}");
            let b = &got[0];
            assert_eq!((b.ssid.as_str(), b.channel, b.secured, b.mbps), ("FlipperNet", Some(149), true, mbps));
            assert_eq!(b.bssid_text(), "02:11:22:33:44:55");
        }
    }

    #[test]
    fn a_dsss_beacon_is_decoded() {
        let frame = beacon("Cafe", [0x0a, 0, 0, 0, 0, 1], 6, false);
        for (cfo, lead) in [(0.0, 3000), (60e3, 3007), (-90e3, 2993)] {
            let iq = air(&dsss(&frame), 3000.0, cfo, lead);
            let mut d = Demod::new(true);
            let mut got = Vec::new();
            for chunk in iq.chunks(2 * 5000) {
                got.extend(d.feed(chunk));
            }
            assert_eq!(got.len(), 1, "{cfo} Hz: {got:?}");
            assert_eq!((got[0].ssid.as_str(), got[0].channel, got[0].secured, got[0].mbps), ("Cafe", Some(6), false, 1));
        }
    }

    #[test]
    fn a_damaged_frame_is_dropped() {
        let mut frame = beacon("FlipperNet", [2, 0, 0, 0, 0, 1], 36, true);
        frame[30] ^= 0x40;
        let iq = air(&ofdm(&frame, 6), 400.0, 0.0, 3000);
        assert!(Demod::new(false).feed(&iq).is_empty());
        let iq = air(&dsss(&frame), 3000.0, 0.0, 3000);
        assert!(Demod::new(true).feed(&iq).is_empty());
    }
}
