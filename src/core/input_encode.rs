//! Traduce eventos de tecla del protocolo a bytes para el PTY.

use crate::server::protocol::{KeyCode, Mods};

pub fn encode_key(code: KeyCode, mods: Mods) -> Vec<u8> {
    match code {
        KeyCode::Char(c) => {
            if mods.ctrl {
                let lower = c.to_ascii_lowercase();
                let byte = match lower {
                    'a'..='z' => lower as u8 - b'a' + 1,
                    '@' | ' ' => 0,
                    '[' => 27,
                    '\\' => 28,
                    ']' => 29,
                    '^' => 30,
                    '_' => 31,
                    '?' => 127,
                    _ => return utf8(c, mods.alt),
                };
                let mut out = Vec::new();
                if mods.alt {
                    out.push(0x1b);
                }
                out.push(byte);
                out
            } else {
                utf8(c, mods.alt)
            }
        }
        KeyCode::Enter => {
            if mods.ctrl {
                b"\n".to_vec()
            } else {
                b"\r".to_vec()
            }
        }
        KeyCode::Tab => {
            if mods.shift {
                b"\x1b[Z".to_vec()
            } else {
                b"\t".to_vec()
            }
        }
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Backspace => vec![0x7f],
        KeyCode::Esc => vec![0x1b],
        KeyCode::Delete => csi("3~", mods),
        KeyCode::Insert => csi("2~", mods),
        KeyCode::Up => csi("A", mods),
        KeyCode::Down => csi("B", mods),
        KeyCode::Right => csi("C", mods),
        KeyCode::Left => csi("D", mods),
        KeyCode::Home => csi("H", mods),
        KeyCode::End => csi("F", mods),
        KeyCode::PageUp => csi("5~", mods),
        KeyCode::PageDown => csi("6~", mods),
        KeyCode::F(n) => function_key(n),
    }
}

fn utf8(c: char, alt: bool) -> Vec<u8> {
    let mut buf = [0u8; 4];
    let s = c.encode_utf8(&mut buf).as_bytes();
    if alt {
        let mut out = vec![0x1b];
        out.extend_from_slice(s);
        out
    } else {
        s.to_vec()
    }
}

fn csi(final_part: &str, mods: Mods) -> Vec<u8> {
    // Modificadores xterm: 1 + shift(1) + alt(2) + ctrl(4).
    let m = 1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(mods.ctrl);
    if m == 1 {
        return format!("\x1b[{final_part}").into_bytes();
    }
    if let Some(num) = final_part.strip_suffix('~') {
        format!("\x1b[{num};{m}~").into_bytes()
    } else {
        format!("\x1b[1;{m}{final_part}").into_bytes()
    }
}

fn function_key(n: u8) -> Vec<u8> {
    match n {
        1 => b"\x1bOP".to_vec(),
        2 => b"\x1bOQ".to_vec(),
        3 => b"\x1bOR".to_vec(),
        4 => b"\x1bOS".to_vec(),
        5 => b"\x1b[15~".to_vec(),
        6 => b"\x1b[17~".to_vec(),
        7 => b"\x1b[18~".to_vec(),
        8 => b"\x1b[19~".to_vec(),
        9 => b"\x1b[20~".to_vec(),
        10 => b"\x1b[21~".to_vec(),
        11 => b"\x1b[23~".to_vec(),
        12 => b"\x1b[24~".to_vec(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(code: KeyCode) -> Vec<u8> {
        encode_key(code, Mods::default())
    }

    #[test]
    fn ctrl_letters() {
        let ctrl = Mods {
            ctrl: true,
            ..Default::default()
        };
        assert_eq!(encode_key(KeyCode::Char('c'), ctrl), vec![0x03]);
        assert_eq!(encode_key(KeyCode::Char('d'), ctrl), vec![0x04]);
        assert_eq!(encode_key(KeyCode::Char('z'), ctrl), vec![0x1a]);
    }

    #[test]
    fn arrows_and_enter() {
        assert_eq!(plain(KeyCode::Enter), b"\r".to_vec());
        assert_eq!(plain(KeyCode::Up), b"\x1b[A".to_vec());
        assert_eq!(plain(KeyCode::Left), b"\x1b[D".to_vec());
    }

    #[test]
    fn utf8_passthrough() {
        assert_eq!(plain(KeyCode::Char('ñ')), "ñ".as_bytes().to_vec());
    }

    #[test]
    fn backspace_is_del() {
        assert_eq!(plain(KeyCode::Backspace), vec![0x7f]);
    }
}
