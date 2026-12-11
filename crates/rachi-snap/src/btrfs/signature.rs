//! What a kernel image says about who signed it.
//!
//! The firmware of a machine with Secure Boot starts only what carries a
//! signature of a key it holds. The signing tool's own check exits with
//! success for an unsigned file, so the image is read here: an EFI program
//! lists its signatures in a table, and a signature carries the certificate
//! of its key. Finding the machine's certificate there shows which key the
//! signature names; whether the firmware accepts it is known only at boot.

/// The certificate in a PEM file as the bytes a signature carries of it.
pub(super) fn certificate_bytes(pem: &[u8]) -> Option<Vec<u8>> {
    let text = String::from_utf8_lossy(pem);
    let body: String = text
        .lines()
        .skip_while(|line| !line.starts_with("-----BEGIN CERTIFICATE"))
        .skip(1)
        .take_while(|line| !line.starts_with("-----END"))
        .collect();
    let bytes = decode_base64(body.trim())?;
    (!bytes.is_empty()).then_some(bytes)
}

fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let (mut bits, mut held) = (0_u32, 0_u32);
    for symbol in text.bytes().filter(|symbol| !symbol.is_ascii_whitespace()) {
        let value = match symbol {
            b'A'..=b'Z' => symbol - b'A',
            b'a'..=b'z' => symbol - b'a' + 26,
            b'0'..=b'9' => symbol - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        held = (held << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push(u8::try_from((held >> bits) & 0xff).ok()?);
        }
    }
    Some(bytes)
}

pub(super) fn number_at<const BYTES: usize>(program: &[u8], offset: usize) -> Option<usize> {
    let bytes: [u8; BYTES] = program
        .get(offset..offset.checked_add(BYTES)?)?
        .try_into()
        .ok()?;
    let mut wide = [0_u8; 8];
    wide[..BYTES].copy_from_slice(&bytes);
    usize::try_from(u64::from_le_bytes(wide)).ok()
}

const HEADER_POINTER: usize = 0x3c;
const OPTIONAL_HEADER: usize = 24;
const WIDE_PROGRAM: usize = 0x20b;
const WIDE_DIRECTORIES: usize = 112;
const NARROW_PROGRAM: usize = 0x10b;
const NARROW_DIRECTORIES: usize = 96;
const SECURITY_ENTRY: usize = 4;
const ENTRY_BYTES: usize = 8;

/// The signatures an EFI program carries: its certificate table. Empty for
/// an unsigned program, `None` for a file that is not such a program.
pub(super) fn signature_table(program: &[u8]) -> Option<&[u8]> {
    let header = number_at::<4>(program, HEADER_POINTER)?;
    if program.get(header..header.checked_add(4)?)? != b"PE\0\0" {
        return None;
    }
    let optional = header + OPTIONAL_HEADER;
    let directories = optional
        + match number_at::<2>(program, optional)? {
            WIDE_PROGRAM => WIDE_DIRECTORIES,
            NARROW_PROGRAM => NARROW_DIRECTORIES,
            _ => return None,
        };
    let entry = directories + SECURITY_ENTRY * ENTRY_BYTES;
    let start = number_at::<4>(program, entry)?;
    let length = number_at::<4>(program, entry + 4)?;
    program.get(start..start.checked_add(length)?)
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

/// Whether the program carries any signature at all.
pub(super) fn is_signed(program: &[u8]) -> bool {
    signature_table(program).is_some_and(|table| !table.is_empty())
}

/// Whether the program carries a signature that names `certificate`.
pub(super) fn signed_with(program: &[u8], certificate: &[u8]) -> bool {
    signature_table(program).is_some_and(|table| contains(table, certificate))
}

const MODEL_HEADER: usize = 0x40;
const MODEL_BODY: usize = MODEL_HEADER + OPTIONAL_HEADER + WIDE_DIRECTORIES + 16 * ENTRY_BYTES;
const SECTION_COUNT_AT: usize = 6;
const OPTIONAL_HEADER_SIZE_AT: usize = 20;
pub(super) const SECTION_ENTRY_BYTES: usize = 40;

/// The entry of a section table for the section `name`, whose content is
/// the `length` bytes that begin `offset` bytes into the payload of a
/// [`program`]. A payload that begins with such an entry is a program with
/// that one section.
pub(super) fn section_entry(name: &[u8], offset: usize, length: usize) -> Vec<u8> {
    let mut entry = vec![0_u8; SECTION_ENTRY_BYTES];
    entry[..name.len()].copy_from_slice(name);
    let length = (length as u32).to_le_bytes();
    entry[8..12].copy_from_slice(&length);
    entry[16..20].copy_from_slice(&length);
    entry[20..24].copy_from_slice(&((MODEL_BODY + offset) as u32).to_le_bytes());
    entry
}

/// An EFI program just large enough to be read back: `payload` as its body
/// and one signature per certificate. For the model of a machine.
pub(super) fn program(payload: &[u8], certificates: &[&[u8]]) -> Vec<u8> {
    const HEADER: usize = MODEL_HEADER;
    let directories = HEADER + OPTIONAL_HEADER + WIDE_DIRECTORIES;
    let body = directories + 16 * ENTRY_BYTES;
    let mut bytes = vec![0_u8; body];
    bytes[..2].copy_from_slice(b"MZ");
    bytes[HEADER_POINTER..HEADER_POINTER + 4].copy_from_slice(&(HEADER as u32).to_le_bytes());
    bytes[HEADER..HEADER + 4].copy_from_slice(b"PE\0\0");
    let sections = u16::from(payload.len() >= SECTION_ENTRY_BYTES && payload[0] == b'.');
    let count = HEADER + SECTION_COUNT_AT;
    bytes[count..count + 2].copy_from_slice(&sections.to_le_bytes());
    let table_after = HEADER + OPTIONAL_HEADER_SIZE_AT;
    let optional_bytes = (body - HEADER - OPTIONAL_HEADER) as u16;
    bytes[table_after..table_after + 2].copy_from_slice(&optional_bytes.to_le_bytes());
    let optional = HEADER + OPTIONAL_HEADER;
    bytes[optional..optional + 2].copy_from_slice(&(WIDE_PROGRAM as u16).to_le_bytes());
    bytes.extend_from_slice(payload);
    let start = bytes.len();
    for certificate in certificates {
        bytes.extend_from_slice(b"\0signature:");
        bytes.extend_from_slice(certificate);
    }
    let length = bytes.len() - start;
    let entry = directories + SECURITY_ENTRY * ENTRY_BYTES;
    bytes[entry..entry + 4].copy_from_slice(&(start as u32).to_le_bytes());
    bytes[entry + 4..entry + 8].copy_from_slice(&(length as u32).to_le_bytes());
    bytes
}

/// The body of a program made by [`program`].
pub(super) fn payload(program: &[u8]) -> Option<&[u8]> {
    const HEADER: usize = 0x40;
    let body = HEADER + OPTIONAL_HEADER + WIDE_DIRECTORIES + 16 * ENTRY_BYTES;
    let entry = HEADER + OPTIONAL_HEADER + WIDE_DIRECTORIES + SECURITY_ENTRY * ENTRY_BYTES;
    let start = number_at::<4>(program, entry)?;
    program.get(body..start)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PEM: &[u8] =
        b"-----BEGIN CERTIFICATE-----\nbWFjaGluZS1r\nZXktb25l\n-----END CERTIFICATE-----\n";

    #[test]
    fn a_certificate_is_the_decoded_body_of_its_file() {
        assert_eq!(certificate_bytes(PEM).unwrap(), b"machine-key-one");
        assert_eq!(decode_base64("YQ==").unwrap(), b"a");
        assert_eq!(decode_base64("YWI=").unwrap(), b"ab");
        assert_eq!(certificate_bytes(b"no certificate here"), None);
        assert_eq!(
            certificate_bytes(b"-----BEGIN CERTIFICATE-----\n!!\n-----END CERTIFICATE-----\n"),
            None
        );
    }

    #[test]
    fn a_program_tells_whose_signature_it_carries() {
        let certificate = certificate_bytes(PEM).unwrap();
        let unsigned = program(b"kernel", &[]);
        assert!(!is_signed(&unsigned));
        assert!(!signed_with(&unsigned, &certificate));
        assert_eq!(payload(&unsigned), Some(&b"kernel"[..]));

        let signed = program(b"kernel", &[&certificate]);
        assert!(is_signed(&signed));
        assert!(signed_with(&signed, &certificate));
        assert!(!signed_with(&signed, b"another-key"));
        assert_eq!(payload(&signed), Some(&b"kernel"[..]));
    }

    #[test]
    fn a_certificate_in_the_body_is_not_a_signature() {
        let unsigned = program(b"machine-key-one", &[]);
        assert!(!signed_with(&unsigned, b"machine-key-one"));
    }

    #[test]
    fn a_file_that_is_no_program_carries_nothing() {
        for bytes in [&b""[..], b"plain text", &[0_u8; 64]] {
            assert_eq!(signature_table(bytes), None);
            assert!(!is_signed(bytes));
        }
        let mut cut_short = program(b"kernel", &[b"key"]);
        cut_short.truncate(cut_short.len() - 2);
        assert_eq!(signature_table(&cut_short), None);
    }
}
