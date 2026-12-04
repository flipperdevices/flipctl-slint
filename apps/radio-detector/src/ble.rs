//! The Bluetooth decoder: advertising packets on one of the three advertising channels,
//! from 5 Msps samples with the channel a quarter of the rate off the centre.
//!
//! LE 1M is GFSK at a million symbols a second, +-250 kHz. The channel is moved to zero
//! (a quarter of the rate: signs and swaps), filtered to its width, and the phase step
//! between samples read as the frequency; five samples to a bit, summed, give the bit
//! by their sign. Every one of the five phases is searched for the advertising access
//! address, and a packet found is dewhitened, checked against its CRC and parsed for
//! the advertiser's address, its name and its maker. Only packets whose CRC holds are
//! kept, so what reaches the screen was really sent.
//!
//! Whitening and CRC are the specification's (Core Vol 6 Part B 3.1.1 and 3.2): a 7-bit
//! LFSR x^7 + x^4 + 1 seeded from the channel index, and a 24-bit one with polynomial
//! 0x100065B preset to 0x555555 for advertising, its position 23 sent first.

use std::f32::consts::PI;

/// The advertising access address, sent least significant bit first.
pub const ACCESS: u32 = 0x8E89_BED6;
pub const SPS: usize = 5;
/// The longest a PDU on an advertising channel can be: header, 255 bytes, CRC.
const MAX_BITS: usize = (2 + 255 + 3) * 8;
const TAPS: usize = 17;

#[derive(Clone, Debug, PartialEq)]
pub struct Packet {
    pub channel: u8,
    pub kind: &'static str,
    /// Most significant byte first, as it is written.
    pub addr: [u8; 6],
    pub random: bool,
    pub name: Option<String>,
    pub maker: Option<&'static str>,
    /// The packet's power, dBFS.
    pub db: f32,
}

impl Packet {
    pub fn addr_text(&self) -> String {
        self.addr.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
    }
}

/// The streaming demodulator.
pub struct Demod {
    channel: u8,
    /// The channel sits above the centre: mixed down by -j per sample, else by +j.
    above: bool,
    n: u64,
    taps: [f32; TAPS],
    hist: [(f32, f32); TAPS],
    prev: (f32, f32),
    /// Matched-filter output and power per sample, kept until no packet can need them.
    soft: Vec<f32>,
    power: Vec<f32>,
    /// The sample index `soft[0]` is.
    base: u64,
    /// Discriminator outputs of the last five samples, for the running sum.
    ring: [f32; SPS],
    reg: [u32; SPS],
    /// Access addresses found whose packet has not all arrived: the sample index of the
    /// last address bit.
    pending: Vec<u64>,
    /// No new search before this sample: the packet just decoded is still arriving.
    quiet_until: u64,
}

impl Demod {
    pub fn new(channel: u8, above: bool) -> Demod {
        // Low-pass at 0.7 MHz of 5 Msps, a Hann-windowed sinc
        let fc = 0.7 / 5.0;
        let mut taps = [0f32; TAPS];
        let m = (TAPS - 1) as f32 / 2.0;
        for (i, t) in taps.iter_mut().enumerate() {
            let x = i as f32 - m;
            let sinc = if x == 0.0 { 2.0 * fc } else { (2.0 * PI * fc * x).sin() / (PI * x) };
            let w = 0.5 - 0.5 * (2.0 * PI * i as f32 / (TAPS - 1) as f32).cos();
            *t = sinc * w;
        }
        Demod {
            channel,
            above,
            n: 0,
            taps,
            hist: [(0.0, 0.0); TAPS],
            prev: (0.0, 0.0),
            soft: Vec::new(),
            power: Vec::new(),
            base: 0,
            ring: [0.0; SPS],
            reg: [0; SPS],
            pending: Vec::new(),
            quiet_until: 0,
        }
    }

    /// Interleaved I,Q samples in; the packets they completed out.
    pub fn feed(&mut self, iq: &[i16]) -> Vec<Packet> {
        for s in iq.chunks_exact(2) {
            let (i, q) = (f32::from(s[0]), f32::from(s[1]));
            // Move the channel to zero: multiply by (-j)^n above the centre, j^n below
            let k = if self.above { self.n % 4 } else { (4 - self.n % 4) % 4 };
            let (i, q) = match k {
                0 => (i, q),
                1 => (q, -i),
                2 => (-i, -q),
                _ => (-q, i),
            };
            self.hist.copy_within(1.., 0);
            self.hist[TAPS - 1] = (i, q);
            let (mut fi, mut fq) = (0.0, 0.0);
            for (t, (a, b)) in self.taps.iter().zip(&self.hist) {
                fi += t * a;
                fq += t * b;
            }
            // The phase step: arg(x[n] conj x[n-1])
            let (pi, pq) = self.prev;
            let d = (fq * pi - fi * pq).atan2(fi * pi + fq * pq);
            self.prev = (fi, fq);
            let slot = (self.n % SPS as u64) as usize;
            self.ring[slot] = d;
            let sum: f32 = self.ring.iter().sum();
            self.soft.push(sum);
            self.power.push(fi * fi + fq * fq);
            if self.n >= self.quiet_until {
                let r = &mut self.reg[slot];
                *r = (*r >> 1) | (u32::from(sum > 0.0) << 31);
                if *r == ACCESS {
                    self.pending.push(self.n);
                    self.quiet_until = self.n + 8 * SPS as u64;
                }
            }
            self.n += 1;
        }
        let mut found = Vec::new();
        let mut still = Vec::new();
        for at in std::mem::take(&mut self.pending) {
            match self.decode(at) {
                Decoded::Wait => still.push(at),
                Decoded::Bad => {}
                Decoded::Good(p, end) => {
                    self.quiet_until = self.quiet_until.max(end);
                    found.push(p);
                }
            }
        }
        self.pending = still;
        // Keep what a pending packet or the next one may need
        let keep_from = self.pending.iter().min().map_or(self.n, |p| *p).saturating_sub(40 * SPS as u64);
        if keep_from > self.base {
            let drop = (keep_from - self.base) as usize;
            self.soft.drain(..drop.min(self.soft.len()));
            self.power.drain(..drop.min(self.power.len()));
            self.base = keep_from;
        }
        found
    }

    fn soft_at(&self, n: u64) -> Option<f32> {
        n.checked_sub(self.base).and_then(|i| self.soft.get(i as usize)).copied()
    }

    /// The packet whose access address ended at sample `at`.
    fn decode(&self, at: u64) -> Decoded {
        // The slicing level: midway between the address's ones and zeros, which takes
        // out the two crystals' offset
        let (mut ones, mut zeros, mut n1, mut n0) = (0.0, 0.0, 0, 0);
        for b in 0..32u64 {
            let Some(v) = self.soft_at(at - (31 - b) * SPS as u64) else { return Decoded::Bad };
            if ACCESS >> b & 1 == 1 {
                ones += v;
                n1 += 1;
            } else {
                zeros += v;
                n0 += 1;
            }
        }
        let level = (ones / n1 as f32 + zeros / n0 as f32) / 2.0;
        let bit = |k: usize| -> Option<bool> { self.soft_at(at + (k as u64 + 1) * SPS as u64).map(|v| v > level) };
        let mut white = Whitener::new(self.channel);
        let mut crc = Crc::new();
        let mut bytes = Vec::new();
        let mut len = None;
        let mut k = 0;
        loop {
            let total = len.map(|l: usize| (2 + l) * 8);
            if total == Some(k) {
                break;
            }
            let Some(b) = bit(k) else { return Decoded::Wait };
            let b = white.next(b);
            crc.push(b);
            if k % 8 == 0 {
                bytes.push(0u8);
            }
            *bytes.last_mut().unwrap() |= u8::from(b) << (k % 8);
            k += 1;
            if k == 16 {
                len = Some(bytes[1] as usize);
            }
            if k > MAX_BITS {
                return Decoded::Bad;
            }
        }
        // The CRC as sent, position 23 first
        for i in 0..24 {
            let Some(b) = bit(k + i) else { return Decoded::Wait };
            if white.next(b) != crc.sent_bit(i) {
                return Decoded::Bad;
            }
        }
        let end = at + ((k + 24) as u64 + 1) * SPS as u64;
        let first = (at - 40 * SPS as u64).max(self.base);
        let span = (first - self.base) as usize..((end - self.base) as usize).min(self.power.len());
        let p = self.power[span.clone()].iter().sum::<f32>() / span.len().max(1) as f32;
        let db = 10.0 * (p / (32768.0 * 32768.0)).max(1e-14).log10();
        match parse(self.channel, &bytes, db) {
            Some(p) => Decoded::Good(p, end),
            None => Decoded::Bad,
        }
    }
}

enum Decoded {
    Wait,
    Bad,
    Good(Packet, u64),
}

/// The whitening LFSR: position 0 preset to 1, positions 1 to 6 the channel index,
/// most significant bit first; the output is position 6.
pub struct Whitener(u8);

impl Whitener {
    pub fn new(channel: u8) -> Whitener {
        let mut s = 1u8;
        for i in 0..6 {
            s |= ((channel >> (5 - i)) & 1) << (i + 1);
        }
        Whitener(s)
    }

    pub fn next(&mut self, b: bool) -> bool {
        let out = self.0 >> 6 & 1;
        let mut s = (self.0 << 1) & 0x7f;
        s |= out;
        s ^= out << 4;
        self.0 = s;
        b ^ (out == 1)
    }
}

/// The CRC LFSR: position 23 out, fed back to 0 and the polynomial's terms.
pub struct Crc(u32);

impl Crc {
    pub fn new() -> Crc {
        Crc(0x55_5555)
    }

    pub fn push(&mut self, b: bool) {
        let fb = (self.0 >> 23 & 1 == 1) ^ b;
        self.0 = (self.0 << 1) & 0xff_ffff;
        if fb {
            self.0 ^= 0x00_065b;
        }
    }

    /// The `i`th CRC bit as sent: position 23 first.
    pub fn sent_bit(&self, i: usize) -> bool {
        self.0 >> (23 - i) & 1 == 1
    }
}

const KINDS: [&str; 8] = ["ADV_IND", "ADV_DIRECT", "ADV_NONCONN", "SCAN_REQ", "SCAN_RSP", "CONNECT", "ADV_SCAN", "ADV_EXT"];

/// Makers by their Bluetooth SIG company identifier: the common ones only.
const MAKERS: [(u16, &str); 13] = [
    (0x0006, "Microsoft"),
    (0x004C, "Apple"),
    (0x0059, "Nordic"),
    (0x0075, "Samsung"),
    (0x0087, "Garmin"),
    (0x009E, "Bose"),
    (0x00E0, "Google"),
    (0x012D, "Sony"),
    (0x0171, "Amazon"),
    (0x02E5, "Espressif"),
    (0x038F, "Xiaomi"),
    (0x0499, "Ruuvi"),
    (0x0157, "Huami"),
];

/// A PDU: its header, the advertiser's address and what its AD structures say.
pub fn parse(channel: u8, pdu: &[u8], db: f32) -> Option<Packet> {
    let kind = *KINDS.get(usize::from(pdu.first()? & 0x0f))?;
    let tx_random = pdu[0] & 0x40 != 0;
    let payload = pdu.get(2..)?;
    // SCAN_REQ and CONNECT_IND name the scanner or initiator first; the address that
    // matters is the advertiser's after it
    let (at, random) = match kind {
        "SCAN_REQ" | "CONNECT" => (6, pdu[0] & 0x80 != 0),
        "ADV_EXT" => return Some(Packet { channel, kind, addr: [0; 6], random: false, name: None, maker: None, db }),
        _ => (0, tx_random),
    };
    let mut addr: [u8; 6] = payload.get(at..at + 6)?.try_into().ok()?;
    addr.reverse();
    let (mut name, mut maker) = (None, None);
    if matches!(kind, "ADV_IND" | "ADV_NONCONN" | "ADV_SCAN" | "SCAN_RSP") {
        let mut ad = &payload[6..];
        while ad.len() >= 2 {
            let len = usize::from(ad[0]);
            if len == 0 || len + 1 > ad.len() {
                break;
            }
            let (kind, data) = (ad[1], &ad[2..=len]);
            match kind {
                0x08 | 0x09 => name = Some(flipctl_app::font::ascii(&String::from_utf8_lossy(data))),
                0xff if data.len() >= 2 => {
                    let id = u16::from_le_bytes([data[0], data[1]]);
                    maker = MAKERS.iter().find(|(c, _)| *c == id).map(|(_, n)| *n);
                }
                _ => {}
            }
            ad = &ad[len + 1..];
        }
    }
    Some(Packet { channel, kind, addr, random, name, maker, db })
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A packet as a transmitter makes it: the bits in air order, whitened, with its CRC.
    pub fn air_bits(channel: u8, pdu: &[u8]) -> Vec<bool> {
        let mut bits: Vec<bool> = (0..8).map(|i| i % 2 == 0).collect();
        bits.extend((0..32).map(|i| ACCESS >> i & 1 == 1));
        let mut white = Whitener::new(channel);
        let mut crc = Crc::new();
        for byte in pdu {
            for i in 0..8 {
                let b = byte >> i & 1 == 1;
                crc.push(b);
                bits.push(white.next(b));
            }
        }
        for i in 0..24 {
            bits.push(white.next(crc.sent_bit(i)));
        }
        bits
    }

    /// GFSK at 5 Msps, the channel `offset` Hz off the centre, with a carrier error.
    pub fn modulate(bits: &[bool], offset: f64, error: f64, amp: f64) -> Vec<i16> {
        let mut phase = 0f64;
        let mut out = Vec::new();
        // Silence first, so the search has noise to start from
        for _ in 0..200 {
            out.extend([0, 0]);
        }
        // A Gaussian-ish pulse: the frequency eased between symbols over 3 samples
        let mut f = 0.0;
        for b in bits {
            let target = if *b { 250e3 } else { -250e3 };
            for s in 0..SPS {
                f += (target - f) * if s < 3 { 0.5 } else { 1.0 };
                phase += std::f64::consts::TAU * (f + offset + error) / 5e6;
                out.extend([(amp * phase.cos()) as i16, (amp * phase.sin()) as i16]);
            }
        }
        for _ in 0..400 {
            out.extend([0, 0]);
        }
        out
    }

    pub fn adv_ind(name: &str) -> Vec<u8> {
        let mut payload = vec![0x66, 0x55, 0x44, 0x33, 0x22, 0x11];
        payload.extend([2, 0x01, 0x06]);
        payload.extend([name.len() as u8 + 1, 0x09]);
        payload.extend(name.as_bytes());
        payload.extend([5, 0xff, 0x4c, 0x00, 0x12, 0x34]);
        let mut pdu = vec![0x40, payload.len() as u8];
        pdu.extend(payload);
        pdu
    }

    #[test]
    fn whitening_undoes_itself_and_depends_on_the_channel() {
        let bits: Vec<bool> = (0..64).map(|i| i % 3 == 0).collect();
        let (mut a, mut b) = (Whitener::new(37), Whitener::new(37));
        let back: Vec<bool> = bits.iter().map(|x| b.next(a.next(*x))).collect();
        assert_eq!(back, bits);
        let (mut a, mut c) = (Whitener::new(37), Whitener::new(38));
        assert_ne!((0..16).map(|_| a.next(false)).collect::<Vec<_>>(), (0..16).map(|_| c.next(false)).collect::<Vec<_>>());
        // A 7-bit LFSR of degree 7 repeats every 127 bits and no sooner
        let mut w = Whitener::new(37);
        let seq: Vec<bool> = (0..254).map(|_| w.next(false)).collect();
        assert_eq!(seq[..127], seq[127..]);
        assert!((1..127).all(|p| seq[..127] != seq[p..p + 127]));
    }

    #[test]
    fn a_packet_is_found_in_every_phase_and_offset() {
        let pdu = adv_ind("Flipper");
        for (above, error) in [(true, 0.0), (false, 0.0), (true, 60e3), (false, -60e3)] {
            let offset = if above { 1.25e6 } else { -1.25e6 };
            let iq = modulate(&air_bits(38, &pdu), offset, error, 6000.0);
            let mut d = Demod::new(38, above);
            // In blocks of an awkward size, as USB hands them over
            let mut got = Vec::new();
            for chunk in iq.chunks(2 * 777) {
                got.extend(d.feed(chunk));
            }
            assert_eq!(got.len(), 1, "above {above} error {error}: {got:?}");
            let p = &got[0];
            assert_eq!(p.kind, "ADV_IND");
            assert_eq!(p.addr_text(), "11:22:33:44:55:66");
            assert_eq!(p.name.as_deref(), Some("Flipper"));
            assert_eq!(p.maker, Some("Apple"));
            assert!(p.random);
        }
    }

    #[test]
    fn a_damaged_packet_is_dropped() {
        let pdu = adv_ind("Flipper");
        let mut bits = air_bits(37, &pdu);
        let n = bits.len();
        bits[n - 30] = !bits[n - 30];
        let iq = modulate(&bits, 1.25e6, 0.0, 6000.0);
        assert!(Demod::new(37, true).feed(&iq).is_empty());
        // And on the wrong channel's whitening
        let iq = modulate(&air_bits(37, &pdu), 1.25e6, 0.0, 6000.0);
        assert!(Demod::new(39, true).feed(&iq).is_empty());
    }
}
