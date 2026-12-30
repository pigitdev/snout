//! What a key sends to a program, as xterm sends it.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// The bytes for `key`, or none for a key that sends nothing. `application`
/// is whether the program asked for application cursor keys.
pub(crate) fn encode(key: KeyEvent, application: bool) -> Vec<u8> {
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    // Keys with a sequence carry their modifiers in it.
    let held = 1
        + u8::from(key.modifiers.contains(KeyModifiers::SHIFT))
        + 2 * u8::from(alt)
        + 4 * u8::from(control);
    let letter = |letter: char, application: bool| {
        if held > 1 {
            format!("\x1b[1;{held}{letter}").into_bytes()
        } else if application {
            format!("\x1bO{letter}").into_bytes()
        } else {
            format!("\x1b[{letter}").into_bytes()
        }
    };
    let number = |number: u8| {
        if held > 1 {
            format!("\x1b[{number};{held}~").into_bytes()
        } else {
            format!("\x1b[{number}~").into_bytes()
        }
    };
    let plain = match key.code {
        KeyCode::Up => return letter('A', application),
        KeyCode::Down => return letter('B', application),
        KeyCode::Right => return letter('C', application),
        KeyCode::Left => return letter('D', application),
        KeyCode::Home => return letter('H', application),
        KeyCode::End => return letter('F', application),
        KeyCode::Insert => return number(2),
        KeyCode::Delete => return number(3),
        KeyCode::PageUp => return number(5),
        KeyCode::PageDown => return number(6),
        KeyCode::BackTab => return b"\x1b[Z".to_vec(),
        KeyCode::F(key) => {
            return match key {
                1 => letter('P', true),
                2 => letter('Q', true),
                3 => letter('R', true),
                4 => letter('S', true),
                5 => number(15),
                6..=10 => number(key + 11),
                11 | 12 => number(key + 12),
                _ => Vec::new(),
            };
        }
        KeyCode::Enter => vec![b'\r'],
        KeyCode::Tab => vec![b'\t'],
        KeyCode::Esc => vec![0x1b],
        KeyCode::Backspace => vec![if control { 0x08 } else { 0x7f }],
        KeyCode::Char(char) => match control.then(|| control_byte(char)).flatten() {
            Some(byte) => vec![byte],
            None => char.to_string().into_bytes(),
        },
        _ => return Vec::new(),
    };
    if alt {
        [vec![0x1b], plain].concat()
    } else {
        plain
    }
}

/// The control character Ctrl makes of `char`.
fn control_byte(char: char) -> Option<u8> {
    Some(match char.to_ascii_lowercase() {
        letter @ 'a'..='z' => letter as u8 & 0x1f,
        ' ' | '@' | '2' => 0x00,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '/' | '7' => 0x1f,
        '?' | '8' => 0x7f,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_send_what_xterm_sends() {
        let none = KeyModifiers::NONE;
        let control = KeyModifiers::CONTROL;
        for (code, modifiers, application, bytes) in [
            (KeyCode::Char('é'), none, false, "é"),
            (KeyCode::Char('c'), control, false, "\x03"),
            (KeyCode::Char('C'), control, false, "\x03"),
            (KeyCode::Char('b'), KeyModifiers::ALT, false, "\x1bb"),
            (KeyCode::Enter, none, false, "\r"),
            (KeyCode::Esc, none, false, "\x1b"),
            (KeyCode::Backspace, none, false, "\x7f"),
            (KeyCode::BackTab, KeyModifiers::SHIFT, false, "\x1b[Z"),
            (KeyCode::Up, none, false, "\x1b[A"),
            (KeyCode::Up, none, true, "\x1bOA"),
            (KeyCode::Right, control, true, "\x1b[1;5C"),
            (KeyCode::Delete, none, false, "\x1b[3~"),
            (KeyCode::F(1), none, false, "\x1bOP"),
            (KeyCode::F(5), none, false, "\x1b[15~"),
            (KeyCode::F(10), none, false, "\x1b[21~"),
            (KeyCode::F(12), none, false, "\x1b[24~"),
            (KeyCode::CapsLock, none, false, ""),
        ] {
            assert_eq!(
                encode(KeyEvent::new(code, modifiers), application),
                bytes.as_bytes(),
                "{code:?} {modifiers:?}"
            );
        }
    }
}
