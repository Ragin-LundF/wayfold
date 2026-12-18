//! Translates key presses and mouse input (without depending on GPUI) to the bytes an
//! xterm-compatible terminal sends.

#[derive(Clone, Copy, Debug, Default)]
pub struct KeyMods {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    /// Cmd on macOS: never terminal input, left to the app's bindings.
    pub platform: bool,
}

/// `key` is the key name (`"enter"`, `"a"`), `key_char` the typed text if any.
/// `app_cursor` is the terminal's DECCKM mode. `None`: not terminal input.
///
/// Editing keys follow macOS terminals: ⌥←/→ jump a word, ⌥⌫ deletes one, ⌘←/→ go to the line's
/// start and end, ⌘⌫ sends ^U, as iTerm does. Other modified cursor keys use xterm's `CSI 1;m` form.
/// F4 never gets here: the app binds it to Toggle Terminal (a product choice), so programs do not see it.
pub fn encode_key(key: &str, key_char: Option<&str>, mods: KeyMods, app_cursor: bool) -> Option<Vec<u8>> {
    if mods.platform {
        let bytes: &[u8] = match key {
            "left" => b"\x01",
            "right" => b"\x05",
            "backspace" => b"\x15",
            _ => return None,
        };
        return Some(bytes.to_vec());
    }
    let alt_only = mods.alt && !mods.control && !mods.shift;
    // xterm's modifier parameter: 1 + Shift + 2·Alt + 4·Ctrl; 1 means none.
    let modifier = 1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(mods.control);
    let cursor = |code: u8| -> Vec<u8> {
        match modifier {
            1 if app_cursor => vec![0x1b, b'O', code],
            1 => vec![0x1b, b'[', code],
            m => format!("\x1b[1;{m}{}", code as char).into_bytes(),
        }
    };
    let function = |code: u8| -> Vec<u8> { if modifier == 1 { vec![0x1b, b'O', code] } else { cursor(code) } };
    let tilde = |n: u8| -> Vec<u8> { if modifier == 1 { format!("\x1b[{n}~") } else { format!("\x1b[{n};{modifier}~") }.into_bytes() };
    let bytes = match key {
        "left" if alt_only => b"\x1bb".to_vec(),
        "right" if alt_only => b"\x1bf".to_vec(),
        "backspace" if alt_only => b"\x1b\x7f".to_vec(),
        "delete" if alt_only => b"\x1bd".to_vec(),
        "enter" => vec![b'\r'],
        "tab" if mods.shift => b"\x1b[Z".to_vec(),
        "tab" => vec![b'\t'],
        "backspace" => vec![0x7f],
        "escape" => vec![0x1b],
        "up" => cursor(b'A'),
        "down" => cursor(b'B'),
        "right" => cursor(b'C'),
        "left" => cursor(b'D'),
        "home" => cursor(b'H'),
        "end" => cursor(b'F'),
        "f1" => function(b'P'),
        "f2" => function(b'Q'),
        "f3" => function(b'R'),
        "f4" => function(b'S'),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "delete" => tilde(3),
        "f5" => tilde(15),
        "f6" => tilde(17),
        "f7" => tilde(18),
        "f8" => tilde(19),
        "f9" => tilde(20),
        "f10" => tilde(21),
        "f11" => tilde(23),
        "f12" => tilde(24),
        "space" if mods.control => vec![0],
        _ if mods.control => return control_byte(key).map(|byte| vec![byte]),
        _ => {
            return key_char.filter(|text| !text.is_empty()).map(|text| text.as_bytes().to_vec());
        }
    };
    Some(bytes)
}

/// Which mouse events the program asked for (DECSET 1000/1002/1003), strongest wins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MouseTracking {
    #[default]
    Off,
    Click,
    Drag,
    Motion,
}

/// The terminal's mouse modes, as the program set them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MouseMode {
    pub tracking: MouseTracking,
    /// SGR reports (DECSET 1006); otherwise the legacy X10 bytes.
    pub sgr: bool,
    /// On the alternate screen without tracking the wheel sends arrow keys (DECSET 1007).
    pub alternate_scroll: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerButton {
    Left,
    Middle,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseInput {
    Press(PointerButton),
    Release(PointerButton),
    /// The pointer moved to another cell, with the button held if any.
    Move(Option<PointerButton>),
    WheelUp,
    WheelDown,
}

/// The xterm mouse report for `input` at a 0-based screen cell, `None` when the mode does not
/// report it or X10 cannot encode the cell (beyond column or row 223).
pub fn encode_mouse(input: MouseInput, row: usize, col: usize, mods: KeyMods, mode: MouseMode) -> Option<Vec<u8>> {
    let wanted = match input {
        MouseInput::Move(None) => mode.tracking == MouseTracking::Motion,
        MouseInput::Move(Some(_)) => matches!(mode.tracking, MouseTracking::Drag | MouseTracking::Motion),
        _ => mode.tracking != MouseTracking::Off,
    };
    if !wanted {
        return None;
    }
    let button_code = |button: PointerButton| match button {
        PointerButton::Left => 0,
        PointerButton::Middle => 1,
        PointerButton::Right => 2,
    };
    let code: u8 = match input {
        MouseInput::Press(button) => button_code(button),
        // X10 has no button for a release; SGR keeps it and marks the release with `m`.
        MouseInput::Release(button) if mode.sgr => button_code(button),
        MouseInput::Release(_) => 3,
        MouseInput::Move(button) => 32 + button.map_or(3, button_code),
        MouseInput::WheelUp => 64,
        MouseInput::WheelDown => 65,
    };
    let code = code + 4 * u8::from(mods.shift) + 8 * u8::from(mods.alt) + 16 * u8::from(mods.control);
    let (col, row) = (col + 1, row + 1);
    if mode.sgr {
        let end = if matches!(input, MouseInput::Release(_)) { 'm' } else { 'M' };
        return Some(format!("\x1b[<{code};{col};{row}{end}").into_bytes());
    }
    let position = |n: usize| u8::try_from(n + 32).ok();
    Some(vec![0x1b, b'[', b'M', 32 + code, position(col)?, position(row)?])
}

fn control_byte(key: &str) -> Option<u8> {
    let [byte] = key.as_bytes() else { return None };
    match byte.to_ascii_lowercase() {
        letter @ b'a'..=b'z' => Some(letter - b'a' + 1),
        b'@' | b'2' => Some(0),
        b'[' => Some(0x1b),
        b'\\' => Some(0x1c),
        b']' => Some(0x1d),
        b'^' | b'6' => Some(0x1e),
        b'_' | b'-' => Some(0x1f),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(key: &str, key_char: Option<&str>) -> Option<Vec<u8>> {
        encode_key(key, key_char, KeyMods::default(), false)
    }

    #[test]
    fn printable_named_and_control_keys() {
        assert_eq!(plain("a", Some("A")), Some(b"A".to_vec()));
        assert_eq!(plain("space", Some(" ")), Some(b" ".to_vec()));
        assert_eq!(plain("enter", Some("\n")), Some(b"\r".to_vec()));
        assert_eq!(plain("backspace", None), Some(vec![0x7f]));
        assert_eq!(plain("up", None), Some(b"\x1b[A".to_vec()));
        assert_eq!(encode_key("up", None, KeyMods::default(), true), Some(b"\x1bOA".to_vec()));
        let ctrl = KeyMods { control: true, ..KeyMods::default() };
        assert_eq!(encode_key("c", None, ctrl, false), Some(vec![0x03]));
        assert_eq!(encode_key("[", None, ctrl, false), Some(vec![0x1b]));
        assert_eq!(plain("f1", None), Some(b"\x1bOP".to_vec()), "F1-F4 are SS3, never DECCKM-dependent CSI");
        assert_eq!(plain("f5", None), Some(b"\x1b[15~".to_vec()));
        assert_eq!(plain("f12", None), Some(b"\x1b[24~".to_vec()));
        assert_eq!(plain("f13", None), None);
    }

    #[test]
    fn mac_editing_keys_move_and_delete_by_word_and_line() {
        let alt = KeyMods { alt: true, ..KeyMods::default() };
        assert_eq!(encode_key("left", None, alt, false), Some(b"\x1bb".to_vec()));
        assert_eq!(encode_key("right", None, alt, true), Some(b"\x1bf".to_vec()), "also in app cursor mode");
        assert_eq!(encode_key("backspace", None, alt, false), Some(b"\x1b\x7f".to_vec()));
        assert_eq!(encode_key("l", Some("@"), alt, false), Some(b"@".to_vec()), "Option still types the layout's characters");
        let cmd = KeyMods { platform: true, ..KeyMods::default() };
        assert_eq!(encode_key("left", None, cmd, false), Some(vec![0x01]));
        assert_eq!(encode_key("right", None, cmd, false), Some(vec![0x05]));
        assert_eq!(encode_key("backspace", None, cmd, false), Some(vec![0x15]));
    }

    #[test]
    fn other_modified_cursor_keys_use_the_xterm_parameter() {
        let ctrl = KeyMods { control: true, ..KeyMods::default() };
        let shift = KeyMods { shift: true, ..KeyMods::default() };
        assert_eq!(encode_key("right", None, ctrl, false), Some(b"\x1b[1;5C".to_vec()));
        assert_eq!(encode_key("left", None, shift, true), Some(b"\x1b[1;2D".to_vec()));
        assert_eq!(encode_key("up", None, KeyMods { alt: true, ..KeyMods::default() }, false), Some(b"\x1b[1;3A".to_vec()));
        assert_eq!(encode_key("delete", None, ctrl, false), Some(b"\x1b[3;5~".to_vec()));
    }

    #[test]
    fn command_keys_are_left_to_the_app() {
        let cmd = KeyMods { platform: true, ..KeyMods::default() };
        assert_eq!(encode_key("v", Some("v"), cmd, false), None);
    }

    const SGR_CLICKS: MouseMode = MouseMode { tracking: MouseTracking::Click, sgr: true, alternate_scroll: false };

    #[test]
    fn sgr_reports_press_release_wheel_and_modifiers_one_based() {
        let none = KeyMods::default();
        let report = |input, mods| encode_mouse(input, 4, 9, mods, SGR_CLICKS);
        assert_eq!(report(MouseInput::Press(PointerButton::Left), none), Some(b"\x1b[<0;10;5M".to_vec()));
        assert_eq!(report(MouseInput::Release(PointerButton::Right), none), Some(b"\x1b[<2;10;5m".to_vec()));
        assert_eq!(report(MouseInput::WheelUp, none), Some(b"\x1b[<64;10;5M".to_vec()));
        assert_eq!(report(MouseInput::WheelDown, none), Some(b"\x1b[<65;10;5M".to_vec()));
        let all = KeyMods { shift: true, alt: true, control: true, platform: false };
        assert_eq!(report(MouseInput::Press(PointerButton::Middle), all), Some(b"\x1b[<29;10;5M".to_vec()));
    }

    #[test]
    fn moves_are_reported_only_in_the_modes_that_ask_for_them() {
        let none = KeyMods::default();
        let held = MouseInput::Move(Some(PointerButton::Left));
        let hover = MouseInput::Move(None);
        let mode = |tracking| MouseMode { tracking, ..SGR_CLICKS };
        assert_eq!(encode_mouse(held, 0, 0, none, mode(MouseTracking::Click)), None);
        assert_eq!(encode_mouse(held, 0, 0, none, mode(MouseTracking::Drag)), Some(b"\x1b[<32;1;1M".to_vec()));
        assert_eq!(encode_mouse(hover, 0, 0, none, mode(MouseTracking::Drag)), None);
        assert_eq!(encode_mouse(hover, 0, 0, none, mode(MouseTracking::Motion)), Some(b"\x1b[<35;1;1M".to_vec()));
        let press = MouseInput::Press(PointerButton::Left);
        assert_eq!(encode_mouse(press, 0, 0, none, MouseMode::default()), None, "no tracking, no report");
    }

    #[test]
    fn x10_reports_offset_bytes_a_generic_release_and_stop_past_column_223() {
        let none = KeyMods::default();
        let x10 = MouseMode { sgr: false, ..SGR_CLICKS };
        assert_eq!(encode_mouse(MouseInput::Press(PointerButton::Left), 4, 9, none, x10), Some(vec![0x1b, b'[', b'M', 32, 42, 37]));
        assert_eq!(encode_mouse(MouseInput::Release(PointerButton::Right), 0, 0, none, x10), Some(vec![0x1b, b'[', b'M', 35, 33, 33]));
        assert_eq!(encode_mouse(MouseInput::Press(PointerButton::Left), 0, 222, none, x10), Some(vec![0x1b, b'[', b'M', 32, 255, 33]));
        assert_eq!(encode_mouse(MouseInput::Press(PointerButton::Left), 0, 223, none, x10), None);
    }
}
