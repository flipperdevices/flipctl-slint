//! The picture in colour over the network, as MJPEG over HTTP.
//!
//! `/` is a page with the picture on it, `/stream.mjpg` the stream itself for a player
//! (VLC, ffplay, OBS), and `/frame.jpg` one frame. Wi-Fi is off while the app holds the
//! chip, so a viewer comes in over Ethernet or the USB-C network.
//!
//! Nothing is encoded while nobody watches, and the decoder's colour is switched on only
//! then too: it costs most of a slow core, which the panel, being grey, has no use for.
//! One encoder serves every viewer, each written to by a thread of its own, so a slow one
//! falls behind alone. A viewer costs a socket's worth of copying and no encoding, but
//! a thread each, so there are at most VIEWERS.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::dsp::video::{HEIGHT, WIDTH};
use crate::jpeg;
use crate::pin;
use crate::radio::Shared;

/// For the 5.8 GHz band, and free of the usual 8080 and flipctl's own 8899.
pub const PORT: u16 = 5858;
/// Fields arrive at 50 a second; half of them is smooth enough and halves the encoder.
const FRAME: Duration = Duration::from_millis(40);
const QUALITY: u8 = 80;
pub const VIEWERS: usize = 4;
/// How long a viewer may take over a request or a frame before it is let go.
const PATIENCE: Duration = Duration::from_secs(3);
/// The slow cores, apart from 3, which the decoder's colour has.
const CPUS: [usize; 3] = [0, 1, 2];

const PAGE: &str = "<!doctype html><meta charset=utf-8><meta name=viewport content=\"width=device-width\">\
<title>FPV Receiver</title><body style=\"margin:0;background:#000\">\
<img src=\"/stream.mjpg\" alt=\"\" style=\"display:block;width:100vw;height:100vh;object-fit:contain\">";

struct Latest {
    serial: u64,
    jpeg: Arc<Vec<u8>>,
}

struct Hub {
    latest: Mutex<Latest>,
    /// A new frame, a viewer come or gone, or quit.
    changed: Condvar,
    viewers: AtomicUsize,
    quit: AtomicBool,
}

impl Hub {
    fn wake(&self) {
        let _guard = self.latest.lock().unwrap();
        self.changed.notify_all();
    }

    /// The first frame after `seen`, or None on quit.
    fn next(&self, seen: u64) -> Option<(u64, Arc<Vec<u8>>)> {
        let mut l = self.latest.lock().unwrap();
        loop {
            if self.quit.load(Relaxed) {
                return None;
            }
            if l.serial != seen {
                return Some((l.serial, l.jpeg.clone()));
            }
            l = self.changed.wait_timeout(l, Duration::from_secs(1)).unwrap().0;
        }
    }
}

/// Counted as watching while it lives.
struct Viewer(Arc<Hub>);

impl Viewer {
    /// None with VIEWERS watching already.
    fn new(hub: &Arc<Hub>) -> Option<Viewer> {
        let viewer = Viewer(hub.clone());
        if hub.viewers.fetch_add(1, Relaxed) >= VIEWERS {
            return None;
        }
        hub.wake();
        Some(viewer)
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        self.0.viewers.fetch_sub(1, Relaxed);
        self.0.wake();
    }
}

pub struct Stream {
    hub: Arc<Hub>,
    radio: Arc<Shared>,
    listener: TcpListener,
    threads: Vec<JoinHandle<()>>,
}

impl Stream {
    /// Or the reason it cannot, in words for the Info page.
    pub fn start(radio: Arc<Shared>) -> Result<Stream, String> {
        jpeg::load().map_err(|e| format!("Could not load the JPEG encoder: {e}"))?;
        let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, PORT)).map_err(|e| format!("Could not stream on port {PORT}: {e}"))?;
        let threads = |e: io::Error| format!("Could not stream: {e}");
        let hub = Arc::new(Hub {
            latest: Mutex::new(Latest { serial: 0, jpeg: Arc::new(Vec::new()) }),
            changed: Condvar::new(),
            viewers: AtomicUsize::new(0),
            quit: AtomicBool::new(false),
        });
        let accepting = listener.try_clone().map_err(threads)?;
        let threads = vec![
            {
                let hub = hub.clone();
                std::thread::Builder::new().name("fpv-http".into()).spawn(move || {
                    pin::pin_to(&CPUS);
                    accept(&accepting, &hub);
                })
                .map_err(threads)?
            },
            {
                let (hub, radio) = (hub.clone(), radio.clone());
                std::thread::Builder::new().name("fpv-jpeg".into()).spawn(move || {
                    pin::pin_to(&CPUS);
                    encode(&hub, &radio);
                })
                .map_err(threads)?
            },
        ];
        Ok(Stream { hub, radio, listener, threads })
    }

    pub fn viewers(&self) -> usize {
        self.hub.viewers.load(Relaxed)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.hub.quit.store(true, Relaxed);
        self.hub.wake();
        // Wakes the accept: shutting the socket down fails a blocked accept on Linux
        unsafe { libc::shutdown(self.listener.as_raw_fd(), libc::SHUT_RDWR) };
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        self.radio.colour.store(false, Relaxed);
    }
}

fn accept(listener: &TcpListener, hub: &Arc<Hub>) {
    for conn in listener.incoming() {
        if hub.quit.load(Relaxed) {
            break;
        }
        let Ok(conn) = conn else { continue };
        let hub = hub.clone();
        let _ = std::thread::Builder::new().name("fpv-viewer".into()).spawn(move || {
            let _ = serve(conn, &hub);
        });
    }
}

/// The latest frame as a JPEG, at most once per FRAME, and only while someone watches.
fn encode(hub: &Hub, radio: &Shared) {
    // The library loaded in Stream::start, so only its own allocation can fail here
    let Ok(mut encoder) = jpeg::Encoder::new(WIDTH, HEIGHT) else { return };
    let mut pixels = vec![0u8; WIDTH * HEIGHT * 3];
    let (mut seen, mut last) = (0u64, Instant::now() - FRAME);
    while !hub.quit.load(Relaxed) {
        let watched = hub.viewers.load(Relaxed) > 0;
        if radio.colour.load(Relaxed) != watched {
            radio.colour.store(watched, Relaxed);
        }
        if !watched {
            let l = hub.latest.lock().unwrap();
            if hub.viewers.load(Relaxed) == 0 && !hub.quit.load(Relaxed) {
                drop(hub.changed.wait_timeout(l, Duration::from_secs(1)).unwrap());
            }
            continue;
        }
        let wait = FRAME.saturating_sub(last.elapsed());
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
        // The cleaned-up frame while the clean-up is on, as the panel shows
        let serial = {
            let f = if radio.post.load(Relaxed) { radio.post_frame.lock().unwrap() } else { radio.frame.lock().unwrap() };
            if f.serial != seen {
                pixels.copy_from_slice(&f.pixels);
            }
            f.serial
        };
        if serial == seen || serial == 0 {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }
        seen = serial;
        last = Instant::now();
        let Ok(jpeg) = encoder.encode(&pixels, QUALITY) else { continue };
        let jpeg = Arc::new(jpeg.to_vec());
        let mut l = hub.latest.lock().unwrap();
        l.serial += 1;
        l.jpeg = jpeg;
        hub.changed.notify_all();
    }
    radio.colour.store(false, Relaxed);
}

/// The path a GET asks for, without its query; None for anything else.
fn path(request: &str) -> Option<&str> {
    let mut words = request.lines().next()?.split_whitespace();
    if words.next()? != "GET" {
        return None;
    }
    let target = words.next()?;
    Some(target.split(['?', '#']).next().unwrap_or(target))
}

fn serve(mut conn: TcpStream, hub: &Arc<Hub>) -> io::Result<()> {
    conn.set_read_timeout(Some(PATIENCE))?;
    conn.set_write_timeout(Some(PATIENCE))?;
    conn.set_nodelay(true)?;
    let mut request = Vec::new();
    let mut buf = [0u8; 1024];
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = conn.read(&mut buf)?;
        if n == 0 || request.len() > 8192 {
            return Ok(());
        }
        request.extend_from_slice(&buf[..n]);
    }
    let head = |kind: &str, length: usize| {
        format!("HTTP/1.0 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {length}\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n")
    };
    match path(&String::from_utf8_lossy(&request)) {
        Some("/") => {
            conn.write_all(head("text/html; charset=utf-8", PAGE.len()).as_bytes())?;
            conn.write_all(PAGE.as_bytes())
        }
        Some("/frame.jpg") => {
            let Some(_viewer) = Viewer::new(hub) else { return busy(&mut conn) };
            let seen = hub.latest.lock().unwrap().serial;
            let Some((_, jpeg)) = hub.next(seen) else { return Ok(()) };
            conn.write_all(head("image/jpeg", jpeg.len()).as_bytes())?;
            conn.write_all(&jpeg)
        }
        Some("/stream.mjpg") => {
            let Some(_viewer) = Viewer::new(hub) else { return busy(&mut conn) };
            conn.write_all(
                b"HTTP/1.0 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary=frame\r\n\
                  Cache-Control: no-cache\r\nConnection: close\r\n\r\n",
            )?;
            let mut seen = hub.latest.lock().unwrap().serial;
            while let Some((serial, jpeg)) = hub.next(seen) {
                seen = serial;
                conn.write_all(format!("--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n", jpeg.len()).as_bytes())?;
                conn.write_all(&jpeg)?;
                conn.write_all(b"\r\n")?;
            }
            Ok(())
        }
        _ => conn.write_all(b"HTTP/1.0 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
    }
}

fn busy(conn: &mut TcpStream) -> io::Result<()> {
    let text = format!("At most {VIEWERS} viewers at a time.\n");
    conn.write_all(format!("HTTP/1.0 503 Service Unavailable\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len()).as_bytes())
}

/// The device's IPv4 addresses a viewer could use, with their interfaces: every interface
/// that is up, but not loopback.
pub fn addresses() -> Vec<(String, Ipv4Addr)> {
    let mut found = Vec::new();
    unsafe {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) != 0 {
            return found;
        }
        let mut at = list;
        while let Some(ifa) = at.as_ref() {
            let up = ifa.ifa_flags & libc::IFF_UP as u32 != 0 && ifa.ifa_flags & libc::IFF_LOOPBACK as u32 == 0;
            if up && !ifa.ifa_addr.is_null() && i32::from((*ifa.ifa_addr).sa_family) == libc::AF_INET {
                let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                let name = std::ffi::CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned();
                found.push((name, Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr))));
            }
            at = ifa.ifa_next;
        }
        libc::freeifaddrs(list);
    }
    found
}

/// What a person calls the interface an address is on.
pub fn medium(interface: &str) -> &str {
    match interface {
        i if i.starts_with("end") || i.starts_with("eth") || i.starts_with("enp") => "Ethernet",
        i if i.starts_with("usb") || i.starts_with("ncm") => "USB",
        i => i,
    }
}

/// The page's address as a QR code. In capitals, which a URL may be: that keeps the code
/// alphanumeric and so small enough for big modules.
pub fn qr(address: Ipv4Addr) -> Option<qrcodegen::QrCode> {
    qrcodegen::QrCode::encode_text(&format!("HTTP://{address}:{PORT}"), qrcodegen::QrCodeEcc::Medium).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_get_gives_its_path_without_the_query() {
        assert_eq!(path("GET /stream.mjpg?t=1 HTTP/1.1\r\nHost: x\r\n\r\n"), Some("/stream.mjpg"));
        assert_eq!(path("GET / HTTP/1.0\r\n\r\n"), Some("/"));
        assert_eq!(path("POST / HTTP/1.1\r\n\r\n"), None);
        assert_eq!(path(""), None);
    }

    #[test]
    fn the_longest_address_fits_a_small_code() {
        let code = qr(Ipv4Addr::new(255, 255, 255, 255)).unwrap();
        assert!(code.size() <= 25, "{}", code.size());
    }
}
