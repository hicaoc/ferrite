//! Universal multilingual BMP 2-bit anti-aliased proportional SPI bitmap font fallback
//! (`tools/cjk-font/mkcjk.py`, ~7,443 glyphs: Latin-1/Ext-A/Viet, Greek, Cyrillic, Japanese Kana, full GB2312 + GBK/Traditional CJK):
//! - [`ferrite_core::part::CJK`] (`cjk.bin`, 192 KB in `FONTS`): 16-byte header (`CJKF`, v4), sorted `u16` Unicode
//!   code table (`U+0080..U+FFFF`), packed 4-bit proportional advance table (`adv18 = nibble + 4`), and 18x18 2-bit AA
//!   bitmaps (81 bytes/glyph) for indices `0..split0`.
//! - [`ferrite_core::part::CJK_LG0`] (`cjk-lg0.bin`, 192 KB in `LANGUAGES`): glyphs `split0..split1`.
//! - [`ferrite_core::part::CJK_LG1`] (`cjk-lg1.bin`, 224 KB in `SCREENS` after `LOGO`): glyphs `split1..count`.
//!
//! Large fonts (`NAME_26`, `NAME_22`, `UI_20B`, `UI_18B`) draw native 18x18 2-bit AA (`0, 5, 10, 15`); smaller fonts
//! (`UI_12`, `UI_14`, `UI_15B`, `UI_16`) downsample the cached 18x18 glyph 3:2 on the fly into a crisp 12x12 4-bit
//! anti-aliased glyph (only 4 source pixels per output pixel). Missing parts fall back to `'?'`.

use crate::font4::Font4;
use ferrite_core::part;

/// Body header size in `cjk.bin`.
pub const HEADER: usize = 16;
/// Stored glyph cell size and byte length (`ceil(18 * 18 * 2 / 8) = 81`).
pub const GLYPH_PX: i32 = 18;
pub const GLYPH_BYTES: usize = 81;
/// Downsampled small cell size (exact 3:2 ratio from 18x18).
pub const SMALL_PX: i32 = 12;

/// Host builds without a simulator reader use the generated part bodies directly so unit tests cover multilingual rendering.
#[cfg(not(target_os = "none"))]
static BODY_0: &[u8] = include_bytes!("../../../tools/cjk-font/cjk-font.bin");
#[cfg(not(target_os = "none"))]
static BODY_2: &[u8] = include_bytes!("../../../tools/cjk-font/cjk-lg1.bin");
#[cfg(not(target_os = "none"))]
static BODY_3: &[u8] = include_bytes!("../../../tools/cjk-font/cjk-lg2.bin");
#[cfg(not(target_os = "none"))]
static BODY_4: &[u8] = include_bytes!("../../../tools/cjk-font/cjk-lg3.bin");
#[cfg(not(target_os = "none"))]
static BODY_5: &[u8] = include_bytes!("../../../tools/cjk-font/cjk-lg4.bin");

const LG1_CAP: u16 = (((part::CJK_LG1.slot.end - part::CJK_LG1.slot.start) as usize - part::HEADER) / GLYPH_BYTES) as u16;
const LG2_CAP: u16 = (((part::CJK_LG2.slot.end - part::CJK_LG2.slot.start) as usize - part::HEADER) / GLYPH_BYTES) as u16;
const LG3_CAP: u16 = (((part::CJK_LG3.slot.end - part::CJK_LG3.slot.start) as usize - part::HEADER) / GLYPH_BYTES) as u16;

fn part_ok(kind: &part::Kind) -> bool {
    (cfg!(not(target_os = "none")) && !part::has_reader()) || part::ok(kind)
}

fn read_part(kind: &part::Kind, #[cfg(not(target_os = "none"))] host: &[u8], off: u32, buf: &mut [u8]) -> bool {
    #[cfg(not(target_os = "none"))]
    if !part::has_reader() {
        let Some(end) = (off as usize).checked_add(buf.len()) else { return false };
        let Some(s) = host.get(off as usize..end) else { return false };
        buf.copy_from_slice(s);
        return true;
    }
    part::read_body(kind, off, buf)
}

fn read0(off: u32, buf: &mut [u8]) -> bool {
    read_part(
        &part::CJK,
        #[cfg(not(target_os = "none"))]
        BODY_0,
        off,
        buf,
    )
}

fn read2(off: u32, buf: &mut [u8]) -> bool {
    read_part(
        &part::CJK_LG1,
        #[cfg(not(target_os = "none"))]
        BODY_2,
        off,
        buf,
    )
}

fn read3(off: u32, buf: &mut [u8]) -> bool {
    read_part(
        &part::CJK_LG2,
        #[cfg(not(target_os = "none"))]
        BODY_3,
        off,
        buf,
    )
}

fn read4(off: u32, buf: &mut [u8]) -> bool {
    read_part(
        &part::CJK_LG3,
        #[cfg(not(target_os = "none"))]
        BODY_4,
        off,
        buf,
    )
}

fn read5(off: u32, buf: &mut [u8]) -> bool {
    read_part(
        &part::CJK_LG4,
        #[cfg(not(target_os = "none"))]
        BODY_5,
        off,
        buf,
    )
}

/// Whether the base multilingual SPI font part (`cjk.bin`) is available.
pub fn present() -> bool {
    part_ok(&part::CJK)
}

/// Metrics of a multilingual glyph when drawn alongside `f`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Metrics {
    /// Cell width to rasterize (pixels).
    pub w: i32,
    /// Cell height (pixels).
    pub h: i32,
    /// X offset from pen.
    pub x: i32,
    /// Y offset from baseline.
    pub y: i32,
    /// Pen advance (proportional to the glyph's width).
    pub adv: i32,
    /// Visual ink width inside `[x, x + ink_w)` for alignment.
    pub ink_w: i32,
    /// True for 12x12 downsampled mode, false for native 18x18.
    pub small: bool,
}

/// Metrics for a wide (full 18 px) glyph alongside `f`.
#[inline]
pub fn metrics(f: &Font4) -> Metrics {
    glyph_metrics(f, GLYPH_PX as u8)
}

/// Metrics for a glyph with native 18 px advance `adv18` (`4..=19`) when drawn alongside `f`.
#[inline]
pub fn glyph_metrics(f: &Font4, adv18: u8) -> Metrics {
    let a18 = adv18 as i32;
    let wide = a18 >= 17;
    if f.line_h >= 25 {
        // UI_18B (25, asc 19), UI_20B (27, asc 21), NAME_22 (30, asc 23), NAME_26 (35, asc 27)
        let y = if f.line_h < 27 {
            -15
        } else if f.line_h < 30 {
            -16
        } else if f.line_h < 33 {
            -18
        } else {
            -20
        };
        let (x, adv) = if wide {
            if f.line_h >= 33 { (1, GLYPH_PX + 2) } else { (0, GLYPH_PX + 1) }
        } else {
            (0, a18 + i32::from(f.line_h >= 33))
        };
        let ink_w = a18.min(GLYPH_PX);
        Metrics { w: GLYPH_PX, h: GLYPH_PX, x, y, adv, ink_w, small: false }
    } else {
        // UI_12/12B (17, asc 13), UI_14 (20, asc 15), UI_15B (21, asc 16), UI_16/16B (22, asc 17)
        let y = if f.line_h <= 18 { -11 } else { -12 };
        let scaled = ((a18 * 2 + 1) / 3).max(4);
        let adv = if wide { SMALL_PX + 1 } else { scaled };
        let ink_w = scaled.min(SMALL_PX);
        Metrics { w: SMALL_PX, h: SMALL_PX, x: 0, y, adv, ink_w, small: true }
    }
}

/// Parses the body header: returns `(count, split0, split1)` when valid (`CJKF` v4).
fn header() -> Option<(u16, u16, u16)> {
    if !present() {
        return None;
    }
    let mut h = [0u8; HEADER];
    if !read0(0, &mut h) || &h[0..4] != b"CJKF" || h[4] != 4 || h[5] != GLYPH_PX as u8 || h[6] != 2 {
        return None;
    }
    let count = u16::from_le_bytes([h[8], h[9]]);
    let split0 = u16::from_le_bytes([h[10], h[11]]);
    let split1 = u16::from_le_bytes([h[12], h[13]]);
    (count > 0 && split0 <= split1 && split1 <= count).then_some((count, split0, split1))
}

/// Binary search for `code` in the sorted `u16` code table (`count` entries starting at byte `HEADER`).
#[inline(never)]
fn find_in(code: u16, count: u16) -> Option<u16> {
    let (mut lo, mut hi) = (0u32, count as u32);
    while hi - lo > 32 {
        let mid = lo + (hi - lo) / 2;
        let mut b = [0u8; 2];
        if !read0(HEADER as u32 + mid * 2, &mut b) {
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
    if !read0(HEADER as u32 + lo * 2, &mut buf[..n * 2]) {
        return None;
    }
    let (mut a, mut b) = (0usize, n);
    while a < b {
        let m = a + (b - a) / 2;
        let v = u16::from_le_bytes([buf[m * 2], buf[m * 2 + 1]]);
        if v == code {
            return Some((lo as usize + m) as u16);
        } else if v < code {
            a = m + 1;
        } else {
            b = m;
        }
    }
    None
}

fn read_adv18(count: u16, idx: u16) -> u8 {
    let adv_off = HEADER as u32 + count as u32 * 2;
    let mut b = [0u8; 1];
    if !read0(adv_off + (idx as u32 >> 1), &mut b) {
        return GLYPH_PX as u8;
    }
    let nibble = if (idx & 1) != 0 { b[0] >> 4 } else { b[0] & 0x0F };
    nibble + 4
}

/// Looks up `c` and returns its native 18 px advance width (`4..=19`) if readable from the mounted SPI parts
/// (or from an installed UPD-35 `FLNG` language pack's extra glyph table).
#[inline(never)]
pub fn lookup_adv18(c: u32) -> Option<u8> {
    if !(0x0080..=0xFFFF).contains(&c) {
        return None;
    }
    if let Some((count, split0, split1)) = header() {
        if let Some(idx) = find_in(c as u16, count) {
            let split2 = split1.saturating_add(LG1_CAP);
            let split3 = split2.saturating_add(LG2_CAP);
            let split4 = split3.saturating_add(LG3_CAP);
            let ok = if idx < split0 {
                true
            } else if idx < split1 {
                false
            } else if idx < split2 {
                part_ok(&part::CJK_LG1)
            } else if idx < split3 {
                part_ok(&part::CJK_LG2)
            } else if idx < split4 {
                part_ok(&part::CJK_LG3)
            } else {
                part_ok(&part::CJK_LG4)
            };
            if ok {
                return Some(read_adv18(count, idx));
            }
        }
    }
    crate::lang::glyph_lookup_adv18(c as u16)
}

/// Whether `c` has a readable glyph in the mounted multilingual SPI parts.
#[inline(never)]
pub fn has(c: u32) -> bool {
    lookup_adv18(c).is_some()
}

fn read_glyph(count: u16, split0: u16, split1: u16, idx: u16, out: &mut [u8; GLYPH_BYTES]) -> bool {
    let split2 = split1.saturating_add(LG1_CAP);
    let split3 = split2.saturating_add(LG2_CAP);
    let split4 = split3.saturating_add(LG3_CAP);
    if idx < split0 {
        let adv_len = (count as u32).div_ceil(2);
        let off0 = HEADER as u32 + count as u32 * 2 + adv_len;
        read0(off0 + idx as u32 * GLYPH_BYTES as u32, out)
    } else if idx < split1 {
        false
    } else if idx < split2 {
        read2((idx - split1) as u32 * GLYPH_BYTES as u32, out)
    } else if idx < split3 {
        read3((idx - split2) as u32 * GLYPH_BYTES as u32, out)
    } else if idx < split4 {
        read4((idx - split3) as u32 * GLYPH_BYTES as u32, out)
    } else {
        read5((idx - split4) as u32 * GLYPH_BYTES as u32, out)
    }
}

/// Per-line stack cache (~330-500 B) so rendering all pixel rows of a string reads each unique glyph from SPI
/// flash only once. Header is loaded lazily on the first `get()` call so strings whose non-ASCII symbols are
/// already in the built-in font (`°`, `·`, `—`) trigger zero SPI reads.
pub struct Cache {
    inited: bool,
    count: u16,
    split0: u16,
    split1: u16,
    n: u8,
    codes: [u16; Cache::SLOTS],
    advs: [u8; Cache::SLOTS],
    bits: [[u8; GLYPH_BYTES]; Cache::SLOTS],
}

impl Cache {
    const SLOTS: usize = if ferrite_core::model::SMALL_STACK { 4 } else { 6 };

    /// Creates an empty lazy cache (no SPI read until a glyph outside the built-in font is requested).
    #[inline(never)]
    pub fn new() -> Self {
        Cache {
            inited: false,
            count: 0,
            split0: 0,
            split1: 0,
            n: 0,
            codes: [0; Self::SLOTS],
            advs: [GLYPH_PX as u8; Self::SLOTS],
            bits: [[0; GLYPH_BYTES]; Self::SLOTS],
        }
    }

    /// Returns `(adv18, bitmap)` for `c`, reading from SPI flash on first use in this line.
    #[inline(never)]
    pub fn get(&mut self, c: u32) -> Option<(u8, &[u8; GLYPH_BYTES])> {
        if !(0x0080..=0xFFFF).contains(&c) {
            return None;
        }
        if !self.inited {
            self.inited = true;
            (self.count, self.split0, self.split1) = header().unwrap_or((0, 0, 0));
        }
        if self.count == 0 {
            return None;
        }
        let code = c as u16;
        let used = self.n as usize;
        for i in 0..used {
            if self.codes[i] == code {
                return Some((self.advs[i], &self.bits[i]));
            }
        }
        let slot = if used < Self::SLOTS {
            used
        } else {
            Self::SLOTS - 1
        };
        let adv18 = if let Some(idx) = (self.count > 0).then(|| find_in(code, self.count)).flatten() {
            if !read_glyph(self.count, self.split0, self.split1, idx, &mut self.bits[slot]) {
                return None;
            }
            read_adv18(self.count, idx)
        } else if let Some(a) = crate::lang::glyph_read(code, &mut self.bits[slot]) {
            a
        } else {
            return None;
        };
        if used < Self::SLOTS {
            self.n += 1;
        }
        self.codes[slot] = code;
        self.advs[slot] = adv18;
        Some((adv18, &self.bits[slot]))
    }
}

#[inline(always)]
fn raw2(bits: &[u8; GLYPH_BYTES], x: i32, y: i32) -> u32 {
    let k = (y * GLYPH_PX + x) as usize;
    ((bits[k >> 2] >> (6 - 2 * (k & 3))) & 3) as u32
}

/// 4-bit coverage (`0..=15`) of pixel `(gx, gy)`: native 18x18 when `!small`, or exact 3:2 box-filtered 12x12 when `small`.
#[inline(always)]
pub fn alpha(bits: &[u8; GLYPH_BYTES], small: bool, gx: i32, gy: i32) -> u8 {
    if !small {
        return (raw2(bits, gx, gy) * 5) as u8;
    }
    let sx = (gx >> 1) * 3 + (gx & 1);
    let sy = (gy >> 1) * 3 + (gy & 1);
    let (w0x, w1x) = if gx & 1 == 0 { (2, 1) } else { (1, 2) };
    let (w0y, w1y) = if gy & 1 == 0 { (2, 1) } else { (1, 2) };
    let s = raw2(bits, sx, sy) * w0x * w0y
        + raw2(bits, sx + 1, sy) * w1x * w0y
        + raw2(bits, sx, sy + 1) * w0x * w1y
        + raw2(bits, sx + 1, sy + 1) * w1x * w1y;
    ((s * 18 + 13) / 27).min(15) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::{NAME_22, NAME_26, UI_12, UI_15B, UI_16, UI_18B, UI_20B};

    #[test]
    fn header_and_multilingual_lookup_work() {
        assert!(present());
        // Chinese (GB2312 L1+L2, GBK, Trad), Latin-1/Ext-A, Greek, Cyrillic, Japanese Kana
        for ch in [
            '北', '京', '中', '继', '台', '闵', '莞', '佘', '衢', '鑫', '喆', '臺', '電', '，', '。',
            'é', 'ü', 'ñ', 'ß', 'Ł', 'č', 'Ş', 'ơ', 'Ω', 'α', 'Ж', 'Д', 'Я', 'І', 'あ', 'ア', 'ー',
        ] {
            assert!(has(ch as u32), "missing {ch:?}");
        }
        // Narrow Latin letters have strictly smaller proportional advance than CJK Hanzi
        assert!(lookup_adv18('é' as u32).unwrap() < lookup_adv18('北' as u32).unwrap());
        assert!(lookup_adv18('í' as u32).unwrap() < lookup_adv18('Ж' as u32).unwrap());
        assert!(!has('A' as u32));
        assert!(!has(0x1F600));
        // Guard against u16 truncation on slot byte capacities (> 64 KB) and verify exact part routing across all 5 slots.
        assert_eq!((LG1_CAP, LG2_CAP, LG3_CAP), (1213, 808, 505));
        let (count, split0, split1) = header().unwrap();
        assert_eq!(split0, split1, "LANGUAGES slot must stay free for UPD-35 FLNG");
        let idx_su = find_in('苏' as u16, count).unwrap();
        let idx_lai = find_in('赖' as u16, count).unwrap();
        let mut b_su = [0u8; GLYPH_BYTES];
        let mut b_lai = [0u8; GLYPH_BYTES];
        assert!(read_glyph(count, split0, split1, idx_su, &mut b_su));
        assert!(read_glyph(count, split0, split1, idx_lai, &mut b_lai));
        assert_ne!(b_su, b_lai);
        // Verify a glyph in cjk-lg1 matches BODY_2 directly
        let mut b_lg1 = [0u8; GLYPH_BYTES];
        assert!(read_glyph(count, split0, split1, split1, &mut b_lg1));
        assert_eq!(&b_lg1[..], &BODY_2[..GLYPH_BYTES], "first glyph in cjk-lg1 must match BODY_2");
        // Verify last glyph in cjk-lg4 reads cleanly
        let mut b_last = [0u8; GLYPH_BYTES];
        assert!(read_glyph(count, split0, split1, count - 1, &mut b_last));
    }

    #[test]
    fn bitmaps_have_antialiased_ink_across_all_three_parts() {
        for small in [false, true] {
            let mut cache = Cache::new();
            let w = if small { SMALL_PX } else { GLYPH_PX };
            // Characters spanning cjk.bin (Latin/Cyrillic/Kana/early CJK), cjk-lg0.bin, and cjk-lg1.bin
            for ch in ['é', 'Ж', 'あ', '中', '鑫', '中'] {
                let (adv18, bits) = cache.get(ch as u32).expect("glyph present");
                assert!((4..=19).contains(&adv18), "{ch:?}: bad adv18={adv18}");
                let mut lit = 0usize;
                let mut mid = 0usize;
                for y in 0..w {
                    for x in 0..w {
                        let a = alpha(bits, small, x, y);
                        if a > 0 {
                            lit += 1;
                        }
                        if a > 0 && a < 15 {
                            mid += 1;
                        }
                    }
                }
                assert!(lit >= 8 && mid > 0, "{ch:?} (small={small}): lit={lit}, aa={mid}");
            }
            assert_eq!(cache.n, 5, "repeated '中' reused its slot");
        }
    }

    #[test]
    fn metrics_stay_inside_font_line_boxes() {
        for f in [&UI_12, &UI_15B, &UI_16, &UI_18B, &UI_20B, &NAME_22, &NAME_26] {
            for adv18 in [6u8, 11, 18] {
                let m = glyph_metrics(f, adv18);
                assert!(m.y >= -(f.ascent as i32), "top past ascent for line_h={}", f.line_h);
                assert!(m.y + m.h <= (f.line_h - f.ascent) as i32, "bottom past descent for line_h={}", f.line_h);
            }
        }
    }
}
