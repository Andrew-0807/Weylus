//! Alternative transports for reaching Weylus from a tablet.
//!
//! Currently this only hosts the Android-over-USB path (`adb`). The USB reverse
//! tunnel is central to the fork's direction — see `/BUILD-SPEC.md`. The
//! abstraction is deliberately thin: a transport
//! sets up whatever plumbing is required so the tablet's browser can reach the
//! normal Weylus web server, then tears it down again. No protocol change is
//! involved — the browser client speaks the same HTTP/WebSocket protocol whether
//! it connects over Wi-Fi or a USB reverse tunnel.

pub mod adb;
pub mod watcher;
