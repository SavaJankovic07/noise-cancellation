//! Shared by the tray app (`noise-cancellation`) and `radio-voice-changer`.
pub mod audio;
pub mod config;
pub mod denoise;
pub mod instance;
pub mod tray;
#[cfg(target_os = "linux")]
mod linux_source;
