//! Wireless / Bluetooth OTA task (RT-950 Pro only): receives a `deflate-raw` compressed MCU image
//! into the SPI flash staging area (`SSTV`, 716 KB) with 4 KB RAM sector buffering and selective
//! chunk retransmit, runs a full dry-run inflate + SHA-256 + header verification before touching
//! internal flash, then launches [`crate::ota_ram::launch`] to self-flash from RAM and reset.

#![cfg(not(feature = "radio-rm08"))]

use crate::board::{LED_ACTIVE_HIGH, LED_GREEN};
use crate::chan::{BT_IN, BT_OUT, TERM_IN, TERM_OUT};
use crate::ring::Ring;
use crate::store::Store;
use embassy_time::Timer;
use ferrite_app::lights::{xfer_flash, XFER_LINGER_MS};
use ferrite_app::ports::Port;
use ferrite_core::inflate::Inflater;
use ferrite_core::link::{self as wire, msg, Status, MAX_PAYLOAD, MAX_WIRE};
use ferrite_core::ota::{
    self, check_first_page, Meta, Req, CHUNK_MAX, FLAG_ACK, HEADER_LEN, MCU_PAGE, SECTOR, STAGE_DATA_ADDR,
    STAGE_HEADER_ADDR,
};
use ferrite_core::part::crc32;
use ferrite_core::sha256::Sha256;
use ferrite_core::VERSION;
use ferrite_store::Nor;
use ferrite_ui::boot::{self, BootInfo};
use ferrite_ui::panel::Panel;
use ferrite_ui::text::Buf;

fn now_ms() -> u32 {
    embassy_time::Instant::now().as_millis() as u32
}

fn screen(lcd: &mut impl Panel, note: &[u8]) {
    let b = BootInfo {
        version: VERSION,
        callsign: None,
        line: Some(b"Bluetooth Update"),
        owner: None,
        checks: &[],
        note: Some(note),
    };
    boot::draw(lcd, &b);
}

fn rings(port: Port) -> (&'static Ring<'static>, &'static Ring<'static>) {
    match port {
        Port::Cable => (&TERM_IN, &TERM_OUT),
        Port::Bt => (&BT_IN, &BT_OUT),
    }
}

async fn send(port: Port, ty: u8, seq: u8, ans: &[u8]) {
    let mut w = [0u8; MAX_WIRE];
    let Some(k) = wire::build(ty | wire::ANSWER, seq, ans, &mut w) else { return };
    let (_, out) = rings(port);
    while (out.room() as usize) < k {
        Timer::after_millis(1).await;
    }
    for &c in &w[..k] {
        out.put(c);
    }
    if port == Port::Cable {
        crate::hal::uart::tx_ring(crate::report::UART_CPS, &TERM_OUT);
    }
}

async fn wait_nor<N: Nor>(nor: &mut N) -> bool {
    loop {
        match nor.busy() {
            Ok(true) => Timer::after_millis(1).await,
            Ok(false) => return true,
            Err(_) => return false,
        }
    }
}

async fn erase_and_program<N: Nor>(nor: &mut N, addr: u32, data: &[u8]) -> bool {
    if nor.start_erase(addr).is_err() || !wait_nor(nor).await {
        return false;
    }
    let mut off = 0usize;
    while off < data.len() {
        let n = (data.len() - off).min(256);
        if nor.start_program(addr + off as u32, &data[off..off + n]).is_err() || !wait_nor(nor).await {
            return false;
        }
        off += n;
    }
    true
}

/// Full dry-run verification of the staged compressed image in SPI flash BEFORE touching MCU flash.
/// Non-async so the 33.5 KB `Inflater` lives on the stack only during verification, never in the task future.
#[inline(never)]
fn verify_staged<N: Nor>(nor: &mut N, meta: &Meta) -> Result<(), &'static str> {
    // 1. Verify SHA-256 of the compressed stream in SPI flash.
    let mut csha = Sha256::new();
    let mut buf = [0u8; 256];
    let mut off = 0u32;
    while off < meta.comp_len {
        let n = (meta.comp_len - off).min(buf.len() as u32) as usize;
        nor.read(STAGE_DATA_ADDR + off, &mut buf[..n]).map_err(|_| "spi read failed")?;
        csha.update(&buf[..n]);
        off += n as u32;
        if (off & 0x3FFF) == 0 {
            crate::hal::wdt::feed();
        }
    }
    if csha.finish() != meta.comp_sha256 {
        return Err("compressed sha256 mismatch");
    }

    // 2. Dry-run inflate the entire stream, checking length, first 2 KB page (vectors + model tags) and raw SHA-256.
    let mut inf = Inflater::new();
    let mut rsha = Sha256::new();
    let mut page0 = [0u8; MCU_PAGE as usize];
    let mut spi_off = 0u32;
    let mut spi_pos = 0usize;
    let mut spi_len = 0usize;
    let mut spi_err = false;
    let mut out_len = 0u32;
    let mut out_buf = [0u8; 64];
    let mut out_pos = 0usize;

    let got = inf.inflate(
        &mut || {
            if spi_pos >= spi_len {
                if spi_off >= meta.comp_len {
                    return None;
                }
                let n = (meta.comp_len - spi_off).min(buf.len() as u32) as usize;
                if nor.read(STAGE_DATA_ADDR + spi_off, &mut buf[..n]).is_err() {
                    spi_err = true;
                    return None;
                }
                spi_off += n as u32;
                spi_pos = 0;
                spi_len = n;
                if (spi_off & 0x1FFF) == 0 {
                    crate::hal::wdt::feed();
                }
            }
            let b = buf[spi_pos];
            spi_pos += 1;
            Some(b)
        },
        &mut |b| {
            if out_len >= meta.raw_len {
                return false;
            }
            if (out_len as usize) < page0.len() {
                page0[out_len as usize] = b;
            }
            out_buf[out_pos] = b;
            out_pos += 1;
            if out_pos == out_buf.len() {
                rsha.update(&out_buf);
                out_pos = 0;
            }
            out_len += 1;
            true
        },
    );
    if spi_err {
        return Err("spi read failed during inflate");
    }
    if out_pos > 0 {
        rsha.update(&out_buf[..out_pos]);
    }
    let Some(total) = got else {
        return Err("deflate stream corrupt");
    };
    if total != meta.raw_len {
        return Err("decompressed length mismatch");
    }
    check_first_page(&page0, meta.raw_len)?;
    if rsha.finish() != meta.raw_sha256 {
        return Err("firmware sha256 mismatch");
    }
    Ok(())
}

/// Runs the OTA session from the accepted `BEGIN` on; never returns (always resets).
#[allow(clippy::await_holding_refcell_ref)]
pub async fn run(store: &'static Store, lcd: &mut impl Panel, port: Port, seq: u8, meta: Meta, leds: bool) -> ! {
    while !store.idle() {
        Timer::after_millis(10).await;
    }
    screen(lcd, b"Receiving firmware...");

    let mut hdr = [0u8; HEADER_LEN];
    let resumed = store.nor().read(STAGE_HEADER_ADDR, &mut hdr).is_ok() && Meta::decode_header(&hdr) == Some(meta);
    if !resumed {
        let enc = meta.encode_header();
        if !erase_and_program(&mut *store.nor(), STAGE_HEADER_ADDR, &enc).await {
            let err = [Status::Refused as u8];
            send(port, msg::OTA, seq, &err).await;
            Timer::after_millis(300).await;
            cortex_m::peripheral::SCB::sys_reset();
        }
    }

    let sectors_total = meta.sectors();
    let mut begin_ans = [0u8; 7];
    begin_ans[0] = Status::Ok as u8;
    begin_ans[1] = CHUNK_MAX as u8;
    begin_ans[2..4].copy_from_slice(&(SECTOR as u16).to_le_bytes());
    begin_ans[4] = resumed as u8;
    begin_ans[5..7].copy_from_slice(&sectors_total.to_le_bytes());
    send(port, msg::OTA, seq, &begin_ans).await;

    let (rx_ring, out_ring) = rings(port);
    let mut sector_buf = [0xFFu8; SECTOR as usize];
    let mut active_sector: Option<u16> = None;
    let mut rx_mask: u32 = 0;
    let mut rx = [0u8; MAX_WIRE];
    let mut rn = 0usize;
    let mut overflow = false;
    let mut ans = [0u8; MAX_PAYLOAD];
    let mut last = now_ms();
    let mut last_shown = u16::MAX;

    loop {
        let Some(b) = rx_ring.get() else {
            let now = now_ms();
            let on = leds && now.wrapping_sub(last) < XFER_LINGER_MS && xfer_flash(now).0;
            LED_GREEN.write(on == LED_ACTIVE_HIGH);
            Timer::after_millis(1).await;
            continue;
        };
        if b != 0 {
            if rn < rx.len() {
                rx[rn] = b;
                rn += 1;
            } else {
                overflow = true;
            }
            continue;
        }
        let len = core::mem::take(&mut rn);
        if len == 0 || core::mem::take(&mut overflow) {
            continue;
        }
        last = now_ms();
        let frame = match wire::parse(&mut rx[..len]) {
            Err(e) => {
                ans[0] = Status::BadFrame as u8;
                send(port, e.ty, e.seq, &ans[..1]).await;
                continue;
            }
            Ok(f) => f,
        };
        if frame.ty != msg::OTA {
            ans[0] = Status::Busy as u8;
            send(port, frame.ty, frame.seq, &ans[..1]).await;
            continue;
        }
        let fseq = frame.seq;
        let Some(req) = ota::parse(frame.payload) else {
            ans[0] = Status::BadArg as u8;
            send(port, msg::OTA, fseq, &ans[..1]).await;
            continue;
        };

        match req {
            Req::Begin(m2) => {
                if m2 == meta {
                    send(port, msg::OTA, fseq, &begin_ans).await;
                } else {
                    ans[0] = Status::Busy as u8;
                    send(port, msg::OTA, fseq, &ans[..1]).await;
                }
            }
            Req::SectorCrc(idx) => {
                if let (Some(addr), Some(slen)) = (meta.sector_addr(idx), meta.sector_len(idx)) {
                    active_sector = None;
                    rx_mask = 0;
                    if store.nor().read(addr, &mut sector_buf[..slen]).is_ok() {
                        let c = crc32(0, &sector_buf[..slen]);
                        ans[0] = Status::Ok as u8;
                        ans[1..5].copy_from_slice(&c.to_le_bytes());
                        send(port, msg::OTA, fseq, &ans[..5]).await;
                    } else {
                        ans[0] = Status::Refused as u8;
                        send(port, msg::OTA, fseq, &ans[..1]).await;
                    }
                } else {
                    ans[0] = Status::BadArg as u8;
                    send(port, msg::OTA, fseq, &ans[..1]).await;
                }
            }
            Req::Chunk { sector, chunk, flags, data } => {
                let valid = meta.sector_len(sector).is_some_and(|slen| {
                    let off = chunk as usize * CHUNK_MAX;
                    chunk < 32 && off + data.len() <= slen
                });
                if !valid {
                    if flags & FLAG_ACK != 0 {
                        ans[0] = Status::BadArg as u8;
                        send(port, msg::OTA, fseq, &ans[..1]).await;
                    }
                    continue;
                }
                let slen = meta.sector_len(sector).unwrap_or(0);
                if active_sector != Some(sector) {
                    active_sector = Some(sector);
                    rx_mask = 0;
                    sector_buf[..slen].fill(0xFF);
                }
                let off = chunk as usize * CHUNK_MAX;
                sector_buf[off..off + data.len()].copy_from_slice(data);
                rx_mask |= 1u32 << chunk;
                if flags & FLAG_ACK != 0 {
                    ans[0] = Status::Ok as u8;
                    send(port, msg::OTA, fseq, &ans[..1]).await;
                }
            }
            Req::Commit { sector, crc } => {
                let (Some(addr), Some(slen), Some(want_mask)) =
                    (meta.sector_addr(sector), meta.sector_len(sector), meta.expected_chunk_mask(sector))
                else {
                    ans[0] = Status::BadArg as u8;
                    send(port, msg::OTA, fseq, &ans[..1]).await;
                    continue;
                };
                if active_sector != Some(sector) || (rx_mask & want_mask) != want_mask {
                    ans[0] = Status::Invalid as u8;
                    let m = if active_sector == Some(sector) { rx_mask } else { 0 };
                    ans[1..5].copy_from_slice(&m.to_le_bytes());
                    send(port, msg::OTA, fseq, &ans[..5]).await;
                    continue;
                }
                let got_crc = crc32(0, &sector_buf[..slen]);
                if got_crc != crc {
                    ans[0] = Status::Invalid as u8;
                    ans[1..5].copy_from_slice(&0u32.to_le_bytes()); // CRC mismatch: resend whole sector
                    send(port, msg::OTA, fseq, &ans[..5]).await;
                    continue;
                }
                if !erase_and_program(&mut *store.nor(), addr, &sector_buf[..slen]).await {
                    ans[0] = Status::Refused as u8;
                    send(port, msg::OTA, fseq, &ans[..1]).await;
                    continue;
                }
                // Verify SPI readback CRC before acknowledging.
                let mut vbuf = [0u8; 256];
                let mut vcrc = 0u32;
                let mut vo = 0usize;
                let mut rok = true;
                while vo < slen {
                    let n = (slen - vo).min(vbuf.len());
                    if store.nor().read(addr + vo as u32, &mut vbuf[..n]).is_err() {
                        rok = false;
                        break;
                    }
                    vcrc = crc32(vcrc, &vbuf[..n]);
                    vo += n;
                }
                if !rok || vcrc != crc {
                    ans[0] = Status::Refused as u8;
                    send(port, msg::OTA, fseq, &ans[..1]).await;
                    continue;
                }
                active_sector = None;
                rx_mask = 0;
                let done_sectors = sector + 1;
                if done_sectors == sectors_total || last_shown == u16::MAX || done_sectors.saturating_sub(last_shown) >= 4 {
                    last_shown = done_sectors;
                    let pct = (done_sectors as u32 * 100 / sectors_total.max(1) as u32) as u8;
                    let mut note = Buf::<32>::new();
                    let _ = ufmt::uwrite!(note, "Receiving {}% ({}/{})", pct, done_sectors, sectors_total);
                    screen(lcd, note.as_bytes());
                }
                ans[0] = Status::Ok as u8;
                send(port, msg::OTA, fseq, &ans[..1]).await;
            }
            Req::Apply => {
                screen(lcd, b"Verifying firmware...");
                match verify_staged(&mut *store.nor(), &meta) {
                    Ok(()) => {
                        ans[0] = Status::Ok as u8;
                        send(port, msg::OTA, fseq, &ans[..1]).await;
                        while out_ring.count() > 0 {
                            Timer::after_millis(5).await;
                        }
                        // Allow BT513 to flush the final ACK notification over BLE before MCU halts.
                        Timer::after_millis(if port == Port::Bt { 400 } else { 150 }).await;
                        screen(lcd, b"Flashing MCU - do not turn off");
                        // SAFETY: image fully verified (comp SHA-256, dry-run inflate, vectors, model tags, raw SHA-256);
                        // RF/DSP/GPS/store are stopped; launch copies `.ota_ram` to SRAM and resets after flashing.
                        unsafe { crate::ota_ram::launch(meta.comp_len, meta.raw_len) };
                    }
                    Err(why) => {
                        screen(lcd, b"Verify failed");
                        ans[0] = Status::Invalid as u8;
                        let n = why.len().min(MAX_PAYLOAD - 1);
                        ans[1..1 + n].copy_from_slice(&why.as_bytes()[..n]);
                        send(port, msg::OTA, fseq, &ans[..1 + n]).await;
                    }
                }
            }
            Req::Abort => {
                ans[0] = Status::Ok as u8;
                send(port, msg::OTA, fseq, &ans[..1]).await;
                while out_ring.count() > 0 {
                    Timer::after_millis(5).await;
                }
                Timer::after_millis(300).await;
                cortex_m::peripheral::SCB::sys_reset();
            }
        }
    }
}
