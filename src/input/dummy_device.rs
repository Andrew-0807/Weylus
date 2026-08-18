// ponytail: Minimal no-op input device for non-Windows platforms when uinput is disabled or for testing.

use crate::capturable::Capturable;
use crate::input::device::{InputDevice, InputDeviceType};
use crate::protocol::{KeyboardEvent, PointerEvent, WheelEvent};

pub struct DummyInputDevice {
    capturable: Box<dyn Capturable>,
}

impl DummyInputDevice {
    pub fn new(capturable: Box<dyn Capturable>) -> Self {
        Self { capturable }
    }
}

impl InputDevice for DummyInputDevice {
    fn send_wheel_event(&mut self, _event: &WheelEvent) {}
    fn send_pointer_event(&mut self, _event: &PointerEvent) {}
    fn send_keyboard_event(&mut self, _event: &KeyboardEvent) {}
    fn set_capturable(&mut self, capturable: Box<dyn Capturable>) {
        self.capturable = capturable;
    }
    fn device_type(&self) -> InputDeviceType {
        InputDeviceType::Dummy
    }
}
