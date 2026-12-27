//! Software audio mixer: mixes several decoded PCM voices (resampling,
//! volume, stereo pan, loop) into a stereo 44.1 kHz stream and plays it
//! through WinMM `waveOut`. No original DLLs or FMOD code are used.
//!
//! The mixer has no external dependencies. Voices are decoded `i16` mono
//! buffers at their native sample rate; each output frame advances the voice
//! by `freq / 44100` samples with linear interpolation. `stop_all` clears
//! every voice (music, speech and effects can play together until then).

use std::sync::{Arc, Mutex, OnceLock};

pub const OUT_RATE: u32 = 44100;
const CHANNELS: usize = 2;

struct Voice {
    pcm: Arc<Vec<i16>>,
    step: f64,
    pos: f64,
    loop_: bool,
    volume: f32,
    pan: f32,
    alive: bool,
}

static VOICES: OnceLock<Mutex<Vec<Voice>>> = OnceLock::new();

fn voices() -> &'static Mutex<Vec<Voice>> {
    VOICES.get_or_init(|| Mutex::new(Vec::new()))
}

/// Add a voice to the mixer. `pan` is -1 (left) .. 1 (right).
/// Returns false when the PCM buffer is empty or the wave device failed.
pub fn play(pcm: Arc<Vec<i16>>, freq: u32, loop_: bool, volume: f32, pan: f32) -> bool {
    if pcm.is_empty() || volume <= 0.0 {
        return false;
    }
    #[cfg(windows)]
    {
        if !ensure_started() {
            return false;
        }
        match voices().lock() {
            Ok(mut v) => {
                v.retain(|x| x.alive);
                if v.len() >= 48 {
                    // drop the oldest finished/short voice to bound the work per frame
                    if let Some(pos) = v.iter().position(|x| !x.loop_) {
                        v.remove(pos);
                    }
                }
                v.push(Voice {
                    pcm,
                    step: freq.max(1000) as f64 / OUT_RATE as f64,
                    pos: 0.0,
                    loop_,
                    volume: volume.clamp(0.0, 2.0),
                    pan: pan.clamp(-1.0, 1.0),
                    alive: true,
                });
                true
            }
            Err(_) => false,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (freq, loop_, volume, pan);
        false
    }
}

/// Stop every voice.
pub fn stop_all() {
    if let Some(m) = VOICES.get() {
        if let Ok(mut v) = m.lock() {
            v.clear();
        }
    }
}

/// Number of voices that are still producing sound.
pub fn active_voices() -> usize {
    VOICES
        .get()
        .and_then(|m| m.lock().ok())
        .map(|v| {
            v.iter()
                .filter(|x| x.alive && (x.loop_ || x.pos < x.pcm.len() as f64))
                .count()
        })
        .unwrap_or(0)
}

/// Mix one block of stereo `out` (interleaved L,R) from the voices.
fn mix_block(voices: &mut Vec<Voice>, out: &mut [i16]) {
    let frames = out.len() / CHANNELS;
    let mut acc = vec![0f32; frames * CHANNELS];
    for v in voices.iter_mut() {
        if !v.alive || v.pcm.is_empty() {
            continue;
        }
        let len = v.pcm.len();
        let (lg, rg) = {
            let a = (v.pan + 1.0) * 0.25 * std::f32::consts::PI; // 0..PI/2
            (a.cos() * v.volume, a.sin() * v.volume)
        };
        for f in 0..frames {
            if v.pos >= len as f64 {
                if v.loop_ {
                    v.pos %= len as f64;
                } else {
                    v.alive = false;
                    break;
                }
            }
            let i0 = v.pos as usize;
            let frac = (v.pos - i0 as f64) as f32;
            let s0 = v.pcm[i0] as f32;
            let s1 = if i0 + 1 < len { v.pcm[i0 + 1] as f32 } else if v.loop_ { v.pcm[0] as f32 } else { s0 };
            let s = s0 + (s1 - s0) * frac;
            acc[f * 2] += s * lg;
            acc[f * 2 + 1] += s * rg;
            v.pos += v.step;
        }
    }
    for (o, a) in out.iter_mut().zip(acc.iter()) {
        *o = a.clamp(-32768.0, 32767.0) as i16;
    }
    voices.retain(|x| x.alive);
}

#[cfg(windows)]
mod wave_out {
    use super::*;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};

    const WAVE_MAPPER: u32 = 0xFFFF_FFFF;
    const WHDR_DONE: u32 = 0x0000_0001;
    const BUFFERS: usize = 4;
    const FRAMES: usize = 1024;

    #[repr(C, packed)]
    struct WaveFormatEx {
        format_tag: u16,
        channels: u16,
        samples_per_sec: u32,
        avg_bytes_per_sec: u32,
        block_align: u16,
        bits_per_sample: u16,
        cb_size: u16,
    }

    #[repr(C)]
    struct WaveHdr {
        data: *mut u8,
        buffer_length: u32,
        bytes_recorded: u32,
        user: usize,
        flags: u32,
        loops: u32,
        next: *mut WaveHdr,
        reserved: usize,
    }

    #[link(name = "winmm")]
    extern "system" {
        fn waveOutOpen(
            handle: *mut *mut c_void,
            device: u32,
            format: *const WaveFormatEx,
            callback: usize,
            instance: usize,
            flags: u32,
        ) -> u32;
        fn waveOutPrepareHeader(handle: *mut c_void, hdr: *mut WaveHdr, size: u32) -> u32;
        fn waveOutWrite(handle: *mut c_void, hdr: *mut WaveHdr, size: u32) -> u32;
        fn waveOutUnprepareHeader(handle: *mut c_void, hdr: *mut WaveHdr, size: u32) -> u32;
        fn waveOutReset(handle: *mut c_void) -> u32;
        fn waveOutClose(handle: *mut c_void) -> u32;
    }

    static STARTED: AtomicBool = AtomicBool::new(false);
    static STOP: AtomicBool = AtomicBool::new(false);

    pub fn ensure_started() -> bool {
        if STARTED.load(Ordering::SeqCst) {
            return true;
        }
        let fmt = WaveFormatEx {
            format_tag: 1, // PCM
            channels: CHANNELS as u16,
            samples_per_sec: OUT_RATE,
            avg_bytes_per_sec: OUT_RATE * CHANNELS as u32 * 2,
            block_align: (CHANNELS * 2) as u16,
            bits_per_sample: 16,
            cb_size: 0,
        };
        let mut handle: *mut c_void = std::ptr::null_mut();
        let rc = unsafe { waveOutOpen(&mut handle, WAVE_MAPPER, &fmt, 0, 0, 0) };
        if rc != 0 || handle.is_null() {
            return false;
        }
        STOP.store(false, Ordering::SeqCst);
        STARTED.store(true, Ordering::SeqCst);
        let addr = handle as usize;
        let spawned = std::thread::Builder::new()
            .name("mh2-mixer".into())
            .spawn(move || run(addr as *mut c_void));
        if spawned.is_err() {
            unsafe { waveOutClose(handle) };
            STARTED.store(false, Ordering::SeqCst);
            return false;
        }
        true
    }

    fn run(handle: *mut c_void) {
        let mut bufs: Vec<Vec<i16>> = (0..BUFFERS).map(|_| vec![0i16; FRAMES * CHANNELS]).collect();
        let mut hdrs: Vec<WaveHdr> = (0..BUFFERS)
            .map(|i| WaveHdr {
                data: bufs[i].as_mut_ptr() as *mut u8,
                buffer_length: (FRAMES * CHANNELS * 2) as u32,
                bytes_recorded: 0,
                user: 0,
                flags: 0,
                loops: 0,
                next: std::ptr::null_mut(),
                reserved: 0,
            })
            .collect();
        let hdr_size = std::mem::size_of::<WaveHdr>() as u32;
        let mut queued = [false; BUFFERS];
        while !STOP.load(Ordering::SeqCst) {
            for i in 0..BUFFERS {
                let done = queued[i] && (hdrs[i].flags & WHDR_DONE) != 0;
                if queued[i] && !done {
                    continue;
                }
                if queued[i] {
                    unsafe {
                        waveOutUnprepareHeader(handle, &mut hdrs[i], hdr_size);
                    }
                    hdrs[i].flags = 0;
                    hdrs[i].bytes_recorded = 0;
                }
                {
                    let mut v = match voices().lock() {
                        Ok(v) => v,
                        Err(_) => continue,
                    };
                    mix_block(&mut v, &mut bufs[i]);
                }
                let rc = unsafe {
                    let prep = waveOutPrepareHeader(handle, &mut hdrs[i], hdr_size);
                    if prep == 0 {
                        waveOutWrite(handle, &mut hdrs[i], hdr_size)
                    } else {
                        prep
                    }
                };
                queued[i] = rc == 0;
            }
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
        unsafe {
            waveOutReset(handle);
            for i in 0..BUFFERS {
                if queued[i] {
                    waveOutUnprepareHeader(handle, &mut hdrs[i], hdr_size);
                }
            }
            waveOutClose(handle);
        }
        STARTED.store(false, Ordering::SeqCst);
    }

    pub fn shutdown() {
        if STARTED.load(Ordering::SeqCst) {
            STOP.store(true, Ordering::SeqCst);
            for _ in 0..200 {
                if !STARTED.load(Ordering::SeqCst) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
    }
}

/// Close the wave device (after `stop_all`). Safe to call when audio never started.
pub fn shutdown() {
    #[cfg(windows)]
    wave_out::shutdown();
}

#[cfg(windows)]
fn ensure_started() -> bool {
    wave_out::ensure_started()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixes_two_voices_with_volume_and_pan() {
        let mut v = vec![
            Voice { pcm: Arc::new(vec![1000i16; 8]), step: 1.0, pos: 0.0, loop_: true, volume: 1.0, pan: 0.0, alive: true },
            Voice { pcm: Arc::new(vec![-500i16; 8]), step: 1.0, pos: 0.0, loop_: true, volume: 0.5, pan: -1.0, alive: true },
        ];
        let mut out = vec![0i16; 4 * 2];
        mix_block(&mut v, &mut out);
        // equal-power pan: centre = 0.707, hard left = 1.0 on the left only
        assert_eq!(out[0], 457, "left {out:?}");
        assert_eq!(out[1], 707, "right {out:?}");
        assert_eq!(v.len(), 2);
    }

    #[test]
    fn one_shot_voice_ends_and_looping_voice_continues() {
        let mut v = vec![
            Voice { pcm: Arc::new(vec![100i16; 4]), step: 1.0, pos: 0.0, loop_: false, volume: 1.0, pan: 0.0, alive: true },
            Voice { pcm: Arc::new(vec![50i16; 4]), step: 1.0, pos: 0.0, loop_: true, volume: 1.0, pan: 0.0, alive: true },
        ];
        let mut out = vec![0i16; 8 * 2];
        mix_block(&mut v, &mut out);
        assert_eq!(v.len(), 1, "one-shot voice removed");
        assert!(v[0].loop_);
        // after the one-shot ends only the loop voice (50) remains
        let last = out[out.len() - 1];
        assert!(last > 20 && last < 90, "tail {last}");
    }
}
