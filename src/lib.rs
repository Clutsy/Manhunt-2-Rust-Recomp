//! Clean-room Rust recompilation of Manhunt 2 (PC, Rockstar Leeds, 2009).
//!
//! The crate has no external dependencies. It is built bottom-up:
//! - `zlib`, `png`, `dxt`: self-contained decoders/encoders used by the asset layer.
//! - `container`: the Z2HM packed-file wrapper and the shared Leeds container header.
//! - `glg`, `script`, `gxt`, `tex`, `mdl`, `ifp`, `bsp`, `fsb`: game asset formats.
//! - `world`: `DLRW` world geometry (blocks, vertices, faces, global materials).
//! - `inst`: `entity_pc.inst` placed entities (class, transform, properties).
//! - `scene`: entities instanced with `modelspc.mdl` models into render blocks.
//! - `physics`: player collision against world triangles (walk, gravity, jump).
//! - `raster`: from-scratch software renderer (camera, clipping, z-buffer, textures).
//! - `win32` (Windows only): minimal Win32 window, DIB presentation and keyboard.
//! - `pe`: PE32 analysis of the original `Manhunt2.exe` (sections, imports, inventory).
//! - `recomp`: functions of the original executable re-written in Rust, with their
//!   original virtual addresses, plus a registry used to track progress.
//! - `scan`: inventory and full-dataset verification helpers.

pub mod binio;
pub mod bsp;
pub mod container;
pub mod dxt;
pub mod fsb;
pub mod glg;
pub mod gxt;
pub mod ifp;
pub mod inst;
pub mod mdl;
pub mod pe;
pub mod physics;
pub mod png;
pub mod raster;
pub mod recomp;
pub mod scan;
pub mod scene;
pub mod script;
pub mod tex;
#[cfg(windows)]
pub mod win32;
pub mod world;
pub mod zlib;
