use crate::capturable::Capturable;
use crate::protocol::{KeyboardEvent, PointerEvent, WheelEvent};

#[derive(PartialEq, Eq, Debug, Clone, Copy)]
pub enum InputDeviceType {
    Dummy,
    #[cfg(target_os = "windows")]
    WindowsInput,
    #[cfg(target_os = "linux")]
    UInputDevice,
}

pub trait InputDevice {
    fn send_wheel_event(&mut self, event: &WheelEvent);
    fn send_pointer_event(&mut self, event: &PointerEvent);
    fn send_keyboard_event(&mut self, event: &KeyboardEvent);
    fn set_capturable(&mut self, capturable: Box<dyn Capturable>);
    fn set_restore_cursor(&mut self, _restore: bool) {}
    fn device_type(&self) -> InputDeviceType;
}
