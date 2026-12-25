//! The kernel's key codes (`linux/input-event-codes.h`) as the guest's key codes.
//!
//! `wl_keyboard` reports a key by its evdev code, the physical key whatever the layout. The
//! guest is told the physical key too, and a key that types a character goes as text from
//! the layout instead (see [`super::xkb`]), so every layout types what its keys show.

use crate::keys::{keycode, meta};

/// The keyboard as a guest that types with it itself takes it: which key went down or up, by
/// its place, and what each place types on the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeatInput {
    Key {
        task_id: i32,
        /// The key's place, as evdev numbers it.
        code: u32,
        down: bool,
        /// The locks on now.
        caps_lock: bool,
        num_lock: bool,
    },
    /// The user's keyboard layout, sent when a window gets the keyboard and when it changes.
    Layout { task_id: i32, layout: SeatLayout },
}

impl SeatInput {
    /// The task the event is for.
    pub fn task_id(&self) -> i32 {
        match self {
            SeatInput::Key { task_id, .. } | SeatInput::Layout { task_id, .. } => *task_id,
        }
    }

    /// The same event for another task.
    pub(crate) fn for_task(mut self, to: i32) -> SeatInput {
        match &mut self {
            SeatInput::Key { task_id, .. } | SeatInput::Layout { task_id, .. } => *task_id = to,
        }
        self
    }
}

/// What the user's keyboard types, for a guest whose own keyboard is to type the same.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeatLayout {
    pub keys: Vec<LayoutKey>,
    /// The repeat of a held key: the delay before it and the keys a second, 0 for none.
    pub repeat_delay_ms: u32,
    pub repeat_rate: u32,
}

/// What one key of a layout types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutKey {
    /// The key's place on the keyboard, as evdev numbers it.
    pub code: u32,
    /// What it types alone, with Shift, with AltGr and with both, as Unicode; 0 for nothing.
    pub levels: [u32; 4],
    /// Which of the levels are dead keys (bit n for level n), whose character is then the
    /// combining one.
    pub dead: u32,
    /// Whether Caps Lock acts as Shift on it.
    pub caps: bool,
}

/// One key as a layout types it, or `None` for one that types nothing: `types` gives the
/// character with Shift, AltGr and Caps Lock held or on, and whether it is a dead key.
pub fn layout_key(
    code: u32,
    mut types: impl FnMut(bool, bool, bool) -> (u32, bool),
) -> Option<LayoutKey> {
    let all = [
        types(false, false, false),
        types(true, false, false),
        types(false, true, false),
        types(true, true, false),
    ];
    if all.iter().all(|(character, _)| *character == 0) {
        return None;
    }
    Some(LayoutKey {
        code,
        levels: all.map(|(character, _)| character),
        dead: (0..4)
            .filter(|level| all[*level].1)
            .map(|level| 1 << level)
            .sum(),
        caps: all[0] != all[1] && types(false, false, true) == all[1],
    })
}

/// The combining character of a dead key a layout names by the mark alone (`^`, `´`); `None`
/// for a mark that combines with nothing.
pub fn combining_mark(mark: char) -> Option<char> {
    Some(match mark {
        '`' => '\u{300}',
        '\'' | '´' => '\u{301}',
        '^' | 'ˆ' => '\u{302}',
        '~' | '˜' => '\u{303}',
        '¯' => '\u{304}',
        '˘' => '\u{306}',
        '˙' => '\u{307}',
        '"' | '¨' => '\u{308}',
        '˚' | '°' => '\u{30a}',
        '˝' => '\u{30b}',
        'ˇ' => '\u{30c}',
        '¸' | ',' => '\u{327}',
        '˛' => '\u{328}',
        'ͺ' => '\u{345}',
        '΄' => '\u{301}',
        '΅' => '\u{344}',
        combining @ '\u{300}'..='\u{36f}' => combining,
        _ => return None,
    })
}

/// The evdev code of the key with scan code `scan` (set 1, as a PC's keyboard gives them), with
/// the E0 prefix or without. evdev numbers the keys without the prefix as set 1 does. `None`
/// for a scan code no key has.
pub fn code_of_scan(scan: u32, extended: bool) -> Option<u32> {
    Some(if extended {
        match scan {
            0x10 => evdev_key::PREVIOUSSONG,
            0x19 => evdev_key::NEXTSONG,
            0x1c => evdev_key::KPENTER,
            0x1d => evdev_key::RIGHTCTRL,
            0x20 => evdev_key::MUTE,
            0x21 => 140, // Calculator.
            0x22 => evdev_key::PLAYPAUSE,
            0x24 => evdev_key::STOPCD,
            0x2e => evdev_key::VOLUMEDOWN,
            0x30 => evdev_key::VOLUMEUP,
            0x32 => 172, // The browser's home page.
            0x35 => evdev_key::KPSLASH,
            0x36 => evdev_key::RIGHTSHIFT,
            0x37 => evdev_key::SYSRQ,
            0x38 => evdev_key::RIGHTALT,
            0x45 => evdev_key::NUMLOCK,
            0x46 => evdev_key::PAUSE,
            0x47 => evdev_key::HOME,
            0x48 => evdev_key::UP,
            0x49 => evdev_key::PAGEUP,
            0x4b => evdev_key::LEFT,
            0x4d => evdev_key::RIGHT,
            0x4f => evdev_key::END,
            0x50 => evdev_key::DOWN,
            0x51 => evdev_key::PAGEDOWN,
            0x52 => evdev_key::INSERT,
            0x53 => evdev_key::DELETE,
            0x5b => evdev_key::LEFTMETA,
            0x5c => evdev_key::RIGHTMETA,
            0x5d => evdev_key::COMPOSE,
            0x65 => 217, // Search.
            0x66 => 156, // Bookmarks.
            0x67 => 173, // Refresh.
            0x68 => 128, // Stop.
            0x69 => 159, // Forward.
            0x6a => evdev_key::BACK,
            0x6c => 155, // Mail.
            _ => return None,
        }
    } else {
        match scan {
            // The keys of set 1, up to the keypad's full stop, and the key beside the left
            // Shift, F11 and F12.
            1..=0x53 | 0x56..=0x58 => scan,
            0x59 => 117, // The keypad's equals sign.
            // F13 to F23, and F24.
            0x64..=0x6e => 183 + (scan - 0x64),
            0x76 => 194,
            // The keys only Japanese and Brazilian keyboards have.
            0x70 => 93,
            0x73 => 89,
            0x79 => 92,
            0x7b => 94,
            0x7d => 124,
            0x7e => 121,
            _ => return None,
        }
    })
}

/// Which keys of one window are down in a guest that types with them itself: a press is told
/// once, since the guest repeats a held key as its own keyboard does, and what is still down
/// comes up as the window loses the keyboard.
#[derive(Debug, Clone, Default)]
pub struct HeldKeys(Vec<u32>);

impl HeldKeys {
    /// Whether the guest is to hear that the key at `code` went down or came up.
    pub fn follow(&mut self, code: u32, down: bool) -> bool {
        match (down, self.0.iter().position(|held| *held == code)) {
            (true, None) => self.0.push(code),
            (false, Some(at)) => drop(self.0.remove(at)),
            // A repeat, or a key pressed in another window.
            _ => return false,
        }
        true
    }

    /// The keys that come up now, the last pressed first.
    pub fn let_go(&mut self) -> Vec<u32> {
        let mut held = std::mem::take(&mut self.0);
        held.reverse();
        held
    }
}

/// The evdev codes the mapping names, from `linux/input-event-codes.h`.
pub mod evdev_key {
    pub const ESC: u32 = 1;
    pub const KEY_1: u32 = 2;
    pub const KEY_0: u32 = 11;
    pub const MINUS: u32 = 12;
    pub const EQUAL: u32 = 13;
    pub const BACKSPACE: u32 = 14;
    pub const TAB: u32 = 15;
    pub const Q: u32 = 16;
    pub const P: u32 = 25;
    pub const LEFTBRACE: u32 = 26;
    pub const RIGHTBRACE: u32 = 27;
    pub const ENTER: u32 = 28;
    pub const LEFTCTRL: u32 = 29;
    pub const A: u32 = 30;
    pub const L: u32 = 38;
    pub const SEMICOLON: u32 = 39;
    pub const APOSTROPHE: u32 = 40;
    pub const GRAVE: u32 = 41;
    pub const LEFTSHIFT: u32 = 42;
    pub const BACKSLASH: u32 = 43;
    pub const Z: u32 = 44;
    pub const M: u32 = 50;
    pub const COMMA: u32 = 51;
    pub const DOT: u32 = 52;
    pub const SLASH: u32 = 53;
    pub const RIGHTSHIFT: u32 = 54;
    pub const KPASTERISK: u32 = 55;
    pub const LEFTALT: u32 = 56;
    pub const SPACE: u32 = 57;
    pub const CAPSLOCK: u32 = 58;
    pub const F1: u32 = 59;
    pub const F10: u32 = 68;
    pub const NUMLOCK: u32 = 69;
    pub const SCROLLLOCK: u32 = 70;
    pub const KP7: u32 = 71;
    pub const KP8: u32 = 72;
    pub const KP9: u32 = 73;
    pub const KPMINUS: u32 = 74;
    pub const KP4: u32 = 75;
    pub const KP5: u32 = 76;
    pub const KP6: u32 = 77;
    pub const KPPLUS: u32 = 78;
    pub const KP1: u32 = 79;
    pub const KP2: u32 = 80;
    pub const KP3: u32 = 81;
    pub const KP0: u32 = 82;
    pub const KPDOT: u32 = 83;
    pub const F11: u32 = 87;
    pub const F12: u32 = 88;
    pub const KPENTER: u32 = 96;
    pub const RIGHTCTRL: u32 = 97;
    pub const KPSLASH: u32 = 98;
    pub const SYSRQ: u32 = 99;
    pub const RIGHTALT: u32 = 100;
    pub const HOME: u32 = 102;
    pub const UP: u32 = 103;
    pub const PAGEUP: u32 = 104;
    pub const LEFT: u32 = 105;
    pub const RIGHT: u32 = 106;
    pub const END: u32 = 107;
    pub const DOWN: u32 = 108;
    pub const PAGEDOWN: u32 = 109;
    pub const INSERT: u32 = 110;
    pub const DELETE: u32 = 111;
    pub const MUTE: u32 = 113;
    pub const VOLUMEDOWN: u32 = 114;
    pub const VOLUMEUP: u32 = 115;
    pub const PAUSE: u32 = 119;
    pub const LEFTMETA: u32 = 125;
    pub const RIGHTMETA: u32 = 126;
    pub const COMPOSE: u32 = 127;
    pub const BACK: u32 = 158;
    pub const NEXTSONG: u32 = 163;
    pub const PLAYPAUSE: u32 = 164;
    pub const PREVIOUSSONG: u32 = 165;
    pub const STOPCD: u32 = 166;
}

/// The letters of the three letter rows, in evdev order from Q, A and Z.
const TOP_ROW: &[u8] = b"qwertyuiop";
const HOME_ROW: &[u8] = b"asdfghjkl";
const BOTTOM_ROW: &[u8] = b"zxcvbnm";

/// The guest's key code for the key with evdev code `code`; `None` for a key the guest has
/// no code for, which stays with the desktop.
pub fn guest_key(code: u32) -> Option<u32> {
    use evdev_key as k;
    let row = |letters: &[u8], first: u32| -> Option<u32> {
        letters
            .get((code - first) as usize)
            .and_then(|letter| keycode::letter(char::from(*letter)))
    };
    let key = match code {
        k::Q..=k::P => return row(TOP_ROW, k::Q),
        k::A..=k::L => return row(HOME_ROW, k::A),
        k::Z..=k::M => return row(BOTTOM_ROW, k::Z),
        k::KEY_1..=k::KEY_0 => {
            // 1 to 9, then 0.
            let digit = (code - k::KEY_1 + 1) % 10;
            return keycode::digit(digit);
        }
        k::F1..=k::F10 => return keycode::function(code - k::F1 + 1),
        k::F11 => keycode::F1 + 10,
        k::F12 => keycode::F12,
        k::ESC => keycode::ESCAPE,
        k::MINUS => keycode::MINUS,
        k::EQUAL => keycode::EQUALS,
        k::BACKSPACE => keycode::DEL,
        k::TAB => keycode::TAB,
        k::LEFTBRACE => keycode::LEFT_BRACKET,
        k::RIGHTBRACE => keycode::RIGHT_BRACKET,
        k::ENTER => keycode::ENTER,
        k::LEFTCTRL => keycode::CTRL_LEFT,
        k::RIGHTCTRL => keycode::CTRL_RIGHT,
        k::SEMICOLON => keycode::SEMICOLON,
        k::APOSTROPHE => keycode::APOSTROPHE,
        k::GRAVE => keycode::GRAVE,
        k::LEFTSHIFT => keycode::SHIFT_LEFT,
        k::RIGHTSHIFT => keycode::SHIFT_RIGHT,
        k::BACKSLASH => keycode::BACKSLASH,
        k::COMMA => keycode::COMMA,
        k::DOT => keycode::PERIOD,
        k::SLASH => keycode::SLASH,
        k::LEFTALT => keycode::ALT_LEFT,
        k::RIGHTALT => keycode::ALT_RIGHT,
        k::SPACE => keycode::SPACE,
        k::CAPSLOCK => keycode::CAPS_LOCK,
        k::NUMLOCK => keycode::NUM_LOCK,
        k::SCROLLLOCK => keycode::SCROLL_LOCK,
        k::KP0 => keycode::NUMPAD_0,
        k::KP1 => keycode::NUMPAD_0 + 1,
        k::KP2 => keycode::NUMPAD_0 + 2,
        k::KP3 => keycode::NUMPAD_0 + 3,
        k::KP4 => keycode::NUMPAD_0 + 4,
        k::KP5 => keycode::NUMPAD_0 + 5,
        k::KP6 => keycode::NUMPAD_0 + 6,
        k::KP7 => keycode::NUMPAD_0 + 7,
        k::KP8 => keycode::NUMPAD_0 + 8,
        k::KP9 => keycode::NUMPAD_9,
        k::KPASTERISK => keycode::NUMPAD_MULTIPLY,
        k::KPMINUS => keycode::NUMPAD_SUBTRACT,
        k::KPPLUS => keycode::NUMPAD_ADD,
        k::KPDOT => keycode::NUMPAD_DOT,
        k::KPSLASH => keycode::NUMPAD_DIVIDE,
        k::KPENTER => keycode::NUMPAD_ENTER,
        k::SYSRQ => keycode::SYSRQ,
        k::PAUSE => keycode::BREAK,
        k::HOME => keycode::MOVE_HOME,
        k::END => keycode::MOVE_END,
        k::UP => keycode::DPAD_UP,
        k::DOWN => keycode::DPAD_DOWN,
        k::LEFT => keycode::DPAD_LEFT,
        k::RIGHT => keycode::DPAD_RIGHT,
        k::PAGEUP => keycode::PAGE_UP,
        k::PAGEDOWN => keycode::PAGE_DOWN,
        k::INSERT => keycode::INSERT,
        k::DELETE => keycode::FORWARD_DEL,
        k::MUTE => keycode::VOLUME_MUTE,
        k::VOLUMEDOWN => keycode::VOLUME_DOWN,
        k::VOLUMEUP => keycode::VOLUME_UP,
        k::LEFTMETA => keycode::META_LEFT,
        k::RIGHTMETA => keycode::META_RIGHT,
        k::COMPOSE => keycode::MENU,
        k::BACK => keycode::BACK,
        k::NEXTSONG => keycode::MEDIA_NEXT,
        k::PLAYPAUSE => keycode::MEDIA_PLAY_PAUSE,
        k::PREVIOUSSONG => keycode::MEDIA_PREVIOUS,
        k::STOPCD => keycode::MEDIA_STOP,
        _ => return None,
    };
    Some(key)
}

/// The modifier masks of the standard XKB keymap (`wl_keyboard.modifiers`): Lock is Caps
/// Lock and Mod2 is Num Lock. A keymap that moves them is read through [`super::xkb`].
pub const XKB_LOCK_MASK: u32 = 1 << 1;
pub const XKB_MOD2_MASK: u32 = 1 << 4;

/// The guest's lock bits for the locked modifiers `wl_keyboard.modifiers` reports, given
/// which masks are Caps Lock and Num Lock in the keymap. Scroll Lock has no modifier in the
/// standard keymaps, so the key's own presses keep it.
pub fn locks(mods_locked: u32, caps_mask: u32, num_mask: u32) -> u32 {
    let mut bits = 0;
    if mods_locked & caps_mask != 0 {
        bits |= meta::CAPS_LOCK_ON;
    }
    if mods_locked & num_mask != 0 {
        bits |= meta::NUM_LOCK_ON;
    }
    bits
}

/// Whether a character a key typed goes to the guest as text: a printable character, typed
/// with neither Ctrl nor Alt held (those make shortcuts, which go as key events).
pub fn types_text(character: char, ctrl_or_alt: bool) -> bool {
    !ctrl_or_alt && !character.is_control()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn l_fr5_a_scan_code_names_the_key_by_its_place() {
        assert_eq!(code_of_scan(0x1e, false), Some(evdev_key::A));
        assert_eq!(code_of_scan(0x39, false), Some(evdev_key::SPACE));
        assert_eq!(code_of_scan(0x56, false), Some(86), "beside the left Shift");
        assert_eq!(code_of_scan(0x57, false), Some(evdev_key::F11));
        assert_eq!(code_of_scan(0x1c, false), Some(evdev_key::ENTER));
        assert_eq!(code_of_scan(0x1c, true), Some(evdev_key::KPENTER));
        assert_eq!(code_of_scan(0x48, true), Some(evdev_key::UP));
        assert_eq!(code_of_scan(0x48, false), Some(evdev_key::KP8));
        assert_eq!(code_of_scan(0x38, true), Some(evdev_key::RIGHTALT));
        assert_eq!(code_of_scan(0x64, false), Some(183), "F13");
        assert_eq!(code_of_scan(0, false), None);
        assert_eq!(code_of_scan(0xff, true), None);
    }

    #[test]
    fn l_fr5_a_key_types_in_the_guest_what_the_layout_types() {
        // The German E: the euro sign with AltGr, and Caps Lock acts as Shift.
        let e = layout_key(18, |shift, alt_gr, caps| {
            let character = match (shift != caps, alt_gr) {
                (false, false) => 'e',
                (true, false) => 'E',
                (false, true) => '€',
                (true, true) => return (0, false),
            };
            (u32::from(character), false)
        });
        assert_eq!(
            e,
            Some(LayoutKey {
                code: 18,
                levels: [101, 69, 0x20ac, 0],
                dead: 0,
                caps: true,
            })
        );
        // Its dead circumflex, and the ring with Shift, which types at once.
        let hat = layout_key(41, |shift, alt_gr, _| match (shift, alt_gr) {
            (false, false) => (0x302, true),
            (true, false) => (0xb0, false),
            _ => (0, false),
        })
        .unwrap();
        assert_eq!((hat.dead, hat.caps), (1, false));
        assert_eq!(layout_key(59, |_, _, _| (0, false)), None);
        assert_eq!(combining_mark('´'), Some('\u{301}'));
        assert_eq!(combining_mark('a'), None);
    }

    #[test]
    fn l_fr5_a_held_key_is_told_once_and_comes_up_with_the_window() {
        let mut held = HeldKeys::default();
        assert!(held.follow(evdev_key::LEFTSHIFT, true));
        assert!(held.follow(evdev_key::A, true));
        assert!(!held.follow(evdev_key::A, true), "the guest repeats it");
        assert!(!held.follow(evdev_key::Z, false), "pressed elsewhere");
        assert_eq!(held.let_go(), vec![evdev_key::A, evdev_key::LEFTSHIFT]);
        assert!(!held.follow(evdev_key::A, false));
    }

    #[test]
    fn fr16_letters_digits_and_function_keys_are_named_by_the_physical_key() {
        assert_eq!(guest_key(evdev_key::Q), keycode::letter('q'));
        assert_eq!(guest_key(evdev_key::P), keycode::letter('p'));
        assert_eq!(guest_key(evdev_key::A), keycode::letter('a'));
        assert_eq!(guest_key(evdev_key::L), keycode::letter('l'));
        assert_eq!(guest_key(evdev_key::Z), keycode::letter('z'));
        assert_eq!(guest_key(evdev_key::M), keycode::letter('m'));
        assert_eq!(guest_key(evdev_key::KEY_1), keycode::digit(1));
        assert_eq!(guest_key(evdev_key::KEY_0), keycode::digit(0));
        assert_eq!(guest_key(evdev_key::F1), Some(keycode::F1));
        assert_eq!(guest_key(evdev_key::F10), keycode::function(10));
        assert_eq!(guest_key(evdev_key::F11), keycode::function(11));
        assert_eq!(guest_key(evdev_key::F12), Some(keycode::F12));
    }

    #[test]
    fn fr16_editing_and_navigation_keys_reach_the_guest() {
        assert_eq!(guest_key(evdev_key::BACKSPACE), Some(keycode::DEL));
        assert_eq!(guest_key(evdev_key::DELETE), Some(keycode::FORWARD_DEL));
        assert_eq!(guest_key(evdev_key::ENTER), Some(keycode::ENTER));
        assert_eq!(guest_key(evdev_key::KPENTER), Some(keycode::NUMPAD_ENTER));
        assert_eq!(guest_key(evdev_key::LEFT), Some(keycode::DPAD_LEFT));
        assert_eq!(guest_key(evdev_key::HOME), Some(keycode::MOVE_HOME));
        assert_eq!(guest_key(evdev_key::ESC), Some(keycode::ESCAPE));
        assert_eq!(guest_key(evdev_key::RIGHTCTRL), Some(keycode::CTRL_RIGHT));
        assert_eq!(guest_key(evdev_key::RIGHTSHIFT), Some(keycode::SHIFT_RIGHT));
        assert_eq!(guest_key(evdev_key::KP7), Some(keycode::NUMPAD_0 + 7));
        assert_eq!(
            guest_key(0x2ff),
            None,
            "an unknown key stays with the desktop"
        );
    }

    #[test]
    fn fr16_caps_lock_and_num_lock_come_from_the_locked_modifiers() {
        let both = XKB_LOCK_MASK | XKB_MOD2_MASK;
        assert_eq!(
            locks(both, XKB_LOCK_MASK, XKB_MOD2_MASK),
            meta::CAPS_LOCK_ON | meta::NUM_LOCK_ON
        );
        assert_eq!(locks(0, XKB_LOCK_MASK, XKB_MOD2_MASK), 0);
    }

    #[test]
    fn fr6_a_printable_character_goes_as_text_and_a_shortcut_as_a_key() {
        assert!(types_text('a', false));
        assert!(types_text('\u{e9}', false));
        assert!(!types_text('a', true), "Ctrl+A is a shortcut");
        assert!(!types_text('\r', false), "Enter goes as a key");
        assert!(!types_text('\u{8}', false), "Backspace goes as a key");
    }
}
