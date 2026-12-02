# Programs this bundle carries

The radio is BirriaSDR, unmodified, from its Flipper One build. Its license texts
travel beside it under `usr/share/doc/birriasdr/`.

| Program | Version | License | Source |
|---|---|---|---|
| libbirriasdr, birria_burst | flipper-devel build of 2026-12-01 | MIT, with parts under BSD-3-Clause-Clear | flipperone-sdrpp-src.tar.gz, archived with the binaries |

libbirriasdr loads libusb, which the bundle carries unmodified from Debian trixie
(`libusb-1.0-0` 2:1.0.28-1, LGPL-2.1-or-later, `apt-get source libusb-1.0`). Its
copyright file is under `usr/share/doc/libusb-1.0-0/`.

The radio and decoder in `src/` (`radio.rs`, `front.rs`, `channels.rs`, `post.rs`,
`pin.rs`, `weave.rs` and `dsp/`) come from FlipperOne-WiFi-SDR-FPV-receiver, MIT,
changed where those files say.

The stream encodes with libjpeg-turbo, which the bundle carries unmodified from Debian
trixie (`libturbojpeg0` 1:2.1.5-4, IJG, BSD-3-Clause and zlib, `apt-get source
libjpeg-turbo`). Its copyright file is under `usr/share/doc/libturbojpeg0/`. This
software is based in part on the work of the Independent JPEG Group.
