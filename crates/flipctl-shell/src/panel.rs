//! The render loop: the panel or the compositor, the keys, and every screen's state.

/// The app list and an app form supply their own soft labels; the list has none.
#[cfg(feature = "slint")]
pub(crate) const EMPTY_BUTTONS: [String; 0] = [];

/// Start a console app, or bring the one already running forward.
///
/// Where frames go: the card itself, or a compositor that holds it.
///
/// `KmsSink` is what the boot menu, the installer and recovery use, and it is what
/// flipctl uses with no compositor around. `WlSink` is the same frames attached to a
/// surface, which is how flipctl runs under a compositor that owns the panel and,
/// unchanged, in a window on a desktop. Only the last step differs; the renderer
/// above knows nothing about either.
#[cfg(all(feature = "device", feature = "slint"))]
pub(crate) enum PanelOut {
    Kms(flipper_ui::kms::KmsSink),
    #[cfg(feature = "wayland")]
    Wl(flipper_ui::wl_sink::WlSink),
}

#[cfg(all(feature = "device", feature = "slint"))]
impl PanelOut {
    fn commit(
        &mut self,
        frame: flipper_ui::Frame<'_>,
        damage: flipper_ui::pixel::Rect,
    ) -> std::io::Result<()> {
        use flipper_ui::FrameSink;
        match self {
            Self::Kms(s) => s.commit(frame, damage),
            #[cfg(feature = "wayland")]
            Self::Wl(s) => s.commit(frame, damage),
        }
    }

    /// Keys, for the sink that also carries them. The KMS path reads evdev itself.
    fn poll_key(&mut self) -> Option<flipper_ui::KeyEvent> {
        match self {
            Self::Kms(_) => None,
            #[cfg(feature = "wayland")]
            Self::Wl(s) => {
                use flipper_ui::InputSource;
                s.poll()
            }
        }
    }

    fn flush_path(&self) -> String {
        match self {
            Self::Kms(s) => s.flush_path().to_string(),
            #[cfg(feature = "wayland")]
            Self::Wl(_) => "compositor".to_string(),
        }
    }

    fn format(&self) -> String {
        match self {
            Self::Kms(s) => s.format().to_string(),
            #[cfg(feature = "wayland")]
            Self::Wl(_) => "XRGB8888 via wl_shm".to_string(),
        }
    }
}

/// What asking for an app from outside its list came to.
#[cfg(all(feature = "device", feature = "slint"))]
pub(crate) enum Opened {
    /// It was running, and is in front now.
    #[cfg(feature = "wayland")]
    Front,
    /// Its install is under way, and the question is already on the panel.
    Queued,
    /// It is being started.
    Starting,
    /// It cannot start, and the panel says why.
    Refused,
}

/// Everything the loop knows about what is on the panel and what it is doing.
#[cfg(all(feature = "device", feature = "slint"))]
pub(crate) struct Shell {
    pub(crate) screen: flipper_ui::ui::Root,
    pub(crate) home: crate::screens::Home,
    pub(crate) app_list: crate::apps::AppList,
    pub(crate) deck: crate::switcher::Deck,
    pub(crate) mgr: crate::apps::Manager,
    pub(crate) nav: crate::demo::Nav,
    pub(crate) modal: crate::dialog::Modal,
    pub(crate) detail_page: crate::detail::Page,
    pub(crate) deps_view: crate::apps::DepsView,
    pub(crate) boot_screen: crate::screens::BootScreen,
    pub(crate) keyboard: crate::dialog::Keyboard,
    pub(crate) wifi_page: crate::wifi::Page,
    #[cfg(feature = "wayland")]
    pub(crate) hosting: crate::hosted::Hosting,
    pub(crate) usb: crate::dialog::UsbAsk,
    /// Which soft slot is showing its pressed state, and what to do when the flash
    /// ends. The prototype flashes first and acts after: `btn.press()`, then a 30ms
    /// timer calls `release()` and the handler. Acting immediately would switch the
    /// screen before the inverted button was ever drawn.
    pub(crate) press: Flash,
    /// How long a press shows before it acts.
    pub(crate) flash: std::time::Duration,
    /// The radios, as the Network rows last saw them.
    pub(crate) net_now: flipper_ui::net::Net,
}

/// A press that is shown before it is acted on.
///
/// The prototype does this with `btn.press()` and a 30ms timer that calls
/// `release()` and only then the handler, so the inverted state is always drawn
/// at least once. Two halves have to agree: what renders as pressed, and when
/// the action fires.
///
/// Owned here rather than by the components, which stay pure functions of a
/// `pressed` flag, because the action is on this side: opening a submenu,
/// spawning an app, starting a dependency check. Slint could own the animation
/// but not the deferral, and the loop repaints only when something changed, so
/// it would have to know about the flash anyway.
///
/// Owned in one place rather than per screen because the wiring was four
/// copies of the same three assignments, and the app list shipped without one:
/// its rows never inverted, and what looked like a flash was the menu's own,
/// still running as the screen changed.
#[cfg(all(feature = "device", feature = "slint"))]
#[derive(Default)]
pub(crate) struct Flash {
    until: Option<std::time::Instant>,
    key: Option<flipper_ui::FlipperKey>,
    /// Which soft slot inverts, when the press was a soft key rather than a
    /// row. `None` means the selected row inverts instead.
    slot: Option<usize>,
    /// True when the flash belongs to a dialog's buttons, which are drawn by
    /// the dialog rather than the screen underneath.
    dialog: bool,
}

#[cfg(all(feature = "device", feature = "slint"))]
impl Flash {
    /// Flash the selected row, then act.
    pub(crate) fn row(&mut self, key: flipper_ui::FlipperKey, now: std::time::Instant) {
        *self = Flash { until: Some(now), key: Some(key), slot: None, dialog: false };
    }
    /// Flash one soft-key slot, then act.
    pub(crate) fn soft(
        &mut self,
        key: flipper_ui::FlipperKey,
        slot: usize,
        now: std::time::Instant,
    ) {
        *self = Flash { until: Some(now), key: Some(key), slot: Some(slot), dialog: false };
    }
    /// Flash one slot and act on nothing: the key has already been handled
    /// elsewhere, which is the case for a key an app owns.
    pub(crate) fn only(&mut self, slot: usize, now: std::time::Instant) {
        *self = Flash { until: Some(now), key: None, slot: Some(slot), dialog: false };
    }
    /// Flash one of a dialog's buttons, then act.
    pub(crate) fn button(
        &mut self,
        key: flipper_ui::FlipperKey,
        slot: usize,
        now: std::time::Instant,
    ) {
        *self = Flash { until: Some(now), key: Some(key), slot: Some(slot), dialog: true };
    }
    /// Drop a flash without acting on it, for a screen change that has already
    /// happened.
    pub(crate) fn cancel(&mut self) {
        *self = Flash::default();
    }
    pub(crate) fn showing(&self) -> bool {
        self.until.is_some()
    }
    /// The selected row inverts only for a row press.
    pub(crate) fn row_pressed(&self) -> bool {
        self.showing() && self.slot.is_none()
    }
    /// The slot to invert on a screen's own soft bar, or -1.
    pub(crate) fn soft_slot(&self) -> i32 {
        match self.slot {
            Some(i) if !self.dialog => i as i32,
            _ => -1,
        }
    }
    /// The slot to invert on a dialog's buttons, or -1.
    pub(crate) fn dialog_slot(&self) -> i32 {
        match self.slot {
            Some(i) if self.dialog => i as i32,
            _ => -1,
        }
    }
    /// Once the flash has been seen, the key to act on and the slot it was.
    pub(crate) fn expired(
        &mut self,
        now: std::time::Instant,
    ) -> Option<(flipper_ui::FlipperKey, Option<usize>)> {
        if self.until.is_some_and(|until| now >= until) {
            let taken = std::mem::take(self);
            return taken.key.map(|k| (k, taken.slot));
        }
        None
    }
}

#[cfg(all(feature = "device", feature = "slint"))]
pub fn panel(
    kms_device: Option<&str>,
    max_frames: Option<u64>,
    auto: bool,
    bench: bool,
    remote: Option<String>,
    #[cfg_attr(not(feature = "remote"), allow(unused_variables))] assets: Option<String>,
    headless: bool,
    #[cfg_attr(not(feature = "remote"), allow(unused_variables))] peer: Option<String>,
    wayland: bool,
    kernels: flipper_ui::boot::Kernels,
) -> std::io::Result<()> {
    use std::time::{Duration, Instant};

    use flipper_ui::evdev::EvdevSource;
    use flipper_ui::kms::KmsSink;
    use flipper_ui::slint_render::{render_into, FlipperSlintPlatform};
    use flipper_ui::theme::timing;
    use flipper_ui::ui::Screen;
    #[cfg(feature = "remote")]
    use flipper_ui::FrameSink;
    use flipper_ui::{FlipperKey, Frame, InputSource, PANEL_H, PANEL_W};
    use slint::ComponentHandle;

    use crate::apps::{
        app_labels, app_rows, apply_app_list, apply_manager, manager_info_rows, manager_info_trail,
        offer_labels, offer_notice, AppList, AppRow, Deps, DepsView, Installing, Manager, Shop,
        Step, MANAGER_TITLE,
    };
    use crate::dialog::{
        apply_choice, apply_text_input, dialog_wrap, wrap_log, Dialog, DialogAct, KbFor, Keyboard,
        Modal, UsbAsk, DIALOG_MAX_LINES, DIALOG_TEXT_W, KB_WARNING_W,
    };
    #[cfg(feature = "wayland")]
    use crate::hosted::{
        paint_status, portrait_status, start_hosted, take_args, Away, Hosting, BROWSER_BUNDLE,
    };
    use crate::screens::{apply_boot, apply_idle, apply_status, apply_wifi, BootScreen, Home};
    #[cfg(feature = "wayland")]
    use crate::switcher::grey_image;
    use crate::switcher::{card_of, front_card, launch_card, open_screen, stash_front, Deck};
    use crate::{demo, detail, wifi};

    // Headless: the browser view is the only output and the only input, so cog
    // (or anything else) can keep the panel. Without it the panel is required.
    if headless && remote.is_none() {
        return Err(std::io::Error::other("--headless needs --remote ADDR"));
    }

    // A factory reset of the running profile cannot delete the live root, so it moves
    // it aside and reboots; the copy is only dead weight once the fresh root is the
    // one running, which is now. On its own thread because it shells out to the tools
    // and the panel is not waiting for it.
    let _ = std::thread::Builder::new()
        .name("reap-old".into())
        .spawn(flipper_ui::boot::reap_old_backups);

    let mut sink = if headless {
        None
    } else if wayland {
        #[cfg(feature = "wayland")]
        {
            let sink = flipper_ui::wl_sink::WlSink::new(PANEL_W, PANEL_H)?;
            eprintln!("surface        {PANEL_W}x{PANEL_H} on the compositor");
            Some(PanelOut::Wl(sink))
        }
        #[cfg(not(feature = "wayland"))]
        return Err(std::io::Error::other("rebuild with --features wayland"));
    } else {
        // A board without the panel still gets the browser view: it runs as headless
        // does, except that the buttons are still read. Only a panel that is absent;
        // one that is there and fails to open is a fault and stays fatal.
        match KmsSink::open(kms_device.map(std::path::Path::new)) {
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    && kms_device.is_none()
                    && remote.is_some() =>
            {
                eprintln!("panel          none: {e}");
                None
            }
            sink => {
                let sink = sink?;
                let (w, h) = sink.size();
                if (w, h) != (PANEL_W, PANEL_H) {
                    return Err(std::io::Error::other(format!(
                        "panel reports {w}x{h}, this build is compiled for {PANEL_W}x{PANEL_H}"
                    )));
                }
                Some(PanelOut::Kms(sink))
            }
        }
    };
    // Buttons are left alone in headless mode: whoever owns the panel owns them
    // too, and two readers both reacting would be confusing.
    // Under a compositor the keys come with the frames: it holds the input devices
    // and hands us key events on the same connection, so reading evdev as well would
    // be two readers of one press.
    //
    // The buttons are on i2c and their probe can fail or land after we start, so a
    // missing one is not fatal: draw regardless and keep looking, as the boot menu does.
    let look_for_input = !headless && !wayland;
    let mut input = if look_for_input {
        EvdevSource::open().map_err(|e| eprintln!("buttons        none yet: {e}")).ok()
    } else {
        None
    };
    let mut looked_for_input = Instant::now();
    // The pad and the motor, on the same terms as the buttons: not in headless or
    // under a compositor, and never fatal. Neither exists on every board, and the
    // pad reaches only the text-input screen, so a missing one costs that screen
    // a way in rather than costing anything else.
    let mut pad =
        if headless || wayland { None } else { flipper_ui::evdev::TouchpadSource::open().ok() };
    let mut buzz = if headless || wayland { None } else { flipper_ui::haptic::Haptic::open().ok() };
    // The LEDs are ours for the life of the process, on the same terms: the group
    // settings first, since the network LEDs' colours are worked out under them.
    // On a thread: the saved settings are in the metadata partition, which takes
    // sudo and a fifth of a second to read, and at boot waits for udev.
    if !headless && !wayland {
        let _ = std::thread::Builder::new().name("leds-restore".into()).spawn(|| {
            flipper_ui::leds::restore();
            flipper_ui::net_leds::start();
        });
    }

    // The browser view is a second sink over the same frames and a second source
    // of the same key events, so nothing downstream can tell a remote click from
    // a finger.
    #[cfg(feature = "remote")]
    let assets_dir: std::path::PathBuf = assets
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "crates/flipper-ui/assets/remote".into());
    #[cfg(feature = "remote")]
    let mut web = match remote.clone() {
        Some(addr) => {
            let dir = assets_dir.clone();
            // A port that is already taken must not cost the panel. It happened
            // repeatedly during development: a forgotten instance held 9999, every
            // start after that died here, and the panel went black with the real
            // fault three layers away. The browser view is a convenience; the panel
            // is the product.
            match flipper_ui::remote::RemoteView::bind_with_peer(&addr, dir, peer.clone()) {
                Ok(view) => {
                    eprintln!("remote view    http://{}/", view.addr());
                    if peer.is_some() {
                        eprintln!("comparison     /diff");
                    }
                    Some(view)
                }
                Err(e) => {
                    // Retried below rather than given up on. Not serving is worse
                    // than it looks: the compositor hands Back and the app switcher
                    // to flipctl through this endpoint, so without it those two keys
                    // stop working while everything else carries on, which reads as
                    // a UI bug rather than a bind that failed minutes earlier.
                    eprintln!("remote view    not serving on {addr} yet: {e}");
                    None
                }
            }
        }
        None => None,
    };
    #[cfg(not(feature = "remote"))]
    if remote.is_some() {
        return Err(std::io::Error::other("rebuild with --features remote"));
    }

    let window = FlipperSlintPlatform::install();
    // Radio state for the Network rows. Polled off-thread: `nmcli` takes tens of
    // milliseconds at best and the render loop cannot wait on it.
    let net = flipper_ui::net::NetSource::spawn();
    let mut shell = Shell {
        screen: demo::build(),
        home: Home {
            idle: flipper_ui::status::Idle::read_all(),
            link_scroll: 0,
            sensor_poll: Instant::now(),
            link_poll: Instant::now(),
            power_live: None,
            hdmi_live: None,
            talk: flipper_ui::mascot::Talk::new(0),
            talk_fresh: true,
        },
        app_list: AppList {
            apps: flipper_ui::bundle::discover_all(&flipper_ui::app::roots()),
            selected: 0i32,
            path: Vec::new(),
            scroll: 0i32,
            dirty: true,
        },
        deck: Deck {
            recents: flipper_ui::switcher::Recents::default(),
            switcher: None,
            card_images: Vec::new(),
            before_switcher: Screen::Menu,
            launched_from: Screen::Apps,
            swallow_release: None,
            dirty: false,
            card_stash: Instant::now(),
        },
        mgr: Manager {
            install: false,
            selected: 0i32,
            scroll: 0i32,
            info: None,
            dirty: false,
            shop: Shop::Closed,
            offers: Vec::new(),
            pickable: false,
            installing: None,
        },
        nav: demo::Nav {
            stack: vec![(&demo::MAIN, 0, 0)],
            selected: 0i32,
            scroll: 0i32,
            modem_entries: demo::modem_entries(),
            arrow: None,
            labels_shown: demo::SOFT_LABELS,
        },
        modal: Modal { dialog: None, notice: None, shown: (false, None) },
        detail_page: detail::Page {
            live: None,
            offset: 0i32,
            qr: false,
            parked: None,
            eth_selected: 0i32,
            eth_open: false,
            eth_scroll: 0.0f32,
            eth_content_h: 0.0f32,
            dirty: true,
            applying: detail::Applying::No,
            apply_rx: None,
        },
        deps_view: DepsView {
            stage: None,
            log: Vec::new(),
            offset: 0i32,
            follow: true,
            detached: false,
            missing: None,
        },
        boot_screen: BootScreen { menu: None, buzzed: false },
        keyboard: Keyboard {
            input: None,
            purpose: KbFor::Profile(String::new()),
            dirty: false,
            cursor_shown: false,
        },
        wifi_page: wifi::Page {
            selected: 0i32,
            live: None,
            modal: wifi::Modal::None,
            dirty: true,
            op: None,
            toast: None,
            spin: 0i32,
        },
        #[cfg(feature = "wayland")]
        hosting: Hosting {
            perflog: std::env::var_os("FLIPCTL_PERFLOG").is_some(),
            focused_place: None,
            wl_apps: Vec::new(),
            launch_args: None,
            wl_front: None,
            wl_since: Instant::now(),
            carded: Instant::now(),
            card_watched: std::env::var("FLIPCTL_CARD_MS")
                .ok()
                .and_then(|v| v.parse().ok())
                .map(Duration::from_millis)
                .unwrap_or(Duration::from_millis(100)),
            card_count: 0,
            card_time: Duration::ZERO,
            card_reported: Instant::now(),
            front_carded: Instant::now(),
            host: None,
            attention: std::collections::HashMap::new(),
            app_view: vec![
                flipper_ui::pixel::Gray8::BLACK;
                usize::from(PANEL_W) * usize::from(PANEL_H)
            ],
            status_strip: vec![
                flipper_ui::pixel::Gray8::WHITE;
                usize::from(PANEL_W)
                    * flipper_ui::theme::metric::STATUS_BAR_H as usize
            ],
            status_long: PANEL_W,
            strip_for: None,
            rec_tap: None,
            app_frames: 0,
            app_capture: Duration::ZERO,
            app_commit: Duration::ZERO,
            app_counted: Instant::now(),
            wl_drawn: false,
            app_starting: false,
            app_spin: 0i32,
            wl_fresh: false,
            wl_held: Vec::new(),
        },
        usb: UsbAsk {
            settle: Some(Instant::now()),
            asked: false,
            question: None,
            dirty: false,
            applying: None,
        },
        press: Flash::default(),
        flash: Duration::from_millis(timing::PRESS_FLASH_MS as u64),
        net_now: net.get(),
    };
    shell.screen.show().expect("show");
    // The bench makes frames by walking the menu selection, so it has to be on the
    // menu: on the idle dashboard the selection is not drawn, nothing is damaged, and
    // the run committed two frames and then waited out its timeout.
    if bench {
        shell.screen.set_screen(Screen::Menu);
    }
    shell.home.link_scroll = apply_idle(&shell.screen, &shell.home.idle, 0);

    // The socket a desktop hands a bundle to. Not fatal without it: the panel is the
    // product and the hand-off a convenience.
    let mut ipc = match flipper_ui::ipc::Listener::bind() {
        Ok(listener) => {
            flipper_ui::claim::recover();
            Some(listener)
        }
        Err(e) => {
            eprintln!("ipc            not listening: {e}");
            None
        }
    };

    eprintln!(
        "apps           {} found: {:?}",
        shell.app_list.apps.len(),
        shell.app_list.apps.iter().map(|a| &a.name).collect::<Vec<_>>()
    );

    // The last frame a hosted app put on the glass, kept only while one owns the
    // panel.
    //
    // A browser that connects is primed with the frame flipctl last drew for
    // itself, which is right on any of our own screens and wrong under an app: our
    // buffer still holds whatever was up before the app took over, so a viewer
    // arriving after an app had gone quiet was shown the starting spinner and
    // nothing after it. The app's own frames are not in that buffer, so they are
    // kept here.
    #[cfg(feature = "remote")]
    let mut app_frame_seen: Vec<flipper_ui::pixel::Gray8> = Vec::new();

    // Frame buffer is allocated once and reused, so the steady state does not
    // allocate. flipctl inherits this requirement; the boot menu and the
    // installer benefit from it.
    let mut frame = Vec::new();

    // The app a pending question belongs to, by name. Its card is what the user is
    // looking at while the question is up.
    // Start the install for one app, from the answer already given. Both the dialog's
    // Install and the log's Retry come through here, so a retry cannot drift from a
    // first attempt.
    macro_rules! start_install {
        ($idx:expr, $missing:expr) => {{
            let (log_tx, log_rx) = std::sync::mpsc::channel();
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            let m = $missing;
            let mine = m.clone();
            std::thread::Builder::new()
                .name("dep-install".into())
                .spawn(move || {
                    let r = flipper_ui::app::install(&m, |line| {
                        let _ = log_tx.send(line);
                    });
                    let _ = done_tx.send(r);
                })
                .ok();
            shell.deps_view.log.clear();
            shell.deps_view.offset = 0;
            shell.deps_view.follow = true;
            shell.deps_view.detached = false;
            shell.deps_view.missing = Some(mine);
            shell.deps_view.stage = Some(Deps::Installing($idx, log_rx, done_rx));
        }};
    }

    // The pending install, but only while its log is what the panel is showing. An
    // install whose log has been put aside is not in front of anything, and treating it
    // as the front card is how its tile ended up holding a picture of the menu: the
    // frame is stashed under the front card's name, here and once a second after.
    macro_rules! pending_front {
        () => {
            if shell.deps_view.detached {
                None
            } else {
                pending_app!()
            }
        };
    }

    macro_rules! pending_app {
        () => {
            match shell.deps_view.stage.as_ref() {
                Some(
                    Deps::Checking(i, _)
                    | Deps::Asking(i, _)
                    | Deps::Installing(i, ..)
                    | Deps::Done(i, _),
                ) => shell.app_list.apps.get(*i as usize).map(|a| a.name.as_str()),
                None => None,
            }
        };
    }

    // Set the app at this index going: check what it needs, on a thread, and put its
    // card in the deck. Ok on its row and a desktop handing its bundle over both come
    // through here, so the two cannot drift.
    macro_rules! begin_app {
        ($at:expr) => {{
            let at: i32 = $at;
            // The runtime an app is run through has to be there before anything else
            // happens: checked here rather than at the launch, so the answer is a
            // question on the panel and not a key that does nothing. Said the way the
            // unported rows say it, since it is the same kind of answer.
            let refused = shell.app_list.apps.get(at as usize).and_then(|entry| {
                flipper_ui::app::launcher_for(&shell.app_list.apps, entry)
                    .err()
                    .map(|why| (entry.name.clone(), why))
            });
            if let Some((name, why)) = refused {
                eprintln!("app            {name} {why}");
                let mut lines = vec![name];
                lines.extend(dialog_wrap(&why.split(' ').map(str::to_string).collect::<Vec<_>>()));
                shell.modal.dialog =
                    Some(Dialog { lines, left: "Back", right: "", act: DialogAct::None });
            } else if let Some(entry) = shell.app_list.apps.get(at as usize).cloned() {
                let (tx, rx) = std::sync::mpsc::channel();
                let for_check = entry.clone();
                std::thread::Builder::new()
                    .name("dep-check".into())
                    .spawn(move || {
                        let _ = tx.send(flipper_ui::app::missing(&for_check));
                    })
                    .ok();
                let front = front_card(
                    pending_front!(),
                    open_screen(shell.screen.get_screen(), &shell.nav.stack),
                );
                stash_front(&mut shell.deck.recents, front, &frame);
                // In the stack from the moment it is started, not from the moment it
                // succeeds: an app waiting on an install is something the user set
                // going, and its card is how they get back to the question.
                shell.deck.recents.open(&entry.name, flipper_ui::switcher::Kind::App);
                // Where Back from the app, or from its install, comes back to: the
                // step it was started from, which in the manager is the info page.
                shell.deck.launched_from = match shell.screen.get_screen() {
                    from @ (Screen::Manager | Screen::ManagerInfo) => from,
                    _ => Screen::Apps,
                };
                shell.deps_view.stage = Some(Deps::Checking(at, rx));
                shell.deps_view.log.clear();
                shell.deps_view.offset = 0;
            }
            shell.deps_view.stage.is_some()
        }};
    }

    // Back to the menu a screen was opened from, with that level's own crumb.
    //
    // Every screen that is not the menu leaves it the same way, and the trail has
    // to come back with it: the main menu draws none and a submenu draws its own.
    macro_rules! menu_again {
        () => {{
            let menu = shell.nav.stack.last().unwrap().0;
            demo::apply_menu(&shell.screen, menu, &shell.net_now);
            shell.screen.set_breadcrumb(demo::menu_trail(menu).as_str().into());
            shell.screen.set_screen(Screen::Menu);
        }};
    }

    // Closing the boot menu discards whatever it armed.
    //
    // An arm is a whole kernel and initrd loaded into the kexec staging area, ready
    // for a boot that is now not happening, and the kernel holds one image at a
    // time. Leaving it there costs that memory until something boots or arms again.
    macro_rules! close_boot {
        () => {
            if let Some(menu) = shell.boot_screen.menu.take() {
                if menu.holds_an_arm() {
                    flipper_ui::boot::disarm();
                    // The same sink as everything else the boot menu says, which is
                    // /dev/kmsg: the initramfs menu has no journal, and a story told
                    // half in dmesg and half in the journal is one nobody finds.
                    flipper_ui::logline!("boot menu      closed, disarming");
                }
            }
        };
    }

    // The line under the text field, for whatever the keyboard is collecting.
    macro_rules! kb_warning {
        ($input:expr) => {
            match &shell.keyboard.purpose {
                KbFor::Profile(name) => {
                    let being =
                        flipper_ui::boot::Profile { name: name.clone(), ..Default::default() };
                    let existing =
                        shell.boot_screen.menu.as_ref().map(|m| m.profiles()).unwrap_or(&[]);
                    flipper_ui::boot::rename_warning(&$input.text, &being, existing)
                }
                KbFor::Passphrase { error, .. } if !error.is_empty() => error.clone(),
                KbFor::Passphrase { .. } => wifi::passphrase_warning(&$input.text).into(),
                #[cfg(feature = "wayland")]
                KbFor::App { .. } => String::new(),
            }
        };
    }

    // Animated icons advance while a row is selected. Driven here rather than by
    // Slint's animation-tick so the loop knows a repaint is due.
    let mut tick = 0i32;
    let mut icon_tick = Instant::now();
    let mut last_selected = -1i32;
    // Set when a key is handled, cleared by the next commit, so the log shows the
    // real key-to-frame delay rather than a guess.
    let mut key_at: Option<Instant> = None;

    let mut frames = 0u64;
    // Commit latency is the number that matters: the SPI transfer alone is
    // 37152 bytes at 20MHz, about 14.9ms, and the driver re-sends the whole
    // frame on every atomic update.
    let mut render_total = Duration::ZERO;
    let mut commit_total = Duration::ZERO;
    let mut commit_worst = Duration::ZERO;
    let started = Instant::now();
    let mut last_auto = Instant::now();
    // The bar polls sysfs on its own cadence and only reports a change, so an
    // unchanged battery reading never dirties the screen.
    let mut status = flipper_ui::StatusSource::new(Duration::from_secs(1));
    // Merged queue so panel buttons and browser clicks take the same path.
    let mut pending_input: Vec<flipper_ui::KeyEvent> = Vec::new();
    // The browser view's presses, kept apart only so a console app in front can tell
    // them from the buttons: those it has to be handed, these the kernel has already
    // delivered. Everywhere else the two are the same thing and are read together.
    let mut pending_remote: Vec<flipper_ui::KeyEvent> = Vec::new();
    let keylog = std::env::var_os("FLIPCTL_KEYLOG").is_some();
    /// What paces one turn of the loop.
    ///
    /// Headless has no SPI transfer to wait on, so without this it spins a core
    /// rendering frames nobody asked for. The panel has no vblank either and its
    /// transfer already costs about 15ms, so a short sleep is enough to keep the loop
    /// off the input fds. A blocking poll(2) over EvdevSource::fds() is the next step,
    /// once there is a timer source to fold into it.
    ///
    /// Called wherever a turn ends, not only at the tail: a turn that leaves early
    /// still has to be paced, and the one that did not was the front-app path.
    fn pace(bench: bool) {
        if !bench {
            std::thread::sleep(Duration::from_millis(8));
        }
    }
    // Set when an app is launched, so the keys pressed before it existed are dropped
    // rather than acted on as if they were aimed at it.
    let mut drop_pending = false;

    #[cfg(feature = "remote")]
    let mut rebind = Instant::now();

    // Whether an app had the panel on the previous turn, so the turn it stops having
    // it can be committed in full.
    let mut was_app_panel = false;

    // The USB-C power question: asked once for each thing plugged in that speaks PD
    // and takes power from the Flipper, and from the Settings row whenever someone
    // wants it. The kernel's events are only a signal. The port is read once they
    // settle, which is after the contract is in place.
    let usb_watch = flipper_ui::usb_pd::Watch::spawn();
    // Steers the source while charging; paused while the popup changes the port.
    let charging = flipper_ui::charging::Charging::spawn();
    const USB_SETTLE: Duration = Duration::from_millis(500);
    // Off for now: the question is only asked from the Settings row.
    const USB_ASK_ON_PLUG: bool = false;

    // Put the question up, over whatever is on the panel. Over an app, the app's
    // last frame goes under the wash and the panel is ours until it is answered.
    macro_rules! ask_usb_power {
        ($port:expr) => {{
            let port: flipper_ui::usb_pd::Port = $port;
            #[cfg(feature = "wayland")]
            {
                let backdrop = shell
                    .hosting
                    .wl_front
                    .as_ref()
                    .filter(|_| shell.hosting.wl_drawn)
                    .and_then(|front| shell.hosting.wl_apps.iter_mut().find(|a| &a.name == front))
                    .and_then(|a| a.session.latest());
                shell.screen.set_choice_has_backdrop(backdrop.is_some());
                if let Some(grey) = backdrop {
                    shell.screen.set_choice_backdrop(grey_image(&grey, PANEL_W, PANEL_H));
                }
            }
            shell.press.cancel();
            shell.usb.question = Some((flipper_ui::usb_power::choice(&port), port));
            shell.usb.dirty = true;
        }};
    }

    let report = |frames: u64,
                  started: &Instant,
                  render_total: Duration,
                  commit_total: Duration,
                  commit_worst: Duration| {
        let elapsed = started.elapsed();
        eprintln!("frames        {frames}");
        eprintln!("elapsed       {:.2}s", elapsed.as_secs_f32());
        if frames > 0 {
            eprintln!("render mean   {:.2}ms", render_total.as_secs_f32() * 1000.0 / frames as f32);
            eprintln!("commit mean   {:.2}ms", commit_total.as_secs_f32() * 1000.0 / frames as f32);
            eprintln!("commit worst  {:.2}ms", commit_worst.as_secs_f32() * 1000.0);
            eprintln!("throughput    {:.1} fps sustained", frames as f32 / elapsed.as_secs_f32());
        }
    };

    // An app asked for from outside the list, by a desktop handing its bundle over or
    // by a network that wants signing in: to the front if it is already on the panel,
    // left alone if its install is under way, and otherwise started from the list open
    // on its own folder with it selected, so an install question lands where a press
    // on its row would have put it.
    macro_rules! open_app {
        ($at:expr, $why:expr) => {'open: {
            let at: usize = $at;
            let name = shell.app_list.apps[at].name.clone();
            #[cfg(feature = "wayland")]
            if shell.hosting.wl_apps.iter().any(|a| a.name == name) {
                shell.deck.switcher = None;
                shell.hosting.wl_front = Some(name.clone());
                shell.hosting.wl_since = Instant::now();
                shell.hosting.wl_drawn = false;
                shell.hosting.wl_fresh = true;
                shell.screen.set_screen(Screen::Apps);
                shell.deck.launched_from = Screen::Apps;
                shell.deck.recents.open(&name, flipper_ui::switcher::Kind::App);
                eprintln!("app            front is {name} (opened {})", $why);
                break 'open Opened::Front;
            }
            if shell.deps_view.stage.is_some() && pending_app!() == Some(name.as_str()) {
                shell.deps_view.detached = false;
                break 'open Opened::Queued;
            }
            shell.deck.switcher = None;
            shell.app_list.path = shell.app_list.apps[at].group.clone();
            let rows = app_rows(&shell.app_list.apps, &shell.app_list.path);
            shell.app_list.selected =
                rows.iter().position(|r| matches!(r, AppRow::App(i) if *i == at)).unwrap_or(0)
                    as i32;
            shell.app_list.scroll = 0;
            apply_app_list(
                &shell.screen,
                &app_labels(&shell.app_list.apps, &rows, &shell.app_list.path),
                shell.app_list.selected,
                &EMPTY_BUTTONS,
                shell.app_list.scroll,
                &shell.app_list.path,
            );
            shell.screen.set_screen(Screen::Apps);
            eprintln!("app            {name} opened {}", $why);
            if begin_app!(at as i32) {
                Opened::Starting
            } else {
                Opened::Refused
            }
        }};
    }

    // The keyboard an app asked for, put away: the app gets what was typed, or None
    // for a cancel, and the panel back with its current frame. Our own screen goes
    // back to the one it was over, unless something else has changed it since.
    #[cfg(feature = "wayland")]
    macro_rules! app_kb_done {
        ($typed:expr) => {
            if let KbFor::App { name, asked, over } =
                std::mem::replace(&mut shell.keyboard.purpose, KbFor::Profile(String::new()))
            {
                let typed: Option<String> = $typed;
                eprintln!(
                    "app            {name} text {}",
                    if typed.is_some() { "typed" } else { "cancelled" }
                );
                asked.typed(typed.as_deref());
                shell.keyboard.input = None;
                shell.press.cancel();
                if shell.screen.get_screen() == Screen::TextInput {
                    shell.screen.set_screen(over);
                }
                shell.hosting.wl_fresh = true;
                window.request_redraw();
            }
        };
    }

    // Open one of the detail screens from the menu row under the cursor.
    macro_rules! open_detail {
        ($which:expr) => {{
            let which: demo::Detail = $which;
            // A `5G Modem` entry opens its own modem.
            shell.detail_page.live = Some(if which == demo::Detail::Modem {
                detail::Live::modem(demo::modem_key(
                    &demo::rows(shell.nav.stack.last().unwrap().0),
                    shell.nav.selected,
                ))
            } else {
                detail::Live::open(which)
            });
            shell.detail_page.parked = None;
            shell.detail_page.offset = 0;
            shell.detail_page.qr = false;
            // Build the rows now rather than waiting for the poller: its first fetch
            // can equal the value the watch started with, in which case it never
            // reports dirty and the previous screen's rows would stay.
            shell.detail_page.dirty = true;
            shell.detail_page.applying = detail::Applying::No;
            shell.detail_page.apply_rx = None;
            // Push the crumb so the trail reads "> Settings > Battery info", which is
            // what the prototype's stack-derived breadcrumb gives.
            shell.nav.stack.last_mut().unwrap().1 = shell.nav.selected;
            shell.nav.stack.last_mut().unwrap().2 = shell.nav.scroll;
            let trail = demo::crumb(&shell.nav.stack, which.title());
            shell.screen.set_breadcrumb(trail.as_str().into());
            shell.screen.set_screen(match which {
                demo::Detail::Ethernet => Screen::Ethernet,
                demo::Detail::Modem => Screen::Modem,
                _ => Screen::Detail,
            });
            eprintln!("detail         {}", which.title());
        }};
    }

    // Turn Debug Mode, which adds or drops rows above its own and in the main menu, so
    // each level of the stack, the open one included, is pointed back at the row it
    // had selected. The Debug Mode row and the System Update page both come here.
    macro_rules! set_debug {
        ($on:expr) => {{
            let on: bool = $on;
            let top = shell.nav.stack.last_mut().unwrap();
            (top.1, top.2) = (shell.nav.selected, shell.nav.scroll);
            let held: Vec<_> = shell
                .nav
                .stack
                .iter()
                .map(|(menu, sel, _)| demo::rows(menu).get(*sel as usize).copied())
                .collect();
            flipper_ui::settings::set_debug_mode(on);
            eprintln!("settings       debug mode {}", if on { "on" } else { "off" });
            for ((menu, sel, scroll), row) in shell.nav.stack.iter_mut().zip(held) {
                let Some(row) = row else { continue };
                if let Some(at) = demo::rows(menu).iter().position(|r| std::ptr::eq(*r, row)) {
                    let moved = at as i32 - *sel;
                    *sel += moved;
                    *scroll = (*scroll + moved).max(0);
                }
            }
            (_, shell.nav.selected, shell.nav.scroll) = *shell.nav.stack.last().unwrap();
            demo::apply_menu(&shell.screen, shell.nav.stack.last().unwrap().0, &shell.net_now);
        }};
    }

    // Flip a toggle row. Debug Mode adds or drops rows above it and in the main menu,
    // so each level of the stack, the open one included, is pointed back at the row
    // it had selected.
    macro_rules! toggle {
        ($row:expr) => {{
            match $row.act {
                demo::Act::DebugMode => set_debug!(!flipper_ui::settings::debug_mode()),
                _ => {
                    net.set_airplane(!shell.net_now.airplane);
                    // Back on, every modem starts its search afresh.
                    if shell.net_now.airplane {
                        flipper_ui::modem_manager::reset_all_after(
                            flipper_ui::modem_manager::RADIO_SETTLE,
                        );
                    }
                }
            }
        }};
    }

    // The home screen, from wherever we are: what Back would drop on the way out of
    // each screen, dropped at once, and the menu back to its top. Esc does this from
    // our own screens, and an app does it with `POST /home` for an Esc it leaves.
    macro_rules! go_home {
        () => {{
            close_boot!();
            shell.detail_page.live = None;
            shell.detail_page.parked = None;
            shell.detail_page.qr = false;
            shell.detail_page.eth_open = false;
            shell.detail_page.eth_scroll = 0.0;
            shell.wifi_page.live = None;
            shell.wifi_page.op = None;
            shell.wifi_page.toast = None;
            shell.wifi_page.modal = wifi::Modal::None;
            shell.app_list.path.clear();
            shell.app_list.selected = 0;
            shell.app_list.scroll = 0;
            shell.mgr.info = None;
            // An install keeps going and its card leads back to the log, as when Back
            // leaves it; a finished one goes, with the card of a failure.
            match shell.deps_view.stage.take() {
                Some(stage @ Deps::Installing(..)) if !shell.deps_view.detached => {
                    shell.deps_view.stage = Some(stage);
                    stash_front(
                        &mut shell.deck.recents,
                        pending_app!().map(str::to_string),
                        &frame,
                    );
                    shell.deps_view.detached = true;
                }
                Some(Deps::Done(idx, Err(_))) if !shell.deps_view.detached => {
                    if let Some(entry) = shell.app_list.apps.get(idx as usize) {
                        shell.deck.recents.close(&entry.name);
                    }
                }
                Some(Deps::Done(..)) if !shell.deps_view.detached => {}
                other => shell.deps_view.stage = other,
            }
            shell.nav.stack.truncate(1);
            (_, shell.nav.selected, shell.nav.scroll) = shell.nav.stack[0];
            demo::apply_menu(&shell.screen, shell.nav.stack[0].0, &shell.net_now);
            shell.screen.set_breadcrumb("".into());
            shell.screen.set_screen(Screen::Idle);
            window.request_redraw();
        }};
    }

    loop {
        // The app in front asked for the background: for Back on its first step, or,
        // when true, for an Esc it left, which lands on the home screen.
        #[cfg(feature = "wayland")]
        let mut asked_leave: Option<bool> = None;
        // A desktop handing a bundle over: list it, start it or front it, and answer.
        // The reply says what was accepted, not what came of it: the outcome shows on
        // the panel as it does for a launch from the list.
        while let Some(req) = ipc.as_mut().and_then(|l| l.poll()) {
            let path = match req.request.clone() {
                flipper_ui::ipc::Request::Ping => {
                    req.ok("flipctl");
                    continue;
                }
                flipper_ui::ipc::Request::Open(path) => path,
                flipper_ui::ipc::Request::Keyboard { title, text, pid } => {
                    // Over the app that asked, and only while it is the one in front:
                    // the keys are going to it, so it is the only one that can expect
                    // them to come back as text.
                    #[cfg(feature = "wayland")]
                    {
                        let asker = shell
                            .hosting
                            .wl_front
                            .as_deref()
                            .filter(|_| {
                                shell.hosting.wl_drawn
                                    && shell.keyboard.input.is_none()
                                    && shell.usb.question.is_none()
                            })
                            .and_then(|name| shell.hosting.wl_apps.iter().find(|a| a.name == name))
                            .filter(|a| a.owns(pid));
                        if let Some(app) = asker {
                            eprintln!("app            {} asks for text", app.name);
                            shell.keyboard.input =
                                Some(flipper_ui::keyboard::TextInput::new(&title, &text));
                            shell.keyboard.purpose = KbFor::App {
                                name: app.name.clone(),
                                asked: req,
                                over: shell.screen.get_screen(),
                            };
                            shell.keyboard.dirty = true;
                            shell.press.cancel();
                            shell.screen.set_screen(Screen::TextInput);
                            window.request_redraw();
                        } else {
                            req.refused("only the app in front can ask, one at a time");
                        }
                    }
                    #[cfg(not(feature = "wayland"))]
                    {
                        let _ = (title, text, pid);
                        req.refused("no app is in front");
                    }
                    continue;
                }
                flipper_ui::ipc::Request::Leave { pid, home } => {
                    // Only from the app in front, the one the Back it answers went to.
                    #[cfg(feature = "wayland")]
                    {
                        let asker = shell
                            .hosting
                            .wl_front
                            .as_deref()
                            .and_then(|name| shell.hosting.wl_apps.iter().find(|a| a.name == name))
                            .filter(|a| a.owns(pid));
                        if asker.is_some() {
                            asked_leave = Some(home);
                            req.done();
                        } else {
                            req.refused("only the app in front can leave");
                        }
                    }
                    #[cfg(not(feature = "wayland"))]
                    {
                        let _ = (pid, home);
                        req.refused("no app is in front");
                    }
                    continue;
                }
                flipper_ui::ipc::Request::ScreenRecord { pid } => {
                    // From the app in front, which goes to the background as it is
                    // answered so that what it records is the screen underneath.
                    #[cfg(feature = "wayland")]
                    {
                        let asker = shell
                            .hosting
                            .wl_front
                            .as_deref()
                            .filter(|_| shell.hosting.rec_tap.is_none())
                            .and_then(|name| shell.hosting.wl_apps.iter().find(|a| a.name == name))
                            .filter(|a| a.owns(pid))
                            .map(|a| a.name.clone());
                        match asker {
                            Some(name) => match req
                                .stream()
                                .and_then(|s| flipper_ui::screen_rec::Tap::new(s, name.clone()))
                            {
                                Ok(tap) => {
                                    eprintln!("app            {name} records the panel");
                                    shell.hosting.rec_tap = Some(tap);
                                    asked_leave = Some(false);
                                    shell.screen.set_recording(true);
                                    shell.hosting.strip_for = None;
                                }
                                Err(e) => eprintln!("app            {name} cannot record: {e}"),
                            },
                            None => req.refused("only the app in front can record, one at a time"),
                        }
                    }
                    #[cfg(not(feature = "wayland"))]
                    {
                        let _ = pid;
                        req.refused("no app is in front");
                    }
                    continue;
                }
            };
            if !demo::can_host_apps() {
                req.err("cannot host apps");
                continue;
            }
            // A file copied a second ago is listed too.
            shell.app_list.apps = flipper_ui::bundle::discover_all(&flipper_ui::app::roots());
            shell.app_list.dirty = true;
            let at = match shell.app_list.apps.iter().position(|a| a.bundle == path) {
                Some(at) => at,
                None => match flipper_ui::bundle::read(&path, &[]) {
                    Ok(entry) => {
                        shell.app_list.apps.push(entry);
                        shell.app_list.apps.len() - 1
                    }
                    Err(flipper_ui::app::Skip::NotOurs) => {
                        req.err("not a flipctl app");
                        continue;
                    }
                    Err(flipper_ui::app::Skip::NotAppImage) => {
                        req.err("not an AppImage");
                        continue;
                    }
                    Err(flipper_ui::app::Skip::Unreadable(_)) => {
                        req.err("not found");
                        continue;
                    }
                },
            };
            let name = shell.app_list.apps[at].name.clone();
            match open_app!(at, "from a desktop") {
                #[cfg(feature = "wayland")]
                Opened::Front => req.ok(&format!("front {name}")),
                Opened::Queued => req.ok(&format!("queued {name}")),
                Opened::Starting => req.ok(&format!("starting {name}")),
                Opened::Refused => req.err(&format!("{name} cannot start; the panel says why")),
            }
        }

        // A recording ends when its app hangs up or quits. Its app coming back to the
        // front holds it, before that app's first frame is committed, so the recorder
        // never films itself.
        #[cfg(feature = "wayland")]
        if let Some(tap) = shell.hosting.rec_tap.as_mut() {
            let quit = !shell.hosting.wl_apps.iter().any(|a| a.name == tap.owner());
            if quit || tap.over() {
                eprintln!("app            {} stops recording the panel", tap.owner());
                shell.hosting.rec_tap = None;
                shell.screen.set_recording(false);
                shell.hosting.strip_for = None;
            } else {
                tap.front(shell.hosting.wl_front.as_deref());
            }
        }

        // An app's keyboard outlives nothing: the app that asked has gone, or is no
        // longer the one in front, so nobody is waiting for the text.
        #[cfg(feature = "wayland")]
        if matches!(&shell.keyboard.purpose, KbFor::App { name, .. } if shell.hosting.wl_front.as_deref() != Some(name.as_str()))
        {
            app_kb_done!(None);
        }

        #[cfg(feature = "remote")]
        if let Some(view) = web.as_mut() {
            // A browser opening mid-idle needs the screen as it stands; nothing
            // has changed, so nothing would otherwise be sent.
            if view.take_new_viewer() {
                // Whichever of the two is actually on the glass. Under an app that
                // is the app's last frame; our own buffer holds the screen it
                // covered, and sending that is how a viewer ended up watching a
                // spinner over an app that had already started.
                let showing: &[flipper_ui::pixel::Gray8] =
                    if app_frame_seen.is_empty() { &frame } else { &app_frame_seen };
                if !showing.is_empty() {
                    eprintln!(
                        "remote viewer  connected, sending the current {} frame",
                        if app_frame_seen.is_empty() { "panel" } else { "app" }
                    );
                    view.commit(
                        Frame::new(showing, PANEL_W, PANEL_H),
                        flipper_ui::Rect::new(0, 0, PANEL_W, PANEL_H),
                    )?;
                }
            }
            while let Some(event) = view.poll() {
                // Kept apart from the buttons until the console block has had them:
                // a simulated press has reached nothing yet, where a real one has
                // already been delivered to the VT by the kernel.
                pending_remote.push(event);
            }
        }
        if let Some(sink) = sink.as_mut() {
            while let Some(event) = sink.poll_key() {
                pending_input.push(event);
            }
        }
        // Not every turn: opening them walks /dev/input.
        if look_for_input && input.is_none() && looked_for_input.elapsed() >= Duration::from_secs(1)
        {
            looked_for_input = Instant::now();
            if let Ok(source) = EvdevSource::open() {
                eprintln!("buttons        appeared");
                input = Some(source);
            }
        }
        if let Some(input) = input.as_mut() {
            while let Some(event) = input.poll() {
                pending_input.push(event);
            }
        }

        // An app that has just started has no window yet, so the compositor cannot be
        // told which one is the app's until it draws. Asked every turn until it takes,
        // which is a single IPC call and stops as soon as it lands.
        #[cfg(feature = "wayland")]
        if let Some(host) = shell.hosting.host.as_mut() {
            for app in shell.hosting.wl_apps.iter_mut().filter(|a| !a.placed) {
                let pid = app.session.pid();
                match host.claim(&app.place, pid) {
                    Ok(true) => {
                        app.placed = true;
                        // Moving a container focuses it, and an app that takes seconds
                        // to draw is placed long after the user has moved on: Doom
                        // finishing its startup took the keyboard off whatever was in
                        // front. Forgetting where the focus was sends it back there on
                        // this same turn.
                        shell.hosting.focused_place = None;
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

        // An app that has ended, whether it was asked to or crashed on its own: its
        // card goes, its output goes back, and the panel returns to whatever the app
        // was opened from. A card that leads to a dead process is worse than no card.
        #[cfg(feature = "wayland")]
        {
            let mut at = 0;
            while at < shell.hosting.wl_apps.len() {
                if shell.hosting.wl_apps[at].session.alive() {
                    at += 1;
                    continue;
                }
                let gone = shell.hosting.wl_apps.remove(at);
                eprintln!("app            {} ended", gone.name);
                if let Some(host) = shell.hosting.host.as_mut() {
                    host.release(gone.place.clone(), gone.size.0, gone.size.1);
                }
                shell.hosting.attention.remove(&gone.name);
                shell.deck.recents.close(&gone.name);
                if let Some(sw) = shell.deck.switcher.as_mut() {
                    if sw.drop_card(&gone.name) {
                        shell.deck.dirty = true;
                        if sw.is_empty() {
                            shell.deck.switcher = None;
                            shell.screen.set_screen(shell.deck.launched_from);
                        }
                    }
                }
                if shell.hosting.wl_front.as_deref() == Some(gone.name.as_str()) {
                    shell.hosting.wl_front = None;
                    shell.screen.set_screen(shell.deck.launched_from);
                    window.request_redraw();
                }
            }
        }

        // The keyboard goes to the workspace that is focused, and placing a window
        // does not focus it: an app moved onto its own output stayed unfocused, so
        // every key went to whichever app had the focus before. Checked here rather
        // than at each launch, because a card coming forward and a window being placed
        // are two ways into the same state, and one IPC call per change is the cost.
        #[cfg(feature = "wayland")]
        if let Some(host) = shell.hosting.host.as_mut() {
            let want = shell
                .hosting
                .wl_front
                .as_deref()
                .and_then(|name| shell.hosting.wl_apps.iter().find(|a| a.name == name))
                .filter(|a| a.placed)
                .map(|a| a.place.clone());
            if let Some(place) = want {
                if shell.hosting.focused_place.as_ref() != Some(&place.workspace) {
                    match host.focus(&place) {
                        Ok(()) => {
                            shell.hosting.focused_place = Some(place.workspace);
                            eprintln!("app            keys go to {}", place.output);
                        }
                        Err(e) => eprintln!("app            cannot focus {}: {e}", place.output),
                    }
                }
            } else {
                shell.hosting.focused_place = None;
            }
        }

        // How fast each app's output runs, by what is looking at it: the panel, the
        // deck, or nothing. One IPC call per change, and none when nothing changed.
        #[cfg(feature = "wayland")]
        if let Some(host) = shell.hosting.host.as_mut() {
            // Every app the deck is showing, since every one of them is on screen.
            let watched: Vec<String> = shell
                .deck
                .switcher
                .as_ref()
                .map(|sw| sw.shown().into_iter().map(str::to_string).collect())
                .unwrap_or_default();
            for app in shell.hosting.wl_apps.iter() {
                let typing = matches!(shell.keyboard.purpose, KbFor::App { .. });
                let want =
                    if shell.hosting.wl_front.as_deref() == Some(app.name.as_str()) && !typing {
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
                if shell.hosting.attention.get(&app.name) != Some(&want) {
                    if host.attend(&app.place, want, app.size.0, app.size.1).is_ok() {
                        shell.hosting.attention.insert(app.name.clone(), want);
                    }
                }
            }
        }

        // A launch on the last turn means everything still queued predates the app that
        // now has the panel: dropped rather than delivered, because Back and AppSwitch
        // put the front app away and would have retired this one before it ever drew.
        // Emptied here, above the block that consumes the queue: below it, which is
        // where this started, the keys had already been delivered.
        if drop_pending {
            drop_pending = false;
            pending_input.clear();
            pending_remote.clear();
        }

        // The battery, the radios and the modem. Above the front-app block, because
        // an app that borrows the status bar wears what this reads: polled below it,
        // the borrowed bar was lifted once at launch and then said the same thing for
        // as long as the app was in front.
        if let Some(now) = status.poll() {
            #[cfg(feature = "wayland")]
            {
                // The bar an app wears over its own frame is drawn from the scene's own
                // numbers, so it is worth lifting again once they have changed.
                shell.hosting.strip_for = None;
            }
            apply_status(&shell.screen, now);
            // The Ethernet row follows the bar: no watcher says when a cable goes in.
            if std::ptr::eq(shell.nav.stack.last().unwrap().0, &demo::NETWORK)
                && shell.screen.get_screen() == Screen::Menu
            {
                demo::apply_menu(&shell.screen, &demo::NETWORK, &shell.net_now);
            }
            eprintln!(
                "status         battery {}% charging={} eth={:?} wifi={} modem={}",
                now.battery, now.charging, now.ethernet, now.wifi_connected, now.modem_available
            );
        }
        // The Desktop card follows the HDMI cable. Started while the card is up, kept
        // under the deck, dropped anywhere else.
        match shell.screen.get_screen() {
            Screen::Menu if shell.screen.get_menu_head_card() => {
                let w = shell.home.hdmi_live.get_or_insert_with(|| {
                    flipper_ui::watch::Watch::spawn(
                        "watch-hdmi",
                        Duration::from_secs(1),
                        String::new(),
                        demo::hdmi_info,
                    )
                });
                if w.take_dirty() {
                    shell.screen.set_menu_head_info(w.get().as_str().into());
                }
            }
            Screen::Switcher => {}
            _ => shell.home.hdmi_live = None,
        }

        // The browser view's retry is machine work too: a port busy at startup frees
        // up on its own, and waiting for the panel to come back before noticing meant
        // a long app session ran deaf to the end of it.
        // A port that was taken at startup will not stay taken: the usual cause is
        // an older instance still shutting down, and the endpoint carries the two
        // keys the compositor reserves for us, so keep trying rather than running on
        // half deaf.
        #[cfg(feature = "remote")]
        if web.is_none() && remote.is_some() && rebind.elapsed() >= Duration::from_secs(5) {
            rebind = Instant::now();
            let addr = remote.clone().unwrap_or_default();
            let dir = assets_dir.clone();
            if let Ok(view) =
                flipper_ui::remote::RemoteView::bind_with_peer(&addr, dir, peer.clone())
            {
                eprintln!("remote view    http://{}/ (bound on retry)", view.addr());
                web = Some(view);
            }
        }

        // Housekeeping that belongs to the machine rather than to the screen, and so
        // runs whoever owns the panel. It sits above the front-app section because that
        // section ends in a `continue` once an app is drawing: anything below it is
        // skipped for as long as an app is in front. A launch waiting on its dependency
        // check was skipped exactly that way, so `flipctl open` on a second app answered
        // "starting" and then never started it until a key press took the loop down the
        // other path.
        // Every app is a client of one compositor, so a compositor fault is not one
        // app's problem but all of them at once. Said plainly rather than left as a
        // panel of dead cards, and the next launch starts a new one.
        #[cfg(feature = "wayland")]
        if shell.hosting.host.as_mut().is_some_and(|h| !h.alive()) {
            let lost: Vec<String> = shell.hosting.wl_apps.iter().map(|a| a.name.clone()).collect();
            eprintln!(
                "host           the compositor died, taking {} with it",
                if lost.is_empty() { "no apps".into() } else { lost.join(", ") }
            );
            for name in &lost {
                shell.deck.recents.close(name);
            }
            shell.hosting.wl_apps.clear();
            shell.hosting.host = None;
            if shell.hosting.wl_front.is_some() {
                shell.hosting.wl_front = None;
                shell.screen.set_screen(shell.deck.launched_from);
                window.request_redraw();
            }
        }

        // The USB-C port, whoever owns the panel: a phone plugged in is news over
        // an app as much as over the menu.
        if usb_watch.take_dirty() {
            shell.usb.settle = Some(Instant::now() + USB_SETTLE);
        }
        if shell.usb.settle.is_some_and(|at| Instant::now() >= at) {
            shell.usb.settle = None;
            if let Some(port) = flipper_ui::usb_pd::Port::read() {
                if port.partner.is_none() {
                    shell.usb.asked = false;
                    // Unplugged mid-question: nothing is left to answer it about.
                    if shell.usb.question.take().is_some() {
                        shell.press.cancel();
                        shell.usb.dirty = true;
                        #[cfg(feature = "wayland")]
                        {
                            shell.hosting.wl_fresh = true;
                        }
                    }
                } else if USB_ASK_ON_PLUG
                    && port.worth_asking()
                    && !shell.usb.asked
                    && shell.usb.question.is_none()
                    && shell.usb.applying.is_none()
                {
                    shell.usb.asked = true;
                    eprintln!("usb power      something to power is plugged in, asking");
                    ask_usb_power!(port);
                }
                // The Settings row shows the set on offer.
                if shell.screen.get_screen() == Screen::Menu {
                    demo::apply_menu(
                        &shell.screen,
                        shell.nav.stack.last().unwrap().0,
                        &shell.net_now,
                    );
                }
            }
        }
        if let Some(rx) = shell.usb.applying.as_ref() {
            match rx.try_recv() {
                Ok(result) => {
                    shell.usb.applying = None;
                    shell.usb.settle = Some(Instant::now());
                    if let Err(e) = result {
                        eprintln!("usb power      not changed: {e}");
                        shell.modal.dialog = Some(Dialog {
                            lines: vec!["Could not change".into(), "USB-C1 power output".into()],
                            left: "Back",
                            right: "",
                            act: DialogAct::None,
                        });
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => shell.usb.applying = None,
            }
        }

        match shell.deps_view.stage.take() {
            Some(Deps::Checking(idx, rx)) => match rx.try_recv() {
                Ok(m) if m.is_empty() => {
                    // Nothing missing: start it, no questions.
                    if let Some(entry) = shell.app_list.apps.get(idx as usize) {
                        {
                            let _ = entry;
                            // Back comes back to where begin_app! said it was started.
                            if matches!(
                                shell.deck.launched_from,
                                Screen::Manager | Screen::ManagerInfo
                            ) {
                                shell.mgr.dirty = true;
                            }
                            #[cfg(feature = "wayland")]
                            {
                                let args = take_args(&mut shell.hosting.launch_args, &entry.name);
                                shell.hosting.wl_front = start_hosted(
                                    entry,
                                    &shell.app_list.apps,
                                    &mut shell.hosting.host,
                                    &mut shell.hosting.wl_apps,
                                    &args,
                                );
                                shell.hosting.wl_since = Instant::now();
                                shell.hosting.wl_drawn = false;
                                shell.hosting.wl_fresh = true;
                                // As above: a press that predates the app is not a
                                // request to leave it.
                                drop_pending = true;
                                if shell.hosting.wl_front.is_some() {
                                    shell
                                        .deck
                                        .recents
                                        .open(&entry.name, flipper_ui::switcher::Kind::App);
                                    continue;
                                }
                            }
                            continue;
                        }
                    }
                }
                Ok(m) => {
                    eprintln!(
                        "app            {} needs {}",
                        shell.app_list.apps.get(idx as usize).map_or("?", |a| a.name.as_str()),
                        m.summary()
                    );
                    // Name what is being agreed to: consenting to an install
                    // without being told what is not consent.
                    let count = m.apt.len();
                    let mut lines = vec![format!(
                        "Install {count} package{}?",
                        if count == 1 { "" } else { "s" }
                    )];
                    lines.extend(dialog_wrap(&m.apt));
                    shell.modal.dialog = Some(Dialog {
                        lines,
                        left: "Cancel",
                        right: "Install",
                        act: DialogAct::InstallDeps,
                    });
                    shell.deps_view.stage = Some(Deps::Asking(idx, m));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    shell.deps_view.stage = Some(Deps::Checking(idx, rx));
                }
                Err(_) => {}
            },
            Some(Deps::Installing(idx, log_rx, done_rx)) => {
                while let Ok(line) = log_rx.try_recv() {
                    shell.deps_view.log.extend(wrap_log(&line));
                }
                match done_rx.try_recv() {
                    Ok(result) => {
                        if let Err(e) = &result {
                            eprintln!("app            install failed: {e}");
                            // Only when it is not already there: stderr is
                            // streamed into the log, so the reason for a failed
                            // apt run has usually been shown once already and the
                            // title says it failed.
                            if !shell.deps_view.log.iter().any(|l| e.contains(l.trim())) {
                                shell.deps_view.log.extend(wrap_log(e));
                            }
                        }
                        if shell.deps_view.detached {
                            // Done, so the log is worth seeing again: this is where Ready or
                            // Failed is said, and where the Run key sits. Not over a hosted
                            // app, though -- taking the panel from something the user is
                            // using, to announce a build, is worse than letting them come
                            // back to it through the card.
                            #[cfg(feature = "wayland")]
                            let busy = shell.hosting.wl_front.is_some();
                            #[cfg(not(feature = "wayland"))]
                            let busy = false;
                            eprintln!(
                                "app            {} finished while its log was hidden: {}{}",
                                shell
                                    .app_list
                                    .apps
                                    .get(idx as usize)
                                    .map_or("?", |a| a.name.as_str()),
                                if result.is_ok() { "ok" } else { "failed" },
                                if busy { ", staying hidden" } else { ", showing it" }
                            );
                            shell.deps_view.detached = busy;
                        }
                        shell.deps_view.stage = Some(Deps::Done(idx, result));
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        shell.deps_view.stage = Some(Deps::Installing(idx, log_rx, done_rx));
                    }
                    Err(_) => {
                        shell.deps_view.stage =
                            Some(Deps::Done(idx, Err("install thread died".into())))
                    }
                }
            }
            other => shell.deps_view.stage = other,
        }

        // The browser page can install and remove too, and it is a different thread
        // with no idea what is on the panel. It is told what is running, so it
        // refuses to delete one of those, and it says when it has changed the
        // folder, so the list here is looked at again rather than going stale.
        #[cfg(feature = "remote")]
        if let Some(view) = web.as_ref() {
            #[cfg(feature = "wayland")]
            view.set_running(shell.hosting.wl_apps.iter().map(|a| a.name.clone()).collect());
            #[cfg(not(feature = "wayland"))]
            view.set_running(Vec::new());
            if view.take_apps_changed() {
                shell.app_list.apps = flipper_ui::bundle::discover_all(&flipper_ui::app::roots());
                shell.app_list.dirty = true;
                if let Shop::Open(offers) = &shell.mgr.shop {
                    shell.mgr.offers = offer_labels(offers, &flipper_ui::app::roots());
                }
                shell.mgr.dirty = true;
                eprintln!(
                    "apps           {} found after a change from the page",
                    shell.app_list.apps.len()
                );
            }
        }

        // Debug Mode, from the System Update page.
        #[cfg(feature = "remote")]
        if let Some(on) = web.as_ref().and_then(|view| view.take_debug()) {
            if on != flipper_ui::settings::debug_mode() {
                set_debug!(on);
                window.request_redraw();
            }
        }

        // An app the page asked to start. Taken out of the borrow first, because
        // starting one touches half the loop's state, and then run through exactly
        // the path a key press takes: the runtime check and the question about
        // missing packages are the same whoever pressed it.
        #[cfg(feature = "remote")]
        {
            let from_page = web.as_ref().and_then(|view| view.take_launch());
            if let Some(key) = from_page {
                match shell.app_list.apps.iter().position(|a| a.key == key) {
                    Some(at) => {
                        eprintln!("apps           starting {key} from the page");
                        let _ = begin_app!(at as i32);
                    }
                    None => {
                        eprintln!("apps           the page asked for {key}, which is not here")
                    }
                }
            }
        }

        // The catalogue, whenever the thread that asked for it has an answer. Here
        // rather than in the key handler because it arrives on its own schedule and
        // the tab is showing a notice until it does.
        if let Shop::Opening(rx) = &shell.mgr.shop {
            use std::sync::mpsc::TryRecvError;
            match rx.try_recv() {
                Ok(Ok(offers)) => {
                    eprintln!("apps           catalogue: {} on offer", offers.len());
                    shell.mgr.offers = offer_labels(&offers, &flipper_ui::app::roots());
                    shell.mgr.pickable = true;
                    shell.mgr.shop = Shop::Open(offers);
                    shell.mgr.dirty = true;
                }
                Ok(Err(e)) => {
                    eprintln!("apps           catalogue: {e:?}");
                    shell.mgr.offers = offer_notice(&e.short());
                    shell.mgr.pickable = false;
                    shell.mgr.shop = Shop::Shut;
                    shell.mgr.dirty = true;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    shell.mgr.offers = offer_notice("the app catalogue did not answer");
                    shell.mgr.pickable = false;
                    shell.mgr.shop = Shop::Shut;
                    shell.mgr.dirty = true;
                }
            }
        }

        // An install under way. The dialog it was confirmed in is also where it
        // reports, so the question turns into progress in place.
        if let Some(inst) = &mut shell.mgr.installing {
            use flipper_ui::app::human_size;
            use std::sync::mpsc::TryRecvError;
            let mut ended = None;
            loop {
                match inst.rx.try_recv() {
                    Ok(Step::Begin(name, at, of)) => {
                        inst.name = name;
                        inst.at = at;
                        inst.of = of;
                        inst.so_far = 0;
                    }
                    Ok(Step::Fetching(so_far, total)) => {
                        inst.so_far = so_far;
                        inst.total = total;
                    }
                    Ok(Step::Failed(e)) => {
                        ended = Some(Err(e));
                        break;
                    }
                    Ok(Step::Done) => {
                        ended = Some(Ok(()));
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        ended = Some(Err("the install stopped".into()));
                        break;
                    }
                }
            }
            match ended {
                None => {
                    let which = if inst.of > 1 {
                        format!("{} ({} of {})", inst.name, inst.at + 1, inst.of)
                    } else {
                        inst.name.clone()
                    };
                    shell.modal.dialog = Some(Dialog {
                        lines: vec![
                            which,
                            format!(
                                "{} of {}",
                                human_size(inst.so_far),
                                human_size(inst.total.max(inst.so_far))
                            ),
                        ],
                        left: "",
                        right: "",
                        act: DialogAct::None,
                    });
                }
                Some(outcome) => {
                    let name = inst.name.clone();
                    shell.mgr.installing = None;
                    // Whatever happened, something may now be on disk that was not
                    // before: a queue can fail on its second file with its first one
                    // installed, so the lists are rebuilt either way.
                    shell.app_list.apps =
                        flipper_ui::bundle::discover_all(&flipper_ui::app::roots());
                    shell.app_list.dirty = true;
                    if let Shop::Open(offers) = &shell.mgr.shop {
                        shell.mgr.offers = offer_labels(offers, &flipper_ui::app::roots());
                    }
                    shell.mgr.dirty = true;
                    shell.modal.dialog = match outcome {
                        Ok(()) => {
                            eprintln!("apps           {name} installed");
                            // Said rather than implied. The row behind this changes
                            // to "installed" either way, but a download that ends in
                            // the dialog simply vanishing reads as one that gave up.
                            // It closes by itself once read, since nothing is asked.
                            let lines = vec![name, "installed".into()];
                            shell.modal.notice = Some((
                                lines.clone(),
                                Instant::now() + Duration::from_millis(timing::NOTICE_MS as u64),
                            ));
                            Some(Dialog { lines, left: "Back", right: "", act: DialogAct::None })
                        }
                        Err(e) => {
                            eprintln!("apps           {name} not installed: {e}");
                            let words: Vec<String> =
                                e.split(' ').map(str::to_string).collect::<Vec<_>>();
                            let mut lines = vec![name];
                            lines.extend(dialog_wrap(&words));
                            Some(Dialog { lines, left: "Back", right: "", act: DialogAct::None })
                        }
                    };
                }
            }
        }

        // The Apps list, drawn again once it is the screen: after a rediscovery, or
        // the first time it is shown at all. Flag-driven rather than every pass,
        // because handing Slint a fresh model is a change even when the rows are
        // identical, and doing that on a still screen repaints the panel forever.
        if shell.app_list.dirty && shell.screen.get_screen() == Screen::Apps {
            shell.app_list.dirty = false;
            let rows = app_rows(&shell.app_list.apps, &shell.app_list.path);
            shell.app_list.selected = shell.app_list.selected.min((rows.len() as i32 - 1).max(0));
            shell.app_list.scroll = shell.app_list.scroll.min(shell.app_list.selected);
            apply_app_list(
                &shell.screen,
                &app_labels(&shell.app_list.apps, &rows, &shell.app_list.path),
                shell.app_list.selected,
                &EMPTY_BUTTONS,
                shell.app_list.scroll,
                &shell.app_list.path,
            );
        }

        // The manager's list, drawn again when it comes back from behind an app it
        // started: the body it draws into is the Apps screen's too.
        if shell.mgr.dirty && shell.screen.get_screen() == Screen::Manager {
            shell.mgr.dirty = false;
            apply_manager(
                &shell.screen,
                &shell.app_list.apps,
                &shell.mgr.offers,
                shell.mgr.pickable,
                shell.mgr.install,
                shell.mgr.selected,
                shell.mgr.scroll,
            );
        }

        // The host compositor runs with no input devices at all: flipctl holds the
        // buttons, so every press is forwarded, physical and simulated alike, but for
        // AppSwitch, and Back to an app that does not take it. Those two are what
        // sends an app to the background, and an app that takes Back asks for that
        // itself when it has no step left to go back.
        // Not while the USB-C question is up: it has the panel and the keys.
        #[cfg(feature = "wayland")]
        if let Some(front) = shell.hosting.wl_front.clone().filter(|_| {
            shell.usb.question.is_none() && !matches!(shell.keyboard.purpose, KbFor::App { .. })
        }) {
            let mut leave = asked_leave.map(|home| if home { Away::Home } else { Away::Back });
            let takes_back = shell.hosting.wl_apps.iter().any(|a| a.name == front && a.takes_back);
            for event in pending_input.drain(..).chain(pending_remote.drain(..)) {
                if keylog {
                    eprintln!("key            {:?} down={} to {front}", event.key, event.down);
                }
                match event.key {
                    FlipperKey::AppSwitch => {
                        if event.down {
                            leave = Some(Away::Deck);
                        }
                    }
                    FlipperKey::Back if !takes_back => {
                        if event.down {
                            leave.get_or_insert(Away::Back);
                        }
                    }
                    key => {
                        if let Some(app) =
                            shell.hosting.wl_apps.iter_mut().find(|a| a.name == front)
                        {
                            // A portrait app's directions are its own: the compositor turns
                            // its frame onto the glass, so the panel's up is the page's
                            // right and the d-pad has to turn with it. `Ok` and the soft
                            // row are named buttons and pass through untouched.
                            let sent = app.rotate.turn_key(key);
                            app.session.key(u32::from(sent.to_evdev()), event.down);
                            // What the app was given is what has to come back up: a held
                            // direction is tracked turned, or the release lands on a key
                            // the app never saw held.
                            shell.hosting.wl_held.retain(|k| *k != sent);
                            if event.down {
                                shell.hosting.wl_held.push(sent);
                            }
                            // The frame this press causes is the one being waited for,
                            // so the app is quick again before it draws rather than a
                            // tenth of a second afterwards.
                            app.session.stir();
                        }
                    }
                }
            }

            // Read, fit, commit. The app draws into its own compositor, we take the
            // frame, scale it to the panel and put it there ourselves, which is what
            // makes chrome over an app, a transition between two of them and a live
            // card for one in the background all possible at all.
            for app in shell.hosting.wl_apps.iter_mut() {
                let on = app.name == front;
                app.session.stream(on);
            }

            if let Some(app) = shell.hosting.wl_apps.iter_mut().find(|a| a.name == front) {
                let read = Instant::now();
                // Read on the app's own thread, so the next frame is being fetched
                // while this one goes out over SPI. The first frame after coming to
                // the front is taken as it is: an app that is not changing is still
                // what should be on the panel.
                let taken =
                    if shell.hosting.wl_fresh { app.session.latest() } else { app.session.fresh() };
                if let Some(bytes) = taken {
                    let captured = read.elapsed();
                    shell.hosting.wl_fresh = false;
                    // Nothing to convert and nothing to scale: the reader hands over a
                    // panel-sized greyscale frame, which is exactly what the sink takes.
                    // An app that asked for the status bar gets a copy with our own top
                    // rows painted in, which is the one case worth 36KB.
                    let (wants_status, turn) = (app.status, app.rotate);
                    let ready: &[flipper_ui::pixel::Gray8] = if wants_status {
                        shell
                            .hosting
                            .app_view
                            .copy_from_slice(flipper_ui::pixel::from_bytes(&bytes));
                        paint_status(
                            &mut shell.hosting.app_view,
                            &shell.hosting.status_strip,
                            shell.hosting.status_long,
                            turn,
                        );
                        &shell.hosting.app_view
                    } else {
                        flipper_ui::pixel::from_bytes(&bytes)
                    };
                    let put = Instant::now();
                    let all = flipper_ui::pixel::Rect::new(0, 0, PANEL_W, PANEL_H);
                    if let Some(sink) = sink.as_mut() {
                        if let Err(e) =
                            sink.commit(flipper_ui::Frame::new(ready, PANEL_W, PANEL_H), all)
                        {
                            eprintln!("app            frame not shown: {e}");
                        }
                    }
                    if let Some(tap) = shell.hosting.rec_tap.as_mut() {
                        tap.frame(Some(&front), ready, PANEL_W, PANEL_H);
                    }
                    // The browser view shows the panel, so it gets the same frame, and
                    // only while somebody is looking.
                    #[cfg(feature = "remote")]
                    if let Some(view) = web.as_mut() {
                        if view.viewers() > 0 {
                            let _ =
                                view.commit(flipper_ui::Frame::new(ready, PANEL_W, PANEL_H), all);
                        }
                    }
                    // Kept for a viewer who has not connected yet. Only while the
                    // browser view is up at all, since it is a panel-sized copy.
                    #[cfg(feature = "remote")]
                    if web.is_some() {
                        app_frame_seen.clear();
                        app_frame_seen.extend_from_slice(ready);
                    }
                    shell.hosting.app_frames += 1;
                    shell.hosting.app_capture += captured;
                    shell.hosting.app_commit += put.elapsed();
                    shell.hosting.wl_drawn = true;
                    // Its card is the frame itself, shared rather than copied.
                    if shell.hosting.front_carded.elapsed() >= Duration::from_secs(1) {
                        shell.hosting.front_carded = Instant::now();
                        shell.deck.recents.snapshot(&front, bytes.clone());
                        shell.deck.dirty = true;
                    }
                }
            }

            // The status bar the app is borrowing, refreshed once a second. Rendered
            // from flipctl's own scene rather than assembled here, so it is the same
            // bar, in the same font, saying the same things as everywhere else. The
            // app draws nothing and has nothing to ask for: it loses its top 13 pixels
            // and gains a clock, a battery and the radios.
            // Lifted when the status has actually moved, not on a clock. The bar has
            // no seconds hand: it shows the battery, the radios and the modem, and the
            // poller says when any of those changed. A second's worth of rendering a
            // frame of our own to copy thirteen rows out of it, every second an app is
            // in front, bought nothing.
            if let Some(turn) = shell
                .hosting
                .wl_apps
                .iter()
                .find(|a| a.name == front && a.status)
                .map(|a| a.rotate)
                .filter(|turn| shell.hosting.strip_for.as_ref() != Some(&(front.clone(), *turn)))
            {
                // Recorded only once there is a strip to show for it, so a render
                // that failed is tried again on the next turn rather than leaving the
                // app wearing whatever the last app's bar said.
                let lifted = if turn == flipper_ui::Rotate::None {
                    // Landscape: flipctl's own bar, taken from its own scene, so it is
                    // the same bar in the same font rather than a copy of the idea.
                    window.request_redraw();
                    render_into(&window, &mut frame).is_some() && {
                        let rows =
                            usize::from(PANEL_W) * flipper_ui::theme::metric::STATUS_BAR_H as usize;
                        shell.hosting.status_long = PANEL_W;
                        // Rebuilt rather than truncated: a turned app leaves a strip as
                        // long as the panel's height, and truncate cannot grow it back
                        // to the panel's width for a landscape one.
                        shell.hosting.status_strip.clear();
                        shell.hosting.status_strip.extend_from_slice(&frame[..rows]);
                        true
                    }
                } else {
                    // Turned: the bar has to be drawn to the length it will occupy,
                    // which is the panel's height, so the rendered one cannot be reused.
                    // Nothing is replaced when the render fails, so the pair stays whole
                    // and the next turn tries again.
                    match portrait_status(&window, &shell.screen, PANEL_H) {
                        Some(strip) => {
                            shell.hosting.status_long = PANEL_H;
                            shell.hosting.status_strip = strip;
                            true
                        }
                        None => false,
                    }
                };
                if lifted {
                    shell.hosting.strip_for = Some((front.clone(), turn));
                }
            }

            // What hosting costs, once a second, because it is the number that decides
            // whether compositing every app is the right trade. Counted always and
            // said only when asked: the counters are cheap and the line is not.
            if shell.hosting.app_frames > 0
                && shell.hosting.app_counted.elapsed() >= Duration::from_secs(1)
            {
                let secs = shell.hosting.app_counted.elapsed().as_secs_f32();
                if shell.hosting.perflog {
                    eprintln!(
                        "app            {front} {:.1} fps, capture {:.1} ms, fit and commit {:.1} ms",
                        shell.hosting.app_frames as f32 / secs,
                        shell.hosting.app_capture.as_secs_f32() * 1000.0 / shell.hosting.app_frames as f32,
                        shell.hosting.app_commit.as_secs_f32() * 1000.0 / shell.hosting.app_frames as f32,
                    );
                }
                shell.hosting.app_frames = 0;
                shell.hosting.app_capture = Duration::ZERO;
                shell.hosting.app_commit = Duration::ZERO;
                shell.hosting.app_counted = Instant::now();
            }

            // An app that has gone, or one that has shown nothing at all since it
            // started, must not keep the panel: flipctl would go on committing the
            // last frame with no way back.
            let alive = shell
                .hosting
                .wl_apps
                .iter_mut()
                .find(|a| a.name == front)
                .is_some_and(|a| a.session.alive());
            let silent = !shell.hosting.wl_drawn
                && shell.hosting.wl_since.elapsed() > Duration::from_secs(10);
            if !alive || silent {
                if alive {
                    eprintln!("app            {front} drew nothing in 10s, giving the panel back");
                } else {
                    eprintln!("app            {front} exited, giving the panel back");
                    if let Some(at) = shell.hosting.wl_apps.iter().position(|a| a.name == front) {
                        let gone = shell.hosting.wl_apps.remove(at);
                        if let Some(host) = shell.hosting.host.as_mut() {
                            host.release(gone.place.clone(), gone.size.0, gone.size.1);
                        }
                        shell.hosting.attention.remove(&gone.name);
                        // And its card, which the reaper further up would have closed
                        // had it still been in wl_apps: this branch takes it out first,
                        // so an app that ended while it was in front used to leave a
                        // card behind that led nowhere.
                        shell.deck.recents.close(&gone.name);
                    }
                }
                shell.hosting.wl_front = None;
                shell.screen.set_screen(shell.deck.launched_from);
                window.request_redraw();
            }

            if let Some(away) = leave {
                // Left running, not stopped: an app in the background is the point of
                // a switcher, and its output keeps drawing for its card.
                eprintln!("app            {front} to the background");
                // Released before it goes: the Back it asked to leave on is usually
                // still down, and a release that came to us instead would leave the
                // key held in the app, which its client repeats.
                if let Some(app) = shell.hosting.wl_apps.iter_mut().find(|a| a.name == front) {
                    for key in shell.hosting.wl_held.drain(..) {
                        app.session.key(u32::from(key.to_evdev()), false);
                    }
                }
                shell.hosting.wl_front = None;
                window.request_redraw();
                match away {
                    // The deck opens over the screen the app was started from, not
                    // over the app: Back from the deck is the way out, and it must
                    // not land back inside what it was opened over.
                    Away::Deck => {
                        shell.deck.before_switcher = shell.deck.launched_from;
                        shell.deck.swallow_release = Some(FlipperKey::AppSwitch);
                        shell.deck.switcher =
                            Some(flipper_ui::switcher::Switcher::open(&shell.deck.recents, true));
                        shell.deck.dirty = true;
                        shell.screen.set_screen(Screen::Switcher);
                    }
                    Away::Back => shell.screen.set_screen(shell.deck.launched_from),
                    Away::Home => go_home!(),
                }
            }

            // Anything that exited in the background, so its card stops claiming it
            // is running and its output goes back to the host rather than being
            // leaked, since sway can create an output and cannot destroy one.
            let mut ended: Vec<(flipper_ui::sway::Placement, (u32, u32), String)> = Vec::new();
            shell.hosting.wl_apps.retain_mut(|a| {
                if a.session.alive() {
                    true
                } else {
                    eprintln!("app            {} exited", a.name);
                    ended.push((a.place.clone(), a.size, a.name.clone()));
                    false
                }
            });
            for (place, size, name) in ended {
                if let Some(host) = shell.hosting.host.as_mut() {
                    host.release(place, size.0, size.1);
                }
                shell.hosting.attention.remove(&name);
            }

            // With an app on the panel, none of flipctl's own screens are visible: not
            // on the panel, which has the app's frame, and not in the browser view,
            // which gets the same. So the rest of the loop, some two thousand lines of
            // deck rebuilds, dialog models, screen pollers and timers, is work nobody
            // can see, and it measured at about 9ms of every 29ms frame.
            //
            // Keys are collected further up, and everything else waits until the panel
            // is ours again, where taking it back forces a full repaint anyway.
            //
            // Paced before leaving, because the sleep that paces a turn is at the far
            // end of the loop and this skips it. On the panel the SPI transfer hides
            // that; headless there is nothing to wait on, and the loop spun a whole
            // core for as long as an app was in front.
            //
            // Waiting on the app's next frame rather than on the clock: a frame reaches
            // the panel as soon as it exists instead of up to a pace late, and an app
            // that has settled wakes the loop thirty times a second instead of a
            // hundred and twenty. The wait is short while frames are flowing, because
            // this is also the loop that serves the buttons, and a key cannot wait
            // longer than the frame it is meant to cause.
            // Nothing below this may be work the loop owes every turn: this `continue`
            // skips the whole rest of the body, and what has to happen whoever owns the
            // panel goes in the housekeeping section above instead.
            if leave.is_none() && shell.hosting.wl_front.is_some() && shell.hosting.wl_drawn {
                if bench {
                    continue;
                }
                if let Some(app) = shell
                    .hosting
                    .wl_apps
                    .iter()
                    .find(|a| Some(a.name.as_str()) == shell.hosting.wl_front.as_deref())
                {
                    let cap = if app.session.still() > 30 { 33 } else { 8 };
                    app.session.wait_ready(Duration::from_millis(cap));
                } else {
                    pace(bench);
                }
                continue;
            }
        }

        // Nothing of ours can tell a simulated press from a real one, and nothing of
        // ours should: only the console block cares, because only it has to decide
        // whether the kernel has already delivered the key.
        pending_input.append(&mut pending_remote);

        for event in pending_input.drain(..) {
            // Every key, with the state that decides what happens to it. Behind an
            // environment variable because it is one line per press and the useful
            // question is always "did this reach us at all, and what were we
            // showing": FLIPCTL_KEYLOG=1.
            if keylog {
                eprintln!(
                    "key            {:?} down={} screen={:?} switcher={} front={:?}",
                    event.key,
                    event.down,
                    shell.screen.get_screen(),
                    shell.deck.switcher.is_some(),
                    {
                        #[cfg(feature = "wayland")]
                        {
                            shell.hosting.wl_front.as_deref()
                        }
                        #[cfg(not(feature = "wayland"))]
                        {
                            Option::<&str>::None
                        }
                    }
                );
            }
            // The USB-C question owns every key while it is up, over anything at all.
            // The key that answers it has its release swallowed too, so the screen
            // underneath never sees half a press.
            if shell.usb.question.is_some() {
                if !event.down {
                    if shell.deck.swallow_release == Some(event.key) {
                        shell.deck.swallow_release = None;
                    }
                    continue;
                }
                match event.key {
                    FlipperKey::Up => shell.usb.question.as_mut().unwrap().0.up(),
                    FlipperKey::Down => shell.usb.question.as_mut().unwrap().0.down(),
                    FlipperKey::Escape | FlipperKey::Back => {
                        shell.deck.swallow_release = Some(event.key);
                        shell.press.button(FlipperKey::Escape, 0, Instant::now() + shell.flash);
                    }
                    FlipperKey::Ok | FlipperKey::Run => {
                        shell.deck.swallow_release = Some(event.key);
                        shell.press.button(FlipperKey::Run, 4, Instant::now() + shell.flash);
                    }
                    _ => {}
                }
                shell.usb.dirty = true;
                continue;
            }

            // The keyboard an app asked for owns every key, as the question above
            // does: AppSwitch would leave it up with nobody looking, and Back is
            // the keyboard's own. Done and Cancel answer the app.
            #[cfg(feature = "wayland")]
            if matches!(shell.keyboard.purpose, KbFor::App { .. }) {
                if !event.down {
                    let front = shell.hosting.wl_front.as_deref();
                    if let Some(app) =
                        shell.hosting.wl_apps.iter_mut().find(|a| Some(a.name.as_str()) == front)
                    {
                        let sent = app.rotate.turn_key(event.key);
                        if shell.hosting.wl_held.contains(&sent) {
                            shell.hosting.wl_held.retain(|k| *k != sent);
                            app.session.key(u32::from(sent.to_evdev()), false);
                            continue;
                        }
                    }
                }
                let Some(input) = shell.keyboard.input.as_mut() else { continue };
                if !event.down {
                    if input.release(event.key) {
                        shell.keyboard.dirty = true;
                    }
                    continue;
                }
                match event.key {
                    FlipperKey::Escape => shell.press.only(0, Instant::now() + shell.flash),
                    FlipperKey::Run => shell.press.only(4, Instant::now() + shell.flash),
                    _ => {}
                }
                match input.key(event.key, true) {
                    Some(flipper_ui::keyboard::Exit::Save(text)) => app_kb_done!(Some(text)),
                    Some(flipper_ui::keyboard::Exit::Cancel) => app_kb_done!(None),
                    None => shell.keyboard.dirty = true,
                }
                continue;
            }

            // The keyboard is the one screen that cares when a key is let go: a
            // held OK on the shift key latches caps lock.
            if !event.down {
                if shell.deck.swallow_release == Some(event.key) {
                    shell.deck.swallow_release = None;
                    continue;
                }
                if let Some(sw) = shell.deck.switcher.as_mut() {
                    shell.deck.dirty = true;
                    match sw.key(event.key) {
                        Some(flipper_ui::switcher::Action::Close) => {
                            eprintln!(
                                "switcher       closing back to {:?}",
                                shell.deck.before_switcher
                            );
                            shell.deck.switcher = None;
                            // Back to the screen the deck was opened over. Nothing is
                            // focused and the recents order is untouched, so every app
                            // that was running still is, one Tab away. A question that
                            // was waiting when the deck opened is still waiting, so that
                            // comes back instead, wherever it was asked.
                            shell.screen.set_screen(
                                if (shell.deps_view.stage.is_some() && !shell.deps_view.detached)
                                    || shell.modal.dialog.is_some()
                                {
                                    Screen::Apps
                                } else {
                                    shell.deck.before_switcher
                                },
                            );
                        }
                        Some(flipper_ui::switcher::Action::Launch(name, kind)) => {
                            shell.deck.switcher = None;
                            // A card for an app that is still being installed has nothing to
                            // launch: what it leads back to is the log.
                            if shell.deps_view.stage.is_some()
                                && pending_app!() == Some(name.as_str())
                            {
                                shell.deps_view.detached = false;
                                eprintln!("app            back to the install log (card)");
                                continue;
                            }
                            launch_card(
                                &shell.screen,
                                &mut shell.deck.recents,
                                &mut shell.nav.stack,
                                &name,
                                kind,
                                &shell.net_now,
                            );
                            shell.mgr.dirty |= name == MANAGER_TITLE;
                        }
                        Some(flipper_ui::switcher::Action::Kill(name, _)) => {
                            // Dropping the session signals the app's process group, so a
                            // game and the shell that launched it go together. The host
                            // compositor stays up for the other apps, so its output and
                            // workspace are handed back separately, just below.
                            #[cfg(feature = "wayland")]
                            if let Some(at) =
                                shell.hosting.wl_apps.iter().position(|a| a.name == name)
                            {
                                let gone = shell.hosting.wl_apps.remove(at);
                                // The output goes back to the host rather than being
                                // abandoned: sway can create an output and cannot destroy
                                // one, so an afternoon of launching and killing would climb
                                // to HEADLESS-40.
                                if let Some(host) = shell.hosting.host.as_mut() {
                                    host.release(gone.place.clone(), gone.size.0, gone.size.1);
                                }
                                shell.hosting.attention.remove(&gone.name);
                                drop(gone);
                                if shell.hosting.wl_front.as_deref() == Some(name.as_str()) {
                                    shell.hosting.wl_front = None;
                                    shell.screen.set_screen(shell.deck.launched_from);
                                    window.request_redraw();
                                }
                                shell.deck.recents.close(&name);
                                eprintln!("app            {name} killed");
                                continue;
                            }
                            // Nothing to stop: a screen leaves the stack and that is the
                            // whole of it.
                            shell.deck.recents.close(&name);
                        }
                        None => {}
                    }
                    continue;
                }

                if shell.screen.get_screen() == Screen::TextInput {
                    if let Some(input) = shell.keyboard.input.as_mut() {
                        if input.release(event.key) {
                            shell.keyboard.dirty = true;
                        }
                    }
                }
                // The passphrase is shown for as long as OK is down and no longer:
                // it is on screen in plain text, and a key that had to be pressed
                // twice to hide it again would be a way to leave it there.
                if shell.screen.get_screen() == Screen::Wifi && event.key == FlipperKey::Ok {
                    if let wifi::Modal::Details(d) = &mut shell.wifi_page.modal {
                        if d.reveal {
                            d.reveal = false;
                            shell.wifi_page.dirty = true;
                        }
                    }
                }
                continue;
            }
            // With the deck open, nothing underneath sees a press.
            //
            // The switcher acts on releases, so a press went straight past it to
            // whatever it was drawn over: Back closed the deck on its release and
            // popped a menu level on its press, landing a level above where the
            // user had been. Everything the deck does with a key it does on the way
            // up, so a press has nowhere else to go.
            if shell.deck.switcher.is_some() {
                continue;
            }

            key_at = Some(Instant::now());
            // Report which on-screen slot a soft key sits under, so the log
            // proves the labels line up with the hardware instead of us
            // assuming it.
            let slot = FlipperKey::SOFT_ROW.iter().position(|k| *k == event.key);
            let menu_labels = demo::menu_labels(
                demo::rows(shell.nav.stack.last().unwrap().0)
                    .get(shell.nav.selected as usize)
                    .copied(),
            );
            match slot {
                Some(i) if menu_labels[i].is_empty() => {
                    eprintln!("key {} -> slot {i}, no label", event.key.name())
                }
                Some(i) => {
                    eprintln!("key {} -> slot {i} \"{}\"", event.key.name(), menu_labels[i])
                }
                None => eprintln!("key {}", event.key.name()),
            }
            eprintln!(
                "  handled on   screen={:?} switcher={} stack={}",
                shell.screen.get_screen(),
                if shell.deck.switcher.is_some() { "open" } else { "closed" },
                shell.nav.stack.len()
            );

            // A labelled soft key must do something, or the label is a lie.
            let on_menu_now = shell.screen.get_screen() == Screen::Menu;
            let labels: &[&str; 5] = if on_menu_now { &menu_labels } else { &demo::IDLE_LABELS };
            let labelled_soft = slot.is_some_and(|i| !labels[i].is_empty());

            // Tab belongs to the system, not to whatever is in front. It is
            // handled before the focused app is offered the key, which is what
            // lets a second app be brought forward at all. With nothing running
            // there is nothing to switch between, so it does nothing.
            // Say why nothing happened: an empty stack is a state the user cannot
            // see, and a key that silently does nothing is the hardest kind of
            // thing to report.
            if event.key == FlipperKey::AppSwitch
                && shell.deck.switcher.is_none()
                && shell.deck.recents.is_empty()
            {
                eprintln!("switcher       nothing running to switch to");
            }
            if event.key == FlipperKey::AppSwitch
                && shell.deck.switcher.is_none()
                && !shell.deck.recents.is_empty()
            {
                // A question stays asked. Switching away hides it, dismissing the
                // switcher brings it back, and it is still waiting for the same
                // answer: an install that needed approving is not something to lose
                // because the user looked at something else first.
                let inside_app = matches!(shell.screen.get_screen(), Screen::AppLog);
                // What the user is looking at is the top card when it is a focused
                // app or one of our tracked screens, and either way that is what
                // the panel is showing right now.
                let front = front_card(
                    pending_front!(),
                    open_screen(shell.screen.get_screen(), &shell.nav.stack),
                );
                // Something of ours in front means the focus starts one below it,
                // which is what makes Tab twice a switch to the previous app. An
                // app waiting on a question counts: it is what the user is looking
                // at.
                let on_top = front.is_some() || inside_app;
                // And it is the most recent thing by definition. Without this the
                // stack keeps whatever order it had, so a card that was in front
                // without being launched sat in the second slot: the very slot the
                // focus starts on, which made every switch land back on it.
                if let Some(name) = front.as_deref() {
                    let kind =
                        shell.deck.recents.kind(name).unwrap_or(flipper_ui::switcher::Kind::App);
                    shell.deck.recents.open(name, kind);
                }
                stash_front(&mut shell.deck.recents, front, &frame);
                // Where dismissing the deck lands: the last screen of ours the user
                // was on, which is never an app and never the deck itself. Recording
                // the screen as it stands sent Back into the app the deck had been
                // opened over, which is the one thing Back from the deck must not do:
                // it is the way out, and the app stays running either way.
                shell.deck.before_switcher = match shell.screen.get_screen() {
                    Screen::AppLog | Screen::Switcher => shell.deck.launched_from,
                    other => other,
                };
                eprintln!("switcher       opened over {:?}", shell.deck.before_switcher);
                shell.deck.swallow_release = Some(FlipperKey::AppSwitch);
                shell.deck.switcher =
                    Some(flipper_ui::switcher::Switcher::open(&shell.deck.recents, on_top));
                shell.deck.dirty = true;
                shell.press.cancel();
                shell.screen.set_screen(Screen::Switcher);
                continue;
            }

            // Esc goes home from any of our screens, at any depth, where Back goes one
            // step. It drops at once what Back would drop on the way out of each. A
            // dialog answers Esc with its own button, and nothing still running is
            // left: a profile update, a dependency check, a boot menu action or a boot
            // under way. Acted on at once:
            // the slot carries no label, so there is no press to show first.
            if event.key == FlipperKey::Escape
                && shell.modal.dialog.is_none()
                && matches!(
                    shell.screen.get_screen(),
                    Screen::Menu
                        | Screen::Detail
                        | Screen::Ethernet
                        | Screen::Wifi
                        | Screen::Modem
                        | Screen::Boot
                        | Screen::Apps
                        | Screen::AppLog
                        | Screen::Manager
                        | Screen::ManagerInfo
                )
                && !matches!(&shell.detail_page.live, Some(detail::Live::Profile(p)) if p.busy())
                && !matches!(
                    shell.deps_view.stage.as_ref().filter(|_| !shell.deps_view.detached),
                    Some(Deps::Checking(..))
                )
                && (shell.screen.get_screen() != Screen::Boot
                    || shell.boot_screen.menu.as_ref().is_some_and(|m| m.can_leave()))
            {
                go_home!();
                eprintln!("screen         idle (esc)");
                continue;
            }

            // The dependency flow owns the keys while it is on screen. Its dialog
            // goes through the normal dialog path below; the log does not, because
            // it scrolls.
            if let Some(stage) =
                shell.deps_view.stage.as_ref().filter(|_| !shell.deps_view.detached)
            {
                match stage {
                    Deps::Checking(..) => continue,
                    Deps::Installing(..) => {
                        // Scroll, or leave. What must not happen is cancelling: an apt run
                        // stopped halfway leaves packages half configured. Leaving is not
                        // cancelling -- the install has its own thread and keeps sending
                        // lines into deps_log -- and a slow install cannot hold the panel
                        // for its whole length. Back is labelled on this screen, so it has
                        // to do something.
                        match event.key {
                            FlipperKey::Down => shell.deps_view.offset += 1,
                            FlipperKey::Up => {
                                shell.deps_view.offset = (shell.deps_view.offset - 1).max(0);
                                shell.deps_view.follow = false;
                            }
                            FlipperKey::Escape | FlipperKey::Back => {
                                // The card is what leads back here, so it gets the log as
                                // it looked when it was put aside. Without this the tile
                                // carries whatever it was last given -- nothing at all for
                                // an install started from the row, since the app has no
                                // output to draw one from yet.
                                stash_front(
                                    &mut shell.deck.recents,
                                    pending_app!().map(str::to_string),
                                    &frame,
                                );
                                shell.deps_view.detached = true;
                                shell.screen.set_screen(shell.deck.launched_from);
                                eprintln!("app            left the install log; it keeps going");
                            }
                            _ => {}
                        }
                        continue;
                    }
                    Deps::Done(idx, result) => {
                        let idx = *idx;
                        let ok = result.is_ok();
                        match event.key {
                            FlipperKey::Down => shell.deps_view.offset += 1,
                            FlipperKey::Up => {
                                shell.deps_view.offset = (shell.deps_view.offset - 1).max(0)
                            }
                            // A failed install, started again from here under the same
                            // word the dialog used. Without it the way back is out to the
                            // list and in again, answering a question already answered.
                            FlipperKey::Run if !ok => {
                                match (
                                    shell.app_list.apps.get(idx as usize).cloned(),
                                    shell.deps_view.missing.clone(),
                                ) {
                                    (Some(entry), Some(m)) => {
                                        eprintln!(
                                            "app            installing for {} again",
                                            entry.name
                                        );
                                        start_install!(idx, m);
                                    }
                                    // Nothing kept to repeat, so ask from the top rather
                                    // than guess at what was needed.
                                    _ => {
                                        shell.deps_view.stage = None;
                                        shell.screen.set_screen(shell.deck.launched_from);
                                    }
                                }
                            }
                            FlipperKey::Escape | FlipperKey::Back => {
                                shell.deps_view.stage = None;
                                // Leaving without starting it: the card goes with
                                // the question. A card is something the user has
                                // running or a question they still owe an answer
                                // to, and this is neither.
                                if !ok {
                                    if let Some(entry) = shell.app_list.apps.get(idx as usize) {
                                        shell.deck.recents.close(&entry.name);
                                    }
                                }
                                shell.screen.set_screen(shell.deck.launched_from);
                            }
                            // A successful install runs the app it was for.
                            FlipperKey::Ok | FlipperKey::Run if ok => {
                                shell.deps_view.stage = None;
                                if let Some(entry) = shell.app_list.apps.get(idx as usize) {
                                    {
                                        let _ = entry;
                                        // Back comes back to where begin_app! said it
                                        // was started, not to this log.
                                        if matches!(
                                            shell.deck.launched_from,
                                            Screen::Manager | Screen::ManagerInfo
                                        ) {
                                            shell.mgr.dirty = true;
                                        }
                                        #[cfg(feature = "wayland")]
                                        {
                                            let args = take_args(
                                                &mut shell.hosting.launch_args,
                                                &entry.name,
                                            );
                                            shell.hosting.wl_front = start_hosted(
                                                entry,
                                                &shell.app_list.apps,
                                                &mut shell.hosting.host,
                                                &mut shell.hosting.wl_apps,
                                                &args,
                                            );
                                            shell.hosting.wl_since = Instant::now();
                                            shell.hosting.wl_drawn = false;
                                            shell.hosting.wl_fresh = true;
                                            // Anything pressed before the app existed
                                            // was not aimed at it. Back and AppSwitch
                                            // put the front app away, so a press left
                                            // in the queue sent the app that had just
                                            // started straight to the background,
                                            // which read as "it shows nothing until I
                                            // switch to it and back".
                                            drop_pending = true;
                                            if shell.hosting.wl_front.is_some() {
                                                shell.deck.recents.open(
                                                    &entry.name,
                                                    flipper_ui::switcher::Kind::App,
                                                );
                                            }
                                        }
                                        continue;
                                    }
                                }
                            }
                            _ => {}
                        }
                        continue;
                    }
                    Deps::Asking(..) => {}
                }
            }

            // A dialog owns every key while it is open, exactly as the
            // prototype's modal does: `handleInput` returns before the scene sees
            // anything. Both buttons flash for 30ms before acting.
            if shell.modal.dialog.is_some() {
                match event.key {
                    // Not with no button to say so: that is a download showing its
                    // progress, and it is still running.
                    FlipperKey::Escape | FlipperKey::Back
                        if !shell.modal.dialog.as_ref().unwrap().left.is_empty()
                            || matches!(
                                shell.modal.dialog.as_ref().unwrap().act,
                                DialogAct::Notice(_)
                            ) =>
                    {
                        shell.press.button(FlipperKey::Escape, 0, Instant::now() + shell.flash);
                    }
                    FlipperKey::Ok | FlipperKey::Run
                        if !shell.modal.dialog.as_ref().unwrap().right.is_empty() =>
                    {
                        shell.press.button(FlipperKey::Run, 4, Instant::now() + shell.flash);
                    }
                    // A dialog with one button is telling you something rather than
                    // asking, and Ok is the key a person reaches for to say they
                    // have read it. It acts on the only button there is.
                    //
                    // A dialog with no buttons at all is not one of those: a
                    // download reports its progress in this frame, and Ok there
                    // would dismiss the transfer's own display while it ran.
                    FlipperKey::Ok
                        if shell.modal.dialog.as_ref().unwrap().right.is_empty()
                            && !shell.modal.dialog.as_ref().unwrap().left.is_empty() =>
                    {
                        shell.press.button(FlipperKey::Escape, 0, Instant::now() + shell.flash);
                    }
                    _ => {}
                }
                continue;
            }

            // A detail screen owns its keys: up and down scroll, esc returns to
            // the menu that opened it, and Update's run key starts the update.
            if let Some(detail::Live::Ethernet(w)) = shell.detail_page.live.as_ref() {
                let ifaces = w.get();
                let count = ifaces.len() as i32;
                // The dump owns every key while it is open, and scrolls a row at a
                // time rather than a pixel: landing between rows would clip the
                // text at both ends of the viewport.
                if shell.detail_page.eth_open {
                    let step = flipper_ui::theme::metric::ETH_MODAL_LINE_H as f32;
                    let max = (shell.detail_page.eth_content_h
                        - (flipper_ui::theme::metric::ETH_MODAL_H
                            - 2 * flipper_ui::theme::metric::ETH_MODAL_PAD_Y)
                            as f32)
                        .max(0.0);
                    match event.key {
                        FlipperKey::Down => {
                            shell.detail_page.eth_scroll =
                                (shell.detail_page.eth_scroll + step).min(max);
                            shell.detail_page.dirty = true;
                        }
                        FlipperKey::Up => {
                            shell.detail_page.eth_scroll =
                                (shell.detail_page.eth_scroll - step).max(0.0);
                            shell.detail_page.dirty = true;
                        }
                        FlipperKey::Escape | FlipperKey::Back => {
                            shell.detail_page.eth_open = false;
                            shell.detail_page.eth_scroll = 0.0;
                            shell.detail_page.dirty = true;
                        }
                        _ => {}
                    }
                    continue;
                }
                match event.key {
                    FlipperKey::Down if count > 0 => {
                        shell.detail_page.eth_selected =
                            (shell.detail_page.eth_selected + 1).rem_euclid(count);
                        shell.detail_page.dirty = true;
                    }
                    FlipperKey::Up if count > 0 => {
                        shell.detail_page.eth_selected =
                            (shell.detail_page.eth_selected - 1).rem_euclid(count);
                        shell.detail_page.dirty = true;
                    }
                    // Only a connected card opens: a disconnected one has nothing
                    // to show, which is also why its chevron is suppressed.
                    FlipperKey::Ok | FlipperKey::Run => {
                        if ifaces
                            .get(shell.detail_page.eth_selected as usize)
                            .is_some_and(|i| i.connected)
                        {
                            shell.detail_page.eth_open = true;
                            shell.detail_page.eth_scroll = 0.0;
                            shell.detail_page.dirty = true;
                        }
                    }
                    FlipperKey::Escape | FlipperKey::Back => {
                        shell.press.soft(FlipperKey::Escape, 0, Instant::now() + shell.flash);
                    }
                    _ => {}
                }
                continue;
            }

            // The Wi-Fi page owns its keys, and a modal over it owns them first:
            // the prototype's handleInput hands everything to the modal and returns
            // before the page sees any of it.
            //
            // Opening a modal is immediate rather than flashed. These rows have no
            // pressed state to show -- the page draws no fill under them -- so there
            // would be nothing for a deferral to make visible. A modal's own rows do
            // invert, and those go through the flash.
            if shell.screen.get_screen() == Screen::Wifi {
                let page = wifi::page_rows(&shell.net_now);
                let dir = match event.key {
                    FlipperKey::Down => 1,
                    FlipperKey::Up => -1,
                    _ => 0,
                };
                let leaving = matches!(event.key, FlipperKey::Escape | FlipperKey::Back);
                // Assigned after the match rather than inside it: the arms hold a
                // borrow of the modal they would be replacing.
                let mut next: Option<wifi::Modal> = None;
                match &mut shell.wifi_page.modal {
                    wifi::Modal::None => {
                        let act = page.get(shell.wifi_page.selected as usize).map(|r| r.act);
                        let radio = act == Some(wifi::Act::Radio);
                        match event.key {
                            FlipperKey::Down | FlipperKey::Up => {
                                let reachable: Vec<bool> =
                                    page.iter().map(|r| r.act != wifi::Act::Divider).collect();
                                let at = wifi::next_selectable(
                                    &reachable,
                                    shell.wifi_page.selected,
                                    dir,
                                );
                                if at >= 0 {
                                    shell.wifi_page.selected = at;
                                }
                                shell.wifi_page.dirty = true;
                            }
                            // Left, right and ok all flip the radio: wifi.js wires
                            // onToggle to all three. Only the chevron flashes -
                            // nothing is opening, so the selector must not fill.
                            FlipperKey::Left | FlipperKey::Right if radio => {
                                net.set_wifi_enabled(!shell.net_now.wifi_enabled);
                                shell.nav.arrow = Some((
                                    if event.key == FlipperKey::Left { 1 } else { 2 },
                                    Instant::now()
                                        + Duration::from_millis(timing::CHEVRON_FLASH_MS as u64),
                                ));
                                shell.wifi_page.dirty = true;
                            }
                            FlipperKey::Ok | FlipperKey::Run if radio => {
                                net.set_wifi_enabled(!shell.net_now.wifi_enabled);
                                shell.wifi_page.dirty = true;
                            }
                            FlipperKey::Ok | FlipperKey::Run => {
                                next = match act {
                                    Some(wifi::Act::Connected) => {
                                        Some(wifi::Modal::Details(wifi::Detail::open(
                                            &shell.net_now.ssid,
                                            &shell.net_now.ssid,
                                            true,
                                        )))
                                    }
                                    Some(wifi::Act::Visible) => {
                                        Some(wifi::Modal::Visible(wifi::List::default()))
                                    }
                                    Some(wifi::Act::Saved) => {
                                        Some(wifi::Modal::Saved(wifi::List::default()))
                                    }
                                    // wifi.js has no flow behind the hidden-network
                                    // row either. Say so, as the menu does for its
                                    // unported rows: a row that swallows the key
                                    // looks like a bug.
                                    Some(wifi::Act::Hidden) => {
                                        let row = &page[shell.wifi_page.selected as usize];
                                        shell.modal.dialog = Some(Dialog {
                                            lines: vec![
                                                row.text.clone().into(),
                                                "Not implemented".into(),
                                            ],
                                            left: "",
                                            right: "",
                                            // The Wi-Fi row's icon.
                                            act: DialogAct::Notice(12),
                                        });
                                        None
                                    }
                                    _ => None,
                                };
                                shell.wifi_page.dirty = true;
                            }
                            _ if leaving => {
                                // Leaving gives up what the page was waiting on as
                                // well as what it was polling. The command itself
                                // carries on -- nmcli is not ours to stop -- but a
                                // result nobody is looking at must not sit here
                                // blocking the next one.
                                shell.wifi_page.live = None;
                                shell.wifi_page.op = None;
                                shell.wifi_page.toast = None;
                                menu_again!();
                            }
                            _ => {}
                        }
                    }
                    wifi::Modal::Visible(list) => {
                        let scan =
                            shell.wifi_page.live.as_ref().map(|l| l.scan.get()).unwrap_or_default();
                        let count = scan.networks.len() as i32;
                        let layout = wifi::visible_layout(scan.ready, count);
                        match event.key {
                            FlipperKey::Down | FlipperKey::Up if count > 0 => {
                                list.selected = (list.selected + dir).rem_euclid(count);
                                list.scroll = wifi::keep_row_visible(
                                    list.selected,
                                    list.scroll,
                                    layout.visible,
                                    count,
                                );
                                shell.wifi_page.dirty = true;
                            }
                            // One join at a time: a spinner is already up because
                            // nmcli is busy with the last one.
                            FlipperKey::Ok | FlipperKey::Run
                                if count > 0 && shell.wifi_page.op.is_none() =>
                            {
                                shell.press.row(FlipperKey::Ok, Instant::now() + shell.flash);
                                shell.wifi_page.dirty = true;
                            }
                            _ if leaving => {
                                next = Some(wifi::Modal::None);
                                shell.wifi_page.toast = None;
                                shell.wifi_page.dirty = true;
                            }
                            _ => {}
                        }
                    }
                    wifi::Modal::Saved(list) => {
                        let saved = shell.wifi_page.live.as_ref().and_then(|l| l.saved.get());
                        let names = wifi::saved_names(saved.as_deref().unwrap_or(&[]));
                        let count = names.len() as i32;
                        let layout = wifi::saved_layout(&names);
                        match event.key {
                            FlipperKey::Down | FlipperKey::Up if count > 0 => {
                                list.selected = (list.selected + dir).rem_euclid(count);
                                list.scroll = wifi::ensure_visible(
                                    list.selected * flipper_ui::theme::metric::WIFI_ROW_PITCH,
                                    flipper_ui::theme::metric::WIFI_ROW_H,
                                    layout.inner_h,
                                    wifi::saved_content_h(count),
                                    list.scroll,
                                );
                                shell.wifi_page.dirty = true;
                            }
                            FlipperKey::Ok | FlipperKey::Run if count > 0 => {
                                shell.press.row(FlipperKey::Ok, Instant::now() + shell.flash);
                                shell.wifi_page.dirty = true;
                            }
                            _ if leaving => {
                                next = Some(wifi::Modal::None);
                                shell.wifi_page.dirty = true;
                            }
                            _ => {}
                        }
                    }
                    wifi::Modal::Details(d) => {
                        let view = d.view();
                        let layout = wifi::detail_layout(view.content_h);
                        let act = view
                            .rows
                            .get(d.selected as usize)
                            .map(|r| r.act)
                            .unwrap_or(wifi::DetailAct::None);
                        match event.key {
                            FlipperKey::Down | FlipperKey::Up => {
                                let reachable = wifi::selectable(&view.rows);
                                let at = wifi::next_selectable(&reachable, d.selected, dir);
                                if at >= 0 {
                                    d.selected = at;
                                    let row = &view.rows[at as usize];
                                    d.scroll = wifi::ensure_visible(
                                        row.y as i32,
                                        row.h as i32,
                                        layout.inner_h,
                                        view.content_h,
                                        d.scroll,
                                    );
                                }
                                shell.wifi_page.dirty = true;
                            }
                            FlipperKey::Left | FlipperKey::Right
                                if act == wifi::DetailAct::AutoJoin =>
                            {
                                d.set_autoconnect();
                                shell.wifi_page.dirty = true;
                            }
                            FlipperKey::Ok | FlipperKey::Run => match act {
                                // Held, not pressed: the reveal lasts as long as the
                                // key is down, and since there is nothing for a
                                // press to do the row does not flash either.
                                wifi::DetailAct::Password => {
                                    d.reveal = true;
                                    shell.wifi_page.dirty = true;
                                }
                                wifi::DetailAct::None => {}
                                _ if shell.wifi_page.op.is_none() => {
                                    shell.press.row(FlipperKey::Ok, Instant::now() + shell.flash);
                                    shell.wifi_page.dirty = true;
                                }
                                _ => {}
                            },
                            _ if leaving => {
                                next = Some(wifi::Modal::None);
                                shell.wifi_page.dirty = true;
                            }
                            _ => {}
                        }
                    }
                }
                if let Some(modal) = next {
                    shell.wifi_page.modal = modal;
                }
                continue;
            }

            // Back closes the dolphin's bubble on Basic.
            if shell.screen.get_screen() == Screen::Idle
                && matches!(event.key, FlipperKey::Back | FlipperKey::Escape)
                && shell.screen.get_idle_mascot()
            {
                let now = started.elapsed();
                if shell.home.talk.close(now.as_millis() as u64, now.as_nanos() as u64 / 1000) {
                    shell.screen.set_idle_talk(false);
                    shell.screen.set_idle_mouth(false);
                    window.request_redraw();
                    continue;
                }
            }

            // The idle screen's interface cards, which can outnumber the room for
            // them: a machine with several ports, a gadget and a VPN has more than
            // fits, so the keys move the window. How many fit comes from the screen,
            // which is where the geometry lives. Only the classic screen has them.
            if shell.screen.get_screen() == Screen::Idle
                && shell.screen.get_idle_classic()
                && matches!(event.key, FlipperKey::Up | FlipperKey::Down)
            {
                let lines = flipper_ui::idle::idle_lines(&shell.home.idle.links);
                let last =
                    flipper_ui::idle::idle_scroll_max(&lines, shell.screen.get_links_h() as i32);
                shell.home.link_scroll = match event.key {
                    FlipperKey::Down => (shell.home.link_scroll + 1).min(last),
                    _ => shell.home.link_scroll.saturating_sub(1),
                };
                shell
                    .screen
                    .set_link_offset(lines.get(shell.home.link_scroll).map_or(0.0, |l| l.y as f32));
                window.request_redraw();
                continue;
            }

            // The 5G Modem app's main page: a cursor over its four items, Ok to open
            // or throw the one it is on, and its own soft keys. Its pages are rows on
            // the detail screen and take the keys below like any other.
            if let Some(detail::Live::Modem(m)) =
                shell.detail_page.live.as_mut().filter(|l| l.modem_main().is_some())
            {
                let count = m.items().len();
                let buttons = m.buttons();
                match event.key {
                    FlipperKey::Down if count > 0 => {
                        m.selected = (m.selected + 1) % count;
                        shell.detail_page.dirty = true;
                    }
                    FlipperKey::Up if count > 0 => {
                        m.selected = (m.selected + count - 1) % count;
                        shell.detail_page.dirty = true;
                    }
                    FlipperKey::Ok if count > 0 => {
                        shell.press.row(FlipperKey::Ok, Instant::now() + shell.flash)
                    }
                    FlipperKey::Escape | FlipperKey::Back => {
                        shell.press.soft(FlipperKey::Escape, 0, Instant::now() + shell.flash)
                    }
                    FlipperKey::View if !buttons[1].is_empty() => {
                        shell.press.soft(FlipperKey::View, 1, Instant::now() + shell.flash)
                    }
                    FlipperKey::Edit if !buttons[3].is_empty() => {
                        shell.press.soft(FlipperKey::Edit, 3, Instant::now() + shell.flash)
                    }
                    _ => {}
                }
                continue;
            }

            // Five PTT taps on Reinstall add the build server's dev builds.
            if let Some(detail::Live::Update(u)) =
                shell.detail_page.live.as_mut().filter(|_| !shell.detail_page.qr)
            {
                if event.key != FlipperKey::Ptt {
                    u.reset_taps();
                } else if event.down
                    && shell.detail_page.applying == detail::Applying::No
                    && u.ptt(Instant::now())
                {
                    eprintln!("action         reinstall unlocked for build server builds");
                    shell.detail_page.dirty = true;
                }
            }
            if let Some(open) = shell.detail_page.live.as_ref() {
                // The code covers the page, so only the key that closes it does
                // anything while it is up.
                if shell.detail_page.qr {
                    if matches!(event.key, FlipperKey::Escape | FlipperKey::Back) {
                        shell.press.soft(FlipperKey::Escape, 0, Instant::now() + shell.flash);
                    }
                    continue;
                }
                let total = open.rows(&shell.detail_page.applying).len() as i32;
                let max = (total - flipper_ui::theme::count::DETAIL_VISIBLE_ROWS).max(0);
                if let detail::Live::Profile(p) = open {
                    if event.key != FlipperKey::Ptt {
                        p.reset_taps();
                    } else if event.down && p.ptt(Instant::now()) {
                        eprintln!("action         profile update unlocked for --force");
                        shell.detail_page.dirty = true;
                    }
                }
                match event.key {
                    FlipperKey::Down => {
                        shell.detail_page.offset = (shell.detail_page.offset + 1).min(max);
                        shell.detail_page.dirty = true;
                    }
                    FlipperKey::Up => {
                        shell.detail_page.offset = (shell.detail_page.offset - 1).max(0);
                        shell.detail_page.dirty = true;
                    }
                    // A page's action row, while it is on screen: the SIM switch.
                    FlipperKey::Ok
                        if open.selected_row() >= 0
                            && shell.detail_page.offset <= open.selected_row() =>
                    {
                        shell.press.row(FlipperKey::Ok, Instant::now() + shell.flash);
                    }
                    FlipperKey::Run | FlipperKey::Ok
                        if !open.buttons(&shell.detail_page.applying, shell.detail_page.offset)
                            [4]
                        .is_empty() =>
                    {
                        shell.press.soft(FlipperKey::Run, 4, Instant::now() + shell.flash);
                    }
                    FlipperKey::Escape | FlipperKey::Back => {
                        shell.press.soft(FlipperKey::Escape, 0, Instant::now() + shell.flash);
                    }
                    // An adjustable row, acted on here rather than after a flash:
                    // nothing is being opened, so the chevron blinks and the value
                    // moves at once, as the Wi-Fi page's toggle does. A detail
                    // screen has no cursor, so these reach the one row that takes
                    // them wherever they are pressed.
                    FlipperKey::View
                        if !open.buttons(&shell.detail_page.applying, shell.detail_page.offset)
                            [1]
                        .is_empty() =>
                    {
                        shell.press.soft(FlipperKey::View, 1, Instant::now() + shell.flash);
                    }
                    FlipperKey::Edit
                        if !open.buttons(&shell.detail_page.applying, shell.detail_page.offset)
                            [3]
                        .is_empty() =>
                    {
                        shell.press.soft(FlipperKey::Edit, 3, Instant::now() + shell.flash);
                    }
                    FlipperKey::Left | FlipperKey::Right => {
                        let forward = event.key == FlipperKey::Right;
                        if shell.detail_page.live.as_mut().is_some_and(|l| l.step_version(forward))
                        {
                            shell.nav.arrow = Some((
                                if forward { 2 } else { 1 },
                                Instant::now()
                                    + Duration::from_millis(timing::CHEVRON_FLASH_MS as u64),
                            ));
                            shell.detail_page.dirty = true;
                        }
                    }
                    _ => {}
                }
                continue;
            }

            // The app manager: two tabs on the soft keys, a list to walk, and the
            // D-pad's Back to leave.
            if shell.screen.get_screen() == Screen::Manager {
                // A notice is a row but not a choice, so the Install tab counts only
                // what is actually on offer.
                let count = if shell.mgr.install {
                    if shell.mgr.pickable {
                        shell.mgr.offers.len() as i32
                    } else {
                        0
                    }
                } else {
                    shell.app_list.apps.len() as i32
                };
                match event.key {
                    FlipperKey::Down if count > 0 => {
                        shell.mgr.selected = (shell.mgr.selected + 1).rem_euclid(count);
                    }
                    FlipperKey::Up if count > 0 => {
                        shell.mgr.selected = (shell.mgr.selected - 1).rem_euclid(count);
                    }
                    // A tab acts at once and flashes its own key: nothing is being
                    // opened, so there is no flash to wait out. Only from View:
                    // the Install tab has no button on this slot.
                    FlipperKey::Edit if !shell.mgr.install => {
                        shell.mgr.install = true;
                        shell.mgr.selected = 0;
                        shell.mgr.scroll = 0;
                        // Opening the tab is what asks the server, and opening it
                        // again asks again: the catalogue is a file on a server and a
                        // copy of it held from an earlier visit can name a download
                        // that has since moved. A thread already running is left alone
                        // rather than joined by a second one.
                        if !matches!(shell.mgr.shop, Shop::Opening(_)) {
                            let (tx, rx) = std::sync::mpsc::channel();
                            std::thread::spawn(move || {
                                let _ = tx.send(flipper_ui::catalogue::fetch_index());
                            });
                            shell.mgr.shop = Shop::Opening(rx);
                            shell.mgr.offers = offer_notice("Looking for apps");
                            shell.mgr.pickable = false;
                        }
                        shell.press.only(3, Instant::now() + shell.flash);
                    }
                    // The last slot acts on the selected row, and the bar names what
                    // that is: Install asks about fetching it, View opens what is
                    // known about it. Either way it is what Ok does, reached by the
                    // key the button sits over.
                    FlipperKey::Run if count > 0 => {
                        shell.press.soft(FlipperKey::Run, 4, Instant::now() + shell.flash);
                    }
                    FlipperKey::Ok if count > 0 => {
                        shell.press.row(FlipperKey::Ok, Instant::now() + shell.flash);
                    }
                    // Back out of Install to the list it was reached from, and out
                    // of View to the menu. Without the first step the Install tab
                    // would be somewhere you can only leave by leaving the manager.
                    FlipperKey::Back if shell.mgr.install => {
                        shell.mgr.install = false;
                        shell.mgr.selected = 0;
                        shell.mgr.scroll = 0;
                        shell.press.only(0, Instant::now() + shell.flash);
                    }
                    FlipperKey::Back => {
                        menu_again!();
                        eprintln!("screen         menu");
                    }
                    _ => {}
                }
                if shell.screen.get_screen() == Screen::Manager {
                    // Recounted: a tab key has just changed which list this is.
                    let count = match (shell.mgr.install, shell.mgr.pickable) {
                        (true, true) => shell.mgr.offers.len() as i32,
                        (true, false) => 0,
                        (false, _) => shell.app_list.apps.len() as i32,
                    };
                    let visible = flipper_ui::theme::count::LIST_VISIBLE_ROWS;
                    shell.mgr.selected = shell.mgr.selected.min((count - 1).max(0));
                    shell.mgr.scroll = shell.mgr.scroll.clamp(
                        (shell.mgr.selected - visible + 1).max(0),
                        shell.mgr.selected.min((count - visible).max(0)),
                    );
                    apply_manager(
                        &shell.screen,
                        &shell.app_list.apps,
                        &shell.mgr.offers,
                        shell.mgr.pickable,
                        shell.mgr.install,
                        shell.mgr.selected,
                        shell.mgr.scroll,
                    );
                }
                continue;
            }

            // The manager's info page: Back leaves it, and the run key asks to remove
            // the app, where the image did not put it there.
            if shell.screen.get_screen() == Screen::ManagerInfo {
                let removable = shell
                    .mgr
                    .info
                    .and_then(|i| shell.app_list.apps.get(i))
                    .is_some_and(|a| !a.shipped());
                match event.key {
                    FlipperKey::Back | FlipperKey::Escape => {
                        shell.press.soft(FlipperKey::Escape, 0, Instant::now() + shell.flash);
                    }
                    // Starting the app is the info page's business now: the list
                    // screen's slots are spoken for by the two tabs.
                    FlipperKey::Edit => {
                        shell.press.soft(FlipperKey::Edit, 3, Instant::now() + shell.flash);
                    }
                    FlipperKey::Run if removable => {
                        shell.press.soft(FlipperKey::Run, 4, Instant::now() + shell.flash);
                    }
                    _ => {}
                }
                continue;
            }

            // The app list, which is a browse: folders are entered and apps are
            // started.
            if shell.screen.get_screen() == Screen::Apps {
                let rows = app_rows(&shell.app_list.apps, &shell.app_list.path);
                let count = rows.len() as i32;
                match event.key {
                    FlipperKey::Down if count > 0 => {
                        shell.app_list.selected = (shell.app_list.selected + 1).rem_euclid(count);
                    }
                    FlipperKey::Up if count > 0 => {
                        shell.app_list.selected = (shell.app_list.selected - 1).rem_euclid(count);
                    }
                    // Flash the row first and act when the flash ends, which is
                    // what a menu row does. Without it the only feedback was the
                    // screen changing, so an app that opens a dialog instead
                    // looked like it had ignored the key.
                    FlipperKey::Ok | FlipperKey::Run if count > 0 => {
                        shell.press.row(FlipperKey::Ok, Instant::now() + shell.flash);
                    }
                    // Out of a folder first, and out of the list only from the top:
                    // Back is one step up whatever it is standing in.
                    FlipperKey::Back | FlipperKey::Escape => {
                        if shell.app_list.path.pop().is_some() {
                            shell.app_list.selected = 0;
                            shell.app_list.scroll = 0;
                        } else {
                            shell.screen.set_screen(Screen::Menu);
                        }
                    }
                    _ => {}
                }
                let rows = app_rows(&shell.app_list.apps, &shell.app_list.path);
                let visible = flipper_ui::theme::count::LIST_VISIBLE_ROWS;
                shell.app_list.selected =
                    shell.app_list.selected.min((rows.len() as i32 - 1).max(0));
                shell.app_list.scroll = shell.app_list.scroll.clamp(
                    (shell.app_list.selected - visible + 1).max(0),
                    shell.app_list.selected.min((rows.len() as i32 - visible).max(0)),
                );
                apply_app_list(
                    &shell.screen,
                    &app_labels(&shell.app_list.apps, &rows, &shell.app_list.path),
                    shell.app_list.selected,
                    &EMPTY_BUTTONS,
                    shell.app_list.scroll,
                    &shell.app_list.path,
                );
                continue;
            }

            if shell.screen.get_screen() == Screen::TextInput {
                if let Some(input) = shell.keyboard.input.as_mut() {
                    // The two labelled keys invert their own button. The action is
                    // not deferred: this screen answers every key itself, so there
                    // is nothing for the flash to hand back.
                    match event.key {
                        FlipperKey::Escape => shell.press.only(0, Instant::now() + shell.flash),
                        FlipperKey::Run => shell.press.only(4, Instant::now() + shell.flash),
                        _ => {}
                    }
                    let warning = kb_warning!(input);
                    // A passphrase of a length WPA takes is sent even under the
                    // AP's last refusal, which typing clears: only the AP can say
                    // it is wrong.
                    let saveable = match &shell.keyboard.purpose {
                        KbFor::Passphrase { .. } => {
                            wifi::passphrase_warning(&input.text).is_empty()
                        }
                        KbFor::Profile(_) => warning.is_empty(),
                        // Answered in a block of its own, before this one.
                        #[cfg(feature = "wayland")]
                        KbFor::App { .. } => true,
                    };
                    let typed = match input.key(event.key, saveable) {
                        Some(flipper_ui::keyboard::Exit::Save(text)) => Some(Some(text)),
                        Some(flipper_ui::keyboard::Exit::Cancel) => Some(None),
                        None => None,
                    };
                    if let KbFor::Passphrase { error, .. } = &mut shell.keyboard.purpose {
                        if !error.is_empty() {
                            error.clear();
                            shell.keyboard.dirty = true;
                        }
                    }
                    match (typed, &shell.keyboard.purpose) {
                        (None, _) => shell.keyboard.dirty = true,
                        // A profile's rename, committed or abandoned: the menu is
                        // told either way, since it is showing the name being
                        // edited while this is up.
                        (Some(text), KbFor::Profile(name)) => {
                            if let Some(menu) = shell.boot_screen.menu.as_mut() {
                                menu.renamed(name, text.as_deref());
                                apply_boot(&shell.screen, menu);
                            }
                            shell.keyboard.input = None;
                            shell.press.cancel();
                            shell.screen.set_screen(Screen::Boot);
                        }
                        // A passphrase. Joining takes as long as it takes, so the
                        // page comes back with the spinner over its list rather
                        // than the keyboard sitting there under a wash.
                        (Some(text), KbFor::Passphrase { ssid, .. }) => {
                            if let Some(password) = text {
                                let ssid = ssid.clone();
                                let joining = ssid.clone();
                                shell.wifi_page.op = Some((
                                    wifi::Op::JoinKeyed(ssid),
                                    wifi::spawn_op(move || {
                                        flipper_ui::wifi::connect(&joining, &password)
                                    }),
                                ));
                            }
                            shell.keyboard.input = None;
                            shell.press.cancel();
                            shell.wifi_page.dirty = true;
                            shell.screen.set_screen(Screen::Wifi);
                        }
                        #[cfg(feature = "wayland")]
                        (Some(_), KbFor::App { .. }) => {}
                    }
                }
                continue;
            }

            if shell.screen.get_screen() == Screen::Boot {
                let Some(menu) = shell.boot_screen.menu.as_mut() else { continue };
                let outcome = menu.key(event);
                // Push what the key changed. Only tick() did this before, which is
                // every landing but no key at all: the cursor moved, the popup
                // opened, and the panel went on showing the frame before it, which
                // reads exactly like a screen ignoring its buttons.
                if !matches!(outcome, flipper_ui::boot_menu::Outcome::Leave) {
                    apply_boot(&shell.screen, menu);
                }
                match outcome {
                    flipper_ui::boot_menu::Outcome::Stay => {}
                    // Back out to the menu this was opened from. The selection there
                    // is left as it was: this screen never moved it, so restoring the
                    // stack's copy would put the cursor wherever the last drill-in
                    // happened to store.
                    flipper_ui::boot_menu::Outcome::Leave => {
                        close_boot!();
                        let menu = shell.nav.stack.last().unwrap().0;
                        demo::apply_menu(&shell.screen, menu, &shell.net_now);
                        shell.screen.set_screen(Screen::Menu);
                    }
                    // A rename needs a name, and the keyboard is this program's.
                    flipper_ui::boot_menu::Outcome::Rename { name, label } => {
                        shell.keyboard.input =
                            Some(flipper_ui::keyboard::TextInput::new("Profile name", &label));
                        shell.keyboard.purpose = KbFor::Profile(name);
                        shell.keyboard.dirty = true;
                        shell.screen.set_screen(Screen::TextInput);
                    }
                }
                continue;
            }

            let visible = demo::rows(shell.nav.stack.last().unwrap().0);
            let rows = visible.len() as i32;
            let Some(row) = visible.get(shell.nav.selected as usize).copied() else {
                continue;
            };
            let is_toggle = matches!(row.act, demo::Act::Airplane | demo::Act::DebugMode);
            let led = match row.act {
                demo::Act::Led(group) => Some(group),
                _ => None,
            };
            let anim = match row.act {
                demo::Act::Anim(p) => Some(p),
                _ => None,
            };

            match (on_menu_now, event.key) {
                // Back leaves the menu rather than the program: the menu is not
                // the root screen any more. Inside a submenu it pops one level,
                // which is what SubMenuScene returns 'pop' for.
                //
                // No panel key quits. This runs as a service, so a button that
                // kills the UI is a footgun: `esc` used to exit, which meant one
                // press of the leftmost soft key took the whole screen down.
                // systemctl stop, or --frames, ends it instead.
                (true, FlipperKey::Back) | (true, FlipperKey::Escape) => {
                    if shell.nav.stack.len() > 1 {
                        shell.nav.stack.pop();
                        let (menu, sel, scr) = *shell.nav.stack.last().unwrap();
                        shell.nav.selected = sel;
                        shell.nav.scroll = scr;
                        demo::apply_menu(&shell.screen, menu, &shell.net_now);
                        eprintln!(
                            "menu           back to {}",
                            if menu.title.is_empty() { "main" } else { menu.title }
                        );
                    } else {
                        shell.screen.set_screen(Screen::Idle);
                        eprintln!("screen         idle");
                    }
                }
                (true, FlipperKey::Down) => {
                    shell.nav.selected = (shell.nav.selected + 1).rem_euclid(rows)
                }
                (true, FlipperKey::Up) => {
                    shell.nav.selected = (shell.nav.selected - 1).rem_euclid(rows)
                }
                // Left and right adjust a toggle row and are ignored elsewhere.
                // The chevron flashes rather than the whole row: nothing is being
                // opened, so the selector must not fill.
                (true, FlipperKey::Left) | (true, FlipperKey::Right) if is_toggle => {
                    toggle!(row);
                    shell.nav.arrow = Some((
                        if event.key == FlipperKey::Left { 1 } else { 2 },
                        Instant::now() + Duration::from_millis(timing::CHEVRON_FLASH_MS as u64),
                    ));
                }
                // An LED group steps through leds::STEPS. The chevron flashes only when the
                // value moved: at an end that chevron is not drawn.
                (true, FlipperKey::Left) | (true, FlipperKey::Right) if led.is_some() => {
                    let group = led.unwrap();
                    let up = event.key == FlipperKey::Right;
                    if let Some(now) = flipper_ui::leds::read(group) {
                        let next = flipper_ui::leds::step(now, up);
                        if next != now {
                            flipper_ui::leds::set(group, next);
                            shell.nav.arrow = Some((
                                if up { 2 } else { 1 },
                                Instant::now()
                                    + Duration::from_millis(timing::CHEVRON_FLASH_MS as u64),
                            ));
                            demo::apply_menu(
                                &shell.screen,
                                shell.nav.stack.last().unwrap().0,
                                &shell.net_now,
                            );
                        }
                    }
                }
                (true, FlipperKey::Ok) | (true, FlipperKey::Run) if led.is_some() => {}
                (true, FlipperKey::Left) | (true, FlipperKey::Right) if anim.is_some() => {
                    let up = event.key == FlipperKey::Right;
                    if flipper_ui::net_leds::step(anim.unwrap(), up) {
                        shell.nav.arrow = Some((
                            if up { 2 } else { 1 },
                            Instant::now() + Duration::from_millis(timing::CHEVRON_FLASH_MS as u64),
                        ));
                        demo::apply_menu(
                            &shell.screen,
                            shell.nav.stack.last().unwrap().0,
                            &shell.net_now,
                        );
                    }
                }
                (true, FlipperKey::Ok) if anim.is_some() => {}
                (true, FlipperKey::Run) if anim.is_some() => {
                    shell.press.soft(FlipperKey::Run, 4, Instant::now() + shell.flash)
                }
                // A toggle flips on ok too, with no press flash and no scene
                // change, matching the onToggle branch in submenu.js.
                (true, FlipperKey::Ok) | (true, FlipperKey::Run) if is_toggle => toggle!(row),
                (true, FlipperKey::Ok) | (true, FlipperKey::Run) => {
                    // The 30ms flash comes first and the row acts when it ends,
                    // so the inverted row is always drawn at least once.
                    shell.press.row(FlipperKey::Ok, Instant::now() + shell.flash);
                }
                (_, FlipperKey::Ok) => {
                    shell.press.row(FlipperKey::Ok, Instant::now() + shell.flash)
                }
                // A labelled soft key inverts first and acts when the flash ends.
                _ if labelled_soft => match slot {
                    Some(i) => shell.press.soft(event.key, i, Instant::now() + shell.flash),
                    None => shell.press.row(event.key, Instant::now() + shell.flash),
                },
                _ => {}
            }
        }

        if let Some((pressed_key, pressed_slot)) = shell.press.expired(Instant::now()) {
            let slot = pressed_slot;
            // The flash has been seen; now do what the button says.
            {
                let key = pressed_key;
                // A dialog's own buttons, resolved before anything else since it
                // was holding every key. Only while it is actually on screen: with
                // an app or the switcher in front it is covered, not asked, and a
                // soft key pressed over there is not an answer to it.
                let covered = shell.deck.switcher.is_some();
                if let Some((choice, port)) = shell.usb.question.take() {
                    shell.usb.dirty = true;
                    // The app underneath, if any, takes the panel back with its
                    // current frame rather than waiting for its next one.
                    #[cfg(feature = "wayland")]
                    {
                        shell.hosting.wl_fresh = true;
                    }
                    if slot == Some(4) {
                        if let Some(pick) = flipper_ui::usb_power::pick(&port, choice.selected) {
                            eprintln!("usb power      {pick:?}");
                            let (tx, rx) = std::sync::mpsc::channel();
                            let charging = charging.handle();
                            std::thread::spawn(move || {
                                // Past two PD requests, each of which may take 10s.
                                let applied = if charging.pause(Duration::from_secs(25)) {
                                    flipper_ui::usb_pd::apply(&port, &pick)
                                } else {
                                    Err("the charging policy did not hand the port back".into())
                                };
                                charging.resume();
                                let _ = tx.send(applied);
                            });
                            shell.usb.applying = Some(rx);
                        }
                    }
                } else if let Some(d) = shell.modal.dialog.take().filter(|_| !covered) {
                    if d.act == DialogAct::InstallDeps {
                        match (slot, shell.deps_view.stage.take()) {
                            // Install: run it, streaming output to the log.
                            (Some(4), Some(Deps::Asking(idx, m))) => start_install!(idx, m),
                            // Cancel, or a dialog with nothing behind it. The app
                            // never started, so its card goes: a card that leads
                            // back to a question nobody is asking any more is a
                            // dead end.
                            (_, stage) => {
                                if let Some(idx) = stage.as_ref().map(|s| match s {
                                    Deps::Checking(i, _)
                                    | Deps::Asking(i, _)
                                    | Deps::Installing(i, ..)
                                    | Deps::Done(i, _) => *i,
                                }) {
                                    if let Some(entry) = shell.app_list.apps.get(idx as usize) {
                                        shell.deck.recents.close(&entry.name);
                                    }
                                }
                                shell.screen.set_screen(shell.deck.launched_from);
                            }
                        }
                    } else if d.act == DialogAct::ForceUpdate {
                        if let Some(detail::Live::Profile(p)) =
                            shell.detail_page.live.as_ref().filter(|_| slot == Some(4))
                        {
                            if p.start_update() {
                                eprintln!("action         forced profile update starting");
                                shell.detail_page.dirty = true;
                            }
                        }
                    } else if d.act == DialogAct::SimSwitch {
                        // The selector first, then the restart that makes the modem
                        // read the card: it does not notice the swap by itself. The
                        // main page then says "Restarting modem" until it is back.
                        if let Some(detail::Live::Modem(m)) =
                            shell.detail_page.live.as_mut().filter(|_| slot == Some(4))
                        {
                            if let Some(card) = m.card() {
                                let switched = flipper_ui::simsel::set(card.other());
                                m.forget_card();
                                match switched {
                                    Ok(()) => {
                                        eprintln!("modem          sim {}", card.other().name());
                                        m.switched();
                                        if let Some(dev) = m.physdev() {
                                            flipper_ui::modem_manager::reset(&dev);
                                        }
                                        m.page = flipper_ui::modem::Page::Main;
                                        let trail = demo::crumb(
                                            &shell.nav.stack,
                                            demo::Detail::Modem.title(),
                                        );
                                        shell.screen.set_breadcrumb(trail.as_str().into());
                                        shell.screen.set_screen(Screen::Modem);
                                    }
                                    Err(e) => eprintln!("modem          sim switch: {e}"),
                                }
                                shell.detail_page.dirty = true;
                            }
                        }
                    } else if d.act == DialogAct::Rollback {
                        if let Some(detail::Live::Profile(p)) =
                            shell.detail_page.live.as_ref().filter(|_| slot == Some(4))
                        {
                            if p.start_rollback() {
                                eprintln!("action         profile rollback starting");
                                shell.detail_page.dirty = true;
                            }
                        }
                    } else if slot == Some(4) && d.act == DialogAct::ClearAirplane {
                        net.set_airplane(false);
                        flipper_ui::modem_manager::reset_all_after(
                            flipper_ui::modem_manager::RADIO_SETTLE,
                        );
                        // menu.js proceeds to the action the dialog interrupted.
                        open_detail!(demo::Detail::Modem);
                        if let Some(detail::Live::Modem(m)) = shell.detail_page.live.as_ref() {
                            m.switched();
                        }
                    } else if let DialogAct::Install(idx) = d.act {
                        // Confirmed, or backed out of. The queue is the runtime first
                        // and the app second, so a script is never on the device
                        // ahead of the thing that starts it.
                        if let Some(offer) = match &shell.mgr.shop {
                            Shop::Open(o) => o.get(idx),
                            _ => None,
                        }
                        .filter(|_| slot == Some(4))
                        {
                            use flipper_ui::catalogue::{needs, Needs};
                            let offers = match &shell.mgr.shop {
                                Shop::Open(offers) => offers.as_slice(),
                                _ => &[],
                            };
                            let mut queue = Vec::new();
                            if let Needs::Runtime(runtime) =
                                needs(offer, &shell.app_list.apps, offers)
                            {
                                queue.push(runtime.clone());
                            }
                            queue.push(offer.clone());
                            let total: u64 = queue.iter().map(|q| q.size).sum();
                            let of = queue.len();
                            let first = queue[0].name.clone();
                            let (tx, rx) = std::sync::mpsc::channel();
                            let root = flipper_ui::app::root();
                            std::thread::spawn(move || {
                                for (i, item) in queue.iter().enumerate() {
                                    let _ = tx.send(Step::Begin(item.name.clone(), i, of));
                                    let mut failed = None;
                                    flipper_ui::catalogue::install(item, &root, |p| {
                                        match p {
                                            flipper_ui::fetch::Progress::Fetching(so_far, all) => {
                                                let _ = tx.send(Step::Fetching(so_far, all));
                                            }
                                            flipper_ui::fetch::Progress::Failed(e) => {
                                                failed = Some(e)
                                            }
                                            flipper_ui::fetch::Progress::Ready(_) => {}
                                        };
                                    });
                                    if let Some(e) = failed {
                                        let _ = tx.send(Step::Failed(e));
                                        return;
                                    }
                                }
                                let _ = tx.send(Step::Done);
                            });
                            eprintln!("apps           installing {first}");
                            shell.mgr.installing = Some(Installing {
                                name: first.clone(),
                                at: 0,
                                of,
                                so_far: 0,
                                total,
                                rx,
                            });
                            // The same dialog frame carries the progress, so the
                            // question becomes the answer in place rather than
                            // closing and reopening under the person's hands.
                            shell.modal.dialog = Some(Dialog {
                                lines: vec![first, "starting".into()],
                                left: "",
                                right: "",
                                act: DialogAct::None,
                            });
                        }
                    } else if let DialogAct::Uninstall(idx) = d.act {
                        // Confirmed, or backed out of: Back leaves the info page up.
                        if let Some(app) =
                            shell.app_list.apps.get(idx).cloned().filter(|_| slot == Some(4))
                        {
                            // A running app holds its files open and its window on the
                            // panel; removing it under itself is not what anyone meant.
                            #[cfg(feature = "wayland")]
                            let running = shell.hosting.wl_apps.iter().any(|a| a.name == app.name);
                            #[cfg(not(feature = "wayland"))]
                            let running = false;
                            if running {
                                shell.modal.dialog = Some(Dialog {
                                    lines: vec![
                                        app.name.clone(),
                                        "is running: close it first".into(),
                                    ],
                                    left: "Back",
                                    right: "",
                                    act: DialogAct::None,
                                });
                            } else {
                                match app.uninstall() {
                                    Ok(()) => {
                                        eprintln!("apps           {} uninstalled", app.name);
                                        shell.deck.recents.close(&app.name);
                                        shell.app_list.apps = flipper_ui::bundle::discover_all(
                                            &flipper_ui::app::roots(),
                                        );
                                        shell.app_list.dirty = true;
                                        // The Install tab marks what is already here,
                                        // so removing something makes its rows wrong:
                                        // the app would still read as installed, with
                                        // no way offered to get it back.
                                        if let Shop::Open(offers) = &shell.mgr.shop {
                                            shell.mgr.offers =
                                                offer_labels(offers, &flipper_ui::app::roots());
                                        }
                                        shell.mgr.info = None;
                                        shell.mgr.selected = shell
                                            .mgr
                                            .selected
                                            .min((shell.app_list.apps.len() as i32 - 1).max(0));
                                        shell.mgr.scroll = 0;
                                        apply_manager(
                                            &shell.screen,
                                            &shell.app_list.apps,
                                            &shell.mgr.offers,
                                            shell.mgr.pickable,
                                            shell.mgr.install,
                                            shell.mgr.selected,
                                            shell.mgr.scroll,
                                        );
                                        shell.screen.set_screen(Screen::Manager);
                                        // The list it returns to is one row shorter,
                                        // which is evidence but not an answer: the
                                        // dialog says which app went, then goes.
                                        let lines = vec![app.name.clone(), "uninstalled".into()];
                                        shell.modal.notice = Some((
                                            lines.clone(),
                                            Instant::now()
                                                + Duration::from_millis(timing::NOTICE_MS as u64),
                                        ));
                                        shell.modal.dialog = Some(Dialog {
                                            lines,
                                            left: "Back",
                                            right: "",
                                            act: DialogAct::None,
                                        });
                                    }
                                    Err(e) => {
                                        eprintln!("apps           {} kept: {e}", app.name);
                                        let words: Vec<String> =
                                            e.to_string().split(' ').map(str::to_string).collect();
                                        let mut lines = vec![app.name.clone()];
                                        lines.extend(dialog_wrap(&words));
                                        shell.modal.dialog = Some(Dialog {
                                            lines,
                                            left: "Back",
                                            right: "",
                                            act: DialogAct::None,
                                        });
                                    }
                                }
                            }
                        }
                    }
                // A modal's row has shown its press; now do what it says. Every one
                // of these hands the work to a thread: nmcli takes ten to
                // twenty-five seconds over a join on a slow AP.
                } else if shell.screen.get_screen() == Screen::Wifi {
                    let toast_for = Duration::from_millis(timing::TOAST_MS as u64);
                    let mut next: Option<wifi::Modal> = None;
                    match &mut shell.wifi_page.modal {
                        wifi::Modal::Visible(list) => {
                            let scan = shell
                                .wifi_page
                                .live
                                .as_ref()
                                .map(|l| l.scan.get())
                                .unwrap_or_default();
                            let saved = shell
                                .wifi_page
                                .live
                                .as_ref()
                                .and_then(|l| l.saved.get())
                                .unwrap_or_default();
                            if let Some(picked) = scan.networks.get(list.selected as usize) {
                                let ssid = picked.ssid.clone();
                                let known = wifi::saved_match(&saved, &ssid);
                                if shell.net_now.wifi_connected && shell.net_now.ssid == ssid {
                                    // Nothing to do, said out loud: without this the
                                    // press looks like it was swallowed.
                                    shell.wifi_page.toast = Some((
                                        "Already connected".into(),
                                        Instant::now() + toast_for,
                                    ));
                                } else if let Some(profile) = known {
                                    // A profile for it already exists, so nmcli has
                                    // the passphrase and there is nothing to ask.
                                    let name = profile.clone();
                                    shell.wifi_page.op = Some((
                                        wifi::Op::JoinSaved(ssid),
                                        wifi::spawn_op(move || {
                                            flipper_ui::wifi::connect(&name, "")
                                        }),
                                    ));
                                } else if picked.security.is_empty() {
                                    // An open network has no passphrase to collect.
                                    let name = ssid.clone();
                                    shell.wifi_page.op = Some((
                                        wifi::Op::JoinOpen,
                                        wifi::spawn_op(move || {
                                            flipper_ui::wifi::connect(&name, "")
                                        }),
                                    ));
                                } else {
                                    shell.keyboard.input =
                                        Some(flipper_ui::keyboard::TextInput::new(
                                            &format!("Password for {ssid}"),
                                            "",
                                        ));
                                    shell.keyboard.purpose =
                                        KbFor::Passphrase { ssid, error: String::new() };
                                    shell.keyboard.dirty = true;
                                    shell.screen.set_screen(Screen::TextInput);
                                }
                            }
                            shell.wifi_page.dirty = true;
                        }
                        // A saved profile opens its settings, and the list it was
                        // picked from closes rather than staying behind it: back
                        // from the settings is back to the page, which is what
                        // wifi.js does here.
                        wifi::Modal::Saved(list) => {
                            let saved = shell
                                .wifi_page
                                .live
                                .as_ref()
                                .and_then(|l| l.saved.get())
                                .unwrap_or_default();
                            if let Some(profile) = saved.get(list.selected as usize) {
                                let title = if profile.ssid.is_empty() {
                                    &profile.name
                                } else {
                                    &profile.ssid
                                };
                                let active = shell.net_now.wifi_connected
                                    && shell.net_now.ssid == profile.name;
                                next = Some(wifi::Modal::Details(wifi::Detail::open(
                                    &profile.name,
                                    title,
                                    active,
                                )));
                            }
                            shell.wifi_page.dirty = true;
                        }
                        wifi::Modal::Details(d) => {
                            let view = d.view();
                            let name = d.name.clone();
                            match view.rows.get(d.selected as usize).map(|r| r.act) {
                                Some(wifi::DetailAct::Disconnect) => {
                                    shell.wifi_page.op = Some((
                                        wifi::Op::Profile,
                                        wifi::spawn_op(move || flipper_ui::wifi::disconnect(&name)),
                                    ));
                                }
                                Some(wifi::DetailAct::Forget) => {
                                    shell.wifi_page.op = Some((
                                        wifi::Op::Profile,
                                        wifi::spawn_op(move || flipper_ui::wifi::forget(&name)),
                                    ));
                                }
                                // A toggle flips on ok as well as on left and right,
                                // matching the onToggle branch there.
                                Some(wifi::DetailAct::AutoJoin) => d.set_autoconnect(),
                                // The address editor behind a card is not written
                                // yet, there or here.
                                Some(wifi::DetailAct::Card) => {
                                    let ipv6 = view.rows[..d.selected as usize]
                                        .iter()
                                        .any(|r| r.act == wifi::DetailAct::Card);
                                    shell.modal.dialog = Some(Dialog {
                                        lines: vec![
                                            if ipv6 { "IPv6" } else { "IPv4" }.into(),
                                            "Not implemented".into(),
                                        ],
                                        left: "",
                                        right: "",
                                        // The Wi-Fi row's icon.
                                        act: DialogAct::Notice(12),
                                    });
                                }
                                _ => {}
                            }
                            shell.wifi_page.dirty = true;
                        }
                        wifi::Modal::None => {}
                    }
                    if let Some(modal) = next {
                        shell.wifi_page.modal = modal;
                    }
                } else if shell.screen.get_screen() == Screen::Modem {
                    use flipper_ui::modem::{Page, What};
                    let (what, config, open) = match shell.detail_page.live.as_ref() {
                        Some(detail::Live::Modem(m)) => {
                            let items = m.items();
                            (items.get(m.selected).copied(), !items.is_empty(), true)
                        }
                        _ => (None, false, false),
                    };
                    let next = match (key, what) {
                        (FlipperKey::Escape, _) => None,
                        (FlipperKey::Ok | FlipperKey::View, Some(What::Sim)) => Some(Page::Sim),
                        (FlipperKey::View, Some(What::Radio)) => Some(Page::Device),
                        (FlipperKey::Ok, Some(What::Signal)) => Some(Page::Signal),
                        (FlipperKey::Ok, Some(What::Network)) => Some(Page::Network),
                        // Only with a modem on screen, as buttons() shows it.
                        (FlipperKey::Edit, _) if config => Some(Page::Config),
                        // The radio switch: the M.2 slot's rfkill line, where there is
                        // one. The screen follows from sysfs on the redraw.
                        (FlipperKey::Ok, Some(What::Radio)) => {
                            if let Some(detail::Live::Modem(m)) = shell.detail_page.live.as_ref() {
                                if m.has_switch() {
                                    let block = !flipper_ui::modem_manager::m2_blocked();
                                    match flipper_ui::modem_manager::set_m2_blocked(block) {
                                        Ok(()) => {
                                            eprintln!(
                                                "modem          radio {}",
                                                if block { "off" } else { "on" }
                                            );
                                            // Back on, it searches for a network afresh.
                                            if let Some(dev) =
                                                (!block).then(|| m.physdev()).flatten()
                                            {
                                                m.switched();
                                                flipper_ui::modem_manager::reset_after(
                                                    &dev,
                                                    flipper_ui::modem_manager::RADIO_SETTLE,
                                                );
                                            }
                                        }
                                        Err(e) => eprintln!("modem          radio switch: {e}"),
                                    }
                                    shell.detail_page.dirty = true;
                                }
                            }
                            Some(Page::Main)
                        }
                        _ => Some(Page::Main),
                    };
                    match next {
                        None => {
                            shell.detail_page.live = None;
                            menu_again!();
                        }
                        Some(Page::Main) => {}
                        Some(page) if open => {
                            if let Some(detail::Live::Modem(m)) = shell.detail_page.live.as_mut() {
                                m.page = page;
                            }
                            shell.detail_page.offset = 0;
                            let trail = demo::crumb(
                                &shell.nav.stack,
                                &format!("5G Modem > {}", page.title()),
                            );
                            shell.screen.set_breadcrumb(trail.as_str().into());
                            shell.screen.set_screen(Screen::Detail);
                            shell.detail_page.dirty = true;
                            eprintln!("modem          page {}", page.title());
                        }
                        Some(_) => {}
                    }
                } else if matches!(shell.screen.get_screen(), Screen::Detail | Screen::Ethernet) {
                    match key {
                        // Not while a profile update runs: it cannot be stopped, and
                        // the screen is the only place its progress is shown.
                        FlipperKey::Escape if matches!(&shell.detail_page.live, Some(detail::Live::Profile(p)) if p.busy()) =>
                            {}
                        // Back to the menu that opened this screen. Dropping the
                        // watch stops its poller.
                        FlipperKey::Escape if shell.detail_page.qr => {
                            shell.detail_page.qr = false;
                            shell.detail_page.dirty = true;
                        }
                        // The switch, the 5G Modem app's SIM page's first line: asks
                        // first, since the modem restarts and is gone for about a minute.
                        FlipperKey::Ok
                            if matches!(&shell.detail_page.live, Some(detail::Live::Modem(m))
                                if m.page == flipper_ui::modem::Page::Sim && !m.switching()) =>
                        {
                            if let Some(card) = match &shell.detail_page.live {
                                Some(detail::Live::Modem(m)) => m.card(),
                                _ => None,
                            } {
                                shell.modal.dialog = Some(Dialog {
                                    lines: vec![
                                        format!("Switch to {}?", card.other().name()),
                                        "The modem restarts".into(),
                                    ],
                                    left: "Cancel",
                                    right: "Switch",
                                    act: DialogAct::SimSwitch,
                                });
                            }
                        }
                        // A page of the 5G Modem app goes back to its main page.
                        FlipperKey::Escape
                            if matches!(&shell.detail_page.live, Some(detail::Live::Modem(m))
                                if m.page != flipper_ui::modem::Page::Main) =>
                        {
                            if let Some(detail::Live::Modem(m)) = shell.detail_page.live.as_mut() {
                                m.page = flipper_ui::modem::Page::Main;
                            }
                            let trail = demo::crumb(&shell.nav.stack, demo::Detail::Modem.title());
                            shell.screen.set_breadcrumb(trail.as_str().into());
                            shell.screen.set_screen(Screen::Modem);
                            shell.detail_page.dirty = true;
                        }
                        FlipperKey::Escape if shell.detail_page.parked.is_some() => {
                            if let Some((system, offset)) = shell.detail_page.parked.take() {
                                shell.detail_page.live = Some(system);
                                shell.detail_page.offset = offset;
                            }
                            let trail = demo::crumb(&shell.nav.stack, demo::Detail::System.title());
                            shell.screen.set_breadcrumb(trail.as_str().into());
                            shell.detail_page.dirty = true;
                        }
                        FlipperKey::Escape => {
                            shell.detail_page.live = None;
                            shell.detail_page.eth_open = false;
                            shell.detail_page.eth_scroll = 0.0;
                            menu_again!();
                        }
                        FlipperKey::Edit
                            if matches!(
                                shell.detail_page.live,
                                Some(detail::Live::System(_) | detail::Live::Revisions(_))
                            ) =>
                        {
                            shell.detail_page.qr = true;
                            shell.detail_page.dirty = true;
                        }
                        // Software Revisions, over System info, when there is a record
                        // to show: the key is blank otherwise.
                        FlipperKey::View
                            if !shell.detail_page.qr
                                && shell.detail_page.live.as_ref().is_some_and(|l| {
                                    l.buttons(&shell.detail_page.applying, shell.detail_page.offset)
                                        [1]
                                        == "Revisions"
                                }) =>
                        {
                            // The record System info already read, rather than
                            // asking for it again on this thread.
                            let install = match &shell.detail_page.live {
                                Some(detail::Live::System(w)) => w.get().install,
                                _ => Default::default(),
                            };
                            if let Some(system) = shell.detail_page.live.take() {
                                shell.detail_page.parked = Some((system, shell.detail_page.offset));
                            }
                            shell.detail_page.live = Some(detail::Live::Revisions(install));
                            shell.detail_page.offset = 0;
                            let trail = demo::crumb(
                                &shell.nav.stack,
                                &format!(
                                    "{} > {}",
                                    demo::Detail::System.title(),
                                    demo::Detail::Revisions.title()
                                ),
                            );
                            shell.screen.set_breadcrumb(trail.as_str().into());
                            shell.detail_page.dirty = true;
                        }
                        FlipperKey::Run
                            if matches!(
                                shell.detail_page.live,
                                Some(detail::Live::System(_) | detail::Live::Revisions(_))
                            ) =>
                        {
                            if let Some((at, _)) = shell
                                .detail_page
                                .live
                                .as_ref()
                                .and_then(|l| l.next_stop(shell.detail_page.offset))
                            {
                                shell.detail_page.offset = at;
                                shell.detail_page.dirty = true;
                            }
                        }
                        // Update, or once one has finished, Reboot into it.
                        FlipperKey::Run
                            if matches!(shell.detail_page.live, Some(detail::Live::Profile(_))) =>
                        {
                            if let Some(detail::Live::Profile(p)) = shell.detail_page.live.as_ref()
                            {
                                if matches!(
                                    p.finished(),
                                    Some(flipper_ui::profile_update::Step::Done(_))
                                ) {
                                    eprintln!("action         reboot after profile update");
                                    flipper_ui::system::reboot();
                                } else if p.forced() {
                                    if let Some(n) = p.chosen_number() {
                                        shell.modal.dialog = Some(Dialog {
                                            lines: std::iter::once(format!(
                                                "Force update to build {n}?"
                                            ))
                                            .chain(p.modified().then(|| {
                                                "Package and system changes are dropped".into()
                                            }))
                                            .collect(),
                                            left: "Back",
                                            right: "Update",
                                            act: DialogAct::ForceUpdate,
                                        });
                                    }
                                } else if p.start_update() {
                                    eprintln!("action         profile update starting");
                                    shell.detail_page.dirty = true;
                                }
                            }
                        }
                        // Rollback deletes the newer build, so it asks first.
                        FlipperKey::Edit
                            if shell.detail_page.live.as_ref().is_some_and(|l| {
                                l.buttons(&shell.detail_page.applying, shell.detail_page.offset)[3]
                                    == "Rollback"
                            }) =>
                        {
                            if let Some(kept) = match &shell.detail_page.live {
                                Some(detail::Live::Profile(p)) => p.kept(),
                                _ => None,
                            } {
                                shell.modal.dialog = Some(Dialog {
                                    lines: vec![
                                        format!("Go back to build {kept}?"),
                                        "The current profile version will be deleted".into(),
                                    ],
                                    left: "Back",
                                    right: "Rollback",
                                    act: DialogAct::Rollback,
                                });
                            }
                        }
                        FlipperKey::Run => {
                            if let Some(rx) =
                                shell.detail_page.live.as_ref().and_then(|l| l.start_update())
                            {
                                shell.detail_page.applying = detail::Applying::Fetching(0, 0);
                                shell.detail_page.apply_rx = Some(rx);
                                eprintln!("action         update starting");
                            }
                        }
                        // The channel, on the soft key its label sits over.
                        FlipperKey::View => {
                            if shell.detail_page.live.as_mut().is_some_and(|l| l.step_channel()) {
                                shell.detail_page.dirty = true;
                            }
                        }
                        _ => {}
                    }
                } else if key == FlipperKey::Ok && shell.screen.get_screen() == Screen::Apps {
                    let rows = app_rows(&shell.app_list.apps, &shell.app_list.path);
                    // A folder is walked into rather than started.
                    if let Some(AppRow::Folder(name, _)) =
                        rows.get(shell.app_list.selected as usize)
                    {
                        shell.app_list.path.push(name.clone());
                        shell.app_list.selected = 0;
                        shell.app_list.scroll = 0;
                        let rows = app_rows(&shell.app_list.apps, &shell.app_list.path);
                        apply_app_list(
                            &shell.screen,
                            &app_labels(&shell.app_list.apps, &rows, &shell.app_list.path),
                            shell.app_list.selected,
                            &EMPTY_BUTTONS,
                            shell.app_list.scroll,
                            &shell.app_list.path,
                        );
                        continue;
                    }
                    // Check what it needs before starting it. An app whose
                    // packages are missing would otherwise die on import with its
                    // traceback in the journal and nothing on screen.
                    let at = match rows.get(shell.app_list.selected as usize) {
                        Some(AppRow::App(at)) => *at as i32,
                        _ => -1,
                    };
                    // Its install is already running and its log was put aside: this row
                    // is how the user asks for it back. Checking again would start a
                    // second check for work already in flight and throw away the log of
                    // the first, which is what left a hidden build with no way back to it.
                    if shell.deps_view.stage.is_some()
                        && shell.deps_view.detached
                        && shell.app_list.apps.get(at as usize).map(|a| a.name.as_str())
                            == pending_app!()
                    {
                        shell.deps_view.detached = false;
                        eprintln!("app            back to the install log");
                        continue;
                    }
                    let _ = begin_app!(at);
                } else if (key == FlipperKey::Ok || key == FlipperKey::Run)
                    && shell.screen.get_screen() == Screen::Manager
                    && shell.mgr.install
                {
                    // The Install tab: what it costs and what it drags along, asked
                    // before a byte is fetched rather than reported afterwards.
                    use flipper_ui::app::human_size;
                    use flipper_ui::catalogue::{needs, Needs};
                    let offers = match &shell.mgr.shop {
                        Shop::Open(offers) => offers.as_slice(),
                        _ => &[],
                    };
                    if let Some(offer) = offers.get(shell.mgr.selected as usize) {
                        let roots = flipper_ui::app::roots();
                        shell.modal.dialog = Some(if offer.present(&roots) {
                            // Nothing to ask, so it goes by itself like the others.
                            let lines = vec![offer.name.clone(), "is already installed".into()];
                            shell.modal.notice = Some((
                                lines.clone(),
                                Instant::now() + Duration::from_millis(timing::NOTICE_MS as u64),
                            ));
                            Dialog { lines, left: "Back", right: "", act: DialogAct::None }
                        } else {
                            match needs(offer, &shell.app_list.apps, offers) {
                                Needs::Nothing => Dialog {
                                    lines: vec![offer.name.clone(), human_size(offer.size)],
                                    left: "Back",
                                    right: "Install",
                                    act: DialogAct::Install(shell.mgr.selected as usize),
                                },
                                Needs::Runtime(runtime) => Dialog {
                                    lines: vec![
                                        offer.name.clone(),
                                        format!("needs {}", runtime.name),
                                        human_size(offer.size + runtime.size),
                                    ],
                                    left: "Back",
                                    right: "Install",
                                    act: DialogAct::Install(shell.mgr.selected as usize),
                                },
                                Needs::Unavailable(runtime) => Dialog {
                                    lines: vec![
                                        offer.name.clone(),
                                        format!("needs the {runtime} runtime"),
                                        "which is not on offer".into(),
                                    ],
                                    left: "Back",
                                    right: "",
                                    act: DialogAct::None,
                                },
                            }
                        });
                    }
                } else if (key == FlipperKey::Ok || key == FlipperKey::Run)
                    && shell.screen.get_screen() == Screen::Manager
                {
                    if let Some(app) = shell.app_list.apps.get(shell.mgr.selected as usize) {
                        shell.mgr.info = Some(shell.mgr.selected as usize);
                        let rows = manager_info_rows(app);
                        shell
                            .screen
                            .set_detail_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
                        shell.screen.set_detail_offset(0);
                        shell.screen.set_detail_at_start(false);
                        shell.screen.set_detail_at_end(false);
                        let remove = if app.shipped() { "" } else { "Uninstall" };
                        shell.screen.set_detail_buttons(demo::labels(&["", "", "", "Run", remove]));
                        shell.screen.set_breadcrumb(manager_info_trail(app).as_str().into());
                        shell.screen.set_screen(Screen::ManagerInfo);
                        eprintln!("screen         app manager: {}", app.name);
                    }
                } else if key == FlipperKey::Edit
                    && shell.screen.get_screen() == Screen::ManagerInfo
                {
                    if let Some(at) = shell.mgr.info {
                        let _ = begin_app!(at as i32);
                    }
                } else if key == FlipperKey::Escape
                    && shell.screen.get_screen() == Screen::ManagerInfo
                {
                    shell.mgr.info = None;
                    apply_manager(
                        &shell.screen,
                        &shell.app_list.apps,
                        &shell.mgr.offers,
                        shell.mgr.pickable,
                        shell.mgr.install,
                        shell.mgr.selected,
                        shell.mgr.scroll,
                    );
                    shell.screen.set_screen(Screen::Manager);
                } else if key == FlipperKey::Run && shell.screen.get_screen() == Screen::ManagerInfo
                {
                    if let Some((at, app)) = shell
                        .mgr
                        .info
                        .and_then(|i| shell.app_list.apps.get(i).map(|a| (i, a)))
                        .filter(|(_, a)| !a.shipped())
                    {
                        shell.modal.dialog = Some(Dialog {
                            lines: vec![app.name.clone(), "will be removed".into()],
                            left: "Back",
                            right: "Uninstall",
                            act: DialogAct::Uninstall(at),
                        });
                    }
                } else if key == FlipperKey::Ok && shell.screen.get_screen() == Screen::Idle {
                    shell.screen.set_screen(Screen::Menu);
                    eprintln!("screen         menu");
                } else if key == FlipperKey::Run
                    && slot == Some(4)
                    && shell.screen.get_screen() == Screen::Menu
                {
                    let visible = demo::rows(shell.nav.stack.last().unwrap().0);
                    if let Some(demo::Act::Anim(p)) =
                        visible.get(shell.nav.selected as usize).map(|r| &r.act)
                    {
                        eprintln!("action         led preview {}", p.label());
                        flipper_ui::net_leds::preview(*p);
                    }
                } else if key == FlipperKey::Ok && shell.screen.get_screen() == Screen::Menu {
                    let visible = demo::rows(shell.nav.stack.last().unwrap().0);
                    let Some(row) = visible.get(shell.nav.selected as usize).copied() else {
                        continue;
                    };
                    match &row.act {
                        demo::Act::Sub(next) => {
                            // A submenu the switcher tracks joins the stack, and
                            // stays there: leaving it is not closing it, any more
                            // than backing out of an app stops the app. Kill in the
                            // switcher is what removes one.
                            if demo::is_card_menu(next) {
                                shell
                                    .deck
                                    .recents
                                    .open(next.title, flipper_ui::switcher::Kind::Screen);
                            }
                            shell.nav.stack.last_mut().unwrap().1 = shell.nav.selected;
                            shell.nav.stack.last_mut().unwrap().2 = shell.nav.scroll;
                            shell.nav.stack.push((next, 0, 0));
                            shell.nav.selected = 0;
                            shell.nav.scroll = 0;
                            demo::apply_menu(&shell.screen, next, &shell.net_now);
                            eprintln!("menu           {}", next.title);
                        }
                        demo::Act::Manager => {
                            // A place a person settles into and comes back to, which
                            // is what earns a card. It stays in the stack until Close
                            // or Kill, the same as a tracked submenu.
                            shell
                                .deck
                                .recents
                                .open(MANAGER_TITLE, flipper_ui::switcher::Kind::Screen);
                            shell.app_list.apps =
                                flipper_ui::bundle::discover_all(&flipper_ui::app::roots());
                            shell.app_list.dirty = true;
                            shell.mgr.install = false;
                            shell.mgr.selected = 0;
                            shell.mgr.scroll = 0;
                            shell.mgr.info = None;
                            apply_manager(
                                &shell.screen,
                                &shell.app_list.apps,
                                &shell.mgr.offers,
                                shell.mgr.pickable,
                                shell.mgr.install,
                                shell.mgr.selected,
                                shell.mgr.scroll,
                            );
                            shell.screen.set_screen(Screen::Manager);
                            shell.press.cancel();
                            eprintln!("screen         app manager");
                        }
                        demo::Act::Apps => {
                            // Read the folder again: a bundle copied onto the
                            // device between two visits belongs in this list.
                            let scan = Instant::now();
                            shell.app_list.apps =
                                flipper_ui::bundle::discover_all(&flipper_ui::app::roots());
                            shell.app_list.dirty = true;
                            eprintln!(
                                "apps           {} found in {:.1}ms",
                                shell.app_list.apps.len(),
                                scan.elapsed().as_secs_f32() * 1000.0
                            );
                            // Opened at the top, whatever folder was last looked in:
                            // the list is entered from the menu, and arriving deep
                            // inside it with no sign of where would read as a bug.
                            shell.app_list.path.clear();
                            shell.app_list.selected = 0;
                            shell.app_list.scroll = 0;
                            let rows = app_rows(&shell.app_list.apps, &shell.app_list.path);
                            apply_app_list(
                                &shell.screen,
                                &app_labels(&shell.app_list.apps, &rows, &shell.app_list.path),
                                shell.app_list.selected,
                                &EMPTY_BUTTONS,
                                shell.app_list.scroll,
                                &shell.app_list.path,
                            );
                            shell.screen.set_screen(Screen::Apps);
                            // `pressed` is shared by both lists, so a flash still
                            // running here would land on whichever app row is
                            // selected on arrival.
                            shell.press.cancel();
                            eprintln!("screen         apps");
                        }
                        // The prototype blocks this row while airplane mode is on
                        // and offers to turn it off, rather than opening a modem
                        // whose radio is off.
                        demo::Act::Detail(demo::Detail::Modem) if shell.net_now.airplane => {
                            shell.modal.dialog = Some(Dialog {
                                lines: vec![
                                    "To use 5G Modem you need".into(),
                                    "to turn off Airplane Mode".into(),
                                ],
                                left: "Cancel",
                                right: "Turn Off",
                                act: DialogAct::ClearAirplane,
                            });
                        }
                        demo::Act::Detail(which) => open_detail!(*which),
                        // The Wi-Fi page, with its two pollers. They start here and
                        // stop when the page is left, which is what wifi.js's
                        // enter() and exit() do: a scan list and the saved profiles
                        // are several nmcli processes a minute between them, and
                        // nothing else on the device wants either.
                        demo::Act::Wifi => {
                            shell.wifi_page.live = Some(wifi::Live::open());
                            shell.wifi_page.selected = 0;
                            shell.wifi_page.modal = wifi::Modal::None;
                            shell.wifi_page.toast = None;
                            shell.wifi_page.dirty = true;
                            shell.nav.stack.last_mut().unwrap().1 = shell.nav.selected;
                            shell.nav.stack.last_mut().unwrap().2 = shell.nav.scroll;
                            let trail = demo::crumb(&shell.nav.stack, "Wi-Fi");
                            shell.screen.set_breadcrumb(trail.as_str().into());
                            shell.screen.set_screen(Screen::Wifi);
                            // `pressed` is shared, so a flash still running here
                            // would land on whichever row is selected on arrival.
                            shell.press.cancel();
                            eprintln!("screen         wi-fi");
                        }
                        demo::Act::Boot => {
                            // The menu owns its own state, including the read it
                            // starts here.
                            //
                            // No auto-start: this menu was opened by somebody
                            // already using the machine, so there is nothing for a
                            // timer to rescue and the only thing it could do is
                            // take the session away from whoever opened it. The
                            // standalone boot menu keeps it.
                            let menu = flipper_ui::boot_menu::BootMenu::open(
                                flipper_ui::theme::count::BOOT_VISIBLE_ROWS as i32,
                                flipper_ui::boot_menu::AutoStart::Off,
                                kernels,
                            );
                            apply_boot(&shell.screen, &menu);
                            shell.boot_screen.menu = Some(menu);
                            shell.screen.set_breadcrumb("".into());
                            shell.screen.set_screen(Screen::Boot);
                            eprintln!("screen         boot menu");
                        }
                        demo::Act::Reboot => {
                            eprintln!("action         reboot");
                            flipper_ui::system::reboot();
                        }
                        demo::Act::Shutdown => {
                            eprintln!("action         shutdown");
                            flipper_ui::system::shutdown();
                        }
                        // Nothing to draw while this happens: the handover stops
                        // us, so the last frame on the panel is this menu until
                        // cog takes over.
                        demo::Act::Flipctl2 => {
                            eprintln!("action         flipctl2");
                            flipper_ui::old_flipctl_loader::start();
                        }
                        // Say so rather than doing nothing: a row that swallows
                        // the key looks like a bug.
                        demo::Act::Unported | demo::Act::Profile => {
                            shell.modal.dialog = Some(Dialog {
                                lines: vec![demo::label(row).into(), "Not implemented".into()],
                                left: "",
                                right: "",
                                act: DialogAct::Notice(row.icon),
                            });
                        }
                        demo::Act::UsbPower => {
                            if let Some(port) = flipper_ui::usb_pd::Port::read() {
                                ask_usb_power!(port);
                            }
                        }
                        // Changed in place by the key itself, with no flash to wait out.
                        demo::Act::Airplane
                        | demo::Act::DebugMode
                        | demo::Act::Led(_)
                        | demo::Act::Anim(_) => {}
                        demo::Act::AnimReset => {
                            flipper_ui::net_leds::reset();
                            eprintln!("action         led animation defaults");
                            demo::apply_menu(
                                &shell.screen,
                                shell.nav.stack.last().unwrap().0,
                                &shell.net_now,
                            );
                        }
                    }
                }
            }
        }

        // The chevron flash is its own timer: it is shorter-lived than a scene
        // change and must not be tangled up with the press flash.
        if shell.nav.arrow.is_some_and(|(_, until)| Instant::now() >= until) {
            shell.nav.arrow = None;
        }

        // Every hosted app's card, once a second, in front or not. Kept out of the
        // front-app block on purpose: it lived there at first, so cards were refreshed
        // only while an app had the panel, which is never true while the deck is open
        // and is the one moment they are looked at.
        #[cfg(all(feature = "wayland", feature = "remote"))]
        // Nothing is on the panel for us, so nobody reads frames: a backgrounded app
        // keeps drawing for its own sake and we stop looking.
        #[cfg(feature = "wayland")]
        if shell.hosting.wl_front.is_none() {
            for app in shell.hosting.wl_apps.iter_mut() {
                app.session.stream(false);
            }
        }

        // Only while the deck is open, and every card it is showing: the neighbours
        // are on screen as strips beside the focused one, and a strip of a picture
        // that stopped moving is exactly what a dead tile looks like. An app with no
        // card in the deck is not photographed into a drawer.
        #[cfg(feature = "wayland")]
        if shell.deck.switcher.is_some()
            && shell.hosting.carded.elapsed() >= shell.hosting.card_watched
        {
            shell.hosting.carded = Instant::now();
            let shown: Vec<String> = shell
                .deck
                .switcher
                .as_ref()
                .map(|sw| sw.shown().into_iter().map(str::to_string).collect())
                .unwrap_or_default();
            for name in shown {
                if let Some(app) = shell.hosting.wl_apps.iter_mut().find(|a| a.name == name) {
                    let took = Instant::now();
                    // Whatever the reader has fetched since last time, then ask for the
                    // next. The frame is already panel-sized and grey, so a card is the
                    // frame itself: no fit, no copy, no wait.
                    if let Some(bytes) = app.session.fresh() {
                        shell.deck.recents.snapshot(&name, bytes);
                        shell.deck.dirty = true;
                        shell.hosting.card_count += 1;
                        shell.hosting.card_time += took.elapsed();
                    }
                    app.session.snap();
                }
            }
            // A deck that is already open holds its own copy of the cards, so the new
            // pictures have to be handed to it: updating Recents alone left the deck
            // showing whatever each app looked like when it was opened.
            if let Some(sw) = shell.deck.switcher.as_mut() {
                if sw.refresh_from(&shell.deck.recents) {
                    shell.deck.dirty = true;
                }
            }
        }

        // What the cards cost, as a share of one core, so the refresh rate is chosen
        // on a number rather than on a feeling.
        #[cfg(feature = "wayland")]
        if shell.hosting.card_count > 0
            && shell.hosting.card_reported.elapsed() >= Duration::from_secs(1)
        {
            let secs = shell.hosting.card_reported.elapsed().as_secs_f32();
            if shell.hosting.perflog {
                eprintln!(
                    "cards          {} in {:.1}s, {:.1} ms each, {:.0}% of a core",
                    shell.hosting.card_count,
                    secs,
                    shell.hosting.card_time.as_secs_f32() * 1000.0
                        / shell.hosting.card_count as f32,
                    shell.hosting.card_time.as_secs_f32() * 100.0 / secs,
                );
            }
            shell.hosting.card_count = 0;
            shell.hosting.card_time = Duration::ZERO;
            shell.hosting.card_reported = Instant::now();
        }

        // A second's worth of staleness at most, and only a 36KB copy when there is
        // something in front worth photographing.
        if shell.deck.switcher.is_none()
            && shell.deck.card_stash.elapsed() >= Duration::from_secs(1)
        {
            shell.deck.card_stash = Instant::now();
            let front = front_card(
                pending_front!(),
                open_screen(shell.screen.get_screen(), &shell.nav.stack),
            );
            stash_front(&mut shell.deck.recents, front, &frame);
        }

        // The switcher, while it is open. Its cards are rebuilt on every frame of
        // an animation, which is what an animation is; at rest nothing changes and
        // the loop settles.
        if let Some(sw) = shell.deck.switcher.as_mut() {
            match sw.tick() {
                Some(flipper_ui::switcher::Action::Launch(name, kind)) => {
                    shell.deck.switcher = None;
                    // A hosted app has been drawing all along on its own output, so
                    // bringing it back is naming it: the next turn of the loop reads
                    // its frame and puts it on the panel.
                    #[cfg(feature = "wayland")]
                    if shell.hosting.wl_apps.iter().any(|a| a.name == name) {
                        shell.hosting.wl_front = Some(name.clone());
                        shell.hosting.wl_since = Instant::now();
                        shell.hosting.wl_drawn = false;
                        shell.hosting.wl_fresh = true;
                        // Our own UI goes back to the screen behind the deck. Left on
                        // the deck it would draw a switcher that is no longer open.
                        shell.screen.set_screen(shell.deck.before_switcher);
                        // Back from here goes where the deck was opened over, not
                        // where the app happened to be started an hour ago.
                        shell.deck.launched_from = shell.deck.before_switcher;
                        shell.deck.recents.open(&name, kind);
                        eprintln!(
                            "app            front is {name} (card, back goes to {:?})",
                            shell.deck.launched_from
                        );
                        continue;
                    }
                    if shell.deps_view.stage.is_some() && pending_app!() == Some(name.as_str()) {
                        shell.deps_view.detached = false;
                        eprintln!("app            back to the install log (card, tick)");
                        continue;
                    }
                    launch_card(
                        &shell.screen,
                        &mut shell.deck.recents,
                        &mut shell.nav.stack,
                        &name,
                        kind,
                        &shell.net_now,
                    );
                    shell.mgr.dirty |= name == MANAGER_TITLE;
                }
                Some(flipper_ui::switcher::Action::Close) => {
                    eprintln!(
                        "switcher       closing back to {:?} (tick)",
                        shell.deck.before_switcher
                    );
                    shell.deck.switcher = None;
                    shell.screen.set_screen(
                        if (shell.deps_view.stage.is_some() && !shell.deps_view.detached)
                            || shell.modal.dialog.is_some()
                        {
                            Screen::Apps
                        } else {
                            shell.deck.before_switcher
                        },
                    );
                }
                Some(flipper_ui::switcher::Action::Kill(name, _)) => {
                    // Dropping the session signals the app's process group, so a game
                    // and the shell that launched it go together. The host compositor
                    // stays up, and its output is released just below.
                    #[cfg(feature = "wayland")]
                    if let Some(at) = shell.hosting.wl_apps.iter().position(|a| a.name == name) {
                        let gone = shell.hosting.wl_apps.remove(at);
                        if let Some(host) = shell.hosting.host.as_mut() {
                            host.release(gone.place.clone(), gone.size.0, gone.size.1);
                        }
                        shell.hosting.attention.remove(&gone.name);
                        drop(gone);
                        if shell.hosting.wl_front.as_deref() == Some(name.as_str()) {
                            shell.hosting.wl_front = None;
                            shell.screen.set_screen(shell.deck.launched_from);
                            window.request_redraw();
                        }
                        shell.deck.recents.close(&name);
                        eprintln!("app            {name} killed");
                        continue;
                    }
                    shell.deck.recents.close(&name);
                }
                None => {}
            }
        }
        if let Some(sw) =
            shell.deck.switcher.as_ref().filter(|sw| sw.animating() || shell.deck.dirty)
        {
            shell.deck.dirty = sw.animating();
            let cards: Vec<flipper_ui::ui::SwitchCard> =
                sw.placed().into_iter().map(|p| card_of(&p, &mut shell.deck.card_images)).collect();
            shell.screen.set_switch_cards(slint::ModelRc::new(slint::VecModel::from(cards)));
            shell.screen.set_switch_can_kill(sw.can_kill());
            shell.screen.set_switch_pressed_slot(shell.press.soft_slot());
            shell.screen.set_switch_empty("No running apps".into());
        }

        // The pad, which only the text-input screen has anything to do with. Read
        // even when another screen is up so a stroke that started elsewhere does
        // not arrive as one enormous jump the moment the keyboard opens.
        while let Some(touch) = pad.as_mut().and_then(flipper_ui::evdev::TouchpadSource::poll) {
            if shell.screen.get_screen() != Screen::TextInput {
                continue;
            }
            let Some(input) = shell.keyboard.input.as_mut() else { continue };
            if input.touch(touch) {
                // A tick per key the finger crossed, which is the prototype's
                // one use of the motor.
                if let Some(buzz) = buzz.as_mut() {
                    // The lightest click the library has, cut short: it fires
                    // once per key a stroke slides over, so it has to read as
                    // texture rather than as an event.
                    buzz.play(3, 10);
                }
            }
            shell.keyboard.dirty = true;
        }

        // The text-input screen. Its cells are rebuilt only when something moved:
        // the number row's wave, a press flash and the caret's blink are the only
        // things that change on their own, and each says so.
        if shell.screen.get_screen() == Screen::TextInput {
            if let Some(input) = shell.keyboard.input.as_mut() {
                let cursor_on = input.cursor_visible();
                if input.animating() || cursor_on != shell.keyboard.cursor_shown {
                    shell.keyboard.dirty = true;
                }
                if shell.keyboard.dirty {
                    shell.keyboard.dirty = false;
                    shell.keyboard.cursor_shown = cursor_on;
                    let warning = kb_warning!(input);
                    apply_text_input(&shell.screen, input, &warning, cursor_on);
                }
            }
        }

        // The boot menu, while it is the screen showing: everything that lands on
        // its own -- the profile read, the popup's two reads, an action finishing,
        // the countdown running out, the boot answering -- and then the view it
        // produces, mapped onto this program's own components.
        if shell.screen.get_screen() == Screen::Boot {
            if let Some(menu) = shell.boot_screen.menu.as_mut() {
                if menu.tick() {
                    apply_boot(&shell.screen, menu);
                }
                // The same acknowledgement the standalone menu gives, because it
                // is the same menu and the same commitment: from here the machine
                // is on its way to another kernel. A factory reset of the running
                // profile ends the same way, by a reboot rather than a boot, and
                // the standalone menu has no running profile to reset.
                //
                // On the edge, once, not once a frame: a reboot the system manager
                // refuses puts the machine back in the menu, and the next thing it
                // commits to has its own acknowledgement.
                let view = menu.view();
                let committing = !view.booting.is_empty() || view.going_down;
                if committing != shell.boot_screen.buzzed {
                    shell.boot_screen.buzzed = committing;
                    if let Some(buzz) = buzz.as_mut().filter(|_| committing) {
                        // A step above the per-key tick and below the hardest thing
                        // the motor can do: the difference between saying "that is
                        // happening now" and startling someone.
                        buzz.play(2, 0);
                    }
                }
            }
        }

        // Advance the dependency flow. Each stage hands over on its own channel,
        // so nothing here waits on a subprocess.

        // The install log is its own screen: it can outlast several frames and has
        // more lines than a dialog can hold.
        if shell.deck.switcher.is_none()
            && !shell.deps_view.detached
            && matches!(shell.deps_view.stage, Some(Deps::Installing(..)) | Some(Deps::Done(..)))
        {
            let visible = flipper_ui::theme::count::LOG_VISIBLE_LINES;
            let total = shell.deps_view.log.len() as i32;
            let bottom = (total - visible).max(0);
            // Following stops when the user scrolls back and resumes when they
            // return to the bottom, so a long apt run can be read as it goes.
            if shell.deps_view.offset >= bottom {
                shell.deps_view.follow = true;
            }
            // Follow in both stages, not just while installing: the last lines
            // arrive in the same iteration as the result, so a check for
            // Installing here leaves them off the bottom of the screen for good.
            if shell.deps_view.follow {
                shell.deps_view.offset = bottom;
            }
            shell.deps_view.offset = shell.deps_view.offset.clamp(0, bottom);
            let window: Vec<slint::SharedString> = shell
                .deps_view
                .log
                .iter()
                .skip(shell.deps_view.offset as usize)
                .take(visible as usize)
                .map(|l| slint::SharedString::from(l.as_str()))
                .collect();
            let done = matches!(shell.deps_view.stage, Some(Deps::Done(_, Ok(()))));
            shell.screen.set_app_title(
                match &shell.deps_view.stage {
                    Some(Deps::Done(_, Ok(()))) => "Ready",
                    Some(Deps::Done(_, Err(_))) => "Failed",
                    _ => "Working",
                }
                .into(),
            );
            shell.screen.set_app_lines(slint::ModelRc::new(slint::VecModel::from(window)));
            shell.screen.set_app_log_total(total);
            shell.screen.set_app_log_offset(shell.deps_view.offset);
            // A failed install offers the same key it was started with, and the same
            // word: Install again, not something called Retry.
            let again = matches!(&shell.deps_view.stage, Some(Deps::Done(_, Err(_))))
                && shell.deps_view.missing.is_some();
            shell.screen.set_app_buttons(demo::labels(&if done {
                ["", "", "", "", "Run"]
            } else if again {
                ["", "", "", "", "Install"]
            } else {
                ["", "", "", "", ""]
            }));
            shell.screen.set_screen(Screen::AppLog);
        }

        // An open detail screen repaints when its poller has something new, and
        // on the frame after a key moved its scroll.
        if let Some(detail::Live::Ethernet(w)) = shell.detail_page.live.as_ref() {
            if w.take_dirty() || shell.detail_page.dirty {
                shell.detail_page.dirty = false;
                let ifaces = w.get();
                shell.detail_page.eth_selected =
                    shell.detail_page.eth_selected.clamp(0, (ifaces.len() as i32 - 1).max(0));
                shell.screen.set_eth_links(slint::ModelRc::new(slint::VecModel::from(
                    detail::eth_links(&ifaces),
                )));
                shell.screen.set_eth_selected(shell.detail_page.eth_selected);
                // The dump reads the page's own poll, so it stays live while open.
                let (rows, total) = match ifaces.get(shell.detail_page.eth_selected as usize) {
                    Some(iface) if shell.detail_page.eth_open => detail::eth_detail(iface),
                    _ => (Vec::new(), 0.0),
                };
                shell.detail_page.eth_content_h = total;
                shell.screen.set_eth_detail_content_h(total);
                shell.screen.set_eth_detail_offset(shell.detail_page.eth_scroll);
                shell.screen.set_eth_detail_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
            }
        } else if let Some(m) = shell.detail_page.live.as_ref().and_then(detail::Live::modem_main) {
            if m.take_dirty() || shell.detail_page.dirty {
                shell.detail_page.dirty = false;
                detail::apply_modem(&shell.screen, m);
            }
        } else if let Some(open) = shell.detail_page.live.as_ref() {
            if open.take_dirty() || shell.detail_page.dirty {
                shell.detail_page.dirty = false;
                let rows = open.rows(&shell.detail_page.applying);
                let max =
                    (rows.len() as i32 - flipper_ui::theme::count::DETAIL_VISIBLE_ROWS).max(0);
                shell.detail_page.offset = shell.detail_page.offset.clamp(0, max);
                shell.screen.set_detail_qr(if shell.detail_page.qr {
                    open.qr_lines().and_then(|l| detail::qr_image(&l)).unwrap_or_default()
                } else {
                    slint::Image::default()
                });
                shell.screen.set_detail_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
                shell.screen.set_detail_selected(open.selected_row());
                shell.screen.set_detail_asides(open.asides());
                shell.screen.set_detail_offset(shell.detail_page.offset);
                shell.screen.set_detail_buttons(demo::labels(&if shell.detail_page.qr {
                    ["", "", "", "", ""]
                } else {
                    open.buttons(&shell.detail_page.applying, shell.detail_page.offset)
                }));
                let (at_start, at_end) = open.chevron_ends();
                shell.screen.set_detail_at_start(at_start);
                shell.screen.set_detail_at_end(at_end);
            }
            if let Some(rx) = shell.detail_page.apply_rx.as_ref() {
                // Every report the fetch thread has made since the last frame, so a
                // download that outruns the panel shows its newest number rather
                // than working through a queue one frame at a time.
                loop {
                    match rx.try_recv() {
                        Ok(flipper_ui::update::Progress::Fetching(so_far, total)) => {
                            shell.detail_page.applying = detail::Applying::Fetching(so_far, total);
                            shell.detail_page.dirty = true;
                        }
                        // On disk. What follows is the kexec, which does not return.
                        Ok(flipper_ui::update::Progress::Ready(path)) => {
                            eprintln!("action         update fetched to {}", path.display());
                            shell.detail_page.applying = detail::Applying::Booting;
                            shell.detail_page.dirty = true;
                        }
                        Ok(flipper_ui::update::Progress::Failed(e)) => {
                            eprintln!("action         update failed: {e}");
                            shell.detail_page.applying = detail::Applying::Failed(e);
                            shell.detail_page.apply_rx = None;
                            shell.detail_page.dirty = true;
                            break;
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        // The thread is gone. On a real update this is the kexec
                        // having happened, and nothing after it runs.
                        Err(_) => {
                            shell.detail_page.apply_rx = None;
                            break;
                        }
                    }
                }
            }
        }

        // A screen's pollers belong to the screen, so they are dropped here rather
        // than at each way out of it. Every exit was supposed to do it itself and
        // only the Escape key ever did: leaving the 5G Modem page through the deck
        // left four subprocesses every two seconds running against a screen nobody
        // was looking at, for as long as the session lasted.
        //
        // The deck counts as still being on the screen underneath it. It is an
        // overlay the user comes back from, and dropping the watch there would put
        // them back on a page frozen at whatever it last read.
        //
        // One case this does not catch: an app in front leaves the screen enum
        // alone, by design -- an app draws its own screen and there is none of ours
        // for it to be. A page whose app was launched over it keeps polling.
        if shell.detail_page.live.is_some()
            && !matches!(
                shell.screen.get_screen(),
                Screen::Detail | Screen::Ethernet | Screen::Modem | Screen::Switcher
            )
        {
            shell.detail_page.live = None;
            shell.detail_page.eth_open = false;
            shell.detail_page.eth_scroll = 0.0;
        }
        // Stepped out of rather than backed out of: the deck, an app launched over
        // it, anything that changes the screen without the menu's own Back. Same
        // principle as a screen's pollers, and the same two exceptions -- the deck
        // is an overlay the user returns from, and a rename is this menu's own
        // keyboard with its list still behind it.
        if shell.boot_screen.menu.is_some()
            && !matches!(shell.screen.get_screen(), Screen::Boot | Screen::Switcher)
            && !(shell.screen.get_screen() == Screen::TextInput
                && matches!(shell.keyboard.purpose, KbFor::Profile(_)))
        {
            close_boot!();
        }
        if shell.wifi_page.live.is_some()
            && !matches!(shell.screen.get_screen(), Screen::Wifi | Screen::Switcher)
            // The passphrase keyboard is this page's own: the scan list is still
            // open behind it and the join it is collecting for needs the watcher.
            && !(shell.screen.get_screen() == Screen::TextInput
                && matches!(shell.keyboard.purpose, KbFor::Passphrase { .. }))
        {
            shell.wifi_page.live = None;
            shell.wifi_page.op = None;
            shell.wifi_page.toast = None;
            shell.wifi_page.modal = wifi::Modal::None;
        }

        // A modem came, went, or its entry says something new.
        if std::ptr::eq(shell.nav.stack.last().unwrap().0, &demo::NETWORK)
            && shell.screen.get_screen() == Screen::Menu
        {
            let fresh = demo::modem_entries();
            if fresh != shell.nav.modem_entries {
                shell.nav.modem_entries = fresh;
                demo::apply_menu(&shell.screen, &demo::NETWORK, &shell.net_now);
            }
        }

        // Radio state moved, so any row whose status reads it has to be rebuilt.
        if net.take_dirty() {
            #[cfg(feature = "wayland")]
            let was = shell.net_now.portal;
            shell.net_now = net.get();
            // Behind a captive portal: the Browser opens on the page that brings the
            // portal's sign-in up. Once each time a network turns out to be one, not on
            // every reading after, so closing it is not undone by the next recheck.
            // Nothing when it is not installed: there is no network to install it
            // over.
            #[cfg(feature = "wayland")]
            if shell.net_now.portal && !was {
                shell.app_list.apps = flipper_ui::bundle::discover_all(&flipper_ui::app::roots());
                shell.app_list.dirty = true;
                let browser = shell
                    .app_list
                    .apps
                    .iter()
                    .position(|a| a.bundle.file_name().is_some_and(|f| f == BROWSER_BUNDLE));
                match browser {
                    Some(at) if demo::can_host_apps() => {
                        let page = flipper_ui::net::portal_page();
                        eprintln!("net            behind a captive portal, opening {page}");
                        shell.hosting.launch_args =
                            Some((shell.app_list.apps[at].name.clone(), vec![page]));
                        let _ = open_app!(at, "for a captive portal");
                    }
                    _ => {
                        eprintln!("net            behind a captive portal, and no Browser to open")
                    }
                }
            }
            demo::apply_menu(&shell.screen, shell.nav.stack.last().unwrap().0, &shell.net_now);
            // The settings modal puts Disconnect at the top only for the live
            // connection, and which one that is may be what just changed.
            if let wifi::Modal::Details(d) = &mut shell.wifi_page.modal {
                d.active = shell.net_now.wifi_connected && shell.net_now.ssid == d.name;
            }
            shell.wifi_page.dirty = true;
        }

        // The Wi-Fi page: what landed on its own since the last frame, and then the
        // frame itself.
        if shell.screen.get_screen() == Screen::Wifi {
            // A profile's settings arrived.
            if let wifi::Modal::Details(d) = &mut shell.wifi_page.modal {
                if let Some(rx) = d.rx.as_ref() {
                    match rx.try_recv() {
                        Ok(details) => {
                            d.details = Some(details);
                            d.rx = None;
                            shell.wifi_page.dirty = true;
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => {}
                        Err(_) => d.rx = None,
                    }
                }
            }

            // A write landed. What its failure means depends on what was asked
            // for, which is why the op is remembered alongside the receiver.
            if let Some((op, rx)) = shell.wifi_page.op.take() {
                let toast_for = Duration::from_millis(timing::TOAST_MS as u64);
                match rx.try_recv() {
                    // Joined, left or deleted. Either way the modal was about a
                    // state that has just changed, so it closes and the page behind
                    // it reports the new one; its own poller picks the rest up.
                    Ok(Ok(())) => {
                        shell.wifi_page.modal = wifi::Modal::None;
                        shell.wifi_page.dirty = true;
                    }
                    Ok(Err(e)) => {
                        eprintln!("wifi           {e}");
                        match &op {
                            // The saved passphrase is not the right one any more,
                            // or the one just typed was wrong. Either way the
                            // keyboard comes back with nmcli's own reason on it.
                            wifi::Op::JoinSaved(ssid) | wifi::Op::JoinKeyed(ssid) => {
                                shell.keyboard.input = Some(flipper_ui::keyboard::TextInput::new(
                                    &format!("Password for {ssid}"),
                                    "",
                                ));
                                shell.keyboard.purpose = KbFor::Passphrase {
                                    ssid: ssid.clone(),
                                    error: wifi::reason(&e),
                                };
                                // More than the keyboard's two lines can hold is
                                // read in full first, over it.
                                let whole = wifi::whole(&e);
                                if flipper_ui::font::wrap(&whole, KB_WARNING_W, usize::MAX).len()
                                    > 2
                                {
                                    shell.modal.dialog = Some(Dialog {
                                        lines: flipper_ui::font::wrap(
                                            &whole,
                                            DIALOG_TEXT_W,
                                            DIALOG_MAX_LINES,
                                        ),
                                        left: "Back",
                                        right: "",
                                        act: DialogAct::None,
                                    });
                                }
                                shell.keyboard.dirty = true;
                                shell.screen.set_screen(Screen::TextInput);
                            }
                            // An open network has no passphrase to ask for, so
                            // there is nowhere to go but back to the list.
                            wifi::Op::JoinOpen => {
                                shell.wifi_page.toast =
                                    Some(("Connection failed".into(), Instant::now() + toast_for));
                            }
                            wifi::Op::Profile => {
                                shell.wifi_page.toast = Some((
                                    wifi::one_line(
                                        &e,
                                        flipper_ui::theme::metric::WIFI_MODAL_W
                                            - 2 * flipper_ui::theme::metric::WIFI_TOAST_PAD,
                                    ),
                                    Instant::now() + toast_for,
                                ));
                            }
                        }
                        shell.wifi_page.dirty = true;
                    }
                    // Still out: put it back and look again next frame.
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        shell.wifi_page.op = Some((op, rx))
                    }
                    Err(_) => {}
                }
            }

            if shell.wifi_page.toast.as_ref().is_some_and(|(_, until)| Instant::now() >= *until) {
                shell.wifi_page.toast = None;
                shell.wifi_page.dirty = true;
            }

            // The spinner turns while a modal is waiting on something. The loop
            // repaints only when something moved, so the frame index is what says
            // it did.
            let waiting = shell.wifi_page.op.is_some()
                || match &shell.wifi_page.modal {
                    wifi::Modal::Visible(_) => {
                        !shell.wifi_page.live.as_ref().is_some_and(|l| l.scan.get().ready)
                    }
                    wifi::Modal::Details(d) => d.loading(),
                    _ => false,
                };
            if waiting {
                let frame = (started.elapsed().as_millis() / timing::SPIN_FRAME_MS.max(1) as u128)
                    as i32
                    % flipper_ui::theme::metric::SPIN_FRAMES;
                if frame != shell.wifi_page.spin {
                    shell.wifi_page.spin = frame;
                    shell.wifi_page.dirty = true;
                }
            }

            if shell.wifi_page.live.as_ref().is_some_and(|l| l.take_dirty())
                || shell.wifi_page.dirty
            {
                shell.wifi_page.dirty = false;
                // The rows can shrink underneath the cursor: turning the radio off
                // leaves the toggle and nothing else.
                let page = wifi::page_rows(&shell.net_now);
                shell.wifi_page.selected =
                    shell.wifi_page.selected.clamp(0, (page.len() as i32 - 1).max(0));
                apply_wifi(
                    &shell.screen,
                    &shell.net_now,
                    shell.wifi_page.selected,
                    &shell.wifi_page.modal,
                    shell.wifi_page.live.as_ref(),
                    shell.wifi_page.spin,
                    shell.wifi_page.toast.as_ref().map(|(t, _)| t.as_str()).unwrap_or(""),
                    shell.wifi_page.op.is_some(),
                    if shell.press.row_pressed() {
                        match &shell.wifi_page.modal {
                            wifi::Modal::Visible(list) | wifi::Modal::Saved(list) => list.selected,
                            wifi::Modal::Details(d) => d.selected,
                            wifi::Modal::None => -1,
                        }
                    } else {
                        -1
                    },
                );
            }
        }

        // Nothing repaints unless something changed, so an unattended run needs
        // a reason to redraw. Reuse the animated-icon cadence.
        let auto_period = if bench {
            Duration::ZERO
        } else {
            Duration::from_millis(timing::ICON_FRAME_MS as u64)
        };
        if auto && last_auto.elapsed() >= auto_period {
            shell.nav.selected = (shell.nav.selected + 1)
                .rem_euclid(demo::rows(shell.nav.stack.last().unwrap().0).len() as i32);
            last_auto = Instant::now();
        }

        if shell.home.sensor_poll.elapsed() >= Duration::from_secs(1) {
            shell.home.sensor_poll = Instant::now();
            if shell.home.idle.refresh_sensors() {
                shell.home.link_scroll =
                    apply_idle(&shell.screen, &shell.home.idle, shell.home.link_scroll);
            }
        }
        // Started on the idle screen, kept under the deck, dropped anywhere else.
        match shell.screen.get_screen() {
            Screen::Idle if shell.home.power_live.is_none() => {
                shell.home.power_live = Some(flipper_ui::watch::Watch::spawn(
                    "watch-power",
                    Duration::from_secs(1),
                    shell.home.idle.power_mw,
                    flipper_ui::status::charger_power_mw,
                ));
            }
            Screen::Idle | Screen::Switcher => {}
            _ => shell.home.power_live = None,
        }
        if let Some(power) = shell.home.power_live.as_ref().filter(|w| w.take_dirty()) {
            shell.home.idle.power_mw = power.get();
            shell.home.link_scroll =
                apply_idle(&shell.screen, &shell.home.idle, shell.home.link_scroll);
        }
        if shell.home.link_poll.elapsed() >= Duration::from_secs(3) {
            shell.home.link_poll = Instant::now();
            if shell.home.idle.refresh_links() {
                shell.home.link_scroll =
                    apply_idle(&shell.screen, &shell.home.idle, shell.home.link_scroll);
                eprintln!("links          {} interface(s)", shell.home.idle.links.len());
            }
        }

        // Keep the selection inside the viewport. Navigation wraps, so jumping
        // from the last row to the first has to scroll all the way back.
        let visible = flipper_ui::theme::count::LIST_VISIBLE_ROWS;
        shell.nav.scroll = shell.nav.scroll.clamp(
            (shell.nav.selected - visible + 1).max(0),
            shell
                .nav
                .selected
                .min((demo::rows(shell.nav.stack.last().unwrap().0).len() as i32 - visible).max(0)),
        );

        shell.screen.set_selected(shell.nav.selected);
        shell.screen.set_scroll(shell.nav.scroll);
        let want_labels = demo::menu_labels(
            demo::rows(shell.nav.stack.last().unwrap().0).get(shell.nav.selected as usize).copied(),
        );
        if want_labels != shell.nav.labels_shown {
            shell.screen.set_menu_buttons(demo::labels(&want_labels));
            shell.nav.labels_shown = want_labels;
        }
        // A dialog's press flash belongs to its own button, so the row underneath
        // must not fill at the same time.
        shell.screen.set_pressed(shell.press.row_pressed());
        shell.screen.set_arrow_pressed(shell.nav.arrow.map_or(0, |(dir, _)| dir));
        // A notice whose time is up closes, though not while one of its buttons is
        // flashing: that press would then land on the screen underneath once the
        // dialog had gone.
        if shell.modal.notice.as_ref().is_some_and(|(_, until)| Instant::now() >= *until)
            && !shell.press.showing()
        {
            if let Some((lines, _)) = shell.modal.notice.take() {
                if shell.modal.dialog.as_ref().is_some_and(|d| d.lines == lines) {
                    shell.modal.dialog = None;
                }
            }
        }
        // Only when the dialog actually changed.
        //
        // Handing Slint a freshly built model is a change even when its contents
        // are identical, so doing this every iteration marked the whole window
        // dirty every iteration and the panel repainted forever. On a static
        // screen that pinned the remote view at its frame cap and kept the SPI
        // bus busy for nothing. Setting a scalar property to the same value is
        // free, because Slint compares it; a model is not.
        // The switcher is part of the key: a dialog does not draw over the cards,
        // and closing the switcher has to put it back, which means the comparison
        // has to notice the switcher opening and closing.
        let covered = shell.deck.switcher.is_some();
        let dialog_key = (
            covered,
            shell
                .modal
                .dialog
                .as_ref()
                .filter(|_| !covered)
                .map(|d| (d.lines.clone(), d.left, d.right)),
        );
        if dialog_key != shell.modal.shown {
            shell.modal.shown = dialog_key;
            let notice = shell
                .modal
                .dialog
                .as_ref()
                .filter(|d| !covered && matches!(d.act, DialogAct::Notice(_)));
            shell.screen.set_text_page_icon(match notice.map(|d| &d.act) {
                Some(DialogAct::Notice(i)) => *i,
                _ => 0,
            });
            shell.screen.set_text_page_title(notice.map_or("", |d| d.lines[0].as_str()).into());
            shell.screen.set_text_page_body(
                notice.and_then(|d| d.lines.get(1)).map_or("", |l| l.as_str()).into(),
            );
            shell.screen.set_modal_lines(slint::ModelRc::new(slint::VecModel::from(
                shell
                    .modal
                    .dialog
                    .as_ref()
                    .filter(|d| !covered && !matches!(d.act, DialogAct::Notice(_)))
                    .map(|d| {
                        d.lines
                            .iter()
                            .map(|l| slint::SharedString::from(l.as_str()))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default(),
            )));
            shell.screen.set_modal_left(shell.modal.dialog.as_ref().map_or("", |d| d.left).into());
            shell
                .screen
                .set_modal_right(shell.modal.dialog.as_ref().map_or("", |d| d.right).into());
        }
        // The USB-C question sits over any dialog, and the flash is its own.
        shell.screen.set_modal_pressed_slot(if shell.usb.question.is_some() {
            -1
        } else {
            shell.press.dialog_slot()
        });
        shell.screen.set_choice_pressed_slot(if shell.usb.question.is_some() {
            shell.press.dialog_slot()
        } else {
            -1
        });
        if shell.usb.dirty {
            shell.usb.dirty = false;
            match shell.usb.question.as_ref() {
                Some((choice, _)) => {
                    apply_choice(&shell.screen, choice);
                    shell.screen.set_choice_open(true);
                }
                None => {
                    shell.screen.set_choice_open(false);
                    shell.screen.set_choice_has_backdrop(false);
                }
            }
        }
        shell.screen.set_detail_pressed_slot(if shell.screen.get_screen() == Screen::Detail {
            shell.press.soft_slot()
        } else {
            -1
        });
        shell.screen.set_detail_row_pressed(
            shell.screen.get_screen() == Screen::Detail && shell.press.row_pressed(),
        );
        let on_modem = shell.screen.get_screen() == Screen::Modem;
        shell.screen.set_modem_pressed_slot(if on_modem { shell.press.soft_slot() } else { -1 });
        shell.screen.set_modem_pressed(on_modem && shell.press.row_pressed());
        shell.screen.set_idle_pressed_slot(shell.press.soft_slot());
        shell.screen.set_menu_pressed_slot(shell.press.soft_slot());
        shell.screen.set_app_pressed_slot(shell.press.soft_slot());
        shell.screen.set_kb_pressed_slot(shell.press.soft_slot());
        // The strip's phase restarts whenever the selection moves. MenuLine.js
        // measures elapsed time from `_selectedAt`, not from a global clock, so the
        // first frame drawn after a row lights up is frame 1. Without the reset a
        // newly selected row can land on frame 0, which is what the unselected row
        // was already showing, and the motion is missed entirely.
        if shell.nav.selected != last_selected {
            last_selected = shell.nav.selected;
            tick = 0;
            icon_tick = Instant::now();
            shell.screen.set_tick(tick);
        } else if icon_tick.elapsed() >= Duration::from_millis(timing::ICON_FRAME_MS as u64) {
            icon_tick = Instant::now();
            tick += 1;
            shell.screen.set_tick(tick);
        }
        // Basic's dolphin: now and then a bubble, typed out while the mouth moves.
        // Leaving the home screen ends whatever the dolphin was saying, greeting included.
        if shell.screen.get_screen() != Screen::Idle
            && !shell.home.talk_fresh
            && shell.screen.get_idle_talk()
        {
            let now = started.elapsed();
            shell.home.talk.close(now.as_millis() as u64, now.as_nanos() as u64 / 1000);
            shell.screen.set_idle_talk(false);
            shell.screen.set_idle_mouth(false);
        }
        if shell.screen.get_idle_mascot() && shell.screen.get_screen() == Screen::Idle {
            let now = started.elapsed();
            // The first arrival on the home screen after start opens with a greeting.
            if shell.home.talk_fresh {
                shell.home.talk = flipper_ui::mascot::Talk::new(now.as_millis() as u64);
                shell.home.talk_fresh = false;
            }
            let v = shell.home.talk.tick(now.as_millis() as u64, now.as_nanos() as u64 / 1000);
            if v.shown && v.line != shell.screen.get_idle_joke().as_str() {
                eprintln!("mascot         says {:?}", v.line);
            }
            if v.shown != shell.screen.get_idle_talk()
                || v.line_typed.len() + v.sub_typed.len()
                    != (shell.screen.get_idle_joke_typed().len()
                        + shell.screen.get_idle_joke_sub_typed().len())
                || v.mouth_open != shell.screen.get_idle_mouth()
                || v.line != shell.screen.get_idle_joke().as_str()
            {
                shell.screen.set_idle_talk(v.shown);
                shell.screen.set_idle_joke(v.line.into());
                shell.screen.set_idle_joke_sub(v.sub.into());
                shell.screen.set_idle_joke_typed(v.line_typed.into());
                shell.screen.set_idle_joke_sub_typed(v.sub_typed.into());
                shell.screen.set_idle_mouth(v.mouth_open);
            }
        }
        if shell.screen.get_idle_anim() && shell.screen.get_screen() == Screen::Idle {
            let frame = flipper_ui::anim::LINUX_HOME_SCREEN_ANIMATION
                .frame_at(started.elapsed().as_millis());
            if frame != shell.screen.get_idle_anim_frame() {
                shell.screen.set_idle_anim_frame(frame);
            }
        }
        slint::platform::update_timers_and_animations();

        // An app that has been started and has not drawn yet. Starting one costs about
        // a second for an interpreter with a runtime to mount and a drawing stack to
        // import, and the panel would otherwise sit on the screen it was opened from
        // with nothing to say it is working.
        #[cfg(feature = "wayland")]
        {
            let starting = shell.hosting.wl_front.is_some() && !shell.hosting.wl_drawn;
            if starting {
                // Phase from the launch, not from the process, so the first turn of
                // the spinner is the moment the app was asked for.
                let step = shell.hosting.wl_since.elapsed().as_millis()
                    / timing::SPIN_FRAME_MS.max(1) as u128;
                let frame = (step % flipper_ui::theme::metric::SPIN_FRAMES.max(1) as u128) as i32;
                if frame != shell.hosting.app_spin {
                    shell.hosting.app_spin = frame;
                    shell.screen.set_app_spin(frame);
                    window.request_redraw();
                }
            }
            if starting != shell.hosting.app_starting {
                shell.hosting.app_starting = starting;
                shell.screen.set_app_starting(starting);
                window.request_redraw();
            }
        }

        // Whose picture the panel is showing. An app that has drawn owns it, and our
        // own UI must not commit over it: the status line ticks once a second, which
        // is damage, which would put the Apps list on top of a running game for a
        // frame every second.
        #[cfg(feature = "wayland")]
        let app_owns_panel = shell.hosting.wl_front.is_some()
            && shell.hosting.wl_drawn
            && shell.usb.question.is_none()
            && !matches!(shell.keyboard.purpose, KbFor::App { .. });
        #[cfg(not(feature = "wayland"))]
        let app_owns_panel = false;

        // Taking the panel back from an app needs the whole panel, not the damage.
        // An app's frame covers all of it, and ours are committed damage-only, so the
        // first frame back would repaint a clock over a game's last picture and leave
        // the rest of it there: the panel reads as blank while the browser view, which
        // takes whole frames, looks perfectly healthy.
        let taking_back = was_app_panel && !app_owns_panel;
        was_app_panel = app_owns_panel;
        // Ours again, so the app's last frame is no longer what anybody is looking
        // at and a viewer arriving now wants our own buffer.
        #[cfg(feature = "remote")]
        if !app_owns_panel {
            app_frame_seen.clear();
        }
        if taking_back {
            window.request_redraw();
        }

        // Latency instrumentation: how long from a key being handled to the frame
        // that reflects it being handed to the sinks.
        let render_start = Instant::now();
        // Not drawn at all while an app owns the panel. Rendering our own scene took
        // about 9ms of every frame and went nowhere: the panel had the app's picture
        // and the browser view had the same. Slint paints the whole buffer whenever it
        // does render, and taking the panel back forces one, so nothing is lost.
        let damage = if app_owns_panel { None } else { render_into(&window, &mut frame) };
        render_total += render_start.elapsed();
        // Slint is told to treat every render as a new buffer, so `frame` is complete
        // whatever the damage says, and claiming all of it is honest.
        let damage = match (damage, taking_back) {
            (_, true) => Some(flipper_ui::Rect::new(0, 0, PANEL_W, PANEL_H)),
            (other, false) => other,
        };

        if let Some(damage) = damage {
            let commit_start = Instant::now();
            let composed = Frame::new(&frame, PANEL_W, PANEL_H);
            if let Some(sink) = sink.as_mut() {
                if !app_owns_panel {
                    sink.commit(composed, damage)?;
                }
            }
            #[cfg(feature = "wayland")]
            if let Some(tap) = shell.hosting.rec_tap.as_mut().filter(|_| !app_owns_panel) {
                tap.frame(shell.hosting.wl_front.as_deref(), &frame, PANEL_W, PANEL_H);
            }
            #[cfg(feature = "remote")]
            if let Some(view) = web.as_mut() {
                if !app_owns_panel {
                    view.commit(composed, damage)?;
                }
            }
            let took = commit_start.elapsed();
            commit_total += took;
            commit_worst = commit_worst.max(took);
            frames += 1;

            if frames == 1 {
                eprintln!(
                    "first frame committed: {}x{} panel, damage {}x{} at ({}, {})",
                    PANEL_W, PANEL_H, damage.w, damage.h, damage.x, damage.y
                );
                // And to the kernel log, where the rest of the boot is: this is the
                // moment the panel stops being blank, so it is the only line in here
                // worth timestamping against the driver messages around it. The boot
                // menu logs its own progress the same way.
                flipper_ui::logline!("flipctl        first frame on the panel");
            }
            if let Some(t) = key_at.take() {
                eprintln!(
                    "latency        key -> commit {:.1}ms (render {:.1} commit {:.1})",
                    t.elapsed().as_secs_f32() * 1000.0,
                    render_total.as_secs_f32() * 0.0,
                    took.as_secs_f32() * 1000.0
                );
            }
            if frames == 2 {
                match sink.as_ref() {
                    Some(sink) => {
                        eprintln!("flush path    {}", sink.flush_path());
                        eprintln!("fb format     {}", sink.format());
                    }
                    None => eprintln!("flush path    headless, browser only"),
                }
            }
            if max_frames.is_some_and(|max| frames >= max) {
                report(frames, &started, render_total, commit_total, commit_worst);
                return Ok(());
            }
        }

        pace(bench);
    }
}

#[cfg(not(all(feature = "device", feature = "slint")))]
pub fn panel(
    _kms_device: Option<&str>,
    _max_frames: Option<u64>,
    _auto: bool,
    _bench: bool,
    _remote: Option<String>,
    _assets: Option<String>,
    _headless: bool,
    _peer: Option<String>,
    _wayland: bool,
    _kernels: flipper_ui::boot::Kernels,
) -> std::io::Result<()> {
    Err(std::io::Error::other("rebuild with --features device,slint"))
}
