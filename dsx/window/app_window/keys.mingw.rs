//! Key input in a task window: the window's key messages, as the platform-neutral input that
//! `KeyMapper` turns into the guest's key events.
//!
//! This is the only part of key input that knows Win32. It names each key by the guest's key
//! code (from the virtual key, with the extended-key flag and the scan code telling the left
//! and right modifiers, the keypad's Enter and the main Enter apart), reads the locks, and
//! hands each event to a channel; the rules (what is held, repeats, modifiers) are the
//! mapper's.
//!
//! While the guest reports an editor that takes text, a key that types a character goes to the
//! guest as that character, as text (see [`super::ime`]), so every keyboard layout types what
//! its keys show; its press is not also sent as a key event. Where no editor takes text (a
//! game's own view), a key the guest has a code for goes as a key event, pressed and released
//! when the key is, and [`translate`] never makes its character: each character that does
//! arrive belongs to no key event, and goes as text. That is the character of a key the guest
//! has no code for (the key beside the left Shift of a European keyboard, say), one a program
//! sends without a key, and one a dead key began that went as text. In an editor the window
//! tells a key that types by the WM_CHAR (or the WM_DEADCHAR of a dead key) that
//! TranslateMessage has already queued for it when its WM_KEYDOWN arrives. A key that types a
//! control character (Enter, Tab, Backspace, Escape, Ctrl with a letter) or nothing at all
//! (arrows, function keys, the modifiers) goes as a key event, and so does every key with Alt,
//! which comes as WM_SYSKEYDOWN. A release whose press went as text is dropped by the mapper,
//! which never saw it held. A key the input method is composing with arrives as VK_PROCESSKEY;
//! that key belongs to the input method, so it is left to Windows and never reaches the guest.
//!
//! A guest that types with the keyboard itself ([`GuestModel::types_itself`]) is told each key
//! by its place instead, and what the user's layout types; only an input method's text goes to
//! it as text.
//!
//! [`GuestModel::types_itself`]: crate::guest_model::GuestModel::types_itself

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::mpsc::Sender;

use crate::app_window::window::looks;
use crate::input::seat_keys::{
    code_of_scan, combining_mark, evdev_key, layout_key, HeldKeys, SeatInput, SeatLayout,
};
use crate::input::InputEvent;
use crate::keys::{
    chord_events, keycode, meta, press_makes_character, KeyInput, KeyMapper, KeyPress,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetKeyboardLayout, MapVirtualKeyExW, MapVirtualKeyW, ToUnicodeEx,
    MAPVK_VK_TO_CHAR, MAPVK_VK_TO_VSC_EX, MAPVK_VSC_TO_VK_EX, VIRTUAL_KEY, VK_0, VK_9, VK_A,
    VK_ADD, VK_APPS, VK_BACK, VK_BROWSER_BACK, VK_CANCEL, VK_CAPITAL, VK_CLEAR, VK_CONTROL,
    VK_DECIMAL, VK_DELETE, VK_DIVIDE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_F12, VK_F4, VK_HOME,
    VK_INSERT, VK_KANA, VK_LCONTROL, VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MEDIA_NEXT_TRACK,
    VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, VK_MEDIA_STOP, VK_MENU, VK_MODECHANGE, VK_MULTIPLY,
    VK_NEXT, VK_NUMLOCK, VK_NUMPAD0, VK_NUMPAD9, VK_OEM_1, VK_OEM_2, VK_OEM_3, VK_OEM_4, VK_OEM_5,
    VK_OEM_6, VK_OEM_7, VK_OEM_COMMA, VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS, VK_PACKET,
    VK_PAUSE, VK_PRIOR, VK_PROCESSKEY, VK_RCONTROL, VK_RETURN, VK_RIGHT, VK_RMENU, VK_RSHIFT,
    VK_RWIN, VK_SCROLL, VK_SHIFT, VK_SNAPSHOT, VK_SPACE, VK_SUBTRACT, VK_TAB, VK_UP,
    VK_VOLUME_DOWN, VK_VOLUME_MUTE, VK_VOLUME_UP, VK_Z,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetMessageTime, PeekMessageW, SystemParametersInfoW, TranslateMessage, MSG, PM_NOREMOVE,
    PM_NOYIELD, SPI_GETKEYBOARDDELAY, SPI_GETKEYBOARDSPEED, WM_CHAR, WM_DEADCHAR,
    WM_INPUTLANGCHANGE, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_SETFOCUS, WM_SYSCHAR, WM_SYSKEYDOWN,
    WM_SYSKEYUP,
};

/// The scan code of the right Shift key, which shares its virtual key with the left one.
const RIGHT_SHIFT_SCAN: u32 = 0x36;

/// What a key message's `lparam` says about the key: its scan code and whether it is an
/// extended key (bit 24), such as the right Ctrl, the keypad's Enter or an arrow key outside
/// the keypad.
pub fn scan_and_extended(lparam: LPARAM) -> (u32, bool) {
    let bits = lparam as usize;
    (((bits >> 16) & 0xff) as u32, bits & (1 << 24) != 0)
}

/// The guest's key code for a key, from its virtual key, scan code and extended flag. `None`
/// for a key the guest has no code for, which then stays with Windows.
pub fn guest_key(vk: VIRTUAL_KEY, scan: u32, extended: bool) -> Option<u32> {
    let code = match vk {
        VK_A..=VK_Z => keycode::A + u32::from(vk - VK_A),
        VK_0..=VK_9 => keycode::NUM_0 + u32::from(vk - VK_0),
        VK_NUMPAD0..=VK_NUMPAD9 => keycode::NUMPAD_0 + u32::from(vk - VK_NUMPAD0),
        VK_F1..=VK_F12 => keycode::F1 + u32::from(vk - VK_F1),
        VK_SHIFT if scan == RIGHT_SHIFT_SCAN => keycode::SHIFT_RIGHT,
        VK_SHIFT | VK_LSHIFT => keycode::SHIFT_LEFT,
        VK_RSHIFT => keycode::SHIFT_RIGHT,
        VK_CONTROL if extended => keycode::CTRL_RIGHT,
        VK_CONTROL | VK_LCONTROL => keycode::CTRL_LEFT,
        VK_RCONTROL => keycode::CTRL_RIGHT,
        VK_MENU if extended => keycode::ALT_RIGHT,
        VK_MENU | VK_LMENU => keycode::ALT_LEFT,
        VK_RMENU => keycode::ALT_RIGHT,
        VK_LWIN => keycode::META_LEFT,
        VK_RWIN => keycode::META_RIGHT,
        VK_RETURN if extended => keycode::NUMPAD_ENTER,
        VK_RETURN => keycode::ENTER,
        VK_BACK => keycode::DEL,
        VK_DELETE => keycode::FORWARD_DEL,
        VK_TAB => keycode::TAB,
        VK_ESCAPE => keycode::ESCAPE,
        VK_SPACE => keycode::SPACE,
        VK_UP => keycode::DPAD_UP,
        VK_DOWN => keycode::DPAD_DOWN,
        VK_LEFT => keycode::DPAD_LEFT,
        VK_RIGHT => keycode::DPAD_RIGHT,
        VK_HOME => keycode::MOVE_HOME,
        VK_END => keycode::MOVE_END,
        VK_PRIOR => keycode::PAGE_UP,
        VK_NEXT => keycode::PAGE_DOWN,
        VK_INSERT => keycode::INSERT,
        // The keypad's 5 with Num Lock off does nothing on the guest either.
        VK_CLEAR => return None,
        VK_CAPITAL => keycode::CAPS_LOCK,
        VK_NUMLOCK => keycode::NUM_LOCK,
        VK_SCROLL => keycode::SCROLL_LOCK,
        VK_SNAPSHOT => keycode::SYSRQ,
        VK_PAUSE | VK_CANCEL => keycode::BREAK,
        VK_APPS => keycode::MENU,
        VK_MULTIPLY => keycode::NUMPAD_MULTIPLY,
        VK_ADD => keycode::NUMPAD_ADD,
        VK_SUBTRACT => keycode::NUMPAD_SUBTRACT,
        VK_DECIMAL => keycode::NUMPAD_DOT,
        VK_DIVIDE => keycode::NUMPAD_DIVIDE,
        VK_OEM_1 => keycode::SEMICOLON,
        VK_OEM_PLUS => keycode::EQUALS,
        VK_OEM_COMMA => keycode::COMMA,
        VK_OEM_MINUS => keycode::MINUS,
        VK_OEM_PERIOD => keycode::PERIOD,
        VK_OEM_2 => keycode::SLASH,
        VK_OEM_3 => keycode::GRAVE,
        VK_OEM_4 => keycode::LEFT_BRACKET,
        VK_OEM_5 => keycode::BACKSLASH,
        VK_OEM_6 => keycode::RIGHT_BRACKET,
        VK_OEM_7 => keycode::APOSTROPHE,
        VK_VOLUME_MUTE => keycode::VOLUME_MUTE,
        VK_VOLUME_DOWN => keycode::VOLUME_DOWN,
        VK_VOLUME_UP => keycode::VOLUME_UP,
        VK_MEDIA_NEXT_TRACK => keycode::MEDIA_NEXT,
        VK_MEDIA_PREV_TRACK => keycode::MEDIA_PREVIOUS,
        VK_MEDIA_STOP => keycode::MEDIA_STOP,
        VK_MEDIA_PLAY_PAUSE => keycode::MEDIA_PLAY_PAUSE,
        VK_BROWSER_BACK => keycode::BACK,
        _ => return None,
    };
    Some(code)
}

/// Whether a character message waiting in the queue says the key before it types text: a
/// dead key's WM_DEADCHAR, or a WM_CHAR of a character that is not a control.
pub fn types_text(message: u32, unit: u16) -> bool {
    match message {
        WM_DEADCHAR => true,
        WM_CHAR => !char::from_u32(u32::from(unit)).is_some_and(char::is_control),
        _ => false,
    }
}

/// Whether the key whose WM_KEYDOWN `hwnd` is handling, with scan code `scan`, types text:
/// TranslateMessage queued its character before the key message was dispatched. A character
/// message carries the scan code of the key that typed it, so a character queued for another
/// key is never taken for this one's.
unsafe fn key_types_text(hwnd: HWND, scan: u32) -> bool {
    let mut next: MSG = std::mem::zeroed();
    PeekMessageW(
        &mut next,
        hwnd,
        WM_CHAR,
        WM_DEADCHAR,
        PM_NOREMOVE | PM_NOYIELD,
    ) != 0
        && scan_and_extended(next.lParam).0 == scan
        && types_text(next.message, next.wParam as u16)
}

/// How a window's keys reach its guest, as [`translate`] needs it.
struct KeysGo {
    /// Whether the guest reports an editor that takes text in the window.
    editor_takes_text: Rc<Cell<bool>>,
    /// Whether the guest types with the keyboard itself.
    by_place: bool,
}

/// The keys that turn an input method on, off or over, which are its own.
fn is_input_methods(vk: VIRTUAL_KEY) -> bool {
    vk == VK_PROCESSKEY || (VK_KANA..=VK_MODECHANGE).contains(&vk) && vk != VK_ESCAPE
}

/// The place of the key a message is for, as evdev numbers it, or `None` for a key that is not
/// the guest's: an input method's, or one that stands for a character no key typed.
pub fn place_of(vk: VIRTUAL_KEY, scan: u32, extended: bool) -> Option<u32> {
    if is_input_methods(vk) || vk == VK_PACKET {
        return None;
    }
    match vk {
        // Both have the scan code 0x45, and Windows sets the flag for Num Lock.
        VK_PAUSE | VK_CANCEL => Some(evdev_key::PAUSE),
        VK_NUMLOCK => Some(evdev_key::NUMLOCK),
        // A program that sends a key may leave its scan code out.
        _ if scan == 0 => {
            // SAFETY: it only looks the key up in the thread's layout.
            let scan = unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC_EX) };
            code_of_scan(scan & 0xff, scan & 0xff00 == 0xe000)
        }
        _ => code_of_scan(scan, extended),
    }
}

/// Whether `message` is the left Ctrl that Windows makes up around AltGr on a layout that has
/// one: the message of the right Alt follows it at once, of the same moment. The guest's own
/// AltGr needs no Ctrl.
unsafe fn is_alt_grs(hwnd: HWND, message: u32, vk: VIRTUAL_KEY, extended: bool) -> bool {
    if vk != VK_CONTROL || extended {
        return false;
    }
    let mut next: MSG = std::mem::zeroed();
    let (first, last) = (WM_KEYDOWN, WM_SYSKEYUP);
    PeekMessageW(&mut next, hwnd, first, last, PM_NOREMOVE | PM_NOYIELD) != 0
        && next.wParam as VIRTUAL_KEY == VK_MENU
        && scan_and_extended(next.lParam).1
        && next.time == GetMessageTime() as u32
        && matches!(next.message, WM_KEYDOWN | WM_SYSKEYDOWN)
            == matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN)
}

/// What the keyboard of this thread types now, key by key, and how a held key repeats.
unsafe fn layout_now() -> SeatLayout {
    let layout = GetKeyboardLayout(0);
    let types = |scan: u32, shift: bool, alt_gr: bool, caps: bool| -> (u32, bool) {
        let vk = MapVirtualKeyExW(scan, MAPVK_VSC_TO_VK_EX, layout);
        if vk == 0 {
            return (0, false);
        }
        let mut state = [0u8; 256];
        for (key, down) in [(VK_SHIFT, shift), (VK_CONTROL, alt_gr), (VK_MENU, alt_gr)] {
            state[usize::from(key)] = if down { 0x80 } else { 0 };
        }
        state[usize::from(VK_CAPITAL)] = u8::from(caps);
        let mut text = [0u16; 8];
        // The flag keeps the thread's dead key as it is.
        const KEEP_STATE: u32 = 1 << 2;
        let units = ToUnicodeEx(
            vk,
            scan,
            state.as_ptr(),
            text.as_mut_ptr(),
            text.len() as i32,
            KEEP_STATE,
            layout,
        );
        let count = units.unsigned_abs().min(text.len() as u32) as usize;
        let mut characters = char::decode_utf16(text[..count].iter().copied());
        // A key that types more than one character has no place in a layout of single ones.
        let (Some(Ok(character)), None) = (characters.next(), characters.next()) else {
            return (0, false);
        };
        if units < 0 {
            return combining_mark(character).map_or((0, false), |mark| (u32::from(mark), true));
        }
        if character.is_control() {
            return (0, false);
        }
        (u32::from(character), false)
    };
    // The keys that type: those of set 1 without a prefix, but for the keypad, whose digits
    // the guest's keyboard knows by Num Lock itself.
    let typing = (2..=0x35).chain([0x39, 0x56, 0x73, 0x7d]);
    let keys = typing
        .filter_map(|scan| {
            layout_key(code_of_scan(scan, false)?, |shift, alt_gr, caps| {
                types(scan, shift, alt_gr, caps)
            })
        })
        .collect();
    // From a quarter of a second in quarters, and from 2.5 to 30 keys a second in 32 steps.
    let (mut delay, mut speed) = (1i32, 31u32);
    SystemParametersInfoW(SPI_GETKEYBOARDDELAY, 0, (&raw mut delay).cast(), 0);
    SystemParametersInfoW(SPI_GETKEYBOARDSPEED, 0, (&raw mut speed).cast(), 0);
    SeatLayout {
        keys,
        repeat_delay_ms: 250 * (delay.clamp(0, 3) as u32 + 1),
        repeat_rate: (25 + speed.min(31) * 275 / 31) / 10,
    }
}

thread_local! {
    /// Whether the guest reports an editor that takes text in each window with key input on
    /// this thread.
    static EDITORS: RefCell<BTreeMap<isize, KeysGo>> = const { RefCell::new(BTreeMap::new()) };
    /// Whether a dead key has begun a character on this thread that no key has completed yet.
    /// Windows keeps the dead key itself for the thread, not for a window.
    static DEAD_KEY: Cell<bool> = const { Cell::new(false) };
}

/// Follows a character message this thread's loop took, before anything handles it: a dead
/// key's begins a character, and the next one completes it.
pub fn follow_character(message: &MSG) {
    match message.message {
        WM_DEADCHAR => DEAD_KEY.with(|dead| dead.set(true)),
        WM_CHAR => DEAD_KEY.with(|dead| dead.set(false)),
        _ => {}
    }
}

/// Makes the character of a key message this thread's loop took, as TranslateMessage does,
/// unless the key goes to the guest as a key event: its character is then never made.
///
/// # Safety
///
/// `message` was just taken from this thread's queue, and is dispatched next.
pub unsafe fn translate(message: &MSG) {
    if message.message == WM_KEYDOWN {
        let vk = message.wParam as VIRTUAL_KEY;
        let editor = EDITORS.with(|editors| {
            let editors = editors.try_borrow().ok()?;
            let go = editors.get(&(message.hwnd as isize))?;
            Some((go.editor_takes_text.get(), go.by_place))
        });
        // A window of another kind (an input method's) translates every key. So does a key
        // the input method composes with, which only TranslateMessage gives it.
        if let (Some((editor_takes_text, by_place)), true) = (editor, vk != VK_PROCESSKEY) {
            let (scan, extended) = scan_and_extended(message.lParam);
            let as_character = if by_place {
                // The guest types it. A key without a place may only have a character.
                place_of(vk, scan, extended).is_none()
            } else {
                makes_character(vk, scan, extended, editor_takes_text)
            };
            if !as_character {
                return;
            }
        }
    }
    TranslateMessage(message);
}

/// Whether the key pressed may make a character, rather than go as a key event alone.
unsafe fn makes_character(
    vk: VIRTUAL_KEY,
    scan: u32,
    extended: bool,
    editor_takes_text: bool,
) -> bool {
    press_makes_character(KeyPress {
        has_key_code: guest_key(vk, scan, extended).is_some(),
        editor_takes_text,
        completes_dead_key: DEAD_KEY.with(Cell::get) && types_character(vk),
    })
}

/// Whether the keyboard layout gives the key a character, with the modifiers held now. Enter,
/// an arrow or Ctrl with a letter does not complete a dead key's character.
unsafe fn types_character(vk: VIRTUAL_KEY) -> bool {
    let held = |vk: VIRTUAL_KEY| GetKeyState(i32::from(vk)) < 0;
    // Ctrl with Alt is AltGr, which types.
    if held(VK_CONTROL) && !held(VK_MENU) {
        return false;
    }
    // The low half is the character without modifiers; a dead key also has the top bit set.
    let unit = MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_CHAR) & 0xffff;
    unit != 0 && types_text(WM_CHAR, unit as u16)
}

/// The locks on now, as the guest's meta state bits.
unsafe fn locks() -> u32 {
    let on = |vk: VIRTUAL_KEY| GetKeyState(i32::from(vk)) & 1 != 0;
    let mut bits = 0;
    if on(VK_CAPITAL) {
        bits |= meta::CAPS_LOCK_ON;
    }
    if on(VK_NUMLOCK) {
        bits |= meta::NUM_LOCK_ON;
    }
    if on(VK_SCROLL) {
        bits |= meta::SCROLL_LOCK_ON;
    }
    bits
}

/// Tells when Alt is pressed and released alone, with no other key, press or modifier in
/// between, as Windows tells it to open a menu bar. A window that fills its monitor brings
/// its hidden title bar out on it. Alt itself still goes to the guest as a key, and Alt with
/// another key (Alt+Space, Alt+F4, Alt+Tab, an app's Alt shortcut) is never taken for it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AltTap {
    /// Whether Alt is down and nothing else has happened since it went down.
    armed: bool,
}

impl AltTap {
    /// Follows one key message for virtual key `vk`: pressed (`down`, `repeat` when the press
    /// is the key's auto-repeat) or released. `others_held` says whether Ctrl, Shift or a
    /// Windows key is held now. Returns true for the release of an Alt pressed alone.
    pub fn key(&mut self, vk: VIRTUAL_KEY, down: bool, repeat: bool, others_held: bool) -> bool {
        if !matches!(vk, VK_MENU | VK_LMENU | VK_RMENU) {
            self.armed = false;
            return false;
        }
        if down {
            // Held down, Alt repeats; only its first press arms it.
            if !repeat {
                self.armed = !others_held;
            }
            return false;
        }
        let tapped = self.armed && !others_held;
        self.armed = false;
        tapped
    }

    /// Something other than a key happened while Alt was down (a press of the pointer, the
    /// keyboard focus going): the release that follows is not Alt alone.
    pub fn interrupt(&mut self) {
        self.armed = false;
    }
}

/// Whether Ctrl, Shift or a Windows key is held now, which makes Alt part of a shortcut.
///
/// # Safety
///
/// Called on a thread that reads keyboard input, as a window procedure is.
pub unsafe fn other_modifiers_held() -> bool {
    [VK_CONTROL, VK_SHIFT, VK_LWIN, VK_RWIN]
        .into_iter()
        .any(|vk| GetKeyState(i32::from(vk)) < 0)
}

/// One task window's key input.
pub struct KeyWindow {
    mapper: RefCell<KeyMapper>,
    events: Sender<InputEvent>,
    /// Whether the guest reports an editor that takes text in the task now. Until it does, a
    /// key that types a character goes as a key event, as a game reads it. Shared with
    /// [`translate`] once the window exists.
    editor_takes_text: Rc<Cell<bool>>,
    /// The keys down in a guest that types with the keyboard itself.
    held: RefCell<HeldKeys>,
}

impl KeyWindow {
    pub fn new(task_id: i32, events: Sender<InputEvent>) -> Self {
        KeyWindow {
            mapper: RefCell::new(KeyMapper::new(task_id)),
            events,
            editor_takes_text: Rc::new(Cell::new(false)),
            held: RefCell::new(HeldKeys::default()),
        }
    }

    /// Tells the guest that types itself the key at `code`.
    unsafe fn send_place(&self, code: u32, down: bool) {
        let on = |vk: VIRTUAL_KEY| GetKeyState(i32::from(vk)) & 1 != 0;
        let _ = self.events.send(InputEvent::Seat(SeatInput::Key {
            task_id: self.mapper.borrow().task_id(),
            code,
            down,
            caps_lock: on(VK_CAPITAL),
            num_lock: on(VK_NUMLOCK),
        }));
    }

    /// The key messages of a window whose guest types with the keyboard itself.
    unsafe fn handle_places(
        &self,
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT> {
        match message {
            WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
                let vk = wparam as VIRTUAL_KEY;
                // Alt+F4 and Alt+Space are the desktop's, as in every other program.
                if matches!(vk, VK_F4 | VK_SPACE) && matches!(message, WM_SYSKEYDOWN | WM_SYSKEYUP)
                {
                    return None;
                }
                let (scan, extended) = scan_and_extended(lparam);
                let code = place_of(vk, scan, extended)?;
                if is_alt_grs(hwnd, message, vk, extended) {
                    return Some(0);
                }
                let down = matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN);
                let mut held = self.held.borrow_mut();
                // Only the release of Print Screen comes: the press goes to whoever takes
                // the picture.
                if code == evdev_key::SYSRQ && !down && held.follow(code, true) {
                    self.send_place(code, true);
                }
                if held.follow(code, down) {
                    self.send_place(code, down);
                }
                Some(0)
            }
            WM_SYSCHAR if wparam != usize::from(b' ') => Some(0),
            WM_SETFOCUS | WM_INPUTLANGCHANGE => {
                let _ = self.events.send(InputEvent::Seat(SeatInput::Layout {
                    task_id: self.mapper.borrow().task_id(),
                    layout: layout_now(),
                }));
                if message == WM_SETFOCUS {
                    // A modifier held as the window gets the keyboard is held for the click or
                    // key that comes next.
                    for (vk, code) in [
                        (VK_LSHIFT, evdev_key::LEFTSHIFT),
                        (VK_RSHIFT, evdev_key::RIGHTSHIFT),
                        (VK_LCONTROL, evdev_key::LEFTCTRL),
                        (VK_RCONTROL, evdev_key::RIGHTCTRL),
                    ] {
                        if GetKeyState(i32::from(vk)) < 0
                            && self.held.borrow_mut().follow(code, true)
                        {
                            self.send_place(code, true);
                        }
                    }
                }
                // The input method and Windows see both too.
                None
            }
            WM_KILLFOCUS => {
                self.release_all();
                None
            }
            _ => None,
        }
    }

    /// The window `hwnd` exists, on its thread: [`translate`] knows its keys from now on.
    pub fn attach(&self, hwnd: HWND) {
        EDITORS.with(|editors| {
            editors.borrow_mut().insert(
                hwnd as isize,
                KeysGo {
                    editor_takes_text: Rc::clone(&self.editor_takes_text),
                    by_place: looks().guest.types_itself,
                },
            )
        });
    }

    /// The window `hwnd` is gone.
    pub fn detach(&self, hwnd: HWND) {
        EDITORS.with(|editors| editors.borrow_mut().remove(&(hwnd as isize)));
    }

    /// Handles a key message, or the loss of the keyboard focus. `None` for any other
    /// message, or one that Windows must also see.
    ///
    /// # Safety
    ///
    /// Called on the window's own thread, from its window procedure.
    pub unsafe fn handle(
        &self,
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT> {
        if looks().guest.types_itself {
            return self.handle_places(hwnd, message, wparam, lparam);
        }
        match message {
            WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
                let vk = wparam as VIRTUAL_KEY;
                if vk == VK_PROCESSKEY {
                    return None;
                }
                // Alt+F4 closes the window, as in every other program; the guest never sees
                // the F4.
                if vk == VK_F4 && matches!(message, WM_SYSKEYDOWN | WM_SYSKEYUP) {
                    return None;
                }
                let (scan, extended) = scan_and_extended(lparam);
                let key_code = guest_key(vk, scan, extended)?;
                // Its character goes as text, which the window's WM_CHAR sends.
                if message == WM_KEYDOWN
                    && makes_character(vk, scan, extended, self.editor_takes_text.get())
                    && key_types_text(hwnd, scan)
                {
                    return Some(0);
                }
                let down = matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN);
                let input = KeyInput {
                    key_code,
                    down,
                    locks: locks(),
                    time_ms: GetMessageTime() as u32,
                };
                let event = match self.mapper.try_borrow_mut() {
                    Ok(mut mapper) => mapper.handle(input),
                    Err(_) => return Some(0),
                };
                if let Some(event) = event {
                    // The sender ends only when the window host stops; input then has
                    // nowhere to go.
                    let _ = self.events.send(InputEvent::Key(event));
                }
                // Handled, so Alt alone or F10 does not open the window's menu, which would
                // take the keys that follow.
                Some(0)
            }
            // Alt with a key the guest took: without a menu to match it, Windows would only
            // beep. Alt+Space still opens the window's menu.
            WM_SYSCHAR if wparam != usize::from(b' ') => Some(0),
            WM_KILLFOCUS => {
                self.release_all();
                None
            }
            _ => None,
        }
    }

    /// The guest described the task's focused editor: whether it takes text decides how a key
    /// that types a character goes from now on.
    pub fn set_editor_takes_text(&self, takes_text: bool) {
        self.editor_takes_text.set(takes_text);
    }

    /// Keys the command line's key command presses in the window (`down`), or releases, while no key map runs on the
    /// window's thread: they go to the app as key events, with the modifiers among them held.
    pub fn press_chord(&self, task_id: i32, key_codes: &[u32], down: bool) {
        // SAFETY: GetTickCount only reads the system's clock.
        let time = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount() };
        for event in chord_events(task_id, key_codes, down, time) {
            let _ = self.events.send(InputEvent::Key(event));
        }
    }

    /// Releases every key still held, as the window loses the keyboard focus.
    pub fn release_all(&self) {
        for code in self.held.borrow_mut().let_go() {
            // SAFETY: it only reads the locks of this thread's keyboard.
            unsafe { self.send_place(code, false) };
        }
        let released = match self.mapper.try_borrow_mut() {
            // SAFETY: GetMessageTime only reads this thread's message state.
            Ok(mut mapper) => mapper.release_all(unsafe { GetMessageTime() } as u32),
            Err(_) => return,
        };
        for event in released {
            let _ = self.events.send(InputEvent::Key(event));
        }
    }
}
