//! Official UPD-35 runtime language pack loader (`FLNG` in `layout::LANGUAGES`, 192 KB at `0x210000`).
//!
//! One single MCU firmware ships built-in English; an optional language pack installed into `LANGUAGES` provides:
//! 1. Language metadata (`code`, native UTF-8 `name`, e.g. `"zh-CN"` / `"简体中文"`).
//! 2. Section 1: translated `FTXT` (`txt!()` / `txtc!()`) table indexed by `Txt(u16)`.
//! 3. Section 2: sorted FNV-1a 32-bit hash table of short UI strings (menu/setting names, choices, headings, hints).
//! 4. Section 3 (optional): extra 18x18 2-bit AA proportional `CJKF` v4 glyphs for that language's script.
//!
//! Body layout (little-endian, after the standard 32-byte `part::HEADER` with magic `FLNG`):
//! ```text
//!  0..4   "FLG1"
//!  4..12  code [8] (NUL-padded ASCII, e.g. "zh-CN")
//! 12..36  name [24] (NUL-padded UTF-8 native display name)
//! 36..38  txt_count (u16)
//! 38..40  ui_count (u16)
//! 40..44  ui_table_off (u32): offset from body start to sorted [(hash: u32, off_len: u32); ui_count]
//! 44..48  glyph_off (u32): offset from body start to optional CJKF v4 mini-table (0 if none)
//! 48..    Section 1 index: [u32; txt_count] (same encoding as text-en.bin: off | len << 24)
//! ```

use crate::cjk::{GLYPH_BYTES, GLYPH_PX};
use crate::text::Buf;
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};
use ferrite_core::part;

/// Header size of the `FLG1` language pack body.
pub const HEADER: usize = 48;

/// Whether the user has enabled the installed language pack (`false` = English, `true` = installed pack).
static ENABLED: AtomicBool = AtomicBool::new(false);

/// Enables or disables using the installed language pack (`false` forces built-in English).
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Relaxed);
}

/// Whether the user preference enables the language pack.
pub fn enabled() -> bool {
    ENABLED.load(Relaxed)
}

/// Whether a valid `FLNG` pack is mounted in `LANGUAGES` for this build.
pub fn installed() -> bool {
    part::lang_ok()
}

/// Whether runtime UI translation is currently active (installed AND enabled by user).
#[inline(always)]
pub fn active() -> bool {
    ENABLED.load(Relaxed) && part::lang_ok()
}

#[derive(Clone, Copy)]
struct Meta {
    txt_count: u16,
    ui_count: u16,
    ui_table_off: u32,
    glyph_off: u32,
}

fn meta() -> Option<Meta> {
    if !part::lang_ok() {
        return None;
    }
    let mut h = [0u8; HEADER];
    if !part::read_lang_body(0, &mut h) || &h[0..4] != b"FLG1" {
        return None;
    }
    Some(Meta {
        txt_count: u16::from_le_bytes([h[36], h[37]]),
        ui_count: u16::from_le_bytes([h[38], h[39]]),
        ui_table_off: u32::from_le_bytes([h[40], h[41], h[42], h[43]]),
        glyph_off: u32::from_le_bytes([h[44], h[45], h[46], h[47]]),
    })
}

/// Native UTF-8 display name of the installed language pack (e.g. `"简体中文"`, `"日本語"`, `"Deutsch"`).
pub fn pack_name() -> Option<Buf<24>> {
    if !part::lang_ok() {
        return None;
    }
    let mut h = [0u8; HEADER];
    if !part::read_lang_body(0, &mut h) || &h[0..4] != b"FLG1" {
        return None;
    }
    let raw = &h[12..36];
    let n = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    if n == 0 || ferrite_core::strtab::utf8(&raw[..n]).is_none() {
        return None;
    }
    let mut b = Buf::<24>::new();
    b.set(&raw[..n]);
    Some(b)
}

/// FNV-1a 32-bit hash used for Section 2 UI label lookup.
#[inline]
pub const fn fnv1a_32(s: &[u8]) -> u32 {
    let mut h: u32 = 0x811C_9DC5;
    let mut i = 0;
    while i < s.len() {
        h ^= s[i] as u32;
        h = h.wrapping_mul(0x0100_0193);
        i += 1;
    }
    h
}

/// Section 1: reads translated `txt!()` text `id` into `out`, returning its length (0 if inactive/missing).
#[inline(never)]
pub fn load_txt(id: u16, out: &mut [u8; 255]) -> usize {
    if !active() {
        return 0;
    }
    let Some(m) = meta() else { return 0 };
    if id >= m.txt_count {
        return 0;
    }
    let mut e = [0u8; 4];
    if !part::read_lang_body(HEADER as u32 + 4 * id as u32, &mut e) {
        return 0;
    }
    let v = u32::from_le_bytes(e);
    let n = (v >> 24) as usize;
    if n == 0 {
        return 0;
    }
    if part::read_lang_body(v & 0xFF_FFFF, &mut out[..n]) && ferrite_core::strtab::utf8(&out[..n]).is_some() {
        n
    } else {
        0
    }
}

/// Looks up `s` in Section 2's sorted `(hash: u32, off_len: u32)` table.
#[inline(never)]
fn find_ui(s: &[u8]) -> Option<u32> {
    if !active() || s.is_empty() || s.len() > 64 {
        return None;
    }
    // Fast skip: only pure ASCII strings containing at least one letter can be English UI labels.
    let mut has_alpha = false;
    for &b in s {
        if !(0x20..0x7F).contains(&b) {
            return None;
        }
        if b.is_ascii_alphabetic() {
            has_alpha = true;
        }
    }
    if !has_alpha {
        return None;
    }
    let m = meta()?;
    if m.ui_count == 0 {
        return None;
    }
    let key = fnv1a_32(s);
    let (mut lo, mut hi) = (0u32, m.ui_count as u32);
    while hi - lo > 8 {
        let mid = lo + (hi - lo) / 2;
        let mut e = [0u8; 8];
        if !part::read_lang_body(m.ui_table_off + mid * 8, &mut e) {
            return None;
        }
        let h = u32::from_le_bytes([e[0], e[1], e[2], e[3]]);
        if h == key {
            return Some(u32::from_le_bytes([e[4], e[5], e[6], e[7]]));
        } else if h < key {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let n = (hi - lo) as usize;
    if n == 0 {
        return None;
    }
    let mut buf = [0u8; 64];
    if !part::read_lang_body(m.ui_table_off + lo * 8, &mut buf[..n * 8]) {
        return None;
    }
    let (mut a, mut b) = (0usize, n);
    while a < b {
        let mid = a + (b - a) / 2;
        let h = u32::from_le_bytes([buf[mid * 8], buf[mid * 8 + 1], buf[mid * 8 + 2], buf[mid * 8 + 3]]);
        if h == key {
            return Some(u32::from_le_bytes([buf[mid * 8 + 4], buf[mid * 8 + 5], buf[mid * 8 + 6], buf[mid * 8 + 7]]));
        } else if h < key {
            a = mid + 1;
        } else {
            b = mid;
        }
    }
    None
}

/// Translates short UI label `s` into `buf` when a language pack is active; returns `s` unchanged otherwise.
#[inline]
pub fn translate<'a>(s: &'a [u8], buf: &'a mut [u8; 64]) -> &'a [u8] {
    if !active() {
        return s;
    }
    if let Some(v) = find_ui(s) {
        let n = ((v >> 24) as usize).min(buf.len());
        if n > 0 && part::read_lang_body(v & 0xFF_FFFF, &mut buf[..n]) && ferrite_core::strtab::utf8(&buf[..n]).is_some() {
            return &buf[..n];
        }
    }
    s
}

/// Whether `s` has an exact translation in the active language pack's UI label table.
#[inline]
pub fn is_translated(s: &[u8]) -> bool {
    active() && find_ui(s).is_some()
}

// ---- Section 3: optional extra 18x18 2-bit AA glyphs inside FLNG (works even when UI is in English) ----

fn extra_glyph_header() -> Option<(u32, u16)> {
    let m = meta()?;
    if m.glyph_off == 0 {
        return None;
    }
    let mut h = [0u8; 16];
    if !part::read_lang_body(m.glyph_off, &mut h) || &h[0..4] != b"CJKF" || h[4] != 4 || h[5] != GLYPH_PX as u8 || h[6] != 2 {
        return None;
    }
    let count = u16::from_le_bytes([h[8], h[9]]);
    (count > 0).then_some((m.glyph_off, count))
}

#[inline(never)]
fn find_extra_glyph(base_off: u32, count: u16, code: u16) -> Option<u16> {
    let (mut lo, mut hi) = (0u32, count as u32);
    while hi - lo > 32 {
        let mid = lo + (hi - lo) / 2;
        let mut b = [0u8; 2];
        if !part::read_lang_body(base_off + 16 + mid * 2, &mut b) {
            return None;
        }
        let v = u16::from_le_bytes(b);
        if v == code {
            return Some(mid as u16);
        } else if v < code {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let n = (hi - lo) as usize;
    if n == 0 {
        return None;
    }
    let mut buf = [0u8; 64];
    if !part::read_lang_body(base_off + 16 + lo * 2, &mut buf[..n * 2]) {
        return None;
    }
    let (mut a, mut b) = (0usize, n);
    while a < b {
        let mid = a + (b - a) / 2;
        let v = u16::from_le_bytes([buf[mid * 2], buf[mid * 2 + 1]]);
        if v == code {
            return Some((lo as usize + mid) as u16);
        } else if v < code {
            a = mid + 1;
        } else {
            b = mid;
        }
    }
    None
}

fn read_extra_adv18(base_off: u32, count: u16, idx: u16) -> u8 {
    let adv_off = base_off + 16 + count as u32 * 2;
    let mut b = [0u8; 1];
    if !part::read_lang_body(adv_off + (idx as u32 >> 1), &mut b) {
        return GLYPH_PX as u8;
    }
    let nibble = if (idx & 1) != 0 { b[0] >> 4 } else { b[0] & 0x0F };
    nibble + 4
}

/// Looks up `code` in the installed `FLNG` pack's optional Section 3 extra glyph table.
#[inline(never)]
pub fn glyph_lookup_adv18(code: u16) -> Option<u8> {
    let (base_off, count) = extra_glyph_header()?;
    let idx = find_extra_glyph(base_off, count, code)?;
    Some(read_extra_adv18(base_off, count, idx))
}

/// Reads bitmap and advance for `code` from `FLNG` Section 3 extra glyphs.
#[inline(never)]
pub fn glyph_read(code: u16, out: &mut [u8; GLYPH_BYTES]) -> Option<u8> {
    let (base_off, count) = extra_glyph_header()?;
    let idx = find_extra_glyph(base_off, count, code)?;
    let adv_len = (count as u32).div_ceil(2);
    let data_off = base_off + 16 + count as u32 * 2 + adv_len;
    if !part::read_lang_body(data_off + idx as u32 * GLYPH_BYTES as u32, out) {
        return None;
    }
    Some(read_extra_adv18(base_off, count, idx))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::vec::Vec;

    static TEST_CHIP: Mutex<Vec<u8>> = Mutex::new(Vec::new());

    fn test_reader(addr: u32, buf: &mut [u8]) -> bool {
        let chip = TEST_CHIP.lock().unwrap();
        let start = part::LANG.slot.start;
        if addr < start {
            return false;
        }
        let off = (addr - start) as usize;
        if let Some(s) = chip.get(off..off + buf.len()) {
            buf.copy_from_slice(s);
            true
        } else {
            false
        }
    }

    #[test]
    fn flng_pack_translates_txt_ui_and_extra_glyphs() {
        let mut body = Vec::new();
        let mut hdr = [0u8; HEADER];
        hdr[0..4].copy_from_slice(b"FLG1");
        hdr[4..9].copy_from_slice(b"zh-CN");
        let name = "简体中文".as_bytes();
        hdr[12..12 + name.len()].copy_from_slice(name);
        let txt_count = 1u16;
        let ui_count = 1u16;
        let ui_table_off = (HEADER + 4 * txt_count as usize) as u32;
        let data_off = ui_table_off + 8 * ui_count as u32;

        let txt0 = "背光定时关闭。".as_bytes();
        let ui0 = "背光".as_bytes();
        let txt0_off = data_off;
        let ui0_off = txt0_off + txt0.len() as u32;
        let raw_end = ui0_off + ui0.len() as u32;
        let glyph_off = (raw_end + 3) & !3;

        hdr[36..38].copy_from_slice(&txt_count.to_le_bytes());
        hdr[38..40].copy_from_slice(&ui_count.to_le_bytes());
        hdr[40..44].copy_from_slice(&ui_table_off.to_le_bytes());
        hdr[44..48].copy_from_slice(&glyph_off.to_le_bytes());
        body.extend_from_slice(&hdr);
        body.extend_from_slice(&(txt0_off | ((txt0.len() as u32) << 24)).to_le_bytes());
        body.extend_from_slice(&fnv1a_32(b"Backlight").to_le_bytes());
        body.extend_from_slice(&(ui0_off | ((ui0.len() as u32) << 24)).to_le_bytes());
        body.extend_from_slice(txt0);
        body.extend_from_slice(ui0);
        while body.len() < glyph_off as usize {
            body.push(0);
        }
        // Section 3: one extra glyph at U+9FFF with adv18 = 18 (nibble 14)
        body.extend_from_slice(b"CJKF");
        body.extend_from_slice(&[4, GLYPH_PX as u8, 2, 0]);
        body.extend_from_slice(&1u16.to_le_bytes());
        body.extend_from_slice(&1u16.to_le_bytes());
        body.extend_from_slice(&1u16.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(&0x9FFFu16.to_le_bytes());
        body.push(14);
        body.extend_from_slice(&[0xFFu8; GLYPH_BYTES]);

        let mut img = part::header(&part::LANG, ferrite_core::BUILD, &body).to_vec();
        img.extend_from_slice(&body);
        *TEST_CHIP.lock().unwrap() = img;
        part::set_reader(test_reader);
        part::mount();

        assert!(installed());
        assert_eq!(pack_name().unwrap().as_bytes(), "简体中文".as_bytes());
        // Disabled -> English passthrough
        set_enabled(false);
        let mut buf = [0u8; 64];
        assert_eq!(translate(b"Backlight", &mut buf), b"Backlight");
        // Enabled -> translated UI & FTXT
        set_enabled(true);
        assert_eq!(translate(b"Backlight", &mut buf), "背光".as_bytes());
        assert_eq!(translate(b"145.49500", &mut buf), b"145.49500");
        let mut tbuf = [0u8; 255];
        let n = load_txt(0, &mut tbuf);
        assert_eq!(&tbuf[..n], txt0);
        // Section 3 extra glyph works even when UI is switched back to English
        set_enabled(false);
        assert_eq!(glyph_lookup_adv18(0x9FFF), Some(18));
        let mut gbuf = [0u8; GLYPH_BYTES];
        assert_eq!(glyph_read(0x9FFF, &mut gbuf), Some(18));
        assert_eq!(gbuf[0], 0xFF);

        // Cleanup so other tests in same process see no custom reader
        TEST_CHIP.lock().unwrap().clear();
        part::clear_reader();
    }
}
