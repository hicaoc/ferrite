//! Wireless / Bluetooth OTA protocol (`msg::OTA = 0x65`) and staging metadata.
//!
//! Stages a `deflate-raw` compressed RT-950 Pro MCU image in the SPI flash `SSTV` region
//! (`0x15D000..0x210000`, 716 KB total: 4 KB header + 712 KB compressed data), completely inside
//! `layout::WRITABLE` and never touching `CALIBRATION`, `BOOT_FONTS`, or `UPDATE_AREA`.
//!
//! Flow:
//! 1. `BEGIN`: declares `raw_len`, `comp_len`, `raw_sha256`, `comp_sha256`. Radio stops RF/store
//!    and enters dedicated OTA mode; if SPI already holds the same header, `resumed = 1`.
//! 2. `SECTOR_CRC`: optional per-4 KB sector CRC query for resuming an interrupted transfer.
//! 3. `CHUNK`: streams 1..=224 byte chunks into a 4 KB RAM sector buffer (pipelined with no reply
//!    when `flags & 1 == 0` for maximum BLE throughput).
//! 4. `COMMIT`: checks chunk bitmask + CRC-32 in RAM; if missing chunks or CRC mismatch, replies
//!    `Status::Invalid` + received chunk bitmask (`u32`) for selective retransmit without touching
//!    SPI flash; if valid, erases & programs the 4 KB SPI sector and replies `Status::Ok`.
//! 5. `APPLY`: verifies `comp_sha256`, runs a full dry-run inflate checking `raw_len`, `RT-950`
//!    model tags at `0x3E0` & `0x7E0`, initial SP & Thumb reset vector, and `raw_sha256`; only
//!    then replies `Status::Ok` and jumps into the RAM-resident MCU flasher.
//! 6. `ABORT`: exits OTA mode and reboots cleanly back into the existing firmware.

use crate::layout::SSTV;
use crate::part::crc32;

pub const OP_BEGIN: u8 = 0;
pub const OP_SECTOR_CRC: u8 = 1;
pub const OP_CHUNK: u8 = 2;
pub const OP_COMMIT: u8 = 3;
pub const OP_APPLY: u8 = 4;
pub const OP_ABORT: u8 = 5;

/// Flag bit 0 in `OP_CHUNK`: request an explicit `Status::Ok` answer for this chunk.
pub const FLAG_ACK: u8 = 1;

/// SPI staging region (`SSTV`: `0x15D000..0x210000`, 716 KB).
pub const STAGE_HEADER_ADDR: u32 = SSTV.start;
pub const STAGE_DATA_ADDR: u32 = SSTV.start + SECTOR;
pub const STAGE_DATA_MAX: u32 = (SSTV.end - SSTV.start) - SECTOR; // 712 KB = 729,088 B
pub const SECTOR: u32 = 4096;
pub const CHUNK_MAX: usize = 224;
/// Chunks per 4 KB sector: ceil(4096 / 224) = 19 (18 × 224 + 64).
pub const CHUNKS_PER_SECTOR: u8 = 19;

/// RT-950 Pro MCU internal flash bounds (strictly above bootloader 0x08000000..0x08002FFF and
/// strictly below stock's marker sector 0x080F0000; 948 KB max).
pub const MCU_APP_BASE: u32 = 0x0800_3000;
pub const MCU_APP_END: u32 = 0x080F_0000;
pub const MCU_APP_MAX: u32 = MCU_APP_END - MCU_APP_BASE; // 970,752 B = 948 KB
pub const MCU_PAGE: u32 = 2048;
pub const MODEL_TAG: &[u8; 12] = b"RT-950      ";
pub const MODEL_OFF: usize = 0x3E0;
pub const MODEL_OFF_BOOT: usize = 0x7E0;

pub const HEADER_MAGIC: &[u8; 4] = b"FOTA";
pub const HEADER_VERSION: u16 = 1;
pub const HEADER_LEN: usize = 84;

/// Staged OTA metadata written to `STAGE_HEADER_ADDR`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Meta {
    pub raw_len: u32,
    pub comp_len: u32,
    pub raw_sha256: [u8; 32],
    pub comp_sha256: [u8; 32],
}

impl Meta {
    pub fn valid(&self) -> bool {
        self.raw_len >= MCU_PAGE
            && self.raw_len <= MCU_APP_MAX
            && self.raw_len.is_multiple_of(MCU_PAGE)
            && self.comp_len >= 16
            && self.comp_len <= STAGE_DATA_MAX
    }

    pub fn sectors(&self) -> u16 {
        self.comp_len.div_ceil(SECTOR) as u16
    }

    pub fn sector_len(&self, idx: u16) -> Option<usize> {
        let off = idx as u32 * SECTOR;
        if off >= self.comp_len {
            return None;
        }
        Some((self.comp_len - off).min(SECTOR) as usize)
    }

    pub fn sector_addr(&self, idx: u16) -> Option<u32> {
        self.sector_len(idx)?;
        Some(STAGE_DATA_ADDR + idx as u32 * SECTOR)
    }

    pub fn expected_chunk_mask(&self, idx: u16) -> Option<u32> {
        let len = self.sector_len(idx)?;
        let n = len.div_ceil(CHUNK_MAX);
        Some((1u32 << n) - 1)
    }

    pub fn encode_header(&self) -> [u8; HEADER_LEN] {
        let mut b = [0u8; HEADER_LEN];
        b[0..4].copy_from_slice(HEADER_MAGIC);
        b[4..6].copy_from_slice(&HEADER_VERSION.to_le_bytes());
        b[8..12].copy_from_slice(&self.raw_len.to_le_bytes());
        b[12..16].copy_from_slice(&self.comp_len.to_le_bytes());
        b[16..48].copy_from_slice(&self.raw_sha256);
        b[48..80].copy_from_slice(&self.comp_sha256);
        let c = crc32(0, &b[..80]);
        b[80..84].copy_from_slice(&c.to_le_bytes());
        b
    }

    pub fn decode_header(b: &[u8]) -> Option<Self> {
        if b.len() < HEADER_LEN || &b[0..4] != HEADER_MAGIC {
            return None;
        }
        let ver = u16::from_le_bytes([b[4], b[5]]);
        if ver != HEADER_VERSION {
            return None;
        }
        let c = u32::from_le_bytes([b[80], b[81], b[82], b[83]]);
        if crc32(0, &b[..80]) != c {
            return None;
        }
        let raw_len = u32::from_le_bytes([b[8], b[9], b[10], b[11]]);
        let comp_len = u32::from_le_bytes([b[12], b[13], b[14], b[15]]);
        let mut raw_sha256 = [0u8; 32];
        let mut comp_sha256 = [0u8; 32];
        raw_sha256.copy_from_slice(&b[16..48]);
        comp_sha256.copy_from_slice(&b[48..80]);
        let m = Meta { raw_len, comp_len, raw_sha256, comp_sha256 };
        m.valid().then_some(m)
    }
}

/// Parsed `msg::OTA` request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Req<'a> {
    Begin(Meta),
    SectorCrc(u16),
    Chunk { sector: u16, chunk: u8, flags: u8, data: &'a [u8] },
    Commit { sector: u16, crc: u32 },
    Apply,
    Abort,
}

fn le16(b: &[u8]) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(..2)?.try_into().ok()?))
}

fn le32(b: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(..4)?.try_into().ok()?))
}

pub fn parse(p: &[u8]) -> Option<Req<'_>> {
    let (&op, rest) = p.split_first()?;
    match op {
        OP_BEGIN if rest.len() == 72 => {
            let raw_len = le32(&rest[0..4])?;
            let comp_len = le32(&rest[4..8])?;
            let mut raw_sha256 = [0u8; 32];
            let mut comp_sha256 = [0u8; 32];
            raw_sha256.copy_from_slice(&rest[8..40]);
            comp_sha256.copy_from_slice(&rest[40..72]);
            Some(Req::Begin(Meta { raw_len, comp_len, raw_sha256, comp_sha256 }))
        }
        OP_SECTOR_CRC if rest.len() == 2 => Some(Req::SectorCrc(le16(rest)?)),
        OP_CHUNK if rest.len() > 4 && rest.len() <= 4 + CHUNK_MAX => Some(Req::Chunk {
            sector: le16(&rest[0..2])?,
            chunk: rest[2],
            flags: rest[3],
            data: &rest[4..],
        }),
        OP_COMMIT if rest.len() == 6 => Some(Req::Commit { sector: le16(&rest[0..2])?, crc: le32(&rest[2..6])? }),
        OP_APPLY if rest.is_empty() => Some(Req::Apply),
        OP_ABORT if rest.is_empty() => Some(Req::Abort),
        _ => None,
    }
}

/// Checks the first 2 KB page of a decompressed RT-950 Pro MCU image before flashing:
/// initial SP in SRAM, Thumb reset vector inside the image, and both `"RT-950      "` model tags.
pub fn check_first_page(page0: &[u8], raw_len: u32) -> Result<(), &'static str> {
    if page0.len() < MODEL_OFF_BOOT + MODEL_TAG.len() {
        return Err("image too short");
    }
    let sp = u32::from_le_bytes([page0[0], page0[1], page0[2], page0[3]]);
    let reset = u32::from_le_bytes([page0[4], page0[5], page0[6], page0[7]]);
    if sp & 0x2FFE_0000 != 0x2000_0000 {
        return Err("bad initial SP");
    }
    if reset & 1 == 0 || (reset & !1) < MCU_APP_BASE || (reset & !1) >= MCU_APP_BASE + raw_len {
        return Err("bad reset vector");
    }
    if &page0[MODEL_OFF..MODEL_OFF + 12] != MODEL_TAG {
        return Err("bad model tag at 0x3E0");
    }
    if &page0[MODEL_OFF_BOOT..MODEL_OFF_BOOT + 12] != MODEL_TAG {
        return Err("bad model tag at 0x7E0");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meta_header_roundtrip() {
        let m = Meta {
            raw_len: 766 * 1024,
            comp_len: 590 * 1024,
            raw_sha256: [0x11; 32],
            comp_sha256: [0x22; 32],
        };
        assert!(m.valid());
        assert_eq!(m.sectors(), 148);
        assert_eq!(m.sector_len(0), Some(4096));
        assert_eq!(m.sector_len(147), Some(2048));
        assert_eq!(m.sector_len(148), None);
        assert_eq!(m.expected_chunk_mask(0), Some((1 << 19) - 1));
        assert_eq!(m.expected_chunk_mask(147), Some((1 << 10) - 1));
        let h = m.encode_header();
        assert_eq!(Meta::decode_header(&h), Some(m));
        let mut bad = h;
        bad[10] ^= 1;
        assert_eq!(Meta::decode_header(&bad), None);
    }

    #[test]
    fn first_page_checks() {
        let mut p = [0u8; 2048];
        p[0..4].copy_from_slice(&0x2001_8000u32.to_le_bytes());
        p[4..8].copy_from_slice(&(MCU_APP_BASE + 0x801).to_le_bytes());
        p[MODEL_OFF..MODEL_OFF + 12].copy_from_slice(MODEL_TAG);
        p[MODEL_OFF_BOOT..MODEL_OFF_BOOT + 12].copy_from_slice(MODEL_TAG);
        assert_eq!(check_first_page(&p, 768 * 1024), Ok(()));
        p[MODEL_OFF_BOOT] = b'X';
        assert!(check_first_page(&p, 768 * 1024).is_err());
    }

    #[test]
    fn stage_region_is_writable_and_safe() {
        assert!(crate::layout::writable(STAGE_HEADER_ADDR, SECTOR + STAGE_DATA_MAX));
        assert!(STAGE_DATA_ADDR + STAGE_DATA_MAX <= crate::layout::SSTV.end);
        assert_eq!(MCU_APP_BASE, 0x0800_3000);
        assert_eq!(MCU_APP_END, 0x080F_0000);
    }
}
