//! JPEG for the stream, by libjpeg-turbo's TurboJPEG API.
//!
//! libjpeg-turbo has NEON for the colour conversion, the DCT and the entropy coding, and
//! encodes a frame in a fraction of the time a portable encoder takes on these cores.
//! It is opened with dlopen, as libbirriasdr is, so the binary links nothing the bundler
//! refuses: the bundle carries Debian's libturbojpeg0 from deb.lock, on the
//! LD_LIBRARY_PATH AppRun sets.

use std::ffi::{c_char, c_int, c_uchar, c_ulong, c_void, CStr};
use std::sync::OnceLock;

type Handle = *mut c_void;

/// turbojpeg.h's values.
const TJPF_RGB: c_int = 0;
const TJSAMP_420: c_int = 2;
const TJFLAG_NOREALLOC: c_int = 1024;

struct Lib {
    init_compress: unsafe extern "C" fn() -> Handle,
    compress2: unsafe extern "C" fn(
        handle: Handle,
        src: *const c_uchar,
        width: c_int,
        pitch: c_int,
        height: c_int,
        pixel_format: c_int,
        jpeg: *mut *mut c_uchar,
        jpeg_size: *mut c_ulong,
        subsamp: c_int,
        quality: c_int,
        flags: c_int,
    ) -> c_int,
    buf_size: unsafe extern "C" fn(width: c_int, height: c_int, subsamp: c_int) -> c_ulong,
    destroy: unsafe extern "C" fn(handle: Handle) -> c_int,
    error: unsafe extern "C" fn(handle: Handle) -> *const c_char,
}

const NAME: &CStr = c"libturbojpeg.so.0";

static LIB: OnceLock<Result<Lib, String>> = OnceLock::new();

fn open_lib() -> Result<Lib, String> {
    let handle = unsafe { libc::dlopen(NAME.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if handle.is_null() {
        return Err(unsafe { CStr::from_ptr(libc::dlerror()) }.to_string_lossy().into_owned());
    }
    macro_rules! sym {
        ($name:literal) => {{
            let p = unsafe { libc::dlsym(handle, concat!($name, "\0").as_ptr().cast()) };
            if p.is_null() {
                return Err(format!("libturbojpeg has no {}", $name));
            }
            unsafe { std::mem::transmute::<*mut c_void, _>(p) }
        }};
    }
    Ok(Lib {
        init_compress: sym!("tjInitCompress"),
        compress2: sym!("tjCompress2"),
        buf_size: sym!("tjBufSize"),
        destroy: sym!("tjDestroy"),
        error: sym!("tjGetErrorStr2"),
    })
}

/// Open the library, or say why it cannot be.
pub fn load() -> Result<(), String> {
    LIB.get_or_init(open_lib).as_ref().map(|_| ()).map_err(Clone::clone)
}

/// One compressor and the largest JPEG its frames can make, so no frame allocates.
pub struct Encoder {
    lib: &'static Lib,
    handle: Handle,
    out: Vec<u8>,
    width: usize,
    height: usize,
}

impl Encoder {
    pub fn new(width: usize, height: usize) -> Result<Encoder, String> {
        let lib = LIB.get_or_init(open_lib).as_ref().map_err(Clone::clone)?;
        let handle = unsafe { (lib.init_compress)() };
        if handle.is_null() {
            return Err("tjInitCompress failed".into());
        }
        let size = unsafe { (lib.buf_size)(width as c_int, height as c_int, TJSAMP_420) };
        Ok(Encoder { lib, handle, out: vec![0; size as usize], width, height })
    }

    /// An RGB frame of the encoder's size as a JPEG, 4:2:0, at `quality`.
    pub fn encode(&mut self, rgb: &[u8], quality: u8) -> Result<&[u8], String> {
        assert_eq!(rgb.len(), self.width * self.height * 3);
        let mut jpeg = self.out.as_mut_ptr();
        let mut size = self.out.len() as c_ulong;
        let rc = unsafe {
            (self.lib.compress2)(
                self.handle,
                rgb.as_ptr(),
                self.width as c_int,
                0,
                self.height as c_int,
                TJPF_RGB,
                &mut jpeg,
                &mut size,
                TJSAMP_420,
                c_int::from(quality),
                TJFLAG_NOREALLOC,
            )
        };
        if rc != 0 {
            return Err(unsafe { CStr::from_ptr((self.lib.error)(self.handle)) }.to_string_lossy().into_owned());
        }
        Ok(&self.out[..size as usize])
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { (self.lib.destroy)(self.handle) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_encodes_as_a_jpeg() {
        let mut encoder = Encoder::new(64, 48).expect("libturbojpeg");
        let jpeg = encoder.encode(&vec![128u8; 64 * 48 * 3], 80).unwrap();
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
        assert_eq!(&jpeg[jpeg.len() - 2..], &[0xFF, 0xD9]);
    }
}
