//! Full GB2312 (Level 1 + Level 2) + common GBK/Traditional CJK 2-bit anti-aliased bitmap font fallback
//! (`tools/cjk-font/mkcjk.py`, ~6,874 glyphs):
//! - [`ferrite_core::part::CJK`] (`cjk.bin`, 192 KB in `FONTS`): 16-byte header (`CJKF`, v3), sorted `u16` Unicode
//!   code table, and 18x18 2-bit AA bitmaps (81 bytes/glyph) for indices `0..split0`.
//! - [`ferrite_core::part::CJK_LG0`] (`cjk-lg0.bin`, 192 KB in `LANGUAGES`): glyphs `split0..split1`.
//! - [`ferrite_core::part::CJK_LG1`] (`cjk-lg1.bin`, 192 KB in `SCREENS`): glyphs `split1..count`.
//!
//! Large fonts (`NAME_26`, `NAME_22`, `UI_20B`, `UI_18B`) draw native 18x18 2-bit AA (`0, 5, 10, 15`); smaller fonts
//! (`UI_12`, `UI_14`, `UI_15B`, `UI_16`) downsample the cached 18x18 glyph 3:2 on the fly into a crisp 12x12 4-bit
//! anti-aliased glyph (only 4 source pixels per output pixel). Missing parts fall back to `'?'`.

use crate::font4::Font4;
use ferrite_core::part;

/// Body header size in `cjk.bin`.
pub const HEADER: usize = 16;
/// Stored glyph size and byte length (`ceil(18 * 18 * 2 / 8) = 81`).
pub const GLYPH_PX: i32 = 18;
pub const GLYPH_BYTES: usize = 81;
/// Downsampled small size (exact 3:2 ratio from 18x18).
pub const SMALL_PX: i32 = 12;

/// Host builds without a simulator reader use the generated part bodies directly so unit tests cover CJK rendering.
#[cfg(not(target_os = "none"))]
static BODY_0: &[u8] = include_bytes!("../../../tools/cjk-font/cjk-font.bin");
#[cfg(not(target_os = "none"))]
static BODY_1: &[u8] = include_bytes!("../../../tools/cjk-font/cjk-lg0.bin");
#[cfg(not(target_os = "none"))]
static BODY_2: &[u8] = include_bytes!("../../../tools/cjk-font/cjk-lg1.bin");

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

fn read1(off: u32, buf: &mut [u8]) -> bool {
    read_part(
        &part::CJK_LG0,
        #[cfg(not(target_os = "none"))]
        BODY_1,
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

/// Whether the base CJK font part (`cjk.bin`) is available.
pub fn present() -> bool {
    part_ok(&part::CJK)
}

/// Metrics of a CJK glyph when drawn alongside `f`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Metrics {
    pub w: i32,
    pub h: i32,
    pub x: i32,
    pub y: i32,
    pub adv: i32,
    pub small: bool,
}

/// Chooses native 18x18 (large fonts) or 3:2 downsampled 12x12 (compact fonts) to match `f`'s line box.
#[inline]
pub fn metrics(f: &Font4) -> Metrics {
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
        let (x, adv) = if f.line_h >= 33 { (1, GLYPH_PX + 2) } else { (0, GLYPH_PX + 1) };
        Metrics { w: GLYPH_PX, h: GLYPH_PX, x, y, adv, small: false }
    } else {
        // UI_12/12B (17, asc 13), UI_14 (20, asc 15), UI_15B (21, asc 16), UI_16/16B (22, asc 17)
        let y = if f.line_h <= 18 { -11 } else { -12 };
        Metrics { w: SMALL_PX, h: SMALL_PX, x: 0, y, adv: SMALL_PX + 1, small: true }
    }
}

/// Parses the body header: returns `(count, split0, split1)` when valid.
fn header() -> Option<(u16, u16, u16)> {
    if !present() {
        return None;
    }
    let mut h = [0u8; HEADER];
    if !read0(0, &mut h) || &h[0..4] != b"CJKF" || h[4] != 3 || h[5] != GLYPH_PX as u8 || h[6] != 2 {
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

/// Whether `c` has a readable glyph in the mounted CJK SPI parts.
#[inline(never)]
pub fn has(c: u32) -> bool {
    if !(0x2000..=0xFFFF).contains(&c) {
        return false;
    }
    let Some((count, split0, split1)) = header() else { return false };
    let Some(idx) = find_in(c as u16, count) else { return false };
    if idx < split0 {
        true
    } else if idx < split1 {
        part_ok(&part::CJK_LG0)
    } else {
        part_ok(&part::CJK_LG1)
    }
}

fn read_glyph(count: u16, split0: u16, split1: u16, idx: u16, out: &mut [u8; GLYPH_BYTES]) -> bool {
    if idx < split0 {
        let off0 = HEADER as u32 + count as u32 * 2;
        read0(off0 + idx as u32 * GLYPH_BYTES as u32, out)
    } else if idx < split1 {
        read1((idx - split0) as u32 * GLYPH_BYTES as u32, out)
    } else {
        read2((idx - split1) as u32 * GLYPH_BYTES as u32, out)
    }
}

/// Per-line stack cache (~324-486 B) so rendering all pixel rows of a string reads each unique CJK glyph from SPI
/// flash only once. Only instantiated for strings containing UTF-8 bytes >= 0xE2.
pub struct Cache {
    count: u16,
    split0: u16,
    split1: u16,
    n: u8,
    codes: [u16; Cache::SLOTS],
    bits: [[u8; GLYPH_BYTES]; Cache::SLOTS],
}

impl Cache {
    const SLOTS: usize = if ferrite_core::model::SMALL_STACK { 4 } else { 6 };

    /// Initializes the cache from the CJK part header (no-op if the part is absent).
    #[inline(never)]
    pub fn new() -> Self {
        let (count, split0, split1) = header().unwrap_or((0, 0, 0));
        Cache { count, split0, split1, n: 0, codes: [0; Self::SLOTS], bits: [[0; GLYPH_BYTES]; Self::SLOTS] }
    }

    /// Returns the 18x18 2-bit AA bitmap for `c`, reading from SPI flash on first use in this line.
    #[inline(never)]
    pub fn get(&mut self, c: u32) -> Option<&[u8; GLYPH_BYTES]> {
        if self.count == 0 || !(0x2000..=0xFFFF).contains(&c) {
            return None;
        }
        let code = c as u16;
        let used = self.n as usize;
        for i in 0..used {
            if self.codes[i] == code {
                return Some(&self.bits[i]);
            }
        }
        let idx = find_in(code, self.count)?;
        let slot = if used < Self::SLOTS {
            self.n += 1;
            used
        } else {
            Self::SLOTS - 1
        };
        if !read_glyph(self.count, self.split0, self.split1, idx, &mut self.bits[slot]) {
            return None;
        }
        self.codes[slot] = code;
        Some(&self.bits[slot])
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
    fn header_and_full_gb2312_lookup_work() {
        assert!(present());
        // Level-1, Level-2 (place names), GBK extras, and Traditional ham terms
        for ch in ['北', '京', '中', '继', '台', '闵', '莞', '佘', '衢', '鄞', '溧', '崂', '嵩', '鑫', '喆', '臺', '電', '，', '。'] {
            assert!(has(ch as u32), "missing {ch:?}");
        }
        assert!(!has('A' as u32));
        assert!(!has(0x1F600));
    }

    #[test]
    fn bitmaps_have_antialiased_ink_across_all_three_parts() {
        for small in [false, true] {
            let mut cache = Cache::new();
            let w = if small { SMALL_PX } else { GLYPH_PX };
            // Characters spanning cjk.bin (0..split0), cjk-lg0.bin (split0..split1), and cjk-lg1.bin (split1..count)
            for ch in ['一', '中', '继', '鑫', '中'] {
                let bits = cache.get(ch as u32).expect("glyph present");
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
                assert!(lit >= 10 && mid > 0, "{ch:?} (small={small}): lit={lit}, aa={mid}");
            }
            assert_eq!(cache.n, 4, "repeated '中' reused its slot");
        }
    }

    #[test]
    fn metrics_stay_inside_font_line_boxes() {
        for f in [&UI_12, &UI_15B, &UI_16, &UI_18B, &UI_20B, &NAME_22, &NAME_26] {
            let m = metrics(f);
            assert!(m.y >= -(f.ascent as i32), "top past ascent for line_h={}", f.line_h);
            assert!(m.y + m.h <= (f.line_h - f.ascent) as i32, "bottom past descent for line_h={}", f.line_h);
        }
    }
}
