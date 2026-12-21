//! Weylus core as a library.
//!
//! The root crate is both a `[[bin]]` (`weylus`, the headless server) and a
//! `[lib]` so the sibling `weylus-desktop` Tauri crate can call the same core
//! (server lifecycle, profiles, config, adb transport, virtual display) instead
//! of re-implementing it. `main.rs` is a thin front-end over this lib.
//!
//! ponytail: whole modules are re-exported wholesale rather than curating a
//! tight public surface — the two consumers (this crate's bin + the desktop
//! crate) are trusted, so the ceiling is "no API stability guarantee". Narrow
//! the surface if this ever ships as a real published crate.
#![cfg_attr(feature = "bench", feature(test))]

#[macro_use]
extern crate bitflags;

pub mod capturable;
pub mod config;
#[cfg(target_os = "windows")]
pub mod host_power;
pub mod input;
#[cfg(target_os = "linux")]
pub mod input_area;
pub mod log;
#[cfg(feature = "instrumentation")]
pub mod metrics;
pub mod profile;
pub mod protocol;
pub mod transport;
pub mod video;
pub mod virtual_display;
pub mod web;
pub mod websocket;
pub mod weylus;
