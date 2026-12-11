//! Translate key events into the bytes a terminal sends to the program inside it.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

pub fn is_ctrl(key: KeyEvent, c: char) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char(c)
}

/// `app_cursor` is the inner terminal's application-cursor-keys mode.
pub fn encode(key: KeyEvent, app_cursor: bool) -> Vec<u8> {
    let mods = key.modifiers;
    let ctrl = mods.contains(KeyModifiers::CONTROL);
    let alt = mods.contains(KeyModifiers::ALT);
    // xterm modifier parameter: 1 + shift(1) + alt(2) + ctrl(4).
    let param = 1 + mods.contains(KeyModifiers::SHIFT) as u8 + 2 * alt as u8 + 4 * ctrl as u8;

    let mut out = Vec::new();
    match key.code {
        KeyCode::Char(c) => {
            if alt {
                out.push(0x1b);
            }
            match ctrl.then(|| control_byte(c)).flatten() {
                Some(byte) => out.push(byte),
                None => out.extend(c.encode_utf8(&mut [0; 4]).as_bytes()),
            }
        }
        KeyCode::Enter => out.extend(prefixed(alt, b'\r')),
        KeyCode::Tab => out.extend(prefixed(alt, b'\t')),
        KeyCode::BackTab => out.extend(b"\x1b[Z"),
        KeyCode::Esc => out.extend(prefixed(alt, 0x1b)),
        KeyCode::Backspace => out.extend(prefixed(alt, if ctrl { 0x08 } else { 0x7f })),
        KeyCode::Up => out.extend(cursor_key(b'A', param, app_cursor)),
        KeyCode::Down => out.extend(cursor_key(b'B', param, app_cursor)),
        KeyCode::Right => out.extend(cursor_key(b'C', param, app_cursor)),
        KeyCode::Left => out.extend(cursor_key(b'D', param, app_cursor)),
        KeyCode::Home => out.extend(cursor_key(b'H', param, app_cursor)),
        KeyCode::End => out.extend(cursor_key(b'F', param, app_cursor)),
        KeyCode::Insert => out.extend(tilde_key(2, param)),
        KeyCode::Delete => out.extend(tilde_key(3, param)),
        KeyCode::PageUp => out.extend(tilde_key(5, param)),
        KeyCode::PageDown => out.extend(tilde_key(6, param)),
        KeyCode::F(n @ 1..=4) => {
            let letter = b"PQRS"[n as usize - 1];
            if param == 1 {
                out.extend([0x1b, b'O', letter]);
            } else {
                out.extend(format!("\x1b[1;{param}{}", letter as char).bytes());
            }
        }
        KeyCode::F(n @ 5..=12) => {
            let code = [15, 17, 18, 19, 20, 21, 23, 24][n as usize - 5];
            out.extend(tilde_key(code, param));
        }
        _ => {}
    }
    out
}

fn control_byte(c: char) -> Option<u8> {
    match c {
        'a'..='z' => Some(c as u8 - b'a' + 1),
        'A'..='Z' => Some(c as u8 - b'A' + 1),
        ' ' | '@' | '2' => Some(0x00),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' => Some(0x1e),
        '_' | '7' | '/' => Some(0x1f),
        '?' | '8' => Some(0x7f),
        _ => None,
    }
}

fn prefixed(alt: bool, byte: u8) -> Vec<u8> {
    if alt { vec![0x1b, byte] } else { vec![byte] }
}

fn cursor_key(letter: u8, param: u8, app_cursor: bool) -> Vec<u8> {
    if param != 1 {
        format!("\x1b[1;{param}{}", letter as char).into_bytes()
    } else if app_cursor {
        vec![0x1b, b'O', letter]
    } else {
        vec![0x1b, b'[', letter]
    }
}

fn tilde_key(code: u8, param: u8) -> Vec<u8> {
    if param == 1 {
        format!("\x1b[{code}~").into_bytes()
    } else {
        format!("\x1b[{code};{param}~").into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(code: KeyCode, mods: KeyModifiers) -> Vec<u8> {
        encode(KeyEvent::new(code, mods), false)
    }

    #[test]
    fn plain_and_unicode_characters() {
        assert_eq!(enc(KeyCode::Char('a'), KeyModifiers::NONE), b"a");
        assert_eq!(enc(KeyCode::Char('A'), KeyModifiers::SHIFT), b"A");
        assert_eq!(enc(KeyCode::Char('é'), KeyModifiers::NONE), "é".as_bytes());
    }

    #[test]
    fn control_and_alt_chords() {
        assert_eq!(enc(KeyCode::Char('c'), KeyModifiers::CONTROL), [0x03]);
        assert_eq!(enc(KeyCode::Char('4'), KeyModifiers::CONTROL), [0x1c]);
        assert_eq!(enc(KeyCode::Char('b'), KeyModifiers::ALT), b"\x1bb");
        assert_eq!(enc(KeyCode::Backspace, KeyModifiers::NONE), [0x7f]);
        assert_eq!(enc(KeyCode::Enter, KeyModifiers::NONE), b"\r");
    }

    #[test]
    fn cursor_keys_follow_application_mode_and_modifiers() {
        let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(encode(up, false), b"\x1b[A");
        assert_eq!(encode(up, true), b"\x1bOA");
        assert_eq!(enc(KeyCode::Right, KeyModifiers::CONTROL), b"\x1b[1;5C");
        assert_eq!(enc(KeyCode::Delete, KeyModifiers::NONE), b"\x1b[3~");
        assert_eq!(enc(KeyCode::F(5), KeyModifiers::NONE), b"\x1b[15~");
    }
}
