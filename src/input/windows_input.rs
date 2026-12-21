// ponytail: Pure Win32 synthetic pointer (pen & multitouch) + SendInput (mouse & keyboard) injection.
// No heavy external dependencies, zero heap leaks on pointer arrays, direct VK mapping & Unicode fallback.

use std::collections::HashMap;
use tracing::warn;
use winapi::shared::minwindef::DWORD;
use winapi::shared::windef::{HWND, POINT};
use winapi::um::winuser::*;

use crate::capturable::{Capturable, Geometry};
use crate::input::device::{InputDevice, InputDeviceType};
use crate::protocol::{
    Button, KeyboardEvent, KeyboardEventType, PointerEvent, PointerEventType, PointerType,
    WheelEvent,
};

extern "system" {
    fn DestroySyntheticPointerDevice(device: *mut HSYNTHETICPOINTERDEVICE__);
}

pub struct WindowsInput {
    capturable: Box<dyn Capturable>,
    pointer_device_handle: *mut HSYNTHETICPOINTERDEVICE__,
    touch_device_handle: *mut HSYNTHETICPOINTERDEVICE__,
    multitouch_map: HashMap<i64, POINTER_TYPE_INFO>,
    saved_cursor_pos: Option<POINT>,
    last_pc_cursor_pos: Option<POINT>,
    restore_cursor: bool,
    /// Keys (`(vk, extended)`) and mouse buttons (`(up flag, data)`) sent down but not up yet.
    held_keys: Vec<(u16, bool)>,
    held_buttons: Vec<(DWORD, DWORD)>,
}

// Safety: The raw pointer handles are Windows kernel device handles managed by user32.
unsafe impl Send for WindowsInput {}

impl WindowsInput {
    pub fn new(capturable: Box<dyn Capturable>) -> Self {
        unsafe {
            // Initialize touch injection for up to 10 contact points
            InitializeTouchInjection(10, TOUCH_FEEDBACK_DEFAULT);
            let pointer_device_handle = CreateSyntheticPointerDevice(PT_PEN, 1, 1);
            let touch_device_handle = CreateSyntheticPointerDevice(PT_TOUCH, 10, 1);

            Self {
                capturable,
                pointer_device_handle,
                touch_device_handle,
                multitouch_map: HashMap::new(),
                saved_cursor_pos: None,
                last_pc_cursor_pos: None,
                restore_cursor: true,
                held_keys: Vec::new(),
                held_buttons: Vec::new(),
            }
        }
    }

    // Save host cursor pos before touch/pen begins, if cursor is outside the target monitor
    unsafe fn maybe_save_cursor(&mut self, left: i32, top: i32, width: u32, height: u32) {
        if !self.restore_cursor {
            return;
        }
        let mut cur = POINT { x: 0, y: 0 };
        GetCursorPos(&mut cur);
        let inside = cur.x >= left
            && cur.x < left + width as i32
            && cur.y >= top
            && cur.y < top + height as i32;
        if !inside {
            self.last_pc_cursor_pos = Some(cur);
            if self.saved_cursor_pos.is_none() {
                self.saved_cursor_pos = Some(cur);
            }
        }
    }

    // Restore host cursor pos back to primary monitor after touch/pen/mouse interaction finishes
    unsafe fn maybe_restore_cursor(&mut self, left: i32, top: i32, width: u32, height: u32) {
        if !self.restore_cursor {
            self.saved_cursor_pos = None;
            return;
        }

        // Determine destination:
        // 1. Position saved prior to this interaction sequence
        // 2. Or the last known host cursor position outside the target display
        // 3. Fallback: Center of primary monitor (0, 0)
        let target_pos = self
            .saved_cursor_pos
            .take()
            .or(self.last_pc_cursor_pos)
            .unwrap_or_else(|| {
                let cx = GetSystemMetrics(SM_CXSCREEN);
                let cy = GetSystemMetrics(SM_CYSCREEN);
                POINT {
                    x: cx / 2,
                    y: cy / 2,
                }
            });

        SetCursorPos(target_pos.x, target_pos.y);

        // Windows touch-to-mouse promotion or DWM message processing can asynchronously
        // reposition the cursor ~15-100ms after synthetic pointer or mouse events.
        // A background watcher checks whether the cursor was dragged back onto the tablet display,
        // and snaps it back to the host target position.
        let (t_left, t_top, t_w, t_h) = (left, top, width as i32, height as i32);
        std::thread::spawn(move || {
            for sleep_ms in [25, 45, 80] {
                std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
                unsafe {
                    let mut cur = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut cur);
                    let inside = cur.x >= t_left
                        && cur.x < t_left + t_w
                        && cur.y >= t_top
                        && cur.y < t_top + t_h;
                    if inside {
                        SetCursorPos(target_pos.x, target_pos.y);
                    }
                }
            }
        });
    }

    // ponytail: One-liner helper to send mouse input via Win32 SendInput
    unsafe fn send_mouse_input(&mut self, flags: DWORD, data: DWORD, dx: i32, dy: i32) {
        let up_flag = match flags {
            MOUSEEVENTF_LEFTDOWN => MOUSEEVENTF_LEFTUP,
            MOUSEEVENTF_RIGHTDOWN => MOUSEEVENTF_RIGHTUP,
            MOUSEEVENTF_MIDDLEDOWN => MOUSEEVENTF_MIDDLEUP,
            MOUSEEVENTF_XDOWN => MOUSEEVENTF_XUP,
            _ => 0,
        };
        self.held_buttons.retain(|held| *held != (flags, data));
        if up_flag != 0 && !self.held_buttons.contains(&(up_flag, data)) {
            self.held_buttons.push((up_flag, data));
        }
        let mut input: INPUT = std::mem::zeroed();
        input.type_ = INPUT_MOUSE;
        *input.u.mi_mut() = MOUSEINPUT {
            dx,
            dy,
            mouseData: data,
            dwFlags: flags,
            time: 0,
            dwExtraInfo: 0,
        };
        SendInput(1, &mut input, std::mem::size_of::<INPUT>() as i32);
    }

    // ponytail: Direct virtual key or unicode char injection via Win32 SendInput
    unsafe fn send_vk(vk: u16, extended: bool, is_up: bool) {
        let mut flags = 0;
        if extended {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        if is_up {
            flags |= KEYEVENTF_KEYUP;
        }
        let mut input: INPUT = std::mem::zeroed();
        input.type_ = INPUT_KEYBOARD;
        *input.u.ki_mut() = KEYBDINPUT {
            wVk: vk,
            wScan: MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) as u16,
            dwFlags: flags,
            time: 0,
            dwExtraInfo: 0,
        };
        SendInput(1, &mut input, std::mem::size_of::<INPUT>() as i32);
    }

    unsafe fn send_unicode_char(c: char, is_up: bool) {
        let mut utf16_buf = [0u16; 2];
        let encoded = c.encode_utf16(&mut utf16_buf);
        for &mut code_unit in encoded {
            let mut flags = KEYEVENTF_UNICODE;
            if is_up {
                flags |= KEYEVENTF_KEYUP;
            }
            let mut input: INPUT = std::mem::zeroed();
            input.type_ = INPUT_KEYBOARD;
            *input.u.ki_mut() = KEYBDINPUT {
                wVk: 0,
                wScan: code_unit,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            };
            SendInput(1, &mut input, std::mem::size_of::<INPUT>() as i32);
        }
    }
}

impl Drop for WindowsInput {
    fn drop(&mut self) {
        unsafe {
            // A client that vanished mid-press never sends the release.
            for (vk, extended) in std::mem::take(&mut self.held_keys) {
                Self::send_vk(vk, extended, true);
            }
            for (up_flag, data) in std::mem::take(&mut self.held_buttons) {
                self.send_mouse_input(up_flag, data, 0, 0);
            }
            if let Ok(Geometry::VirtualScreen(_, _, w, h, l, t)) = self.capturable.geometry() {
                self.maybe_restore_cursor(l, t, w, h);
            }
            if !self.pointer_device_handle.is_null() {
                DestroySyntheticPointerDevice(self.pointer_device_handle);
            }
            if !self.touch_device_handle.is_null() {
                DestroySyntheticPointerDevice(self.touch_device_handle);
            }
        }
    }
}

impl InputDevice for WindowsInput {
    fn send_wheel_event(&mut self, event: &WheelEvent) {
        unsafe {
            if event.dy != 0 {
                // In Win32, WHEEL_DELTA is 120; positive is scroll up/forward.
                // Web DOM deltaY > 0 is scrolling down, so invert.
                self.send_mouse_input(MOUSEEVENTF_WHEEL, (-event.dy) as DWORD, 0, 0);
            }
            if event.dx != 0 {
                self.send_mouse_input(MOUSEEVENTF_HWHEEL, event.dx as DWORD, 0, 0);
            }
        }
    }

    fn send_pointer_event(&mut self, event: &PointerEvent) {
        if let Err(err) = self.capturable.before_input() {
            warn!("Failed to activate window, sending no input ({})", err);
            return;
        }

        let (offset_x, offset_y, width, height, left, top) =
            match self.capturable.geometry().unwrap() {
                Geometry::VirtualScreen(ox, oy, w, h, l, t) => (ox, oy, w, h, l, t),
                _ => {
                    warn!("Failed to get window geometry, sending no input");
                    return;
                }
            };

        // Sample host cursor position BEFORE any input handling / SetCursorPos moves the cursor
        unsafe {
            self.maybe_save_cursor(left, top, width, height);
        }

        // Absolute Windows desktop screen coordinates (for SetCursorPos & SendInput)
        let screen_x = (event.x * width as f64) as i32 + left;
        let screen_y = (event.y * height as f64) as i32 + top;

        // Virtual screen bounding box coordinates (for Synthetic Pointer API)
        let virt_x = (event.x * width as f64) as i32 + offset_x;
        let virt_y = (event.y * height as f64) as i32 + offset_y;

        let mut pointer_flags = match event.event_type {
            PointerEventType::DOWN => {
                POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN
            }
            PointerEventType::MOVE | PointerEventType::OVER | PointerEventType::ENTER => {
                POINTER_FLAG_INRANGE | POINTER_FLAG_UPDATE
            }
            PointerEventType::UP => POINTER_FLAG_UP,
            PointerEventType::CANCEL | PointerEventType::LEAVE | PointerEventType::OUT => {
                POINTER_FLAG_INRANGE | POINTER_FLAG_UPDATE | POINTER_FLAG_CANCELED
            }
        };

        let button_change_type = match event.buttons {
            Button::PRIMARY => {
                pointer_flags |= POINTER_FLAG_INCONTACT;
                POINTER_CHANGE_FIRSTBUTTON_DOWN
            }
            Button::SECONDARY => POINTER_CHANGE_SECONDBUTTON_DOWN,
            Button::AUXILARY => POINTER_CHANGE_THIRDBUTTON_DOWN,
            Button::NONE => POINTER_CHANGE_NONE,
            _ => POINTER_CHANGE_NONE,
        };

        if event.is_primary {
            pointer_flags |= POINTER_FLAG_PRIMARY;
        }

        match event.pointer_type {
            PointerType::Pen => unsafe {
                let mut injected = false;
                if !self.pointer_device_handle.is_null() {
                    let mut pointer_type_info = POINTER_TYPE_INFO {
                        type_: PT_PEN,
                        u: std::mem::zeroed(),
                    };

                    let mut pen_flags = PEN_FLAG_NONE;
                    if event.button.contains(Button::SECONDARY)
                        || event.buttons.contains(Button::SECONDARY)
                    {
                        pen_flags |= PEN_FLAG_BARREL;
                    }
                    if event.button.contains(Button::ERASER)
                        || event.buttons.contains(Button::ERASER)
                    {
                        pen_flags |= PEN_FLAG_ERASER;
                    }

                    *pointer_type_info.u.penInfo_mut() = POINTER_PEN_INFO {
                        pointerInfo: POINTER_INFO {
                            pointerType: PT_PEN,
                            pointerId: event.pointer_id as u32,
                            frameId: 0,
                            pointerFlags: pointer_flags,
                            sourceDevice: std::ptr::null_mut(),
                            hwndTarget: 0 as HWND,
                            ptPixelLocation: POINT {
                                x: virt_x,
                                y: virt_y,
                            },
                            ptHimetricLocation: POINT { x: 0, y: 0 },
                            ptPixelLocationRaw: POINT {
                                x: virt_x,
                                y: virt_y,
                            },
                            ptHimetricLocationRaw: POINT { x: 0, y: 0 },
                            dwTime: 0,
                            historyCount: 1,
                            InputData: 0,
                            dwKeyStates: 0,
                            PerformanceCount: 0,
                            ButtonChangeType: button_change_type,
                        },
                        penFlags: pen_flags,
                        penMask: PEN_MASK_PRESSURE
                            | PEN_MASK_ROTATION
                            | PEN_MASK_TILT_X
                            | PEN_MASK_TILT_Y,
                        pressure: (event.pressure.clamp(0.0, 1.0) * 1024.0) as u32,
                        rotation: (event.twist.clamp(0, 359)) as u32,
                        tiltX: event.tilt_x.clamp(-90, 90),
                        tiltY: event.tilt_y.clamp(-90, 90),
                    };

                    if InjectSyntheticPointerInput(
                        self.pointer_device_handle,
                        &pointer_type_info,
                        1,
                    ) != 0
                    {
                        injected = true;
                    }
                }

                if !injected {
                    match event.event_type {
                        PointerEventType::DOWN => {
                            SetCursorPos(screen_x, screen_y);
                            if event.button.contains(Button::PRIMARY)
                                || event.buttons.contains(Button::PRIMARY)
                                || event.buttons == Button::NONE
                            {
                                self.send_mouse_input(MOUSEEVENTF_LEFTDOWN, 0, 0, 0);
                            }
                            if event.button.contains(Button::SECONDARY)
                                || event.buttons.contains(Button::SECONDARY)
                            {
                                self.send_mouse_input(MOUSEEVENTF_RIGHTDOWN, 0, 0, 0);
                            }
                        }
                        PointerEventType::MOVE => {
                            SetCursorPos(screen_x, screen_y);
                        }
                        PointerEventType::OVER | PointerEventType::ENTER => {}
                        PointerEventType::UP => {
                            self.send_mouse_input(MOUSEEVENTF_LEFTUP, 0, 0, 0);
                            self.send_mouse_input(MOUSEEVENTF_RIGHTUP, 0, 0, 0);
                        }
                        PointerEventType::CANCEL
                        | PointerEventType::LEAVE
                        | PointerEventType::OUT => {
                            self.send_mouse_input(MOUSEEVENTF_LEFTUP, 0, 0, 0);
                            self.send_mouse_input(MOUSEEVENTF_RIGHTUP, 0, 0, 0);
                        }
                    }
                }

                if matches!(
                    event.event_type,
                    PointerEventType::UP
                        | PointerEventType::CANCEL
                        | PointerEventType::LEAVE
                        | PointerEventType::OUT
                ) {
                    self.maybe_restore_cursor(left, top, width, height);
                }
            },
            PointerType::Touch => unsafe {
                let mut injected = false;
                if !self.touch_device_handle.is_null() {
                    let mut pointer_type_info = POINTER_TYPE_INFO {
                        type_: PT_TOUCH,
                        u: std::mem::zeroed(),
                    };

                    let mut pointer_touch_info: POINTER_TOUCH_INFO = std::mem::zeroed();
                    pointer_touch_info.pointerInfo = POINTER_INFO {
                        pointerType: PT_TOUCH,
                        pointerId: event.pointer_id as u32,
                        frameId: 0,
                        pointerFlags: pointer_flags,
                        sourceDevice: std::ptr::null_mut(),
                        hwndTarget: 0 as HWND,
                        ptPixelLocation: POINT {
                            x: virt_x,
                            y: virt_y,
                        },
                        ptHimetricLocation: POINT { x: 0, y: 0 },
                        ptPixelLocationRaw: POINT {
                            x: virt_x,
                            y: virt_y,
                        },
                        ptHimetricLocationRaw: POINT { x: 0, y: 0 },
                        dwTime: 0,
                        historyCount: 1,
                        InputData: 0,
                        dwKeyStates: 0,
                        PerformanceCount: 0,
                        ButtonChangeType: button_change_type,
                    };
                    pointer_touch_info.touchFlags = TOUCH_FLAG_NONE;
                    pointer_touch_info.touchMask = TOUCH_MASK_PRESSURE;
                    pointer_touch_info.pressure = (event.pressure.clamp(0.0, 1.0) * 1024.0) as u32;

                    *pointer_type_info.u.touchInfo_mut() = pointer_touch_info;

                    match event.event_type {
                        PointerEventType::DOWN | PointerEventType::MOVE => {
                            self.multitouch_map
                                .insert(event.pointer_id, pointer_type_info);
                        }
                        PointerEventType::OVER | PointerEventType::ENTER => {}
                        PointerEventType::UP
                        | PointerEventType::CANCEL
                        | PointerEventType::LEAVE
                        | PointerEventType::OUT => {
                            self.multitouch_map
                                .insert(event.pointer_id, pointer_type_info);
                        }
                    }

                    let touches: Vec<POINTER_TYPE_INFO> =
                        self.multitouch_map.values().copied().collect();
                    if !touches.is_empty() {
                        if InjectSyntheticPointerInput(
                            self.touch_device_handle,
                            touches.as_ptr(),
                            touches.len() as u32,
                        ) != 0
                        {
                            injected = true;
                        }
                    }

                    match event.event_type {
                        PointerEventType::DOWN
                        | PointerEventType::MOVE
                        | PointerEventType::OVER
                        | PointerEventType::ENTER => {}

                        PointerEventType::UP
                        | PointerEventType::CANCEL
                        | PointerEventType::LEAVE
                        | PointerEventType::OUT => {
                            self.multitouch_map.remove(&event.pointer_id);
                            if self.multitouch_map.is_empty() {
                                self.maybe_restore_cursor(left, top, width, height);
                            }
                        }
                    }
                }

                if !injected {
                    match event.event_type {
                        PointerEventType::DOWN => {
                            SetCursorPos(screen_x, screen_y);
                            self.send_mouse_input(MOUSEEVENTF_LEFTDOWN, 0, 0, 0);
                        }
                        PointerEventType::MOVE => {
                            SetCursorPos(screen_x, screen_y);
                        }
                        PointerEventType::OVER | PointerEventType::ENTER => {}
                        PointerEventType::UP => {
                            self.send_mouse_input(MOUSEEVENTF_LEFTUP, 0, 0, 0);
                            self.maybe_restore_cursor(left, top, width, height);
                        }
                        PointerEventType::CANCEL
                        | PointerEventType::LEAVE
                        | PointerEventType::OUT => {
                            self.send_mouse_input(MOUSEEVENTF_LEFTUP, 0, 0, 0);
                            self.maybe_restore_cursor(left, top, width, height);
                        }
                    }
                }
            },
            PointerType::Mouse => {
                let screen_x = (event.x * width as f64) as i32 + left;
                let screen_y = (event.y * height as f64) as i32 + top;

                unsafe {
                    match event.event_type {
                        PointerEventType::DOWN => {
                            SetCursorPos(screen_x, screen_y);
                            if event.button.contains(Button::PRIMARY)
                                || event.buttons.contains(Button::PRIMARY)
                            {
                                self.send_mouse_input(MOUSEEVENTF_LEFTDOWN, 0, 0, 0);
                            }
                            if event.button.contains(Button::SECONDARY)
                                || event.buttons.contains(Button::SECONDARY)
                            {
                                self.send_mouse_input(MOUSEEVENTF_RIGHTDOWN, 0, 0, 0);
                            }
                            if event.button.contains(Button::AUXILARY)
                                || event.buttons.contains(Button::AUXILARY)
                            {
                                self.send_mouse_input(MOUSEEVENTF_MIDDLEDOWN, 0, 0, 0);
                            }
                            if event.button.contains(Button::FOURTH)
                                || event.buttons.contains(Button::FOURTH)
                            {
                                self.send_mouse_input(MOUSEEVENTF_XDOWN, XBUTTON1 as DWORD, 0, 0);
                            }
                            if event.button.contains(Button::FIFTH)
                                || event.buttons.contains(Button::FIFTH)
                            {
                                self.send_mouse_input(MOUSEEVENTF_XDOWN, XBUTTON2 as DWORD, 0, 0);
                            }
                        }
                        PointerEventType::MOVE => {
                            SetCursorPos(screen_x, screen_y);
                        }
                        PointerEventType::OVER | PointerEventType::ENTER => {}
                        PointerEventType::UP => {
                            if event.button.contains(Button::PRIMARY) {
                                self.send_mouse_input(MOUSEEVENTF_LEFTUP, 0, 0, 0);
                            }
                            if event.button.contains(Button::SECONDARY) {
                                self.send_mouse_input(MOUSEEVENTF_RIGHTUP, 0, 0, 0);
                            }
                            if event.button.contains(Button::AUXILARY) {
                                self.send_mouse_input(MOUSEEVENTF_MIDDLEUP, 0, 0, 0);
                            }
                            if event.button.contains(Button::FOURTH) {
                                self.send_mouse_input(MOUSEEVENTF_XUP, XBUTTON1 as DWORD, 0, 0);
                            }
                            if event.button.contains(Button::FIFTH) {
                                self.send_mouse_input(MOUSEEVENTF_XUP, XBUTTON2 as DWORD, 0, 0);
                            }
                            self.maybe_restore_cursor(left, top, width, height);
                        }
                        PointerEventType::CANCEL
                        | PointerEventType::LEAVE
                        | PointerEventType::OUT => {
                            self.send_mouse_input(MOUSEEVENTF_LEFTUP, 0, 0, 0);
                            self.send_mouse_input(MOUSEEVENTF_RIGHTUP, 0, 0, 0);
                            self.send_mouse_input(MOUSEEVENTF_MIDDLEUP, 0, 0, 0);
                            self.maybe_restore_cursor(left, top, width, height);
                        }
                    }
                }
            }
            PointerType::Unknown => {}
        }
    }

    fn send_keyboard_event(&mut self, event: &KeyboardEvent) {
        let is_up = match event.event_type {
            KeyboardEventType::UP => true,
            KeyboardEventType::DOWN | KeyboardEventType::REPEAT => false,
        };

        unsafe {
            if let Some((vk, extended)) = map_dom_code_to_vk(&event.code) {
                self.held_keys.retain(|held| *held != (vk, extended));
                if !is_up {
                    self.held_keys.push((vk, extended));
                }
                Self::send_vk(vk, extended, is_up);
            } else {
                // Fallback: Send characters directly via Unicode ScanCode
                for c in event.key.chars() {
                    Self::send_unicode_char(c, is_up);
                }
            }
        }
    }

    fn set_capturable(&mut self, capturable: Box<dyn Capturable>) {
        self.capturable = capturable;
    }

    fn set_restore_cursor(&mut self, restore: bool) {
        self.restore_cursor = restore;
        if !restore {
            self.saved_cursor_pos = None;
            self.last_pc_cursor_pos = None;
        }
    }

    fn device_type(&self) -> InputDeviceType {
        InputDeviceType::WindowsInput
    }
}

// ponytail: Comprehensive DOM code to Win32 Virtual Key mapping without third-party crates.
fn map_dom_code_to_vk(code: &str) -> Option<(u16, bool)> {
    let res = match code {
        // Letters
        "KeyA" => (0x41, false),
        "KeyB" => (0x42, false),
        "KeyC" => (0x43, false),
        "KeyD" => (0x44, false),
        "KeyE" => (0x45, false),
        "KeyF" => (0x46, false),
        "KeyG" => (0x47, false),
        "KeyH" => (0x48, false),
        "KeyI" => (0x49, false),
        "KeyJ" => (0x4A, false),
        "KeyK" => (0x4B, false),
        "KeyL" => (0x4C, false),
        "KeyM" => (0x4D, false),
        "KeyN" => (0x4E, false),
        "KeyO" => (0x4F, false),
        "KeyP" => (0x50, false),
        "KeyQ" => (0x51, false),
        "KeyR" => (0x52, false),
        "KeyS" => (0x53, false),
        "KeyT" => (0x54, false),
        "KeyU" => (0x55, false),
        "KeyV" => (0x56, false),
        "KeyW" => (0x57, false),
        "KeyX" => (0x58, false),
        "KeyY" => (0x59, false),
        "KeyZ" => (0x5A, false),

        // Digits
        "Digit0" => (0x30, false),
        "Digit1" => (0x31, false),
        "Digit2" => (0x32, false),
        "Digit3" => (0x33, false),
        "Digit4" => (0x34, false),
        "Digit5" => (0x35, false),
        "Digit6" => (0x36, false),
        "Digit7" => (0x37, false),
        "Digit8" => (0x38, false),
        "Digit9" => (0x39, false),

        // Function keys
        "F1" => (VK_F1 as u16, false),
        "F2" => (VK_F2 as u16, false),
        "F3" => (VK_F3 as u16, false),
        "F4" => (VK_F4 as u16, false),
        "F5" => (VK_F5 as u16, false),
        "F6" => (VK_F6 as u16, false),
        "F7" => (VK_F7 as u16, false),
        "F8" => (VK_F8 as u16, false),
        "F9" => (VK_F9 as u16, false),
        "F10" => (VK_F10 as u16, false),
        "F11" => (VK_F11 as u16, false),
        "F12" => (VK_F12 as u16, false),
        "F13" => (VK_F13 as u16, false),
        "F14" => (VK_F14 as u16, false),
        "F15" => (VK_F15 as u16, false),
        "F16" => (VK_F16 as u16, false),
        "F17" => (VK_F17 as u16, false),
        "F18" => (VK_F18 as u16, false),
        "F19" => (VK_F19 as u16, false),
        "F20" => (VK_F20 as u16, false),
        "F21" => (VK_F21 as u16, false),
        "F22" => (VK_F22 as u16, false),
        "F23" => (VK_F23 as u16, false),
        "F24" => (VK_F24 as u16, false),

        // Navigation & controls
        "Escape" => (VK_ESCAPE as u16, false),
        "Enter" => (VK_RETURN as u16, false),
        "Tab" => (VK_TAB as u16, false),
        "Space" => (VK_SPACE as u16, false),
        "Backspace" => (VK_BACK as u16, false),
        "Delete" => (VK_DELETE as u16, true),
        "Insert" => (VK_INSERT as u16, true),
        "Home" => (VK_HOME as u16, true),
        "End" => (VK_END as u16, true),
        "PageUp" => (VK_PRIOR as u16, true),
        "PageDown" => (VK_NEXT as u16, true),
        "ArrowUp" => (VK_UP as u16, true),
        "ArrowDown" => (VK_DOWN as u16, true),
        "ArrowLeft" => (VK_LEFT as u16, true),
        "ArrowRight" => (VK_RIGHT as u16, true),
        "CapsLock" => (VK_CAPITAL as u16, false),
        "NumLock" => (VK_NUMLOCK as u16, true),
        "ScrollLock" => (VK_SCROLL as u16, false),
        "PrintScreen" => (VK_SNAPSHOT as u16, true),
        "Pause" => (VK_PAUSE as u16, false),
        "ContextMenu" => (VK_APPS as u16, true),

        // Modifiers
        "ShiftLeft" => (VK_LSHIFT as u16, false),
        "ShiftRight" => (VK_RSHIFT as u16, false),
        "ControlLeft" => (VK_LCONTROL as u16, false),
        "ControlRight" => (VK_RCONTROL as u16, true),
        "AltLeft" => (VK_LMENU as u16, false),
        "AltRight" => (VK_RMENU as u16, true),
        "MetaLeft" => (VK_LWIN as u16, true),
        "MetaRight" => (VK_RWIN as u16, true),

        // Punctuation & OEM keys
        "Minus" => (VK_OEM_MINUS as u16, false),
        "Equal" => (VK_OEM_PLUS as u16, false),
        "BracketLeft" => (VK_OEM_4 as u16, false),
        "BracketRight" => (VK_OEM_6 as u16, false),
        "Backslash" => (VK_OEM_5 as u16, false),
        "Semicolon" => (VK_OEM_1 as u16, false),
        "Quote" => (VK_OEM_7 as u16, false),
        "Backquote" => (VK_OEM_3 as u16, false),
        "Comma" => (VK_OEM_COMMA as u16, false),
        "Period" => (VK_OEM_PERIOD as u16, false),
        "Slash" => (VK_OEM_2 as u16, false),
        "IntlBackslash" => (VK_OEM_102 as u16, false),

        // Numpad
        "Numpad0" => (VK_NUMPAD0 as u16, false),
        "Numpad1" => (VK_NUMPAD1 as u16, false),
        "Numpad2" => (VK_NUMPAD2 as u16, false),
        "Numpad3" => (VK_NUMPAD3 as u16, false),
        "Numpad4" => (VK_NUMPAD4 as u16, false),
        "Numpad5" => (VK_NUMPAD5 as u16, false),
        "Numpad6" => (VK_NUMPAD6 as u16, false),
        "Numpad7" => (VK_NUMPAD7 as u16, false),
        "Numpad8" => (VK_NUMPAD8 as u16, false),
        "Numpad9" => (VK_NUMPAD9 as u16, false),
        "NumpadMultiply" => (VK_MULTIPLY as u16, false),
        "NumpadAdd" => (VK_ADD as u16, false),
        "NumpadSubtract" => (VK_SUBTRACT as u16, false),
        "NumpadDecimal" => (VK_DECIMAL as u16, false),
        "NumpadDivide" => (VK_DIVIDE as u16, true),
        "NumpadEnter" => (VK_RETURN as u16, true),
        "NumpadEqual" => (VK_OEM_PLUS as u16, false),

        // Media & Browser keys
        "AudioVolumeMute" => (VK_VOLUME_MUTE as u16, true),
        "AudioVolumeDown" => (VK_VOLUME_DOWN as u16, true),
        "AudioVolumeUp" => (VK_VOLUME_UP as u16, true),
        "MediaTrackNext" => (VK_MEDIA_NEXT_TRACK as u16, true),
        "MediaTrackPrevious" => (VK_MEDIA_PREV_TRACK as u16, true),
        "MediaStop" => (VK_MEDIA_STOP as u16, true),
        "MediaPlayPause" => (VK_MEDIA_PLAY_PAUSE as u16, true),
        "BrowserBack" => (VK_BROWSER_BACK as u16, true),
        "BrowserForward" => (VK_BROWSER_FORWARD as u16, true),
        "BrowserRefresh" => (VK_BROWSER_REFRESH as u16, true),
        "BrowserHome" => (VK_BROWSER_HOME as u16, true),

        _ => return None,
    };
    Some(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_alphanumeric_mapping() {
        assert_eq!(map_dom_code_to_vk("KeyA"), Some((0x41, false)));
        assert_eq!(map_dom_code_to_vk("KeyZ"), Some((0x5A, false)));
        assert_eq!(map_dom_code_to_vk("Digit0"), Some((0x30, false)));
        assert_eq!(map_dom_code_to_vk("Digit9"), Some((0x39, false)));
    }

    #[test]
    fn test_navigation_and_extended_keys() {
        assert_eq!(map_dom_code_to_vk("ArrowUp"), Some((VK_UP as u16, true)));
        assert_eq!(
            map_dom_code_to_vk("ArrowDown"),
            Some((VK_DOWN as u16, true))
        );
        assert_eq!(map_dom_code_to_vk("Delete"), Some((VK_DELETE as u16, true)));
        assert_eq!(map_dom_code_to_vk("Home"), Some((VK_HOME as u16, true)));
        assert_eq!(map_dom_code_to_vk("PageUp"), Some((VK_PRIOR as u16, true)));
        assert_eq!(
            map_dom_code_to_vk("ControlRight"),
            Some((VK_RCONTROL as u16, true))
        );
        assert_eq!(
            map_dom_code_to_vk("AltRight"),
            Some((VK_RMENU as u16, true))
        );
        assert_eq!(map_dom_code_to_vk("MetaLeft"), Some((VK_LWIN as u16, true)));
    }

    #[test]
    fn test_controls_and_function_keys() {
        assert_eq!(
            map_dom_code_to_vk("Escape"),
            Some((VK_ESCAPE as u16, false))
        );
        assert_eq!(map_dom_code_to_vk("Enter"), Some((VK_RETURN as u16, false)));
        assert_eq!(map_dom_code_to_vk("Space"), Some((VK_SPACE as u16, false)));
        assert_eq!(
            map_dom_code_to_vk("Backspace"),
            Some((VK_BACK as u16, false))
        );
        assert_eq!(map_dom_code_to_vk("F1"), Some((VK_F1 as u16, false)));
        assert_eq!(map_dom_code_to_vk("F12"), Some((VK_F12 as u16, false)));
        assert_eq!(map_dom_code_to_vk("F24"), Some((VK_F24 as u16, false)));
    }

    #[test]
    fn test_numpad_and_media_keys() {
        assert_eq!(
            map_dom_code_to_vk("Numpad0"),
            Some((VK_NUMPAD0 as u16, false))
        );
        assert_eq!(
            map_dom_code_to_vk("NumpadEnter"),
            Some((VK_RETURN as u16, true))
        );
        assert_eq!(
            map_dom_code_to_vk("NumpadDivide"),
            Some((VK_DIVIDE as u16, true))
        );
        assert_eq!(
            map_dom_code_to_vk("AudioVolumeUp"),
            Some((VK_VOLUME_UP as u16, true))
        );
        assert_eq!(
            map_dom_code_to_vk("MediaPlayPause"),
            Some((VK_MEDIA_PLAY_PAUSE as u16, true))
        );
    }

    #[test]
    fn test_unmapped_keys_return_none() {
        assert_eq!(map_dom_code_to_vk("UnknownCustomKey"), None);
        assert_eq!(map_dom_code_to_vk(""), None);
    }
}
