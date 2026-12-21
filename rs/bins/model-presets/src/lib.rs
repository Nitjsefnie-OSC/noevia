//! Autodetect GGUF headers, match known-good model presets, verify VRAM headroom
//! and architecture safety rules, and derive `models.ini` + Hermes config values.
//!
//! Never loads model weights, never touches a GPU, and never restarts any service.

#![forbid(unsafe_code)]

pub mod gguf_header;
pub mod registry;
pub mod render;
pub mod vram;
