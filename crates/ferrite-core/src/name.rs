//! The characters a channel name may hold (CHAN-31, decision 221): letters, digits, space and a few symbols. The
//! two name fonts (`NAME_26`, `NAME_22`) are cut to this set, so every way a name gets in maps to it.

/// The symbols a channel name may hold, besides letters, digits and space (CHAN-31).
pub const NAME_SYMBOLS: &[u8] = b"-./_#+&()'!";

/// What a character outside the set becomes (CHAN-31).
pub const NAME_STAND_IN: u8 = b'-';

/// A byte a channel name may hold (CHAN-31): A-Z, a-z, 0-9, space and [`NAME_SYMBOLS`].
pub fn name_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b' ' || NAME_SYMBOLS.contains(&c)
}

/// One byte of a name into the set: itself, or [`NAME_STAND_IN`] (CHAN-31; a 2-byte UTF-8 letter gives two).
pub fn map_name(c: u8) -> u8 {
    if name_char(c) { c } else { NAME_STAND_IN }
}

/// A CJK character or common CJK punctuation allowed in a UTF-8 channel or zone name.
pub fn cjk_char(c: char) -> bool {
    matches!(
        c,
        '\u{2014}'
            | '\u{3000}'..='\u{303F}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FF01}'..='\u{FF5E}'
    )
}

/// Whether `c` may appear in a channel name: the ASCII name set (CHAN-31) or a CJK character.
pub fn name_unicode(c: char) -> bool {
    (c.is_ascii() && name_char(c as u8)) || cjk_char(c)
}

/// Whether `s` is a valid UTF-8 name for link/terminal input: printable ASCII (`0x20..0x7F`) or CJK characters.
pub fn valid_utf8_name(s: &[u8]) -> bool {
    let Ok(st) = core::str::from_utf8(s) else { return false };
    st.chars().all(|c| (c.is_ascii() && (0x20..0x7F).contains(&(c as u8))) || cjk_char(c))
}

/// Sanitizes `src` into fixed buffer `dst` (zero-padded), returning bytes written.
///
/// ASCII bytes follow [`map_name`]; CJK UTF-8 characters are preserved whole (never split across the end of `dst`);
/// any other UTF-8 character or invalid byte becomes [`NAME_STAND_IN`] per source byte so non-CJK CHAN-31 behaviour
/// is preserved.
pub fn sanitize_name(src: &[u8], dst: &mut [u8]) -> usize {
    dst.fill(0);
    let mut out = 0usize;
    let mut s = src;
    while !s.is_empty() && out < dst.len() {
        match core::str::from_utf8(s) {
            Ok(valid) => {
                for ch in valid.chars() {
                    if !push_name_char(ch, dst, &mut out) {
                        return out;
                    }
                }
                break;
            }
            Err(e) => {
                let ok = e.valid_up_to();
                if ok > 0 {
                    // SAFETY: `ok` is valid UTF-8 per `Utf8Error::valid_up_to`.
                    let valid = unsafe { core::str::from_utf8_unchecked(&s[..ok]) };
                    for ch in valid.chars() {
                        if !push_name_char(ch, dst, &mut out) {
                            return out;
                        }
                    }
                }
                let bad = e.error_len().unwrap_or(s.len() - ok);
                for _ in 0..bad {
                    if out >= dst.len() {
                        return out;
                    }
                    dst[out] = NAME_STAND_IN;
                    out += 1;
                }
                s = &s[ok + bad..];
            }
        }
    }
    out
}

fn push_name_char(ch: char, dst: &mut [u8], out: &mut usize) -> bool {
    if ch.is_ascii() {
        if *out >= dst.len() {
            return false;
        }
        dst[*out] = map_name(ch as u8);
        *out += 1;
        true
    } else if cjk_char(ch) {
        let mut enc = [0u8; 4];
        let b = ch.encode_utf8(&mut enc).as_bytes();
        if *out + b.len() > dst.len() {
            return false;
        }
        dst[*out..*out + b.len()].copy_from_slice(b);
        *out += b.len();
        true
    } else {
        for _ in 0..ch.len_utf8() {
            if *out >= dst.len() {
                return false;
            }
            dst[*out] = NAME_STAND_IN;
            *out += 1;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CHAN-31: the set is A-Z, a-z, 0-9, space and - . / _ # + & ( ) ' !; anything else maps to '-'.
    #[test]
    fn chan_31_name_set() {
        let set: std::vec::Vec<u8> = (0..=255u8).filter(|&c| name_char(c)).collect();
        assert_eq!(set.len(), 26 * 2 + 10 + 1 + 11);
        for c in b"AZaz09 -./_#+&()'!" {
            assert!(name_char(*c) && map_name(*c) == *c);
        }
        for c in b"?*@=:;%\"<>[]$^~|{}\\`,\x00\x7f\xc3\xa9" {
            assert_eq!(map_name(*c), b'-', "{:?}", *c as char);
        }
    }

    #[test]
    fn utf8_cjk_names_sanitize_and_truncate_cleanly() {
        let mut buf = [0u8; 16];
        let n = sanitize_name("北京中继台".as_bytes(), &mut buf);
        assert_eq!(&buf[..n], "北京中继台".as_bytes());
        assert_eq!(n, 15);
        // 6 Hanzi = 18 bytes: truncates cleanly at 5 Hanzi (15 bytes), never splits a char
        let n = sanitize_name("北京中继台六".as_bytes(), &mut buf);
        assert_eq!(&buf[..n], "北京中继台".as_bytes());
        assert_eq!(buf[15], 0);
        // Mixed ASCII + CJK
        let n = sanitize_name("VHF北京1".as_bytes(), &mut buf);
        assert_eq!(&buf[..n], "VHF北京1".as_bytes());
        // Non-CJK Latin-1 keeps CHAN-31 behaviour
        let n = sanitize_name("Caf\u{e9} @ 5*".as_bytes(), &mut buf);
        assert_eq!(&buf[..n], b"Caf-- - 5-");
        assert!(valid_utf8_name("北京中继".as_bytes()));
        assert!(valid_utf8_name(b"Repeater 1"));
        assert!(!valid_utf8_name(b"\xC3bad"));
        assert!(!valid_utf8_name(b"a\x01b"));
    }
}
