pub mod device;
pub mod dummy_device;

#[cfg(target_os = "linux")]
pub mod uinput_device;
#[cfg(target_os = "linux")]
#[allow(dead_code)]
pub mod uinput_keys;
#[cfg(target_os = "windows")]
pub mod windows_input;
