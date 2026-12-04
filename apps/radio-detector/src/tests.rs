//! The screens drawn from made-up measurements, held to the tokens. `RD_RENDER=1` leaves
//! each in target/render to look at.

use super::*;
use flipctl_app::Status;

/// The app on the 2.4 GHz Wi-Fi band with a waterfall: noise, a Wi-Fi channel on 6 that
/// comes and goes, and a narrow carrier.
fn app(zoom: usize) -> Detector {
    let mut d = Detector::idle();
    d.state = State::Still;
    d.zoom = [zoom, 0];
    d.cursor[0] = 2426e6;
    let grid = d.grid();
    let mut seed = 1u32;
    let mut noise = || {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        f32::from((seed >> 16) as u16 % 1000) / 1000.0
    };
    for row in 0..60 {
        let mut line = Line::empty(&grid);
        for x in 0..band::COLUMNS {
            let hz = grid.mid(x);
            let mut db = -95.0 + 4.0 * noise();
            if (hz - 2437e6).abs() < 9e6 && row % 7 < 4 {
                db = db.max(-70.0 + 3.0 * noise());
            }
            if (hz - 2426e6).abs() < 0.6e6 && row % 3 == 0 {
                db = db.max(-60.0);
            }
            if (hz - 2462.3e6).abs() < 0.3e6 {
                db = db.max(-55.0);
            }
            line.db[x as usize] = db;
        }
        d.history.push(line.clone());
        d.spectrum = Some(line);
    }
    d.bookmarks = vec![(2412e6, "CH1".into()), (2426e6, "BLE 38".into()), (2462e6, "CH11".into())];
    d
}

/// The frame as the panel gets it, left in target/render when `RD_RENDER=1` asks.
fn shot(name: &str, app: Detector) -> Vec<u8> {
    let frame = flipctl_pages::shot(app, Status::default());
    if std::env::var_os("RD_RENDER").is_some() {
        flipctl_app::render::save(&std::path::Path::new("target/render").join(format!("{name}.png")), &frame);
    }
    frame
}

/// Every pixel a token, but where the tests of flipctl's own screens allow otherwise:
/// the sprites, the fade under the soft keys, and what a scrim or wash lies over.
fn only_tokens(name: &str, frame: &[u8], areas: &[(i32, i32, i32, i32)]) {
    let allowed: Vec<u8> = theme::ALL_COLORS.iter().map(|(_, _, r, ..)| *r).collect();
    let sprites = draw::sprite_boxes();
    let inside = |x: i32, y: i32, (x0, y0, x1, y1): (i32, i32, i32, i32)| x >= x0 && x < x1 && y >= y0 && y < y1;
    let stride = usize::from(theme::PANEL_W);
    let off: Vec<String> = frame
        .iter()
        .enumerate()
        .map(|(i, px)| ((i % stride) as i32, (i / stride) as i32, *px))
        .filter(|(x, y, _)| areas.iter().any(|a| inside(*x, *y, *a)) && !sprites.iter().any(|b| inside(*x, *y, *b)))
        .filter(|(_, _, px)| !allowed.contains(px))
        .take(6)
        .map(|(x, y, px)| format!("({x}, {y}) = {px}"))
        .collect();
    assert!(off.is_empty(), "{name}: off-palette pixels: {off:?}");
}

const ABOVE_FADE: (i32, i32, i32, i32) = (0, 13, 256, 123);

#[test]
fn the_main_screen_is_drawn_only_in_tokens() {
    for (name, zoom, mode) in [("main-wide", 0, false), ("main-zoom", 3, false), ("main-bookmarks", 3, true)] {
        let mut a = app(zoom);
        a.bookmark_mode = mode;
        let frame = shot(name, a);
        only_tokens(name, &frame, &[ABOVE_FADE]);
    }
}

#[test]
fn the_channel_bookmarks_are_drawn_only_in_tokens() {
    let mut a = app(2);
    a.bookmarks = band::channel_bookmarks();
    only_tokens("main-channels", &shot("main-channels", a), &[ABOVE_FADE]);
}

#[test]
fn the_pill_stays_whole_with_the_cursor_at_an_edge() {
    let mut a = app(2);
    a.cursor[0] = 2400e6;
    let frame = shot("main-edge", a);
    only_tokens("main-edge", &frame, &[ABOVE_FADE]);
}

#[test]
fn the_other_screens_are_drawn_only_in_tokens() {
    let mut a = app(3);
    a.view = View2::Entry(band::FIRST_DIGIT);
    only_tokens("entry", &shot("entry", a), &[ABOVE_FADE]);

    // The modal box itself; what is behind it is a composite
    let mut a = app(3);
    a.view = View2::Menu(Menu::Edit, 1);
    only_tokens("menu", &shot("menu", a), &[(68, 40, 188, 104)]);

    let mut a = app(3);
    a.view = View2::Dolphin(0);
    // The bubble inside its cut corners
    only_tokens("dolphin", &shot("dolphin", a), &[(121, 15, 241, 88)]);

    let mut a = app(3);
    a.decoders = [true, true];
    for (i, name) in ["Flipper", "", "Pixel 9"].iter().enumerate() {
        a.add_packet(ble::Packet {
            channel: 38,
            kind: "ADV_IND",
            addr: [0x11, 0x22, 0x33, 0x44, 0x55, i as u8],
            random: true,
            name: (!name.is_empty()).then(|| name.to_string()),
            maker: Some("Apple"),
            db: -52.0,
        });
    }
    // The window inside its cut corners
    only_tokens("decoder", &shot("decoder", a), &[(draw::LOG_X, draw::LOG_Y + 4, draw::LOG_X + draw::LOG_W, draw::LOG_Y + draw::LOG_H - 4)]);

    let mut a = app(3);
    a.decoders = [true, true];
    a.cursor[0] = 2437e6;
    for (i, ssid) in ["FlipperNet", "", "Cafe Free WiFi"].iter().enumerate() {
        a.add_beacon(wifi::Beacon { bssid: [2, 0x11, 0x22, 0x33, 0x44, i as u8], ssid: ssid.to_string(), channel: Some(6), secured: i != 2, mbps: if i == 1 { 6 } else { 1 }, db: -61.0 });
    }
    only_tokens("decoder-wifi", &shot("decoder-wifi", a), &[(draw::LOG_X, draw::LOG_Y + 4, draw::LOG_X + draw::LOG_W, draw::LOG_Y + draw::LOG_H - 4)]);

    let mut a = app(3);
    a.view = View2::Locate;
    for i in 0..200u64 {
        a.readings.push_back(radio::Reading { t: i * 20_000, db: -80.0 + (i as f32 / 10.0), floor: -92.0 });
    }
    only_tokens("locate", &shot("locate", a), &[(0, 13, 256, 120)]);
}

#[test]
fn the_cursor_walks_the_grid_and_stops_at_the_edge() {
    let mut a = app(2);
    let before = a.cursor();
    a.step(Key::Right, 1.0);
    assert!((a.cursor() - before - 0.1e6).abs() < 1.0, "{}", a.cursor());
    a.cursor[0] = 2500e6;
    assert!(!a.set_cursor(2600e6));
    assert_eq!(a.cursor(), 2500e6);
}

#[test]
fn bookmarks_jump_and_the_menu_follows_them() {
    let mut a = app(3);
    a.cursor[0] = 2437e6;
    a.jump_bookmark(1.0);
    assert_eq!(a.cursor(), 2462e6);
    a.jump_bookmark(-1.0);
    assert_eq!(a.cursor(), 2426e6);
    assert!(a.menu_items(Menu::Edit).contains(&"Delete Bookmark".to_string()));
    assert!(a.menu_items(Menu::Edit).contains(&"Decoder: Off".to_string()));
    a.cursor[0] = 2440e6;
    let items = a.menu_items(Menu::Edit);
    assert_eq!(items, ["Locate", "Set Frequency", "Add to Bookmarks", "Gain: Auto"]);
}

#[test]
fn the_decoder_window_wants_the_channel() {
    let mut a = app(3);
    a.decoders = [true, false];
    a.cursor[0] = 2426e6;
    assert_eq!(a.want(), Want::Ble { ch: 38, hz: 2426e6 });
    a.log_closed = true;
    assert!(matches!(a.want(), Want::Spectrum { .. }));
    // Leaving the channel and coming back opens it again
    a.set_cursor(2430e6);
    a.set_cursor(2426e6);
    assert_eq!(a.want(), Want::Ble { ch: 38, hz: 2426e6 });
    // A Wi-Fi channel: its own decoder, off until turned on
    a.set_cursor(2437.2e6);
    assert!(matches!(a.want(), Want::Spectrum { .. }));
    assert_eq!(a.menu_items(Menu::Edit)[3], "Decoder: Off");
    a.decoders[Kind::Wifi as usize] = true;
    assert_eq!(a.want(), Want::Wifi { hz: 2437e6, dsss: true });
}

#[test]
fn wifi_opens_at_twenty_megahertz_full_at_four_hundred_and_the_cursor_stays() {
    let mut d = Detector::idle();
    assert_eq!(d.span(), 20e6);
    d.switch_range();
    assert_eq!(d.span(), 20e6);
    d.cursor[1] = 5180e6;
    d.switch_preset();
    assert_eq!(d.span(), 400e6);
    assert_eq!(d.cursor(), 5180e6);
    d.switch_range();
    assert_eq!(d.span(), 400e6);
    // Out of the Wi-Fi band, back at its nearest edge
    d.cursor[0] = 2300e6;
    d.switch_preset();
    assert_eq!(d.span(), 20e6);
    assert_eq!(d.cursor(), 2400e6);
}

#[test]
fn mute_lasts_past_leaving_locate() {
    let mut a = app(3);
    a.muted = true;
    a.open_locate();
    assert!(a.beep.is_none(), "muted stays silent on the way back in");
    a.close_locate();
}
