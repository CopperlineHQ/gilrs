// SPDX-License-Identifier: Apache-2.0 OR MIT

//! After switching to enhanced Bluetooth input the DualSense sends the controls
//! in a single vendor-defined element. Expose the usages from its simple report
//! so existing mappings and axis ranges continue to work.

use super::gamepad::{hat_axes, EvCode};
use super::io_kit::{
    DeviceExt, Properties, PAGE_BUTTON, PAGE_GENERIC_DESKTOP, USAGE_AXIS_DPADX, USAGE_AXIS_DPADY,
};
use crate::EventType;
use objc2_io_kit::{
    kHIDUsage_GD_Rx, kHIDUsage_GD_Ry, kHIDUsage_GD_Rz, kHIDUsage_GD_X, kHIDUsage_GD_Y,
    kHIDUsage_GD_Z, kIOHIDTransportKey, IOHIDDevice, IOHIDValue,
};

pub(super) fn is_input(page: u32, usage: u32, report_id: u32) -> bool {
    (page, usage, report_id) == (0xff00, 0x3b, 0x31)
}

// IOHIDValue excludes the report ID from the 78-byte Bluetooth packet.
const INPUT_LEN: usize = 77;

// Left stick, right stick, analog triggers and the two axes of the hat switch.
const AXES: [u32; 8] = [
    kHIDUsage_GD_X,
    kHIDUsage_GD_Y,
    kHIDUsage_GD_Z,
    kHIDUsage_GD_Rz,
    kHIDUsage_GD_Rx,
    kHIDUsage_GD_Ry,
    USAGE_AXIS_DPADX,
    USAGE_AXIS_DPADY,
];

#[derive(Debug, Copy, Clone)]
pub(super) struct Controls {
    axes: [i32; 8],
    buttons: u16,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            axes: [128, 128, 128, 128, 0, 0, 0, 0],
            buttons: 0,
        }
    }
}

impl Controls {
    pub(super) fn for_device(device: &IOHIDDevice) -> Option<Self> {
        (device.get_vendor_id() == Some(0x054c)
            && device.get_product_id() == Some(0x0ce6)
            && device
                .get_string_property(kIOHIDTransportKey)
                .is_some_and(|s| s.to_string() == "Bluetooth"))
        .then(Self::default)
    }

    // A button pressed in simple mode may be released in the first enhanced
    // report. Remember the ordinary HID events without changing their delivery.
    pub(super) fn observe_simple(&mut self, page: u32, usage: u32, value: u8) {
        match (page, usage) {
            (PAGE_BUTTON, 1..=14) => {
                let mask = 1 << (usage - 1);
                if value == 0 {
                    self.buttons &= !mask;
                } else {
                    self.buttons |= mask;
                }
            }
            (PAGE_GENERIC_DESKTOP, USAGE_AXIS_DPADX) => {
                [self.axes[6], self.axes[7]] = hat_axes(value.into());
            }
            (PAGE_GENERIC_DESKTOP, _) => {
                if let Some(i) = AXES[..6].iter().position(|&axis| axis == usage) {
                    self.axes[i] = value.into();
                }
            }
            _ => {}
        }
    }

    pub(super) fn from_value(value: &IOHIDValue) -> Option<Self> {
        if value.length() != INPUT_LEN as isize {
            return None;
        }
        // SAFETY: IOHIDValueGetBytePtr is valid for the checked length during
        // the callback. No reference to the buffer escapes.
        let bytes = unsafe { std::slice::from_raw_parts(value.byte_ptr().as_ptr(), INPUT_LEN) };
        Self::decode(bytes)
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let report: &[u8; INPUT_LEN] = bytes.try_into().ok()?;
        let [_, lx, ly, rx, ry, l2, r2, _, face, middle, system, ..] = *report;
        let [x, y] = hat_axes((face & 0x0f).into());
        Some(Self {
            axes: [
                lx.into(),
                ly.into(),
                rx.into(),
                ry.into(),
                l2.into(),
                r2.into(),
                x,
                y,
            ],
            // Square, Cross, Circle, Triangle, eight shoulder/menu/stick
            // buttons, PS and touchpad. Only 14 buttons are in the descriptor.
            buttons: u16::from(face >> 4) | u16::from(middle) << 4 | u16::from(system & 3) << 12,
        })
    }

    pub(super) fn emit_changes(self, previous: Self, mut emit: impl FnMut(EventType)) {
        for (i, usage) in AXES.into_iter().enumerate() {
            if self.axes[i] != previous.axes[i] {
                let code = crate::EvCode(EvCode::new(PAGE_GENERIC_DESKTOP, usage));
                emit(EventType::AxisValueChanged(self.axes[i], code));
            }
        }
        let changed = self.buttons ^ previous.buttons;
        for bit in 0..14 {
            if changed & (1 << bit) != 0 {
                let code = crate::EvCode(EvCode::new(PAGE_BUTTON, bit + 1));
                emit(if self.buttons & (1 << bit) != 0 {
                    EventType::ButtonPressed(code)
                } else {
                    EventType::ButtonReleased(code)
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use EventType::{AxisValueChanged as Axis, ButtonPressed as Press, ButtonReleased as Release};

    fn neutral() -> [u8; 77] {
        let mut bytes = [0; 77];
        bytes[1..5].fill(128);
        bytes[8] = 8;
        bytes
    }

    fn events(state: &mut Controls, bytes: &[u8]) -> Vec<EventType> {
        let mut events = Vec::new();
        if let Some(next) = Controls::decode(bytes) {
            let previous = std::mem::replace(state, next);
            next.emit_changes(previous, |e| events.push(e));
        }
        events
    }

    fn axis(usage: u32) -> crate::EvCode {
        crate::EvCode(EvCode::new(PAGE_GENERIC_DESKTOP, usage))
    }

    fn button(usage: u32) -> crate::EvCode {
        crate::EvCode(EvCode::new(PAGE_BUTTON, usage))
    }

    #[test]
    fn only_the_enhanced_input_element_and_length_match() {
        assert!(is_input(0xff00, 0x3b, 0x31));
        assert!(!is_input(0xff01, 0x3b, 0x31));
        assert!(!is_input(0xff00, 0x3a, 0x31));
        assert!(!is_input(0xff00, 0x3b, 1));
        assert!(Controls::decode(&[]).is_none());
        assert!(Controls::decode(&[0; 76]).is_none());
        assert!(Controls::decode(&[0; 78]).is_none());
    }

    #[test]
    fn cross_and_steering_are_independent() {
        let mut pad = Controls::default();
        let mut bytes = neutral();
        assert!(events(&mut pad, &bytes).is_empty());
        bytes[8] = 0x21; // Cross with Up + Right
        assert_eq!(
            events(&mut pad, &bytes),
            [Axis(1, axis(57)), Axis(-1, axis(58)), Press(button(2))]
        );
        bytes[0] = 0x71;
        bytes[7] = 0x23;
        bytes[11..].fill(0xff);
        assert!(events(&mut pad, &bytes).is_empty());
        bytes[8] = 0x28;
        assert_eq!(
            events(&mut pad, &bytes),
            [Axis(0, axis(57)), Axis(0, axis(58))]
        );
        assert_eq!(events(&mut pad, &neutral()), [Release(button(2))]);
    }

    #[test]
    fn all_directions_and_neutral() {
        for (hat, expected) in [
            [0, -1],
            [1, -1],
            [1, 0],
            [1, 1],
            [0, 1],
            [-1, 1],
            [-1, 0],
            [-1, -1],
            [0, 0],
        ]
        .into_iter()
        .enumerate()
        {
            let mut bytes = neutral();
            bytes[8] = hat as u8;
            assert_eq!(Controls::decode(&bytes).unwrap().axes[6..], expected);
        }
    }

    #[test]
    fn sticks_and_triggers_keep_the_device_usages() {
        let mut pad = Controls::default();
        let mut bytes = neutral();
        bytes[1..7].copy_from_slice(&[0, 255, 1, 254, 32, 220]);
        assert_eq!(
            events(&mut pad, &bytes),
            [
                Axis(0, axis(48)),
                Axis(255, axis(49)),
                Axis(1, axis(50)),
                Axis(254, axis(53)),
                Axis(32, axis(51)),
                Axis(220, axis(52)),
            ]
        );
        assert_eq!(events(&mut pad, &neutral()).len(), 6);
    }

    #[test]
    fn only_the_fourteen_advertised_buttons_are_reported() {
        let mut pad = Controls::default();
        for bit in 0..14 {
            let mut bytes = neutral();
            let shifted = 1u32 << (bit + 4);
            bytes[8] |= shifted as u8;
            bytes[9] = (shifted >> 8) as u8;
            bytes[10] = (shifted >> 16) as u8;
            assert_eq!(events(&mut pad, &bytes), [Press(button(bit + 1))]);
            assert_eq!(events(&mut pad, &neutral()), [Release(button(bit + 1))]);
        }
        let mut bytes = neutral();
        bytes[10] = 0xfc;
        assert!(events(&mut pad, &bytes).is_empty());
    }

    #[test]
    fn first_enhanced_report_reconciles_simple_input() {
        let mut pad = Controls::default();
        pad.observe_simple(PAGE_BUTTON, 2, 1);
        pad.observe_simple(PAGE_GENERIC_DESKTOP, USAGE_AXIS_DPADX, 2);
        pad.observe_simple(PAGE_GENERIC_DESKTOP, kHIDUsage_GD_Rx, 255);
        let mut bytes = neutral();
        bytes[8] = 0x28; // Cross still held, trigger and hat released.
        assert_eq!(
            events(&mut pad, &bytes),
            [Axis(0, axis(51)), Axis(0, axis(57))]
        );
        assert_eq!(events(&mut pad, &neutral()), [Release(button(2))]);
    }

    #[test]
    fn each_connection_has_its_own_state() {
        let mut a = Controls::default();
        let mut b = Controls::default();
        let mut pressed = neutral();
        pressed[8] |= 0x20;
        assert_eq!(events(&mut a, &pressed), [Press(button(2))]);
        assert!(events(&mut b, &neutral()).is_empty());
        assert!(events(&mut a, &pressed).is_empty());
        assert_eq!(events(&mut b, &pressed), [Press(button(2))]);
        assert_eq!(events(&mut a, &neutral()), [Release(button(2))]);
    }
}
