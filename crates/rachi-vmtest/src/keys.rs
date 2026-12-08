//! Keys by name, and what they are called by each hypervisor.
//!
//! Names are QEMU's key codes (`meta_l`, `ret`, `a`), since they are plain
//! words; the other side of the table is keyboard scancode set 1.

use crate::error::{Result, VmError};

const SCANCODES: &[(&str, &[u8])] = &[
    ("esc", &[0x01]),
    ("1", &[0x02]),
    ("2", &[0x03]),
    ("3", &[0x04]),
    ("4", &[0x05]),
    ("5", &[0x06]),
    ("6", &[0x07]),
    ("7", &[0x08]),
    ("8", &[0x09]),
    ("9", &[0x0a]),
    ("0", &[0x0b]),
    ("minus", &[0x0c]),
    ("equal", &[0x0d]),
    ("tab", &[0x0f]),
    ("q", &[0x10]),
    ("w", &[0x11]),
    ("e", &[0x12]),
    ("r", &[0x13]),
    ("t", &[0x14]),
    ("y", &[0x15]),
    ("u", &[0x16]),
    ("i", &[0x17]),
    ("o", &[0x18]),
    ("p", &[0x19]),
    ("ret", &[0x1c]),
    ("ctrl", &[0x1d]),
    ("a", &[0x1e]),
    ("s", &[0x1f]),
    ("d", &[0x20]),
    ("f", &[0x21]),
    ("g", &[0x22]),
    ("h", &[0x23]),
    ("j", &[0x24]),
    ("k", &[0x25]),
    ("l", &[0x26]),
    ("semicolon", &[0x27]),
    ("shift", &[0x2a]),
    ("z", &[0x2c]),
    ("x", &[0x2d]),
    ("c", &[0x2e]),
    ("v", &[0x2f]),
    ("b", &[0x30]),
    ("n", &[0x31]),
    ("m", &[0x32]),
    ("comma", &[0x33]),
    ("dot", &[0x34]),
    ("slash", &[0x35]),
    ("alt", &[0x38]),
    ("spc", &[0x39]),
    ("meta_l", &[0xe0, 0x5b]),
];

fn unknown(key: &str) -> VmError {
    VmError::Unsupported(format!("the key `{key}` is not in the key table"))
}

/// The scancodes of pressing the keys together and releasing them in
/// reverse, as hexadecimal bytes.
pub fn scancodes(keys: &[&str]) -> Result<Vec<String>> {
    let mut codes = Vec::new();
    let mut found = Vec::new();
    for key in keys {
        let (_, code) = SCANCODES
            .iter()
            .find(|(name, _)| name == key)
            .ok_or_else(|| unknown(key))?;
        found.push(*code);
        codes.extend(code.iter().map(|byte| format!("{byte:02x}")));
    }
    for code in found.iter().rev() {
        let (last, prefix) = code.split_last().expect("no key has an empty code");
        codes.extend(prefix.iter().map(|byte| format!("{byte:02x}")));
        codes.push(format!("{:02x}", last | 0x80));
    }
    Ok(codes)
}

/// The keys to press, together, to type one character on a US layout.
pub fn for_character(character: char) -> Result<Vec<&'static str>> {
    let shifted = |key: &'static str| vec!["shift", key];
    let name = |wanted: &str| {
        SCANCODES
            .iter()
            .map(|(name, _)| *name)
            .find(|name| *name == wanted)
    };
    let lower = character.to_ascii_lowercase().to_string();
    match character {
        'a'..='z' | '0'..='9' => name(&lower).map(|key| vec![key]),
        'A'..='Z' => name(&lower).map(shifted),
        ' ' => Some(vec!["spc"]),
        '-' => Some(vec!["minus"]),
        '_' => Some(shifted("minus")),
        '=' => Some(vec!["equal"]),
        '/' => Some(vec!["slash"]),
        '.' => Some(vec!["dot"]),
        ',' => Some(vec!["comma"]),
        ';' => Some(vec!["semicolon"]),
        ':' => Some(shifted("semicolon")),
        _ => None,
    }
    .ok_or_else(|| VmError::Unsupported(format!("the character `{character}` cannot be typed")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shortcut_is_pressed_in_order_and_released_in_reverse() {
        assert_eq!(
            scancodes(&["meta_l", "t"]).unwrap(),
            ["e0", "5b", "14", "94", "e0", "db"]
        );
        assert_eq!(scancodes(&["ret"]).unwrap(), ["1c", "9c"]);
        assert!(scancodes(&["hyper"]).is_err());
    }

    #[test]
    fn characters_map_to_keys_of_a_us_layout() {
        assert_eq!(for_character('a').unwrap(), ["a"]);
        assert_eq!(for_character('A').unwrap(), ["shift", "a"]);
        assert_eq!(for_character('-').unwrap(), ["minus"]);
        assert_eq!(for_character(':').unwrap(), ["shift", "semicolon"]);
        assert!(for_character('é').is_err());
    }
}
