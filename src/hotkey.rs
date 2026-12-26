//! Platform-independent logic for detecting a double tap of a modifier key.

use std::time::{Duration, Instant};

const DOUBLE_TAP_INTERVAL: Duration = Duration::from_millis(350);
const MAX_MODIFIER_TAP_DURATION: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModifierKey {
    LeftControl,
    RightControl,
    LeftAlt,
    RightAlt,
    LeftShift,
    RightShift,
}

impl ModifierKey {
    fn index(self) -> usize {
        match self {
            Self::LeftControl => 0,
            Self::RightControl => 1,
            Self::LeftAlt => 2,
            Self::RightAlt => 3,
            Self::LeftShift => 4,
            Self::RightShift => 5,
        }
    }
}

/// Converts the Windows virtual-key code for a modifier into its side-specific key.
pub fn modifier_from_virtual_key(virtual_key: u32) -> Option<ModifierKey> {
    match virtual_key {
        0xA2 => Some(ModifierKey::LeftControl),
        0xA3 => Some(ModifierKey::RightControl),
        0xA4 => Some(ModifierKey::LeftAlt),
        0xA5 => Some(ModifierKey::RightAlt),
        0xA0 => Some(ModifierKey::LeftShift),
        0xA1 => Some(ModifierKey::RightShift),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DoubleModifier {
    Control,
    Alt,
    Shift,
}

impl DoubleModifier {
    pub fn mode(self) -> isize {
        match self {
            Self::Control => 1,
            Self::Shift => 2,
            Self::Alt => 3,
        }
    }
}

#[derive(Default)]
pub struct DoubleTapState {
    down: [bool; 6],
    tap_eligible: [bool; 6],
    double_candidate: [bool; 6],
    pressed_at: [Option<Instant>; 6],
    last_tap: [Option<Instant>; 3],
}

impl DoubleTapState {
    pub fn process(
        &mut self,
        modifier: Option<ModifierKey>,
        key_down: bool,
        now: Instant,
    ) -> Option<DoubleModifier> {
        let Some(key_index) = modifier.map(ModifierKey::index) else {
            if key_down {
                self.last_tap.fill(None);
                for index in 0..self.down.len() {
                    if self.down[index] {
                        self.tap_eligible[index] = false;
                        self.double_candidate[index] = false;
                    }
                }
            }
            return None;
        };
        let group = key_index / 2;

        if key_down {
            if self.down[key_index] {
                return None;
            }
            let another_modifier_is_down = self
                .down
                .iter()
                .enumerate()
                .any(|(index, down)| *down && index != key_index);
            if another_modifier_is_down {
                self.last_tap.fill(None);
                for index in 0..self.down.len() {
                    if self.down[index] {
                        self.tap_eligible[index] = false;
                        self.double_candidate[index] = false;
                    }
                }
                self.tap_eligible[key_index] = false;
                self.double_candidate[key_index] = false;
            } else {
                for other_group in 0..self.last_tap.len() {
                    if other_group != group {
                        self.last_tap[other_group] = None;
                    }
                }
                self.double_candidate[key_index] = self.last_tap[group]
                    .is_some_and(|last_tap| now.duration_since(last_tap) <= DOUBLE_TAP_INTERVAL);
                self.last_tap[group] = None;
                self.tap_eligible[key_index] = true;
            }
            self.down[key_index] = true;
            self.pressed_at[key_index] = Some(now);
            return None;
        }

        if !self.down[key_index] {
            return None;
        }
        self.down[key_index] = false;
        let duration = self.pressed_at[key_index]
            .take()
            .map(|pressed| now.duration_since(pressed));
        let tapped = self.tap_eligible[key_index]
            && duration.is_some_and(|duration| duration <= MAX_MODIFIER_TAP_DURATION);
        let double_tap = tapped && self.double_candidate[key_index];
        if tapped && !double_tap {
            self.last_tap[group] = Some(now);
        } else {
            self.last_tap[group] = None;
        }
        self.tap_eligible[key_index] = false;
        self.double_candidate[key_index] = false;

        if double_tap {
            Some(match group {
                0 => DoubleModifier::Control,
                1 => DoubleModifier::Alt,
                _ => DoubleModifier::Shift,
            })
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{modifier_from_virtual_key, DoubleModifier, DoubleTapState, ModifierKey};
    use std::time::{Duration, Instant};

    #[test]
    fn detects_double_taps_for_ctrl_shift_and_alt() {
        let now = Instant::now();
        let cases = [
            (ModifierKey::LeftControl, DoubleModifier::Control),
            (ModifierKey::LeftShift, DoubleModifier::Shift),
            (ModifierKey::LeftAlt, DoubleModifier::Alt),
        ];

        for (key, expected) in cases {
            let mut state = DoubleTapState::default();
            assert_eq!(state.process(Some(key), true, now), None);
            assert_eq!(
                state.process(Some(key), false, now + Duration::from_millis(20)),
                None
            );
            assert_eq!(
                state.process(Some(key), true, now + Duration::from_millis(100)),
                None
            );
            assert_eq!(
                state.process(Some(key), false, now + Duration::from_millis(120)),
                Some(expected)
            );
        }
    }

    #[test]
    fn maps_both_sides_of_supported_modifier_keys() {
        assert_eq!(
            modifier_from_virtual_key(0xA2),
            Some(ModifierKey::LeftControl)
        );
        assert_eq!(
            modifier_from_virtual_key(0xA3),
            Some(ModifierKey::RightControl)
        );
        assert_eq!(modifier_from_virtual_key(0xA4), Some(ModifierKey::LeftAlt));
        assert_eq!(modifier_from_virtual_key(0xA5), Some(ModifierKey::RightAlt));
        assert_eq!(
            modifier_from_virtual_key(0xA0),
            Some(ModifierKey::LeftShift)
        );
        assert_eq!(
            modifier_from_virtual_key(0xA1),
            Some(ModifierKey::RightShift)
        );
        assert_eq!(modifier_from_virtual_key(0x41), None);
    }

    #[test]
    fn left_and_right_keys_count_as_the_same_modifier() {
        let now = Instant::now();
        let mut state = DoubleTapState::default();
        assert_eq!(
            state.process(Some(ModifierKey::LeftControl), true, now),
            None
        );
        assert_eq!(
            state.process(
                Some(ModifierKey::LeftControl),
                false,
                now + Duration::from_millis(20)
            ),
            None
        );
        assert_eq!(
            state.process(
                Some(ModifierKey::RightControl),
                true,
                now + Duration::from_millis(100)
            ),
            None
        );
        assert_eq!(
            state.process(
                Some(ModifierKey::RightControl),
                false,
                now + Duration::from_millis(120)
            ),
            Some(DoubleModifier::Control)
        );
    }
}
