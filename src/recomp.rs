//! Recompiled functions of `Manhunt2.exe` (build 0x4992F67C).
//!
//! Each function keeps its original virtual address and size so progress can
//! be measured against the 16,234 game functions in the executable inventory.
//! The Rust code is written from the documented behaviour and verified with
//! unit tests (including the documented edge cases, e.g. the 32-bit wrap in
//! `AlignUp64` and the overwrite-last-slot rule of `File::ReadLine`).

use crate::container;

// ---------------------------------------------------------------------------
// Align.h — 0x0060DA60
// ---------------------------------------------------------------------------

/// `AlignUp64` (0x0060DA60, 25 bytes): round `size` up to a multiple of 64
/// with 32-bit arithmetic; values within 63 of 2^32 wrap to 0.
pub fn align_up_64(size: u32) -> u32 {
    (size & !63u32).wrapping_add(if size & 63 != 0 { 64 } else { 0 })
}

// ---------------------------------------------------------------------------
// GameApp.cpp / GameApp.h — 0x004202E6, 0x00424990, 0x004DF5C0, 0x004DF660
// ---------------------------------------------------------------------------

/// `AlwaysTrue` (0x004202E6, 11 bytes): returns 1.
pub fn always_true() -> i32 {
    1
}

/// `SetVersionString` (0x00424990, 30 bytes): `strncpy(buf, version, 11)`
/// followed by `buf[11] = 0`; short strings are zero-padded.
pub fn set_version_string(dst: &mut [u8; 12], version: &[u8]) {
    dst[11] = 0;
    let n = version.len().min(11);
    dst[..n].copy_from_slice(&version[..n]);
    for byte in dst[n..11].iter_mut() {
        *byte = 0;
    }
}

/// `g_DefaultScreenHeight` at 0x00697658: 480 in the original data.
pub const DEFAULT_SCREEN_HEIGHT: i32 = 480;

pub const EVENT_ERROR: i32 = 0;
pub const EVENT_PROCESSED: i32 = 1;
pub const EVENT_NOT_PROCESSED: i32 = 2;

pub const EVENT_RETURNS_ITSELF_1: i32 = 0x01;
pub const EVENT_04: i32 = 0x04;
pub const EVENT_0A: i32 = 0x0A;
pub const EVENT_INITIALISE: i32 = 0x15;
pub const EVENT_SHUTDOWN: i32 = 0x16;
pub const EVENT_17: i32 = 0x17;
pub const EVENT_SET_DEFAULTS: i32 = 0x18;
pub const EVENT_19: i32 = 0x19;
pub const EVENT_SETS_FLAG_1C: i32 = 0x1E;
pub const EVENT_RETURNS_ITSELF_25: i32 = 0x25;
pub const EVENT_RETURNS_ITSELF_26: i32 = 0x26;

/// External callees used by `GameApp::HandleEvent`: `Initialise` (0x004DF610,
/// event 0x15) and `Shutdown` (0x004DF4A0, event 0x16) are separate functions
/// and are supplied by the host/recomp layer.
pub trait GameAppHost {
    fn initialise(&mut self) -> i32;
    fn shutdown(&mut self);
}

/// Minimal host that accepts initialisation and ignores shutdown.
#[derive(Debug, Default)]
pub struct StubHost {
    pub init_result: i32,
    pub shutdown_calls: u32,
}

impl GameAppHost for StubHost {
    fn initialise(&mut self) -> i32 {
        self.init_result
    }
    fn shutdown(&mut self) {
        self.shutdown_calls += 1;
    }
}

/// The main game object (static at 0x0079E728 in the original). Field names
/// follow the observed 32-bit offsets; unknown fields keep their offset name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameApp {
    pub app_name: String, // +0x00 "MANHUNT"
    pub width: i32,       // +0x04 640
    pub height: i32,      // +0x08 480
    pub width2: i32,      // +0x10 640
    pub height2: i32,     // +0x14 480
    pub frame_limit: i32, // +0x18 30
    pub flag1c: i32,      // +0x1C set by event 0x1E
    pub unk20: i32,       // +0x20 never written by SetDefaults
    pub unk24: i32,       // +0x24
    pub unk28: i32,       // +0x28
    pub unk2c: i32,       // +0x2C
    pub unk30: i32,       // +0x30 1
    pub unk34: i32,       // +0x34
    pub unk38: i32,       // +0x38
    pub unk3c: i32,       // +0x3C 2
    pub unk40: i32,       // +0x40
    pub unk44: i32,       // +0x44
}

impl Default for GameApp {
    fn default() -> Self {
        Self::new()
    }
}

impl GameApp {
    pub fn new() -> Self {
        Self {
            app_name: String::new(),
            width: 0,
            height: 0,
            width2: 0,
            height2: 0,
            frame_limit: 0,
            flag1c: 0,
            unk20: 0,
            unk24: 0,
            unk28: 0,
            unk2c: 0,
            unk30: 0,
            unk34: 0,
            unk38: 0,
            unk3c: 0,
            unk40: 0,
            unk44: 0,
        }
    }

    /// `GameApp::SetDefaults` (0x004DF5C0, 76 bytes): fills the application
    /// skeleton defaults, always returns 0 (so event 0x18 reports error).
    pub fn set_defaults(&mut self) -> i32 {
        self.app_name = "MANHUNT".to_string();
        self.width = 640;
        self.height = DEFAULT_SCREEN_HEIGHT;
        self.width2 = 640;
        self.height2 = DEFAULT_SCREEN_HEIGHT;
        self.frame_limit = 30;
        self.flag1c = 0;
        // unk20 is not written by the original.
        self.unk24 = 0;
        self.unk28 = 0;
        self.unk2c = 0;
        self.unk30 = 1;
        self.unk34 = 0;
        self.unk38 = 0;
        self.unk3c = 2;
        self.unk40 = 0;
        self.unk44 = 0;
        0
    }

    /// `GameApp::HandleEvent` (0x004DF660, 127 bytes).
    /// Returns the event number itself for 0x01/0x25/0x26, 1 for processed,
    /// 2 for not processed. Events 0x15 and 0x16 call `Initialise(param)` and
    /// `Shutdown()`; those live in the host layer.
    pub fn handle_event(&mut self, event: i32, host: &mut dyn GameAppHost) -> i32 {
        if event == EVENT_SETS_FLAG_1C {
            self.flag1c = 1;
        }
        match event {
            EVENT_RETURNS_ITSELF_1 | EVENT_RETURNS_ITSELF_25 | EVENT_RETURNS_ITSELF_26 => event,
            EVENT_04 | EVENT_19 => EVENT_PROCESSED,
            EVENT_0A | EVENT_17 => {
                if always_true() != 0 {
                    EVENT_PROCESSED
                } else {
                    EVENT_ERROR
                }
            }
            EVENT_INITIALISE => {
                if host.initialise() != 0 {
                    EVENT_PROCESSED
                } else {
                    EVENT_ERROR
                }
            }
            EVENT_SHUTDOWN => {
                host.shutdown();
                EVENT_PROCESSED
            }
            EVENT_SET_DEFAULTS => {
                if self.set_defaults() != 0 {
                    EVENT_PROCESSED
                } else {
                    EVENT_ERROR
                }
            }
            _ => EVENT_NOT_PROCESSED,
        }
    }
}

// ---------------------------------------------------------------------------
// File.cpp / File.h — 0x0053ABE0, 0x0053ACF0, 0x0053AD10, 0x0053BD00
// ---------------------------------------------------------------------------

/// Byte source with the original `File` interface (`IsEOF`, `Read` one byte).
pub struct SliceFile<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> SliceFile<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn is_eof(&self) -> bool {
        self.pos >= self.data.len()
    }

    /// `Read(&c, 1)`; yields 0 past the end.
    pub fn read_u8(&mut self) -> u8 {
        let byte = self.data.get(self.pos).copied().unwrap_or(0);
        self.pos += 1;
        byte
    }

    pub fn position(&self) -> usize {
        self.pos
    }
}

/// `File::ReadLine(dst, max)` (0x0053ABE0, 103 bytes).
///
/// Returns `false` (null in the original) when `max == 0` or at EOF.
/// Every character is stored; the cursor only advances while room is left, so
/// a long line keeps overwriting its last slot; `\r` is dropped; `\0` and `\n`
/// end the line (a `\n` that fits stays in the buffer); the result is always
/// NUL-terminated. `dst.len()` must be at least `max`.
pub fn file_read_line(src: &mut SliceFile, dst: &mut [u8], max: usize) -> bool {
    if max == 0 || src.is_eof() {
        return false;
    }
    assert!(dst.len() >= max, "destination buffer must hold `max` bytes");
    let mut p = 0usize;
    let mut remaining: i64 = max as i64;
    loop {
        let c = src.read_u8();
        if c != b'\r' {
            remaining -= 1;
            dst[p] = c;
            if remaining > 0 {
                p += 1;
            }
        }
        if c == 0 || c == b'\n' {
            break;
        }
    }
    dst[p] = 0;
    true
}

/// `PackedFile::IsEOF` (0x0053ACF0, 18 bytes).
pub fn packed_file_is_eof(position: u32, size: u32) -> bool {
    position >= size
}

/// `PackedFile::GetSize` (0x0053AD10, 7 bytes).
pub fn packed_file_get_size(size: u32) -> u32 {
    size
}

/// Result of `File_Open` (0x0053BD00): a plain file, or a `Z2HM` stream that is
/// inflated to its declared size (with the plain-file fallback).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedFile {
    pub data: Vec<u8>,
    pub packed: bool,
}

/// `File_Open` (0x0053BD00, 190 bytes): the game's packed-file reader. The
/// original uses one global reader (limit L4, one packed file open at a time);
/// the recomp has no such limit.
pub fn file_open(raw: &[u8]) -> Result<OpenedFile, String> {
    let unwrapped = container::unwrap_z2hm(raw)?;
    Ok(OpenedFile { data: unwrapped.data, packed: unwrapped.packed })
}

// ---------------------------------------------------------------------------
// Recompilation registry
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct RecompiledFunction {
    /// Virtual address in the original `Manhunt2.exe` (image base 0x00400000).
    pub address: u32,
    pub name: &'static str,
    /// Size in bytes in the original executable.
    pub size: u32,
    pub status: &'static str,
    pub native: &'static str,
}

/// Game functions in the reference executable inventory (16,234; DXUT, CRT,
/// import thunks and funclet exceptions are counted separately).
pub const ORIGINAL_GAME_FUNCTIONS: u32 = 16_234;

/// Functions recompiled in Rust so far.
pub const RECOMPILED: &[RecompiledFunction] = &[
    RecompiledFunction {
        address: 0x0060DA60,
        name: "AlignUp64",
        size: 25,
        status: "verified",
        native: "recomp::align_up_64",
    },
    RecompiledFunction {
        address: 0x004202E6,
        name: "AlwaysTrue",
        size: 11,
        status: "verified",
        native: "recomp::always_true",
    },
    RecompiledFunction {
        address: 0x00424990,
        name: "SetVersionString",
        size: 30,
        status: "verified",
        native: "recomp::set_version_string",
    },
    RecompiledFunction {
        address: 0x004DF5C0,
        name: "GameApp::SetDefaults",
        size: 76,
        status: "verified",
        native: "recomp::GameApp::set_defaults",
    },
    RecompiledFunction {
        address: 0x004DF660,
        name: "GameApp::HandleEvent",
        size: 127,
        status: "ported (events 0x15/0x16 via host callbacks)",
        native: "recomp::GameApp::handle_event",
    },
    RecompiledFunction {
        address: 0x0053ABE0,
        name: "File::ReadLine",
        size: 103,
        status: "verified",
        native: "recomp::file_read_line",
    },
    RecompiledFunction {
        address: 0x0053ACF0,
        name: "PackedFile::IsEOF",
        size: 18,
        status: "verified",
        native: "recomp::packed_file_is_eof",
    },
    RecompiledFunction {
        address: 0x0053AD10,
        name: "PackedFile::GetSize",
        size: 7,
        status: "verified",
        native: "recomp::packed_file_get_size",
    },
    RecompiledFunction {
        address: 0x0053BD00,
        name: "File_Open",
        size: 190,
        status: "ported (Z2HM inflate + plain fallback)",
        native: "recomp::file_open",
    },
];

pub fn recompiled_bytes() -> u32 {
    RECOMPILED.iter().map(|f| f.size).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn align_up_64_matches_original() {
        assert_eq!(align_up_64(0), 0);
        assert_eq!(align_up_64(1), 64);
        assert_eq!(align_up_64(63), 64);
        assert_eq!(align_up_64(64), 64);
        assert_eq!(align_up_64(65), 128);
        assert_eq!(align_up_64(0x7FFF_FFFF), 0x8000_0000);
        assert_eq!(align_up_64(0x8000_0000), 0x8000_0000);
        assert_eq!(align_up_64(0xFFFF_FFC0), 0xFFFF_FFC0);
        // 32-bit wrap, documented behaviour of the original.
        assert_eq!(align_up_64(0xFFFF_FFC1), 0);
        assert_eq!(align_up_64(0xFFFF_FFFF), 0);
    }

    #[test]
    fn always_true_is_one() {
        assert_eq!(always_true(), 1);
    }

    #[test]
    fn version_string_is_limited_and_terminated() {
        let mut buf = [b'X'; 12];
        set_version_string(&mut buf, b"0.9999");
        assert_eq!(&buf[..7], b"0.9999\0");
        assert_eq!(buf[7..], [0, 0, 0, 0, 0]);

        let mut buf = [0xAAu8; 12];
        set_version_string(&mut buf, b"0123456789ABCDEF");
        assert_eq!(&buf[..11], b"0123456789A");
        assert_eq!(buf[11], 0);
    }

    #[test]
    fn gameapp_set_defaults() {
        let mut app = GameApp::new();
        app.unk20 = 7;
        app.app_name = "old".into();
        assert_eq!(app.set_defaults(), 0);
        assert_eq!(app.app_name, "MANHUNT");
        assert_eq!(app.width, 640);
        assert_eq!(app.height, 480);
        assert_eq!(app.width2, 640);
        assert_eq!(app.height2, 480);
        assert_eq!(app.frame_limit, 30);
        assert_eq!(app.flag1c, 0);
        assert_eq!(app.unk20, 7, "unk20 is not written by SetDefaults");
        assert_eq!(app.unk24, 0);
        assert_eq!(app.unk28, 0);
        assert_eq!(app.unk2c, 0);
        assert_eq!(app.unk30, 1);
        assert_eq!(app.unk34, 0);
        assert_eq!(app.unk38, 0);
        assert_eq!(app.unk3c, 2);
        assert_eq!(app.unk40, 0);
        assert_eq!(app.unk44, 0);
    }

    #[test]
    fn gameapp_handle_event() {
        let mut app = GameApp::new();
        app.set_defaults();
        let mut host = StubHost { init_result: 1, shutdown_calls: 0 };

        assert_eq!(app.handle_event(EVENT_RETURNS_ITSELF_1, &mut host), 1);
        assert_eq!(app.handle_event(EVENT_RETURNS_ITSELF_25, &mut host), 0x25);
        assert_eq!(app.handle_event(EVENT_RETURNS_ITSELF_26, &mut host), 0x26);
        assert_eq!(app.handle_event(EVENT_04, &mut host), 1);
        assert_eq!(app.handle_event(EVENT_19, &mut host), 1);
        assert_eq!(app.handle_event(EVENT_0A, &mut host), 1);
        assert_eq!(app.handle_event(EVENT_17, &mut host), 1);
        assert_eq!(app.handle_event(0x7F, &mut host), 2);

        // Event 0x1E sets flag1C then reports not processed.
        assert_eq!(app.handle_event(EVENT_SETS_FLAG_1C, &mut host), 2);
        assert_eq!(app.flag1c, 1);

        // Event 0x18 resets the defaults and always reports error (returns 0).
        app.app_name = "changed".into();
        assert_eq!(app.handle_event(EVENT_SET_DEFAULTS, &mut host), 0);
        assert_eq!(app.app_name, "MANHUNT");

        // Event 0x15 forwards to Initialise.
        host.init_result = 1;
        assert_eq!(app.handle_event(EVENT_INITIALISE, &mut host), 1);
        host.init_result = 0;
        assert_eq!(app.handle_event(EVENT_INITIALISE, &mut host), 0);

        // Event 0x16 forwards to Shutdown and is processed.
        assert_eq!(app.handle_event(EVENT_SHUTDOWN, &mut host), 1);
        assert_eq!(host.shutdown_calls, 1);
    }

    #[test]
    fn read_line_matches_original() {
        // Normal CRLF line: CR dropped, LF kept, NUL terminated.
        let data = b"abc\r\ndef\r\n";
        let mut src = SliceFile::new(data);
        let mut buf = [0u8; 16];
        assert!(file_read_line(&mut src, &mut buf, 16));
        assert_eq!(&buf[..5], b"abc\n\0");
        assert!(file_read_line(&mut src, &mut buf, 16));
        assert_eq!(&buf[..5], b"def\n\0");
        assert!(!file_read_line(&mut src, &mut buf, 16), "EOF returns false");

        // max == 0 returns false.
        let mut src = SliceFile::new(b"x");
        assert!(!file_read_line(&mut src, &mut buf, 0));

        // Long line: cursor stops at the last slot, which is overwritten by
        // every following character, then becomes the terminator.
        let mut src = SliceFile::new(b"abcdef\nrest");
        let mut buf = [0u8; 5];
        assert!(file_read_line(&mut src, &mut buf, 4));
        assert_eq!(&buf[..4], b"abc\0");
        // The rest of the input continues from the character after '\n'.
        let mut buf2 = [0u8; 8];
        assert!(file_read_line(&mut src, &mut buf2, 8));
        assert_eq!(&buf2[..5], b"rest\0");
    }

    #[test]
    fn file_open_plain_and_packed() {
        let plain = b"hello plain";
        let opened = file_open(plain).unwrap();
        assert!(!opened.packed);
        assert_eq!(opened.data, plain);

        let payload = b"packed text payload 12345";
        let mut raw = Vec::new();
        raw.extend_from_slice(b"Z2HM");
        raw.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        raw.extend_from_slice(&crate::zlib::zlib_compress_stored(payload));
        let opened = file_open(&raw).unwrap();
        assert!(opened.packed);
        assert_eq!(opened.data, payload);
    }

    #[test]
    fn packed_file_helpers() {
        assert!(!packed_file_is_eof(0, 10));
        assert!(packed_file_is_eof(10, 10));
        assert!(packed_file_is_eof(11, 10));
        assert_eq!(packed_file_get_size(1234), 1234);
    }
}
