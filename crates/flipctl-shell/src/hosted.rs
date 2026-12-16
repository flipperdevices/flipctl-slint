//! An app hosted through the compositor: starting it, its size and its status strip.

use std::time::{Duration, Instant};

use flipper_ui::FlipperKey;

#[cfg(all(feature = "device", feature = "slint"))]
use crate::dialog::KbFor;

/// An app running as a client of the host compositor.
///
/// One headless output and workspace of its own in the shared sway, sized to whatever
/// the app draws at. flipctl reads that output with screencopy, fits the frames to the
/// panel and commits them itself, so the panel never changes hands and there is no
/// handover to get wrong. The app gets no DRM device, no framebuffer, no VT and no
/// input device, which is stronger isolation than the console kind could offer, and is
/// why it has no way to reach HDMI.
#[cfg(feature = "wayland")]
pub(crate) struct WlApp {
    pub(crate) name: String,
    pub(crate) session: flipper_ui::wl::Session,
    /// Which output shows it and which workspace holds it.
    pub(crate) place: flipper_ui::sway::Placement,
    /// Whether the compositor has been told which window is this app's.
    ///
    /// Not true at launch: the window does not exist yet. Asked for until it takes,
    /// which is how an app ends up on its own output rather than wherever focus
    /// happened to be when it finished starting.
    pub(crate) placed: bool,
    /// What it draws at, so its output can be re-moded without asking it again.
    pub(crate) size: (u32, u32),
    /// Whether flipctl paints its status bar over this app's frames.
    pub(crate) status: bool,
    /// Which edge is the app's own top, so the bar goes there rather than on ours.
    pub(crate) rotate: flipper_ui::Rotate,
    /// Whether Back goes to the app, which asks for the background itself.
    pub(crate) takes_back: bool,
}

/// Where flipctl goes when the app in front goes to the background.
#[cfg(feature = "wayland")]
#[derive(Clone, Copy)]
pub(crate) enum Away {
    /// Back on the app's first step: the screen it was started from.
    Back,
    /// AppSwitch: the deck, over the screen it was started from.
    Deck,
    /// An Esc the app left: the home screen.
    Home,
}

#[cfg(feature = "wayland")]
impl WlApp {
    /// Whether `pid` is this app: the process started for it, or one under it, since
    /// the program is a grandchild of that one in a bundle.
    pub(crate) fn owns(&self, pid: u32) -> bool {
        let started = self.session.pid();
        pid == started || flipper_ui::app::ancestors(pid).contains(&started)
    }
}

/// The arguments saved for `name`'s next start, taken so they go to that start only.
#[cfg(all(feature = "device", feature = "slint", feature = "wayland"))]
pub(crate) fn take_args(saved: &mut Option<(String, Vec<String>)>, name: &str) -> Vec<String> {
    match saved.take() {
        Some((for_name, args)) if for_name == name => args,
        other => {
            *saved = other;
            Vec::new()
        }
    }
}

/// The Browser app's bundle, by its file name, which is what the catalogue names it.
#[cfg(all(feature = "device", feature = "slint", feature = "wayland"))]
pub(crate) const BROWSER_BUNDLE: &str = "browser-aarch64.fap.AppImage";

/// Launch a Wayland app in its own compositor, or name the one already running.
/// `args` go to the app itself, after the bundle.
#[cfg(all(feature = "device", feature = "slint", feature = "wayland"))]
pub(crate) fn start_hosted(
    entry: &flipper_ui::app::AppEntry,
    apps: &[flipper_ui::app::AppEntry],
    host: &mut Option<flipper_ui::sway::Host>,
    running: &mut Vec<WlApp>,
    args: &[String],
) -> Option<String> {
    // Only ever one copy. A second instance would draw on a second output that nothing
    // reads, so the app would look started and stay invisible.
    if running.iter().any(|a| a.name == entry.name) {
        eprintln!("app            front is {} (already running)", entry.name);
        return Some(entry.name.clone());
    }
    // The runtime's bundle, which begin_app! has already insisted on: this is the
    // launch, so a list that changed since then is the only way it can be missing.
    let via = match flipper_ui::app::launcher_for(apps, entry) {
        Ok(via) => via,
        Err(e) => {
            eprintln!("app            {} {e}", entry.name);
            return None;
        }
    };
    // Somewhere writable to run in: the bundle itself is a read-only image.
    let work = entry.work_dir();
    if let Err(e) = std::fs::create_dir_all(&work) {
        eprintln!("app            {}: cannot make {}: {e}", entry.name, work.display());
        return None;
    }

    // The compositor starts with the first app rather than with flipctl: a device that
    // never hosts anything should not be paying for one.
    if host.is_none() {
        match flipper_ui::sway::Host::start() {
            Ok(started) => {
                eprintln!("host           compositor up for hosted apps");
                *host = Some(started);
            }
            Err(e) => {
                eprintln!("host           no compositor ({e}); {} cannot run", entry.name);
                return None;
            }
        }
    }
    let host = host.as_mut()?;

    // Its own size if it insists on one, the panel's otherwise. Doom renders 320x200
    // and cannot be told otherwise, and here it simply gets an output that shape. A
    // portrait app asks for the panel transposed, which is what makes its page fill the
    // frame: the capture is turned on the way to the glass, so 144 by 256 becomes 256
    // by 144 with nothing resampled.
    let (w, h) = app_size(entry);
    let place = match host.place(w, h) {
        Ok(place) => place,
        Err(e) => {
            eprintln!("app            no output for {}: {e}", entry.name);
            return None;
        }
    };
    let (dir, display) = host.display();
    let (dir, display) = (dir.to_path_buf(), display.to_string());

    // The manifest's own environment last, so it can override what the launch adds.
    let mut env = flipper_ui::bundle::launch_env();
    env.extend(entry.env.iter().cloned());
    match flipper_ui::wl::Session::attach(
        &dir,
        &display,
        &place.output,
        &entry.launch_line(via, args),
        &work,
        w,
        h,
        &env,
        entry.audio,
        entry.rotate,
    ) {
        Ok(session) => {
            eprintln!(
                "app            {} started on {} at {w}x{h}{}",
                entry.name,
                place.output,
                if entry.audio { ", with sound" } else { "" }
            );
            running.push(WlApp {
                name: entry.name.clone(),
                session,
                place,
                placed: false,
                size: (w, h),
                status: entry.status,
                rotate: entry.rotate,
                takes_back: entry.takes_back(via),
            });
            Some(entry.name.clone())
        }
        Err(e) => {
            eprintln!("app            {} did not start: {e}", entry.name);
            host.release(place, w, h);
            None
        }
    }
}

/// The size a hosted app draws at, and what its output is made.
///
/// The panel's own shape unless the app asks for one. A portrait app asks for nothing
/// and gets the panel transposed: its page is 144 across and 256 down, read with the
/// device turned, so the output is that shape and the capture is turned onto the glass.
/// An app that names a size gets exactly that, rotation or not -- it has said what it
/// draws and is taken at its word.
#[cfg(all(feature = "device", feature = "slint", feature = "wayland"))]
pub(crate) fn app_size(entry: &flipper_ui::app::AppEntry) -> (u32, u32) {
    let (pw, ph) = (u32::from(flipper_ui::PANEL_W), u32::from(flipper_ui::PANEL_H));
    entry.size.unwrap_or(match entry.rotate {
        flipper_ui::Rotate::None => (pw, ph),
        _ => (ph, pw),
    })
}

/// Where the portrait bar sits in flipctl's own scene, in panel coordinates.
///
/// `Root` parks a `PortraitBar` in its bottom-left corner when `portrait_strip` is set, and
/// this is that corner. The two numbers are a contract with `root.slint`: the bar is
/// `status_bar_h` tall and sits against the bottom edge, so its top is the panel's height
/// less that. A landscape `Root` is 256 wide, so the strip is read from `x` 0..143 - the
/// turned page's width - rather than to the scene's edge.
#[cfg(all(feature = "device", feature = "slint", feature = "wayland"))]
pub(crate) fn portrait_strip_at() -> (usize, usize) {
    (0, usize::from(flipper_ui::PANEL_H) - flipper_ui::theme::metric::STATUS_BAR_H as usize)
}

/// The status bar a turned app wears, at the width a portrait page has.
///
/// Drawn by the framework's own `PortraitBar` - which is the same `StatusBar` the landscape
/// screen draws, at 144 columns instead of 256 - and lifted out of flipctl's scene. The
/// platform here hands out one window and `set_platform` may only be called once, so the
/// component cannot be rendered by itself; drawing it into the scene at a known corner and
/// cutting it out is the same route the landscape bar takes, where the scene is rendered and
/// its top rows are kept.
///
/// `None` when the scene would not render. A black strip is a bar nobody can read, and
/// handing one back would leave the caller thinking it had a bar to show until the status
/// next moved.
///
/// This used to be drawn by hand in Rust, in the built-in `TITLE` face on a strip of its own,
/// which made two bars that disagreed about their ground, their ink, their icons and their
/// typeface. There is one bar now, and a change to `statusbar.slint` reaches both.
#[cfg(all(feature = "device", feature = "slint", feature = "wayland"))]
pub(crate) fn portrait_status(
    window: &slint::platform::software_renderer::MinimalSoftwareWindow,
    screen: &flipper_ui::ui::Root,
    long: u16,
) -> Option<Vec<flipper_ui::Gray8>> {
    use flipper_ui::theme::metric::STATUS_BAR_H;

    let (px, py) = portrait_strip_at();
    let (pw, tall) = (usize::from(long), STATUS_BAR_H as usize);

    // Ask for the bar, render the scene, and put the flag back: the scene is flipctl's own
    // screen and must not keep a bar parked in its corner.
    screen.set_portrait_strip(true);
    window.request_redraw();
    let mut frame = Vec::new();
    let drawn = flipper_ui::slint_render::render_into(window, &mut frame).is_some();
    screen.set_portrait_strip(false);
    window.request_redraw();

    if !drawn {
        return None;
    }
    let mut strip = vec![flipper_ui::Gray8::BLACK; pw * tall];
    // The render is the panel's shape, so a row of the strip is `PANEL_W` into the frame.
    let stride = usize::from(flipper_ui::PANEL_W);
    for y in 0..tall {
        for x in 0..pw {
            if let Some(px_v) = frame.get((py + y) * stride + px + x) {
                strip[y * pw + x] = *px_v;
            }
        }
    }
    Some(strip)
}

/// Paint a status strip along the edge that is the app's top.
///
/// The frame is the panel's, landscape; the strip is the app's, so for a turned app
/// every pixel moves. Written as one loop over the strip rather than three cases over
/// the frame: the strip is 13 by 144 and the arithmetic is the only difference.
#[cfg(all(feature = "device", feature = "slint", feature = "wayland"))]
pub(crate) fn paint_status(
    frame: &mut [flipper_ui::Gray8],
    strip: &[flipper_ui::Gray8],
    long: u16,
    turn: flipper_ui::Rotate,
) {
    use flipper_ui::theme::metric::STATUS_BAR_H;
    let (pw, ph) = (usize::from(flipper_ui::PANEL_W), usize::from(flipper_ui::PANEL_H));
    let tall = STATUS_BAR_H as usize;
    for y in 0..tall {
        for x in 0..usize::from(long) {
            let Some(&ink) = strip.get(y * usize::from(long) + x) else {
                continue;
            };
            let (fx, fy) = match turn {
                // Landscape: the strip is the top rows as it stands.
                flipper_ui::Rotate::None => (x, y),
                // The panel's left edge is the app's top, so the strip runs down it,
                // turned the way the device is held: its start is at the bottom of the
                // panel and its rows run outward. The obvious mapping puts it upside
                // down, which is how this was found.
                flipper_ui::Rotate::Left => (y, ph - 1 - x),
                // The other edge, mirrored: `turn_from_xrgb`'s right case puts the page's
                // top on the panel's right-hand column, so the strip runs down that column
                // and its rows go across. `pw - 1 - y` is the column and `x` the row, which
                // is the same piece of frame `Left` covers, reflected. The mapping this
                // replaces turned the strip a further 180 degrees.
                flipper_ui::Rotate::Right => (pw - 1 - y, x),
            };
            if fx < pw && fy < ph {
                frame[fy * pw + fx] = ink;
            }
        }
    }
}

#[cfg(feature = "wayland")]
/// An app hosted through the compositor, and what the loop keeps about hosting.
pub(crate) struct Hosting {
    /// The per-second cost probes. Off by default: they are how hosting was measured
    /// and they are worth having, but a line a second for as long as an app is in
    /// front is 86400 a day into a journal on flash, to say a number nobody is reading.
    /// FLIPCTL_PERFLOG=1 turns them back on.
    pub(crate) perflog: bool,
    /// Which workspace the compositor's keyboard is on, so it is asked to move only
    /// when the front app changes rather than every turn.
    pub(crate) focused_place: Option<u32>,
    /// Apps hosted by the compositor, and which of them is in front. The IPC
    /// connection is opened once and kept: a switch should cost one write.
    pub(crate) wl_apps: Vec<WlApp>,
    /// Arguments for the next start of the app with this name, and only that start:
    /// what a network behind a captive portal hands the Browser, the page to open.
    pub(crate) launch_args: Option<(String, Vec<String>)>,
    pub(crate) wl_front: Option<String>,
    /// When the front app was launched, so an app that never manages to put a window
    /// on its workspace gives the panel back rather than holding it dark.
    pub(crate) wl_since: Instant,
    /// When the front app's card was last refreshed. Once a second while it is in
    /// front, so the deck shows what it looked like a moment ago rather than
    /// whenever it was last left.
    pub(crate) carded: Instant,
    /// How often every running app's card is photographed while the deck is open, which
    /// is the only time it happens. Measured, with three apps running: a refresh costs
    /// about 10ms per app, so 10Hz is 30% of a core and, because the captures are
    /// serial in this loop, it took Doom from 21.9 fps to 14.8. Nothing is in front
    /// while the deck is open, so that cost falls on nothing at all.
    pub(crate) card_watched: Duration,
    /// What the cards have cost since the last report: how many, and how long in
    /// capture and in fitting.
    pub(crate) card_count: u32,
    pub(crate) card_time: Duration,
    pub(crate) card_reported: Instant,
    /// When the front app's own frame was last kept as its card.
    pub(crate) front_carded: Instant,
    /// One compositor for every hosted app, started with the first of them. flipctl owns
    /// the panel throughout: sway runs headless and its frames reach the panel only
    /// because they are captured.
    pub(crate) host: Option<flipper_ui::sway::Host>,
    /// What each app's output was last set to, so an unchanged one is not re-moded on
    /// every turn of the loop.
    pub(crate) attention: std::collections::HashMap<String, flipper_ui::sway::Attention>,
    /// What it costs to put a hosted app's frame on the panel. A buffer of our own only
    /// when the app asked for the status bar, since painting it means owning the copy.
    pub(crate) app_view: Vec<flipper_ui::pixel::Gray8>,
    /// The status bar as an app borrows it, and how long it is: the panel's width for a
    /// landscape app, the panel's height for one that is turned. Refreshed on a clock
    /// rather than per frame, since the battery and the radios do not change at 60Hz.
    pub(crate) status_strip: Vec<flipper_ui::pixel::Gray8>,
    pub(crate) status_long: u16,
    /// Which app's top edge the status strip was drawn for, or None when there is no
    /// strip yet. A landscape bar is 256 long and a turned one 144, so wearing one on
    /// the wrong app is a garbled bar at best; the name is here too because two apps
    /// can be turned the same way and still want their own.
    pub(crate) strip_for: Option<(String, flipper_ui::Rotate)>,
    /// The app recording the panel, while one is: every frame committed goes to it too.
    pub(crate) rec_tap: Option<flipper_ui::screen_rec::Tap>,
    /// What a canvas app costs, per second while one is sending. The pixels arrive in
    /// the panel's own format, are expanded to RGB for Slint and reduced again on the
    /// way out, and the question is what that is worth.
    pub(crate) app_frames: u32,
    pub(crate) app_capture: Duration,
    pub(crate) app_commit: Duration,
    pub(crate) app_counted: Instant,
    /// Whether the app in front has ever drawn. An app that starts and shows nothing
    /// must not keep the panel, and "nothing yet" is not the same as "never".
    pub(crate) wl_drawn: bool,
    /// The spinner shown while an app starts, and which frame of it is up.
    pub(crate) app_starting: bool,
    pub(crate) app_spin: i32,
    /// Set when an app comes to the front, cleared by its first frame. A static app
    /// produces no damage, so waiting for some leaves whatever was on the panel: the
    /// deck, complete with its Kill button, until the app was touched.
    pub(crate) wl_fresh: bool,
    /// The keys the front app has been sent a press for and not yet the release. A
    /// release that arrives while flipctl has the keys still goes to the app: one it
    /// never got leaves the key held there, and its client repeats it.
    pub(crate) wl_held: Vec<FlipperKey>,
}

#[cfg(all(feature = "device", feature = "slint", feature = "wayland"))]
impl crate::panel::Shell {
    /// A recording ends when its app hangs up or quits.
    pub(crate) fn rec_tick(&mut self) {
        if let Some(tap) = self.hosting.rec_tap.as_mut() {
            let quit = !self.hosting.wl_apps.iter().any(|a| a.name == tap.owner());
            if quit || tap.over() {
                eprintln!("app            {} stops recording the panel", tap.owner());
                self.hosting.rec_tap = None;
                self.screen.set_recording(false);
                self.hosting.strip_for = None;
            } else {
                tap.front(self.hosting.wl_front.as_deref());
            }
        }
    }

    /// Apps that have not drawn yet, told to the compositor once they have a window.
    pub(crate) fn place_tick(&mut self) {
        if let Some(host) = self.hosting.host.as_mut() {
            for app in self.hosting.wl_apps.iter_mut().filter(|a| !a.placed) {
                let pid = app.session.pid();
                match host.claim(&app.place, pid) {
                    Ok(true) => {
                        app.placed = true;
                        // Moving a container focuses it, and an app that takes seconds
                        // to draw is placed long after the user has moved on: Doom
                        // finishing its startup took the keyboard off whatever was in
                        // front. Forgetting where the focus was sends it back there on
                        // this same turn.
                        self.hosting.focused_place = None;
                        eprintln!(
                            "app            {} placed on {} (pid {pid})",
                            app.name, app.place.output
                        );
                    }
                    Ok(false) => {}
                    Err(e) => eprintln!("app            {} cannot be placed: {e}", app.name),
                }
            }
        }
    }

    /// Apps that have ended: their cards and outputs go, and the panel goes back.
    pub(crate) fn reap_tick(&mut self) {
        {
            let mut at = 0;
            while at < self.hosting.wl_apps.len() {
                if self.hosting.wl_apps[at].session.alive() {
                    at += 1;
                    continue;
                }
                let gone = self.hosting.wl_apps.remove(at);
                eprintln!("app            {} ended", gone.name);
                if let Some(host) = self.hosting.host.as_mut() {
                    host.release(gone.place.clone(), gone.size.0, gone.size.1);
                }
                self.hosting.attention.remove(&gone.name);
                self.deck.recents.close(&gone.name);
                if let Some(sw) = self.deck.switcher.as_mut() {
                    if sw.drop_card(&gone.name) {
                        self.deck.dirty = true;
                        if sw.is_empty() {
                            self.deck.switcher = None;
                            self.screen.set_screen(self.deck.launched_from);
                        }
                    }
                }
                if self.hosting.wl_front.as_deref() == Some(gone.name.as_str()) {
                    self.hosting.wl_front = None;
                    self.screen.set_screen(self.deck.launched_from);
                    self.window.request_redraw();
                }
            }
        }
    }

    /// The keyboard follows the app in front onto its workspace.
    pub(crate) fn focus_tick(&mut self) {
        if let Some(host) = self.hosting.host.as_mut() {
            let want = self
                .hosting
                .wl_front
                .as_deref()
                .and_then(|name| self.hosting.wl_apps.iter().find(|a| a.name == name))
                .filter(|a| a.placed)
                .map(|a| a.place.clone());
            if let Some(place) = want {
                if self.hosting.focused_place.as_ref() != Some(&place.workspace) {
                    match host.focus(&place) {
                        Ok(()) => {
                            self.hosting.focused_place = Some(place.workspace);
                            eprintln!("app            keys go to {}", place.output);
                        }
                        Err(e) => eprintln!("app            cannot focus {}: {e}", place.output),
                    }
                }
            } else {
                self.hosting.focused_place = None;
            }
        }
    }

    /// Each app's output rate, by what is looking at it.
    pub(crate) fn attention_tick(&mut self) {
        if let Some(host) = self.hosting.host.as_mut() {
            // Every app the deck is showing, since every one of them is on screen.
            let watched: Vec<String> = self
                .deck
                .switcher
                .as_ref()
                .map(|sw| sw.shown().into_iter().map(str::to_string).collect())
                .unwrap_or_default();
            for app in self.hosting.wl_apps.iter() {
                let typing = matches!(self.keyboard.purpose, KbFor::App { .. });
                let want = if self.hosting.wl_front.as_deref() == Some(app.name.as_str()) && !typing
                {
                    // An app in front that has drawn the same picture for a while is
                    // not worth sixty repaints a second. Half a second of stillness at
                    // the front rate, so a pause between frames is not mistaken for an
                    // app that has settled.
                    if app.session.still() > 30 {
                        flipper_ui::sway::Attention::Calm
                    } else {
                        flipper_ui::sway::Attention::Front
                    }
                } else if watched.iter().any(|name| name == &app.name) {
                    flipper_ui::sway::Attention::Card
                } else {
                    flipper_ui::sway::Attention::Idle
                };
                if self.hosting.attention.get(&app.name) != Some(&want) {
                    if host.attend(&app.place, want, app.size.0, app.size.1).is_ok() {
                        self.hosting.attention.insert(app.name.clone(), want);
                    }
                }
            }
        }
    }

    /// A compositor that died, with every app it was hosting.
    pub(crate) fn host_tick(&mut self) {
        if self.hosting.host.as_mut().is_some_and(|h| !h.alive()) {
            let lost: Vec<String> = self.hosting.wl_apps.iter().map(|a| a.name.clone()).collect();
            eprintln!(
                "host           the compositor died, taking {} with it",
                if lost.is_empty() { "no apps".into() } else { lost.join(", ") }
            );
            for name in &lost {
                self.deck.recents.close(name);
            }
            self.hosting.wl_apps.clear();
            self.hosting.host = None;
            if self.hosting.wl_front.is_some() {
                self.hosting.wl_front = None;
                self.screen.set_screen(self.deck.launched_from);
                self.window.request_redraw();
            }
        }
    }
}
