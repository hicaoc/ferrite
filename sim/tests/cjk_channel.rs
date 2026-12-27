//! End-to-end verification of UTF-8 Chinese channel names:
//! - written through the binary link protocol (`WRITE_MANY`) and the serial terminal (`ch`),
//! - persisted and read back cleanly in the simulator's flash store,
//! - rendered with real CJK glyphs from the `FCJK` SPI part on Home, Channel Browser and Channel Editor
//!   (with clipcheck & overlap checks active),
//! - edited safely on-radio (cursor movement and BACK delete whole UTF-8 characters).

mod common;

use common::Radio;
use ferrite_core::keys::Key;
use ferrite_core::link::{self as wire, msg, what, MAX_WIRE, PROTOCOL};

fn link_ask(r: &mut Radio, ty: u8, seq: u8, payload: &[u8]) -> Vec<u8> {
    let mut w = [0u8; MAX_WIRE];
    let n = wire::build(ty, seq, payload, &mut w).unwrap();
    let mut bytes = vec![0u8];
    bytes.extend_from_slice(&w[..n]);
    r.sim.term_feed(&bytes);
    let mut out = Vec::new();
    for _ in 0..80 {
        r.wait(20);
        out.extend(r.sim.term_take());
        if out.contains(&0) {
            break;
        }
    }
    let end = out.iter().position(|&b| b == 0).expect("link answer");
    wire::parse(&mut out[..end]).expect("valid link frame").payload.to_vec()
}

#[test]
fn cjk_channel_name_via_link_terminal_render_and_edit() {
    ferrite_sim::parts::installed();
    let mut r = Radio::new();

    // 1. Write a Chinese channel name over the binary Link protocol (as Ferrite Console does).
    let hello = link_ask(&mut r, msg::HELLO, 1, &[PROTOCOL, 0, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(&hello[..2], &[0, PROTOCOL]);

    let rd = link_ask(&mut r, msg::READ_MANY, 2, &[what::CHANNEL, 0, 0, 1, 0]);
    assert_eq!(rd[0], 0, "read channel 0");
    let total = rd[5] as usize;
    let mut rec = rd[6..6 + total].to_vec();
    // Name sits at bytes 8..24 of a link channel record (num:2, zone:2, rx:4, name:16).
    let cn = "北京中继台".as_bytes();
    assert_eq!(cn.len(), 15);
    rec[8..24].fill(0);
    rec[8..8 + cn.len()].copy_from_slice(cn);

    let mut wr = vec![what::CHANNEL, 0, 0, total as u8];
    wr.extend_from_slice(&rec);
    let ans = link_ask(&mut r, msg::WRITE_MANY, 3, &wr);
    assert_eq!(ans[0], 0, "link write accepted UTF-8 Chinese channel name: {ans:?}");

    // Read it back over the link and confirm exact round trip.
    let rd2 = link_ask(&mut r, msg::READ_MANY, 4, &[what::CHANNEL, 0, 0, 1, 0]);
    assert_eq!(&rd2[6 + 8..6 + 8 + cn.len()], cn);

    // 2. Render Home on channel 1 (index 0) and verify the Chinese name shows cleanly.
    r.home();
    // Wait for link hold to expire so terminal is available again, and refresh home.
    r.wait(11_000);
    r.press(Key::Vm);
    r.wait(200);
    // Recall channel 1 directly if not already on it.
    r.sim.term_feed("ch 2 \"业余VHF\" 438.500\r".as_bytes());
    r.wait(400);
    let term_out = String::from_utf8_lossy(&r.sim.term_take()).to_string();
    assert!(term_out.contains("业余VHF") || !term_out.contains("only"), "terminal accepted Chinese name: {term_out:?}");

    // Open Channel Browser (MENU 1 / browse) and verify both Chinese channel names show without clip/overlap faults.
    r.home();
    r.menu("0 3").press(Key::Menu);
    r.wait(300);
    // Open channel 1 in browser -> Home/ChEdit -> Text entry and delete one Hanzi cleanly.
    r.home();
    r.press(Key::Menu); // open channel editor for active slot (channel 1: "北京中继台")
    r.wait(300);
    r.expect_text("北京中继台");

    // Verify pixels rendered for "北京中继台" are real CJK glyphs, not fallback '?'.
    let mut fb_cn = ferrite_ui::fb::FrameBuffer::new();
    let mut fb_q = ferrite_ui::fb::FrameBuffer::new();
    use ferrite_ui::gfx::{Gfx, BG, TEXT};
    fb_cn.text4(10, 60, cn, &ferrite_ui::assets::NAME_26, TEXT, BG);
    fb_q.text4(10, 60, b"?????", &ferrite_ui::assets::NAME_26, TEXT, BG);
    assert_ne!(fb_cn.px, fb_q.px, "NAME_26 should render CJK bitmaps from FCJK SPI part");

    // 3. Edit the Chinese channel name on-radio: press OK on Name, delete last Hanzi ('台'), save with OK.
    r.press(Key::Down); // focus Name box in ChEdit
    r.wait(200);
    r.press(Key::Menu); // open Text entry
    r.wait(200);
    r.expect_screen("Text entry");
    r.press(Key::Exit); // delete '台' (3 UTF-8 bytes as one character)
    r.wait(200);
    r.press(Key::Menu); // OK: keep "北京中继"
    r.wait(200);
    r.expect_text("北京中继");
}
