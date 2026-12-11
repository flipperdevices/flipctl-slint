//! Layout arithmetic shared between the Rust side and the tests.
//!
//! The .slint components mirror these rules inline; the tests here are what stop
//! the two drifting.

use crate::theme::metric;
use crate::FlipperKey;

/// The column a hosted app's gauge bar starts in, given its own label.
///
/// Only for an app: the label is the app's to choose, so the bar has to be placed
/// around it. A labelled bar clears its label and never starts before
/// the fixed column, and a gauge with no label starts at the margin and takes the
/// whole line.
///
/// A first-party screen does not call this. Those screens are fixed geometry and
/// their gauges sit at `metric::GAUGE_COL` whatever the label reads, which is what
/// keeps the battery and disk bars still.
pub fn gauge_col_fit(label_w: u16) -> i32 {
    if label_w == 0 {
        return 0;
    }
    metric::GAUGE_COL.max(i32::from(label_w) + metric::GAUGE_LABEL_GAP)
}

/// Left edge of bottom-bar slot `slot`, counting from 0.
///
/// A uniform grid, because the approved geometry adds up: 5 * 48 + 4 * 4 = 256,
/// so both outer edges land flush without special-casing either end.
///
/// ```text
///  0..47   52..99   104..151   156..203   208..255
/// ```
///
/// canvas.js did special-case it, tiling from the left with a 2px gap and then
/// anchoring the right button at `screenW - w`, which left a 10px hole before the
/// last slot. The approved design removes that asymmetry.
pub fn soft_slot_x(slot: usize) -> i32 {
    slot as i32 * (metric::BUTTON_W + metric::BUTTON_GAP)
}

/// Whether slot `slot` runs to a screen edge, and so drops the chamfer and the
/// vertical border on that side.
///
/// Measured from the design export: slot 0 carries a border only on its right and
/// its top edge starts at x0; slot 4 carries one only on its left and its top edge
/// runs to x255.
pub fn soft_slot_flush(slot: usize) -> (bool, bool) {
    let last = FlipperKey::SOFT_ROW.len() - 1;
    (slot == 0, slot == last)
}

/// Total width the slots occupy. Equal to the panel width by construction; the
/// test asserts it so a change to either token cannot silently break the fit.
pub fn soft_row_width() -> i32 {
    let n = FlipperKey::SOFT_ROW.len() as i32;
    n * metric::BUTTON_W + (n - 1) * metric::BUTTON_GAP
}

/// How wide a menu row's status may be before it runs into the label, or into the
/// tag after it. MenuLine draws the status right-aligned whatever its length, so a
/// long Wi-Fi network name drew over the label.
///
/// The label is measured in the wider of its two faces, so the status is cut the
/// same way whether the row is selected or not and does not jump when it is.
pub fn menu_status_room(label: &str, tag: &str, icon: bool, scrolls: bool) -> i32 {
    use crate::font::{ROW, ROW_ACTIVE};
    let width = if scrolls { metric::SELECTOR_W_SCROLL } else { metric::SELECTOR_W_FULL };
    let label_x = if icon {
        metric::ICON_PAD + metric::MENU_ICON_W + metric::ICON_TEXT_GAP
    } else {
        metric::ICON_PAD
    };
    let label_w = i32::from(ROW.text_width(label).max(ROW_ACTIVE.text_width(label)));
    let mut used = label_x + label_w + metric::LABEL_TAG_GAP;
    if !tag.is_empty() {
        used += i32::from(ROW.text_width(tag)) + metric::LABEL_TAG_GAP;
    }
    width - metric::STATUS_PAD_R - used
}

/// A menu row's status cut to the room it has, ending in ".." when it had to.
pub fn menu_status(status: &str, room: i32) -> String {
    use crate::font::ROW;
    if room <= 0 {
        return String::new();
    }
    if i32::from(ROW.text_width(status)) <= room {
        return status.to_string();
    }
    let tail = i32::from(ROW.text_width(".."));
    let mut out = String::new();
    for c in status.chars() {
        out.push(c);
        if i32::from(ROW.text_width(&out)) + tail > room {
            out.pop();
            break;
        }
    }
    out.push_str("..");
    out
}

#[cfg(test)]
mod menu_tests {
    use super::*;
    use crate::font::ROW;

    #[test]
    fn a_long_network_name_stops_short_of_the_label() {
        let room = menu_status_room("Wi-Fi", "", true, false);
        let cut = menu_status("WEST-WAREHOUSE-WIRELESS-WIFI-5G", room);
        assert!(cut.ends_with(".."), "{cut}");
        assert!(i32::from(ROW.text_width(&cut)) <= room, "{cut}");
        assert_eq!(menu_status("Flipper Lab", room), "Flipper Lab");
    }

    #[test]
    fn a_tag_takes_its_room_from_the_status() {
        assert!(
            menu_status_room("5G Modem", "USB 1", true, false)
                < menu_status_room("5G Modem", "", true, false)
        );
        assert!(
            menu_status_room("Wi-Fi", "", true, true) < menu_status_room("Wi-Fi", "", true, false)
        );
    }
}
