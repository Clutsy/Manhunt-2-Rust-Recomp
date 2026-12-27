//! IFP animation sampling: pick an animation by name and sample bone tracks
//! (slerp for rotations, lerp for translations) at a looping time.

use crate::ifp::{IfpFile, IfpTrack};
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct IfpClip {
    pub name: String,
    pub duration: f32,
    /// Tracks keyed by IFP `bone_id` (matches MDL animation ids).
    pub tracks: HashMap<u16, IfpTrack>,
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Spherical linear interpolation of two quaternions (x, y, z, w).
pub fn slerp(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3];
    let (b, dot) = if dot < 0.0 {
        ([-b[0], -b[1], -b[2], -b[3]], -dot)
    } else {
        (b, dot)
    };
    let (s0, s1) = if dot > 0.9995 {
        (1.0 - t, t)
    } else {
        let theta = dot.clamp(-1.0, 1.0).acos();
        let sin = theta.sin();
        ((theta * (1.0 - t)).sin() / sin, (theta * t).sin() / sin)
    };
    let mut q = [
        a[0] * s0 + b[0] * s1,
        a[1] * s0 + b[1] * s1,
        a[2] * s0 + b[2] * s1,
        a[3] * s0 + b[3] * s1,
    ];
    let len = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if len > 1e-8 {
        for v in &mut q {
            *v /= len;
        }
    } else {
        q = [0.0, 0.0, 0.0, 1.0];
    }
    q
}

impl IfpClip {
    /// Find an animation by exact name (with or without the `_ANIM` suffix).
    pub fn from_ifp(ifp: &IfpFile, name: &str) -> Option<IfpClip> {
        let want = name.trim();
        let alt = if want.to_ascii_uppercase().ends_with("_ANIM") {
            want[..want.len() - 5].to_string()
        } else {
            format!("{want}_ANIM")
        };
        let anim = ifp.animations.iter().find(|a| {
            a.name.eq_ignore_ascii_case(want) || a.name.eq_ignore_ascii_case(&alt)
        })?;
        let mut tracks = HashMap::new();
        for t in &anim.tracks {
            if t.bone_id >= 0 {
                tracks.entry(t.bone_id as u16).or_insert_with(|| t.clone());
            }
        }
        Some(IfpClip {
            name: anim.name.clone(),
            duration: anim.duration().max(0.001),
            tracks,
        })
    }

    /// Frame type of the track for `anim_id` (1 = rotation only, 2 = rotation
    /// and translation, 3 = fixed rotation and translation per frame).
    pub fn frame_type(&self, anim_id: u16) -> Option<u8> {
        self.tracks.get(&anim_id).map(|t| t.frame_type)
    }

    /// Sample a track at `t` seconds (looped over the clip duration).
    /// Returns `(rotation quaternion xyzw, translation xyz)`.
    pub fn sample(&self, anim_id: u16, t: f32) -> Option<([f32; 4], [f32; 3])> {
        let tr = self.tracks.get(&anim_id)?;
        let frames = &tr.frames;
        if frames.is_empty() {
            return None;
        }
        let t = if t.is_finite() { t.rem_euclid(self.duration) } else { 0.0 };
        let mut i = 0usize;
        while i + 1 < frames.len() && frames[i + 1].time <= t {
            i += 1;
        }
        let (a, b, span) = if i + 1 < frames.len() && frames[i + 1].time > frames[i].time {
            (&frames[i], &frames[i + 1], frames[i + 1].time - frames[i].time)
        } else {
            (&frames[i], &frames[i], 1.0)
        };
        let u = if span > 1e-6 {
            ((t - a.time) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let rot = slerp(a.rotation, b.rotation, u);
        let tr = [
            lerp(a.translation[0], b.translation[0], u),
            lerp(a.translation[1], b.translation[1], u),
            lerp(a.translation[2], b.translation[2], u),
        ];
        Some((rot, tr))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ifp::{IfpAnimation, IfpFrame};

    fn clip() -> IfpClip {
        let mk = |time: f32, rot: [f32; 4], tr: [f32; 3]| IfpFrame { time, rotation: rot, translation: tr };
        let track = IfpTrack {
            flag: *b"SEQT",
            bone_id: 1000,
            frame_type: 2,
            start_time: 0,
            frames: vec![
                mk(0.0, [0.0, 0.0, 0.0, 1.0], [0.0, 0.0, 0.0]),
                mk(1.0, [0.0, 0.0, 0.7071068, 0.7071068], [2.0, 0.0, 0.0]),
            ],
            last_frame_time: Some(1.0),
        };
        let mut tracks = HashMap::new();
        tracks.insert(1000u16, track);
        IfpClip { name: "TEST".into(), duration: 1.0, tracks }
    }

    #[test]
    fn sample_interpolates_and_loops() {
        let c = clip();
        let (q0, t0) = c.sample(1000, 0.0).unwrap();
        assert!((q0[3] - 1.0).abs() < 1e-5 && t0[0] == 0.0);
        let (q, t) = c.sample(1000, 0.5).unwrap();
        assert!((t[0] - 1.0).abs() < 1e-5);
        assert!((q[2] - 0.3826834).abs() < 1e-3, "half angle quat z = {}", q[2]);
        assert!((q[3] - 0.9238795).abs() < 1e-3);
        // Looping: t = 1.25 equals t = 0.25.
        let (qa, ta) = c.sample(1000, 0.25).unwrap();
        let (qb, tb) = c.sample(1000, 1.25).unwrap();
        assert!((ta[0] - tb[0]).abs() < 1e-4 && (qa[2] - qb[2]).abs() < 1e-4);
        assert!(c.sample(9999, 0.0).is_none());
    }

    #[test]
    fn slerp_stays_unit_length() {
        let a = [0.0, 0.0, 0.0, 1.0];
        let b = [0.0, 0.0, 0.6, 0.8];
        for k in 0..=10 {
            let q = slerp(a, b, k as f32 / 10.0);
            let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
            assert!((n - 1.0).abs() < 1e-4);
        }
    }

    #[test]
    fn finds_retail_clip_when_present() {
        let Ok(raw) = std::fs::read("Manhunt2/levels/A01_Escape_Asylum/allanims_pc.ifp") else { return };
        let ifp = IfpFile::parse(&raw).expect("A01 allanims");
        let clip = IfpClip::from_ifp(&ifp, "ASY_LEO_IDLE1").expect("ASY_LEO_IDLE1");
        assert_eq!(clip.tracks.len(), 27);
        assert!(clip.duration > 0.5);
        let (q, _t) = clip.sample(1000, 0.3).expect("track 1000");
        let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
        assert!((n - 1.0).abs() < 1e-3);
        let _ = IfpAnimation { index: 0, block: String::new(), name: String::new(), chunk_size: 0, chunk_size_matches: true, frame_times_count: 0.0, tracks: vec![], particle_entry_count: 0 };
    }
}
