//! Self-contained RAM-resident AT32F403A MCU flasher for RT-950 Pro Bluetooth OTA.
//!
//! All code and lookup tables in the RAM portion live in `.ota_ram` (VMA `0x2000_0000`, LMA in slow
//! flash). During normal radio operation `.ota_ram` occupies 0 bytes of SRAM and 0 bytes of fast
//! flash. When `launch` is called (only after full dry-run inflate + SHA-256 + model-tag + vector
//! verification, with RF quieted and interrupts disabled), `launch` copies `.ota_ram` into SRAM at
//! `0x2000_0000`, resets MSP to top of SRAM (`0x2001_8000`), and branches into RAM. From that point
//! on, ZERO reads or calls touch internal flash (`0x0800_0000..0x080F_FFFF`) while erasing and
//! programming MCU pages.
//!
//! Hardware safety invariants enforced inside RAM:
//! - Never touches bootloader (`0x0800_0000..0x0800_2FFF`).
//! - Never touches stock marker sector (`0x080F_0000..0x080F_FFFF`) or option bytes (`0x1FFF_F800`).
//! - Feeds independent watchdog (`WDT_CMD = 0xAAAA`) before every 2 KB page erase & program.
//! - Verifies every programmed 16-bit halfword against the decompressed page buffer.

#![cfg(not(feature = "radio-rm08"))]

use core::arch::asm;
use core::ptr::{read_volatile, write_volatile};
use ferrite_core::ota::{MCU_APP_BASE, MCU_APP_END, MCU_PAGE, STAGE_DATA_ADDR};

// AT32F403A Flash controller (Bank 1 at +0x00, Bank 2 at +0x40)
const FLASH_BASE: u32 = 0x4002_2000;
const FLASH_UNLOCK_OFF: u32 = 0x04;
const FLASH_STS_OFF: u32 = 0x0C;
const FLASH_CTRL_OFF: u32 = 0x10;
const FLASH_ADDR_OFF: u32 = 0x14;
const FLASH_BANK2_OFF: u32 = 0x40;
const FLASH_BANK2_ADDR: u32 = 0x0808_0000;

const KEY1: u32 = 0x4567_0123;
const KEY2: u32 = 0xCDEF_89AB;
const STS_OBF: u32 = 1 << 0;
const STS_CLEAR: u32 = (1 << 2) | (1 << 4) | (1 << 5); // PRGMERR | EPPERR | ODF
const CTRL_FPRGM: u32 = 1 << 0;
const CTRL_SECERS: u32 = 1 << 1;
const CTRL_ERSTR: u32 = 1 << 6;
const CTRL_OPLK: u32 = 1 << 7;

// WDT, CRM, SPI2, GPIOB (FLASH_CS = PB12), GPIOC (LED_GREEN = PC14), SCB_AIRCR
const WDT_CMD: u32 = 0x4000_3000;
const WDT_RELOAD: u32 = 0xAAAA;
const CRM_CTRL: u32 = 0x4002_1000;
const CRM_CTRL_HICKEN: u32 = 1 << 0;
const CRM_CTRL_HICKSTBL: u32 = 1 << 1;
const SPI2_STS: u32 = 0x4000_3808;
const SPI2_DT: u32 = 0x4000_380C;
const SPI_RDBF: u32 = 1 << 0;
const SPI_TDBE: u32 = 1 << 1;
const GPIOB_SCR: u32 = 0x4001_0C10;
const GPIOB_CLR: u32 = 0x4001_0C14;
const FLASH_CS_BIT: u32 = 1 << 12;
const GPIOC_SCR: u32 = 0x4001_1010;
const GPIOC_CLR: u32 = 0x4001_1014;
const LED_GREEN_BIT: u32 = 1 << 14;
const SCB_AIRCR: u32 = 0xE000_ED0C;
const SYST_CSR: u32 = 0xE000_E010;
const NVIC_ICER: u32 = 0xE000_E180;
const NVIC_ICPR: u32 = 0xE000_E280;

// Fixed SRAM workspace layout (below `.ota_ram` code at 0x2001_7000..0x2001_7FFF, stack grows down from 0x2001_7000)
const WIN_PTR: *mut u8 = 0x2000_0000 as *mut u8; // 32 KB inflate sliding window (0x2000_0000..0x2000_7FFF)
const WIN_SIZE: usize = 32_768;
const WIN_MASK: usize = WIN_SIZE - 1;
const PAGE_PTR: *mut u8 = 0x2000_8000 as *mut u8; // 2 KB current MCU flash page (0x2000_8000..0x2000_87FF)
const SPI_BUF_PTR: *mut u8 = 0x2000_8800 as *mut u8; // 256 B SPI prefetch buffer (0x2000_8800..0x2000_88FF)
const WANT_SHA_PTR: *mut u32 = 0x2000_8900 as *mut u32; // 32 B expected raw SHA-256 (8 x u32 big-endian words)
const WORK_PTR: *mut RamWork = 0x2000_8A00 as *mut RamWork; // Huffman + SHA-256 tables (~2 KB)
const RAM_TOP_SP: u32 = 0x2001_7000; // ~55 KB stack below `.ota_ram` at 0x2001_7000..0x2001_7FFF

const MAX_BITS: usize = 15;

// All lookup tables explicitly placed in `.ota_ram.rodata` so they are copied into SRAM with the code.
#[link_section = ".ota_ram.rodata"]
static LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258,
];
#[link_section = ".ota_ram.rodata"]
static LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
#[link_section = ".ota_ram.rodata"]
static DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
#[link_section = ".ota_ram.rodata"]
static DIST_EXTRA: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
#[link_section = ".ota_ram.rodata"]
static CLEN_ORDER: [u8; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
#[link_section = ".ota_ram.rodata"]
static MODEL_TAG_RAM: [u8; 12] = *b"RT-950      ";
#[link_section = ".ota_ram.rodata"]
static SHA_IV: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];
#[link_section = ".ota_ram.rodata"]
static SHA_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

#[repr(C)]
struct RamWork {
    ll_counts: [u16; 16],
    ll_syms: [u16; 288],
    d_counts: [u16; 16],
    d_syms: [u16; 32],
    c_counts: [u16; 16],
    c_syms: [u16; 19],
    lens: [u8; 320],
    clens: [u8; 19],
    offs: [u16; 16],
    // SHA-256 workspace (used during Pass 1 dry-run verification)
    sha_h: [u32; 8],
    sha_w: [u32; 64],
    sha_buf: [u8; 64],
    sha_n: usize,
    // Stream state
    spi_addr: u32,
    spi_rem: u32,
    spi_pos: usize,
    spi_len: usize,
    bitbuf: u32,
    bitcnt: u8,
    dry_run: bool,
    page0_ok: bool,
    led: bool,
    wpos: usize,
    written: u32,
    page_pos: usize,
    mcu_addr: u32,
    mcu_end: u32,
}

#[inline(always)]
unsafe fn rd(a: u32) -> u32 {
    unsafe { read_volatile(a as *const u32) }
}

#[inline(always)]
unsafe fn wr(a: u32, v: u32) {
    unsafe { write_volatile(a as *mut u32, v) }
}

#[inline(always)]
unsafe fn wdt_feed() {
    unsafe { wr(WDT_CMD, WDT_RELOAD) };
}

#[inline(always)]
unsafe fn spi2_xfer(b: u8) -> u8 {
    unsafe {
        while rd(SPI2_STS) & SPI_TDBE == 0 {}
        wr(SPI2_DT, b as u32);
        while rd(SPI2_STS) & SPI_RDBF == 0 {}
        rd(SPI2_DT) as u8
    }
}

#[inline(never)]
#[link_section = ".ota_ram.text"]
unsafe fn spi_next_byte(st: *mut RamWork) -> i32 {
    unsafe {
        let s = &mut *st;
        if s.spi_pos >= s.spi_len {
            if s.spi_rem == 0 {
                return -1;
            }
            let n = if s.spi_rem > 256 { 256 } else { s.spi_rem as usize };
            let a = s.spi_addr;
            wr(GPIOB_CLR, FLASH_CS_BIT); // CS low
            spi2_xfer(0x03); // READ
            spi2_xfer((a >> 16) as u8);
            spi2_xfer((a >> 8) as u8);
            spi2_xfer(a as u8);
            let mut i = 0usize;
            while i < n {
                write_volatile(SPI_BUF_PTR.add(i), spi2_xfer(0));
                i += 1;
            }
            wr(GPIOB_SCR, FLASH_CS_BIT); // CS high
            s.spi_addr = a + n as u32;
            s.spi_rem -= n as u32;
            s.spi_pos = 0;
            s.spi_len = n;
        }
        let b = read_volatile(SPI_BUF_PTR.add(s.spi_pos));
        s.spi_pos += 1;
        b as i32
    }
}

#[inline(never)]
#[link_section = ".ota_ram.text"]
unsafe fn get_bits(st: *mut RamWork, n: u8) -> i32 {
    unsafe {
        let s = &mut *st;
        while s.bitcnt < n {
            let b = spi_next_byte(st);
            if b < 0 {
                return -1;
            }
            s.bitbuf |= (b as u32) << s.bitcnt;
            s.bitcnt += 8;
        }
        let val = s.bitbuf & ((1u32 << n) - 1);
        s.bitbuf >>= n;
        s.bitcnt -= n;
        val as i32
    }
}

#[inline(never)]
#[link_section = ".ota_ram.text"]
unsafe fn build_huff(st: *mut RamWork, lens: *const u8, nlen: usize, counts: *mut u16, syms: *mut u16, max_syms: usize) -> bool {
    unsafe {
        let offs = (*st).offs.as_mut_ptr();
        let mut i = 0usize;
        while i <= MAX_BITS {
            write_volatile(counts.add(i), 0);
            i += 1;
        }
        i = 0;
        while i < nlen {
            let l = read_volatile(lens.add(i)) as usize;
            if l > MAX_BITS {
                return false;
            }
            let c = read_volatile(counts.add(l));
            write_volatile(counts.add(l), c + 1);
            i += 1;
        }
        write_volatile(offs.add(0), 0);
        write_volatile(offs.add(1), 0);
        i = 1;
        while i < MAX_BITS {
            let prev = read_volatile(offs.add(i)) + read_volatile(counts.add(i));
            write_volatile(offs.add(i + 1), prev);
            i += 1;
        }
        i = 0;
        while i < nlen {
            let l = read_volatile(lens.add(i)) as usize;
            if l != 0 {
                let idx = read_volatile(offs.add(l)) as usize;
                if idx >= max_syms {
                    return false;
                }
                write_volatile(syms.add(idx), i as u16);
                write_volatile(offs.add(l), (idx + 1) as u16);
            }
            i += 1;
        }
        true
    }
}

#[inline(never)]
#[link_section = ".ota_ram.text"]
unsafe fn decode_sym(st: *mut RamWork, counts: *const u16, syms: *const u16) -> i32 {
    unsafe {
        let s = &mut *st;
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        let mut bits = 1usize;
        while bits <= MAX_BITS {
            if s.bitcnt == 0 {
                let b = spi_next_byte(st);
                if b < 0 {
                    return -1;
                }
                s.bitbuf = b as u32;
                s.bitcnt = 8;
            }
            code |= (s.bitbuf & 1) as i32;
            s.bitbuf >>= 1;
            s.bitcnt -= 1;
            let count = read_volatile(counts.add(bits)) as i32;
            if code - count < first {
                return read_volatile(syms.add((index + (code - first)) as usize)) as i32;
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
            bits += 1;
        }
        -1
    }
}

#[inline(never)]
#[link_section = ".ota_ram.text"]
unsafe fn flash_program_page(addr: u32) -> bool {
    unsafe {
        // Hard safety guard: strictly inside app area, page aligned.
        #[allow(clippy::manual_range_contains)]
        if addr < MCU_APP_BASE || addr >= MCU_APP_END || (addr & (MCU_PAGE - 1)) != 0 {
            return false;
        }
        let bank = if addr < FLASH_BANK2_ADDR { 0 } else { FLASH_BANK2_OFF };
        let sts = FLASH_BASE + FLASH_STS_OFF + bank;
        let ctrl = FLASH_BASE + FLASH_CTRL_OFF + bank;
        let faddr = FLASH_BASE + FLASH_ADDR_OFF + bank;

        let mut tries = 0u32;
        while tries < 3 {
            wdt_feed();
            while rd(sts) & STS_OBF != 0 {}
            wr(sts, STS_CLEAR);

            // Erase 2 KB page
            wr(ctrl, CTRL_SECERS);
            wr(faddr, addr);
            wr(ctrl, CTRL_SECERS | CTRL_ERSTR);
            while rd(sts) & STS_OBF != 0 {}
            wr(ctrl, 0);
            wr(sts, STS_CLEAR);

            // Program 1024 halfwords (16-bit)
            wdt_feed();
            wr(ctrl, CTRL_FPRGM);
            let mut i = 0usize;
            while i < (MCU_PAGE as usize / 2) {
                let lo = read_volatile(PAGE_PTR.add(2 * i)) as u16;
                let hi = read_volatile(PAGE_PTR.add(2 * i + 1)) as u16;
                let hw = lo | (hi << 8);
                if hw != 0xFFFF {
                    write_volatile((addr as *mut u16).add(i), hw);
                    while rd(sts) & STS_OBF != 0 {}
                }
                i += 1;
            }
            wr(ctrl, 0);
            wr(sts, STS_CLEAR);

            // Verify every halfword
            let mut ok = true;
            let mut j = 0usize;
            while j < (MCU_PAGE as usize / 2) {
                let lo = read_volatile(PAGE_PTR.add(2 * j)) as u16;
                let hi = read_volatile(PAGE_PTR.add(2 * j + 1)) as u16;
                let want = lo | (hi << 8);
                let got = read_volatile((addr as *const u16).add(j));
                if got != want {
                    ok = false;
                    break;
                }
                j += 1;
            }
            if ok {
                return true;
            }
            tries += 1;
        }
        false
    }
}

#[inline(never)]
#[link_section = ".ota_ram.text"]
unsafe fn sha_block(st: *mut RamWork) {
    unsafe {
        let s = &mut *st;
        let b = s.sha_buf.as_ptr();
        let w = s.sha_w.as_mut_ptr();
        let mut i = 0usize;
        while i < 16 {
            let v = ((read_volatile(b.add(4 * i)) as u32) << 24)
                | ((read_volatile(b.add(4 * i + 1)) as u32) << 16)
                | ((read_volatile(b.add(4 * i + 2)) as u32) << 8)
                | (read_volatile(b.add(4 * i + 3)) as u32);
            write_volatile(w.add(i), v);
            i += 1;
        }
        while i < 64 {
            let w15 = read_volatile(w.add(i - 15));
            let w2 = read_volatile(w.add(i - 2));
            let s0 = w15.rotate_right(7) ^ w15.rotate_right(18) ^ (w15 >> 3);
            let s1 = w2.rotate_right(17) ^ w2.rotate_right(19) ^ (w2 >> 10);
            let v = read_volatile(w.add(i - 16))
                .wrapping_add(s0)
                .wrapping_add(read_volatile(w.add(i - 7)))
                .wrapping_add(s1);
            write_volatile(w.add(i), v);
            i += 1;
        }
        let hp = s.sha_h.as_mut_ptr();
        let mut a = read_volatile(hp.add(0));
        let mut bb = read_volatile(hp.add(1));
        let mut c = read_volatile(hp.add(2));
        let mut d = read_volatile(hp.add(3));
        let mut e = read_volatile(hp.add(4));
        let mut f = read_volatile(hp.add(5));
        let mut g = read_volatile(hp.add(6));
        let mut h = read_volatile(hp.add(7));
        i = 0;
        while i < 64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(read_volatile(SHA_K.as_ptr().add(i)))
                .wrapping_add(read_volatile(w.add(i)));
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & bb) ^ (a & c) ^ (bb & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = bb;
            bb = a;
            a = t1.wrapping_add(t2);
            i += 1;
        }
        write_volatile(hp.add(0), read_volatile(hp.add(0)).wrapping_add(a));
        write_volatile(hp.add(1), read_volatile(hp.add(1)).wrapping_add(bb));
        write_volatile(hp.add(2), read_volatile(hp.add(2)).wrapping_add(c));
        write_volatile(hp.add(3), read_volatile(hp.add(3)).wrapping_add(d));
        write_volatile(hp.add(4), read_volatile(hp.add(4)).wrapping_add(e));
        write_volatile(hp.add(5), read_volatile(hp.add(5)).wrapping_add(f));
        write_volatile(hp.add(6), read_volatile(hp.add(6)).wrapping_add(g));
        write_volatile(hp.add(7), read_volatile(hp.add(7)).wrapping_add(h));
    }
}

#[inline(never)]
#[link_section = ".ota_ram.text"]
unsafe fn check_page0(raw_len: u32) -> bool {
    unsafe {
        let sp = (read_volatile(PAGE_PTR.add(0)) as u32)
            | ((read_volatile(PAGE_PTR.add(1)) as u32) << 8)
            | ((read_volatile(PAGE_PTR.add(2)) as u32) << 16)
            | ((read_volatile(PAGE_PTR.add(3)) as u32) << 24);
        let rv = (read_volatile(PAGE_PTR.add(4)) as u32)
            | ((read_volatile(PAGE_PTR.add(5)) as u32) << 8)
            | ((read_volatile(PAGE_PTR.add(6)) as u32) << 16)
            | ((read_volatile(PAGE_PTR.add(7)) as u32) << 24);
        #[allow(clippy::manual_range_contains)]
        if sp < 0x2000_0400 || sp > 0x2001_8000 || (sp & 3) != 0 {
            return false;
        }
        #[allow(clippy::manual_range_contains)]
        if (rv & 1) == 0 || rv < MCU_APP_BASE || rv >= MCU_APP_BASE + raw_len {
            return false;
        }
        let mut i = 0usize;
        while i < 12 {
            let want = read_volatile(MODEL_TAG_RAM.as_ptr().add(i));
            if read_volatile(PAGE_PTR.add(0x3E0 + i)) != want || read_volatile(PAGE_PTR.add(0x7E0 + i)) != want {
                return false;
            }
            i += 1;
        }
        true
    }
}

#[inline(never)]
#[link_section = ".ota_ram.text"]
unsafe fn emit_byte(st: *mut RamWork, b: u8) -> bool {
    unsafe {
        let s = &mut *st;
        write_volatile(WIN_PTR.add(s.wpos), b);
        s.wpos = (s.wpos + 1) & WIN_MASK;
        s.written = s.written.wrapping_add(1);
        write_volatile(PAGE_PTR.add(s.page_pos), b);
        s.page_pos += 1;
        if s.dry_run {
            let n = s.sha_n;
            write_volatile(s.sha_buf.as_mut_ptr().add(n), b);
            s.sha_n = n + 1;
            if s.sha_n == 64 {
                sha_block(st);
                s.sha_n = 0;
            }
        }
        if s.page_pos == MCU_PAGE as usize {
            let addr = s.mcu_addr;
            if addr >= s.mcu_end {
                return false;
            }
            if s.dry_run {
                wdt_feed();
                if addr == MCU_APP_BASE {
                    s.page0_ok = check_page0(s.mcu_end - MCU_APP_BASE);
                    if !s.page0_ok {
                        return false;
                    }
                }
            } else {
                if !flash_program_page(addr) {
                    return false;
                }
                // Blink green LED every 2 pages (~4 KB) as live flashing progress.
                if ((addr >> 11) & 1) == 0 {
                    s.led = !s.led;
                    wr(if s.led { GPIOC_SCR } else { GPIOC_CLR }, LED_GREEN_BIT);
                }
            }
            s.mcu_addr = addr + MCU_PAGE;
            s.page_pos = 0;
        }
        true
    }
}

#[inline(never)]
#[link_section = ".ota_ram.text"]
unsafe fn inflate_stream(st: *mut RamWork, comp_len: u32, raw_len: u32, dry_run: bool) -> bool {
    unsafe {
        (*st).spi_addr = STAGE_DATA_ADDR;
        (*st).spi_rem = comp_len;
        (*st).spi_pos = 0;
        (*st).spi_len = 0;
        (*st).bitbuf = 0;
        (*st).bitcnt = 0;
        (*st).dry_run = dry_run;
        (*st).page0_ok = false;
        (*st).led = true;
        (*st).wpos = 0;
        (*st).written = 0;
        (*st).page_pos = 0;
        (*st).mcu_addr = MCU_APP_BASE;
        (*st).mcu_end = MCU_APP_BASE + raw_len;
        (*st).sha_n = 0;
        if dry_run {
            let mut i = 0usize;
            while i < 8 {
                write_volatile((*st).sha_h.as_mut_ptr().add(i), read_volatile(SHA_IV.as_ptr().add(i)));
                i += 1;
            }
        }

        let ll_c = (*st).ll_counts.as_mut_ptr();
        let ll_s = (*st).ll_syms.as_mut_ptr();
        let d_c = (*st).d_counts.as_mut_ptr();
        let d_s = (*st).d_syms.as_mut_ptr();
        let c_c = (*st).c_counts.as_mut_ptr();
        let c_s = (*st).c_syms.as_mut_ptr();
        let lens = (*st).lens.as_mut_ptr();
        let clens = (*st).clens.as_mut_ptr();

        loop {
            let bfinal = get_bits(st, 1);
            let btype = get_bits(st, 2);
            if bfinal < 0 || btype < 0 {
                return false;
            }
            if btype == 0 {
                let drop = (*st).bitcnt & 7;
                (*st).bitbuf >>= drop;
                (*st).bitcnt -= drop;
                let mut hdr = [0u8; 4];
                let mut k = 0usize;
                while k < 4 {
                    let b = if (*st).bitcnt >= 8 {
                        let v = (*st).bitbuf as u8;
                        (*st).bitbuf >>= 8;
                        (*st).bitcnt -= 8;
                        v as i32
                    } else {
                        spi_next_byte(st)
                    };
                    if b < 0 {
                        return false;
                    }
                    hdr[k] = b as u8;
                    k += 1;
                }
                let len = (hdr[0] as u16) | ((hdr[1] as u16) << 8);
                let nlen = (hdr[2] as u16) | ((hdr[3] as u16) << 8);
                if len != !nlen {
                    return false;
                }
                let mut i = 0u16;
                while i < len {
                    let b = if (*st).bitcnt >= 8 {
                        let v = (*st).bitbuf as u8;
                        (*st).bitbuf >>= 8;
                        (*st).bitcnt -= 8;
                        v as i32
                    } else {
                        spi_next_byte(st)
                    };
                    if b < 0 || !emit_byte(st, b as u8) {
                        return false;
                    }
                    i += 1;
                }
            } else if btype == 1 || btype == 2 {
                if btype == 1 {
                    let mut i = 0usize;
                    while i < 144 {
                        write_volatile(lens.add(i), 8);
                        i += 1;
                    }
                    while i < 256 {
                        write_volatile(lens.add(i), 9);
                        i += 1;
                    }
                    while i < 280 {
                        write_volatile(lens.add(i), 7);
                        i += 1;
                    }
                    while i < 288 {
                        write_volatile(lens.add(i), 8);
                        i += 1;
                    }
                    build_huff(st, lens, 288, ll_c, ll_s, 288);
                    i = 0;
                    while i < 30 {
                        write_volatile(lens.add(i), 5);
                        i += 1;
                    }
                    build_huff(st, lens, 30, d_c, d_s, 32);
                } else {
                    let hlit = get_bits(st, 5);
                    let hdist = get_bits(st, 5);
                    let hclen = get_bits(st, 4);
                    if hlit < 0 || hdist < 0 || hclen < 0 {
                        return false;
                    }
                    let nlit = hlit as usize + 257;
                    let ndist = hdist as usize + 1;
                    let nclen = hclen as usize + 4;
                    if nlit > 286 || ndist > 30 {
                        return false;
                    }
                    let mut i = 0usize;
                    while i < 19 {
                        write_volatile(clens.add(i), 0);
                        i += 1;
                    }
                    i = 0;
                    while i < nclen {
                        let v = get_bits(st, 3);
                        if v < 0 {
                            return false;
                        }
                        let pos = read_volatile(CLEN_ORDER.as_ptr().add(i)) as usize;
                        write_volatile(clens.add(pos), v as u8);
                        i += 1;
                    }
                    if !build_huff(st, clens, 19, c_c, c_s, 19) {
                        return false;
                    }
                    let total = nlit + ndist;
                    i = 0;
                    while i < total {
                        let sym = decode_sym(st, c_c, c_s);
                        if sym < 0 {
                            return false;
                        }
                        if sym < 16 {
                            write_volatile(lens.add(i), sym as u8);
                            i += 1;
                        } else if sym == 16 {
                            let ex = get_bits(st, 2);
                            if i == 0 || ex < 0 {
                                return false;
                            }
                            let rep = ex as usize + 3;
                            let prev = read_volatile(lens.add(i - 1));
                            let mut r = 0usize;
                            while r < rep && i < total {
                                write_volatile(lens.add(i), prev);
                                i += 1;
                                r += 1;
                            }
                        } else if sym == 17 || sym == 18 {
                            let ex = get_bits(st, if sym == 17 { 3 } else { 7 });
                            if ex < 0 {
                                return false;
                            }
                            let rep = ex as usize + if sym == 17 { 3 } else { 11 };
                            let mut r = 0usize;
                            while r < rep && i < total {
                                write_volatile(lens.add(i), 0);
                                i += 1;
                                r += 1;
                            }
                        } else {
                            return false;
                        }
                    }
                    if !build_huff(st, lens, nlit, ll_c, ll_s, 288) || !build_huff(st, lens.add(nlit), ndist, d_c, d_s, 32) {
                        return false;
                    }
                }
                loop {
                    let sym = decode_sym(st, ll_c, ll_s);
                    if sym < 0 {
                        return false;
                    }
                    if sym < 256 {
                        if !emit_byte(st, sym as u8) {
                            return false;
                        }
                    } else if sym == 256 {
                        break;
                    } else if sym <= 285 {
                        let li = (sym - 257) as usize;
                        let lex = read_volatile(LEN_EXTRA.as_ptr().add(li));
                        let extra = if lex > 0 { get_bits(st, lex) } else { 0 };
                        if extra < 0 {
                            return false;
                        }
                        let len = read_volatile(LEN_BASE.as_ptr().add(li)) as usize + extra as usize;
                        let dsym = decode_sym(st, d_c, d_s);
                        if !(0..30).contains(&dsym) {
                            return false;
                        }
                        let dex = read_volatile(DIST_EXTRA.as_ptr().add(dsym as usize));
                        let dextra = if dex > 0 { get_bits(st, dex) } else { 0 };
                        if dextra < 0 {
                            return false;
                        }
                        let dist = read_volatile(DIST_BASE.as_ptr().add(dsym as usize)) as usize + dextra as usize;
                        if dist == 0 || dist > WIN_SIZE {
                            return false;
                        }
                        let mut k = 0usize;
                        while k < len {
                            let idx = (*st).wpos.wrapping_sub(dist) & WIN_MASK;
                            let b = read_volatile(WIN_PTR.add(idx));
                            if !emit_byte(st, b) {
                                return false;
                            }
                            k += 1;
                        }
                    } else {
                        return false;
                    }
                }
            } else {
                return false;
            }
            if bfinal != 0 {
                return (*st).written == raw_len && (*st).page_pos == 0;
            }
        }
    }
}

#[inline(never)]
#[link_section = ".ota_ram.text"]
unsafe extern "C" fn ram_entry(comp_len: u32, raw_len: u32) -> ! {
    unsafe {
        let st = WORK_PTR;
        wdt_feed();

        // Pass 1 (dry-run): full inflate + page-0 vector/model-tag check + SHA-256 verification
        // in SRAM BEFORE unlocking or touching a single byte of internal MCU flash.
        let mut verified = inflate_stream(st, comp_len, raw_len, true) && (*st).page0_ok;
        if verified {
            // Finalise SHA-256: raw_len is a multiple of 2048 (and 64), so sha_n == 0 here.
            let bp = (*st).sha_buf.as_mut_ptr();
            write_volatile(bp.add(0), 0x80);
            let mut i = 1usize;
            while i < 56 {
                write_volatile(bp.add(i), 0);
                i += 1;
            }
            let bits = (raw_len as u64) << 3;
            write_volatile(bp.add(56), (bits >> 56) as u8);
            write_volatile(bp.add(57), (bits >> 48) as u8);
            write_volatile(bp.add(58), (bits >> 40) as u8);
            write_volatile(bp.add(59), (bits >> 32) as u8);
            write_volatile(bp.add(60), (bits >> 24) as u8);
            write_volatile(bp.add(61), (bits >> 16) as u8);
            write_volatile(bp.add(62), (bits >> 8) as u8);
            write_volatile(bp.add(63), bits as u8);
            sha_block(st);

            let hp = (*st).sha_h.as_ptr();
            i = 0;
            while i < 8 {
                if read_volatile(hp.add(i)) != read_volatile(WANT_SHA_PTR.add(i)) {
                    verified = false;
                    break;
                }
                i += 1;
            }
        }

        if verified {
            // Ensure HICK (internal RC oscillator used by the AT32F403A flash controller) is running.
            wdt_feed();
            wr(CRM_CTRL, rd(CRM_CTRL) | CRM_CTRL_HICKEN);
            while rd(CRM_CTRL) & CRM_CTRL_HICKSTBL == 0 {}

            // Unlock both Flash banks once.
            wr(FLASH_BASE + FLASH_UNLOCK_OFF, KEY1);
            wr(FLASH_BASE + FLASH_UNLOCK_OFF, KEY2);
            wr(FLASH_BASE + FLASH_UNLOCK_OFF + FLASH_BANK2_OFF, KEY1);
            wr(FLASH_BASE + FLASH_UNLOCK_OFF + FLASH_BANK2_OFF, KEY2);

            // Pass 2: stream-inflate from SPI flash directly into 2 KB MCU flash pages.
            let _ = inflate_stream(st, comp_len, raw_len, false);

            // Lock both Flash banks.
            wr(FLASH_BASE + FLASH_CTRL_OFF, CTRL_OPLK);
            wr(FLASH_BASE + FLASH_CTRL_OFF + FLASH_BANK2_OFF, CTRL_OPLK);
        }

        wr(GPIOC_CLR, LED_GREEN_BIT);
        asm!("dsb sy", options(nostack));
        wr(SCB_AIRCR, 0x05FA_0004);
        asm!("dsb sy", options(nostack));
        loop {
            asm!("nop", options(nostack));
        }
    }
}

extern "C" {
    static __sota_ram: u32;
    static __eota_ram: u32;
    static __siota_ram: u32;
}

/// Copies `.ota_ram` from slow flash into `0x2001_7000`, resets MSP below `.ota_ram`, and jumps into
/// `ram_entry(comp_len, raw_len)`. Never returns; ends in a hardware system reset.
///
/// Inside RAM, `ram_entry` runs a full dry-run inflate + page-0 vector/model-tag check + raw SHA-256
/// verification before unlocking or erasing a single byte of MCU flash.
pub unsafe fn launch(comp_len: u32, raw_len: u32, raw_sha: &[u8; 32]) -> ! {
    // Decode expected raw SHA-256 into 8 big-endian words on stack before disabling interrupts / clobbering `.bss`.
    let mut want = [0u32; 8];
    let mut k = 0usize;
    while k < 8 {
        want[k] = u32::from_be_bytes([
            raw_sha[4 * k],
            raw_sha[4 * k + 1],
            raw_sha[4 * k + 2],
            raw_sha[4 * k + 3],
        ]);
        k += 1;
    }
    unsafe {
        cortex_m::interrupt::disable();
        wr(SYST_CSR, 0);
        let mut i = 0u32;
        while i < 8 {
            wr(NVIC_ICER + i * 4, 0xFFFF_FFFF);
            wr(NVIC_ICPR + i * 4, 0xFFFF_FFFF);
            i += 1;
        }
        wdt_feed();
        k = 0;
        while k < 8 {
            write_volatile(WANT_SHA_PTR.add(k), want[k]);
            k += 1;
        }
        // Switch MSP below `.ota_ram` (0x2001_7000), copy `.ota_ram` words from flash LMA (`__siota_ram`)
        // to SRAM VMA (`__sota_ram` = 0x2001_7000) using registers only (zero stack touches), then branch into RAM.
        let dst = core::ptr::addr_of!(__sota_ram) as u32;
        let end = core::ptr::addr_of!(__eota_ram) as u32;
        let src = core::ptr::addr_of!(__siota_ram) as u32;
        let entry = ram_entry as *const () as usize as u32;
        asm!(
            "msr msp, r12",
            "isb sy",
            "2:",
            "cmp r2, r3",
            "bhs 3f",
            "ldr r8, [r4], #4",
            "str r8, [r2], #4",
            "b 2b",
            "3:",
            "dsb sy",
            "isb sy",
            "bx r5",
            in("r0") comp_len,
            in("r1") raw_len,
            in("r2") dst,
            in("r3") end,
            in("r4") src,
            in("r5") entry,
            in("r12") RAM_TOP_SP,
            options(noreturn)
        );
    }
}
