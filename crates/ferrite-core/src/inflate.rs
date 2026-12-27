//! RFC 1951 raw DEFLATE streaming decompressor (`no_std`, no allocation, panic-free).
//!
//! Used in two places for Bluetooth OTA (RT-950 Pro):
//! 1. Dry-run verification of the staged compressed image in SPI flash (checks length, model tags,
//!    vector table and SHA-256 before any MCU flash page is erased).
//! 2. Inside the RAM-resident MCU flasher (same algorithm, placed in `.ota_ram` so zero Flash reads
//!    occur while erasing/programming internal Flash).

/// Sliding window size for RFC 1951 (32 KB, supports all valid deflate streams up to `wbits = -15`).
pub const WIN_SIZE: usize = 32_768;
const WIN_MASK: usize = WIN_SIZE - 1;

const MAX_BITS: usize = 15;
const MAX_LITLEN: usize = 288;
const MAX_DIST: usize = 32;
const MAX_CLEN: usize = 19;

/// Canonical Huffman table with up to `N` symbols.
#[derive(Clone)]
struct Huff<const N: usize> {
    counts: [u16; MAX_BITS + 1],
    syms: [u16; N],
}

impl<const N: usize> Huff<N> {
    const fn new() -> Self {
        Self { counts: [0; MAX_BITS + 1], syms: [0; N] }
    }

    fn build(&mut self, lens: &[u8]) -> bool {
        self.counts = [0; MAX_BITS + 1];
        for &l in lens {
            if (l as usize) > MAX_BITS {
                return false;
            }
            self.counts[l as usize] += 1;
        }
        // Check oversubscription (except an all-zero tree, which is valid for unused dist trees).
        if self.counts[0] as usize == lens.len() {
            return true;
        }
        let mut left = 1i32;
        for &c in &self.counts[1..=MAX_BITS] {
            left <<= 1;
            left -= c as i32;
            if left < 0 {
                return false;
            }
        }
        let mut offs = [0u16; MAX_BITS + 1];
        for bits in 1..MAX_BITS {
            offs[bits + 1] = offs[bits] + self.counts[bits];
        }
        for (sym, &l) in lens.iter().enumerate() {
            if l != 0 {
                let idx = offs[l as usize] as usize;
                if idx >= N {
                    return false;
                }
                self.syms[idx] = sym as u16;
                offs[l as usize] += 1;
            }
        }
        true
    }
}

/// Streaming RFC 1951 raw DEFLATE decoder (~36 KB on stack/caller storage, zero heap).
pub struct Inflater {
    win: [u8; WIN_SIZE],
    wpos: usize,
    written: u32,
    bitbuf: u32,
    bitcnt: u8,
    litlen: Huff<MAX_LITLEN>,
    dist: Huff<MAX_DIST>,
    clen: Huff<MAX_CLEN>,
}

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
const CLEN_ORDER: [u8; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

impl Default for Inflater {
    fn default() -> Self {
        Self::new()
    }
}

impl Inflater {
    pub const fn new() -> Self {
        Self {
            win: [0; WIN_SIZE],
            wpos: 0,
            written: 0,
            bitbuf: 0,
            bitcnt: 0,
            litlen: Huff::new(),
            dist: Huff::new(),
            clen: Huff::new(),
        }
    }

    /// Resets state for a new stream (reuses the same allocation).
    pub fn reset(&mut self) {
        self.wpos = 0;
        self.written = 0;
        self.bitbuf = 0;
        self.bitcnt = 0;
    }

    #[inline(always)]
    fn bits(&mut self, n: u8, read: &mut impl FnMut() -> Option<u8>) -> Option<u32> {
        while self.bitcnt < n {
            let b = read()?;
            self.bitbuf |= (b as u32) << self.bitcnt;
            self.bitcnt += 8;
        }
        let val = self.bitbuf & ((1u32 << n) - 1);
        self.bitbuf >>= n;
        self.bitcnt -= n;
        Some(val)
    }

    #[inline(always)]
    fn align_byte(&mut self) {
        let drop = self.bitcnt & 7;
        self.bitbuf >>= drop;
        self.bitcnt -= drop;
    }

    #[inline(always)]
    fn read_aligned_u8(&mut self, read: &mut impl FnMut() -> Option<u8>) -> Option<u8> {
        if self.bitcnt >= 8 {
            let b = self.bitbuf as u8;
            self.bitbuf >>= 8;
            self.bitcnt -= 8;
            Some(b)
        } else {
            read()
        }
    }

    fn decode_sym<const N: usize>(
        bitbuf: &mut u32,
        bitcnt: &mut u8,
        h: &Huff<N>,
        read: &mut impl FnMut() -> Option<u8>,
    ) -> Option<u16> {
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        for bits in 1..=MAX_BITS {
            if *bitcnt == 0 {
                *bitbuf = read()? as u32;
                *bitcnt = 8;
            }
            code |= (*bitbuf & 1) as i32;
            *bitbuf >>= 1;
            *bitcnt -= 1;
            let count = h.counts[bits] as i32;
            if code - count < first {
                return Some(h.syms[(index + (code - first)) as usize]);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        None
    }

    #[inline(always)]
    fn emit(&mut self, b: u8, out: &mut impl FnMut(u8) -> bool) -> bool {
        self.win[self.wpos] = b;
        self.wpos = (self.wpos + 1) & WIN_MASK;
        self.written = self.written.wrapping_add(1);
        out(b)
    }

    fn build_fixed(&mut self) {
        let mut lens = [0u8; MAX_LITLEN];
        let mut i = 0;
        while i < 144 {
            lens[i] = 8;
            i += 1;
        }
        while i < 256 {
            lens[i] = 9;
            i += 1;
        }
        while i < 280 {
            lens[i] = 7;
            i += 1;
        }
        while i < 288 {
            lens[i] = 8;
            i += 1;
        }
        let _ = self.litlen.build(&lens);
        let dlens = [5u8; 30];
        let _ = self.dist.build(&dlens);
    }

    fn build_dynamic(&mut self, read: &mut impl FnMut() -> Option<u8>) -> bool {
        let Some(hlit) = self.bits(5, read) else { return false };
        let Some(hdist) = self.bits(5, read) else { return false };
        let Some(hclen) = self.bits(4, read) else { return false };
        let nlit = hlit as usize + 257;
        let ndist = hdist as usize + 1;
        let nclen = hclen as usize + 4;
        if nlit > 286 || ndist > 30 {
            return false;
        }
        let mut clens = [0u8; MAX_CLEN];
        for i in 0..nclen {
            let Some(v) = self.bits(3, read) else { return false };
            clens[CLEN_ORDER[i] as usize] = v as u8;
        }
        if !self.clen.build(&clens) {
            return false;
        }
        let total = nlit + ndist;
        let mut lens = [0u8; 286 + 30];
        let mut i = 0usize;
        while i < total {
            let Some(sym) = Self::decode_sym(&mut self.bitbuf, &mut self.bitcnt, &self.clen, read) else {
                return false;
            };
            if sym < 16 {
                lens[i] = sym as u8;
                i += 1;
            } else if sym == 16 {
                if i == 0 {
                    return false;
                }
                let Some(ex) = self.bits(2, read) else { return false };
                let rep = ex as usize + 3;
                if i + rep > total {
                    return false;
                }
                let prev = lens[i - 1];
                for _ in 0..rep {
                    lens[i] = prev;
                    i += 1;
                }
            } else if sym == 17 {
                let Some(ex) = self.bits(3, read) else { return false };
                let rep = ex as usize + 3;
                if i + rep > total {
                    return false;
                }
                for _ in 0..rep {
                    lens[i] = 0;
                    i += 1;
                }
            } else if sym == 18 {
                let Some(ex) = self.bits(7, read) else { return false };
                let rep = ex as usize + 11;
                if i + rep > total {
                    return false;
                }
                for _ in 0..rep {
                    lens[i] = 0;
                    i += 1;
                }
            } else {
                return false;
            }
        }
        if lens[256] == 0 {
            return false;
        }
        self.litlen.build(&lens[..nlit]) && self.dist.build(&lens[nlit..total])
    }

    /// Decompresses a complete RFC 1951 raw DEFLATE stream, calling `out` for each output byte.
    /// Returns `Some(total_bytes_written)` on success, `None` if malformed or `out` returned `false`.
    pub fn inflate(
        &mut self,
        read: &mut impl FnMut() -> Option<u8>,
        out: &mut impl FnMut(u8) -> bool,
    ) -> Option<u32> {
        self.reset();
        loop {
            let bfinal = self.bits(1, read)?;
            let btype = self.bits(2, read)?;
            match btype {
                0 => {
                    self.align_byte();
                    let l0 = self.read_aligned_u8(read)? as u16;
                    let l1 = self.read_aligned_u8(read)? as u16;
                    let n0 = self.read_aligned_u8(read)? as u16;
                    let n1 = self.read_aligned_u8(read)? as u16;
                    let len = l0 | (l1 << 8);
                    let nlen = n0 | (n1 << 8);
                    if len != !nlen {
                        return None;
                    }
                    for _ in 0..len {
                        let b = self.read_aligned_u8(read)?;
                        if !self.emit(b, out) {
                            return None;
                        }
                    }
                }
                1 | 2 => {
                    if btype == 1 {
                        self.build_fixed();
                    } else if !self.build_dynamic(read) {
                        return None;
                    }
                    loop {
                        let sym = Self::decode_sym(&mut self.bitbuf, &mut self.bitcnt, &self.litlen, read)?;
                        if sym < 256 {
                            if !self.emit(sym as u8, out) {
                                return None;
                            }
                        } else if sym == 256 {
                            break;
                        } else if sym <= 285 {
                            let li = (sym - 257) as usize;
                            let lex = LEN_EXTRA[li];
                            let len = LEN_BASE[li] as usize + if lex > 0 { self.bits(lex, read)? as usize } else { 0 };
                            let dsym = Self::decode_sym(&mut self.bitbuf, &mut self.bitcnt, &self.dist, read)? as usize;
                            if dsym >= 30 {
                                return None;
                            }
                            let dex = DIST_EXTRA[dsym];
                            let dist = DIST_BASE[dsym] as usize + if dex > 0 { self.bits(dex, read)? as usize } else { 0 };
                            if dist == 0 || dist as u32 > self.written || dist > WIN_SIZE {
                                return None;
                            }
                            for _ in 0..len {
                                let b = self.win[self.wpos.wrapping_sub(dist) & WIN_MASK];
                                if !self.emit(b, out) {
                                    return None;
                                }
                            }
                        } else {
                            return None;
                        }
                    }
                }
                _ => return None,
            }
            if bfinal != 0 {
                return Some(self.written);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::boxed::Box;
    use std::vec::Vec;

    fn roundtrip(src: &[u8]) {
        let comp = miniz_oxide::deflate::compress_to_vec(src, 9);
        let mut idx = 0usize;
        let mut out = Vec::with_capacity(src.len());
        let mut inf = Box::new(Inflater::new());
        let got = inf.inflate(
            &mut || {
                let b = comp.get(idx).copied();
                idx += 1;
                b
            },
            &mut |b| {
                out.push(b);
                true
            },
        );
        assert_eq!(got, Some(src.len() as u32));
        assert_eq!(out, src);
    }

    #[test]
    fn empty_and_small() {
        roundtrip(b"");
        roundtrip(b"Hello Ferrite OTA!");
        roundtrip(&[0x55; 65_536]);
    }

    #[test]
    fn mixed_stored_fixed_dynamic_and_long_distances() {
        // Pseudo-random + structured repeats exceeding 32 KB window to test wrap-around + dynamic Huffman.
        let mut data = Vec::with_capacity(100_000);
        let mut x = 0x1234_5678u32;
        for i in 0..100_000usize {
            if i % 4096 < 1024 {
                data.push((i & 0xFF) as u8);
            } else if i % 4096 < 1536 && i >= 30_000 {
                data.push(data[i - 29_999]);
            } else {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                data.push(x as u8);
            }
        }
        roundtrip(&data);
    }

    #[test]
    fn corrupt_stream_is_rejected() {
        let mut comp = miniz_oxide::deflate::compress_to_vec(b"Ferrite RT-950 Pro firmware image test payload 1234567890", 9);
        comp[0] ^= 0x06; // invalid BTYPE=3 or corrupted header
        let mut idx = 0usize;
        let mut inf = Box::new(Inflater::new());
        assert_eq!(
            inf.inflate(
                &mut || {
                    let b = comp.get(idx).copied();
                    idx += 1;
                    b
                },
                &mut |_| true,
            ),
            None
        );
    }
}
