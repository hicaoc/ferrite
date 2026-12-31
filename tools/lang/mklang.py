#!/usr/bin/env python3
"""Generate official UPD-35 FLNG language packs for Ferrite (`tools/ffw.py combine --languages DIR`).

    python3 tools/lang/mklang.py --parts target/parts --out target/languages

Each generated `lang-<code>.bin` has:
  - Standard 32-byte `part::HEADER` (magic `FLNG`, format 1, build ID matching `text-en.bin`, body len, zlib CRC-32)
  - `FLG1` body (48-byte header):
      Section 1: translated FTXT table indexed by Txt(u16) matching `text-en.bin`
      Section 2: sorted FNV-1a 32-bit hash table of short ASCII UI strings -> UTF-8 translations
      Section 3 (optional): extra 18x18 2-bit AA proportional CJKF v4 glyphs for that script
                 (e.g. remaining GB2312 Level-2 Hanzi for zh-CN, Big5 Level-1 Traditional for zh-TW,
                  JIS X 0208 Level-1 Kanji for ja), keeping every pack strictly <= 192 KB (LANGUAGES slot).
"""
import argparse
import json
import os
import struct
import sys
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.abspath(os.path.join(HERE, "..", ".."))
sys.path.insert(0, os.path.join(REPO, "tools", "cjk-font"))
sys.path.insert(0, HERE)

import dict_data
import mkcjk

PART_HEADER = 32
PART_FORMAT = 1
LANGUAGES_MAX = 192 * 1024  # 0x210000..0x240000
BODY_MAX = LANGUAGES_MAX - PART_HEADER


def fnv1a_32(data: bytes) -> int:
    h = 0x811C9DC5
    for b in data:
        h ^= b
        h = (h * 0x01000193) & 0xFFFFFFFF
    return h


def read_text_pack(path: str):
    """Read `text-en.bin` (with its 32-byte FTXT header) -> (build_str, [english_str, ...])."""
    raw = open(path, "rb").read()
    assert len(raw) > PART_HEADER and raw[:4] == b"FTXT", f"bad FTXT header in {path}"
    build = raw[8:24].split(b"\x00", 1)[0].decode("ascii")
    body = raw[PART_HEADER:]
    count = struct.unpack_from("<H", body, 0)[0]
    texts = []
    for i in range(count):
        v = struct.unpack_from("<I", body, 4 + 4 * i)[0]
        off = v & 0xFFFFFF
        ln = v >> 24
        texts.append(body[off : off + ln].decode("utf-8"))
    return build, texts


def read_base_codepoints(cjk_bin_path: str) -> set[int]:
    raw = open(cjk_bin_path, "rb").read()
    assert raw[:4] == b"CJKF" and raw[4] == 4
    count = struct.unpack_from("<H", raw, 8)[0]
    return {struct.unpack_from("<H", raw, 16 + 2 * i)[0] for i in range(count)}


def extra_chars_for(code: str, trans_map: dict[str, str], base_cps: set[int]) -> list[str]:
    """Return ordered list of extra Unicode characters not already in the base 5,176-glyph font."""
    needed = []
    seen = set(base_cps)

    def add(ch: str):
        cp = ord(ch)
        if 0x0080 <= cp <= 0xFFFF and cp not in seen:
            seen.add(cp)
            needed.append(ch)

    # First guarantee every single character used in this language's own translations is present!
    for val in trans_map.values():
        for ch in val:
            add(ch)

    if code == "zh-CN":
        # Add all remaining GB2312 Level-2 Hanzi so zh-CN keeps full GB2312 L1+L2 coverage
        for ch in mkcjk.gb2312_level2_chars():
            add(ch)
    elif code == "zh-TW":
        # Add Big5 Level-1 common Traditional Chinese characters (0xA440..0xC67E)
        for b1 in range(0xA4, 0xC7):
            for b2 in list(range(0x40, 0x7F)) + list(range(0xA1, 0xFF)):
                if b1 == 0xC6 and b2 > 0x7E:
                    break
                try:
                    ch = bytes([b1, b2]).decode("big5")
                except UnicodeDecodeError:
                    continue
                if len(ch) == 1:
                    add(ch)
    elif code == "ja":
        # Add Shift-JIS JIS X 0208 Level-1 Kanji (0x889F..0x9872)
        for b1 in range(0x88, 0x99):
            for b2 in list(range(0x40, 0x7F)) + list(range(0x80, 0xFD)):
                if b1 == 0x88 and b2 < 0x9F:
                    continue
                if b1 == 0x98 and b2 > 0x72:
                    break
                try:
                    ch = bytes([b1, b2]).decode("shift_jis")
                except UnicodeDecodeError:
                    continue
                if len(ch) == 1:
                    add(ch)
    return needed


def build_extra_glyph_table(chars: list[str], budget_bytes: int, f_cjk, base_cjk: int, notdef_cache: dict) -> bytes:
    if not chars or budget_bytes < 16 + 100:
        return b""
    # Compute max glyphs that fit inside budget_bytes: 16 + 2*N + ceil(N/2) + 81*N <= budget_bytes
    max_n = (budget_bytes - 16 - 1) // 84
    picked = []
    for ch in chars:
        if len(picked) >= max_n:
            break
        if mkcjk.has_glyph(f_cjk, ch, notdef_cache):
            picked.append(ch)
    if not picked:
        return b""
    picked.sort(key=ord)
    entries = []
    for ch in picked:
        adv18, blob = mkcjk.rasterize_2bit(ch, f_cjk, mkcjk.PX, base_cjk, True)
        entries.append((ord(ch), adv18, blob))
    count = len(entries)
    adv_len = (count + 1) // 2
    header = struct.pack("<4sBBBBHHHH", b"CJKF", 4, mkcjk.PX, 2, 0, count, count, count, 0)
    codes = b"".join(struct.pack("<H", cp) for cp, _, _ in entries)
    adv_table = bytearray(adv_len)
    for i, (_, adv18, _) in enumerate(entries):
        nib = max(0, min(15, adv18 - 4))
        if i & 1:
            adv_table[i >> 1] |= nib << 4
        else:
            adv_table[i >> 1] |= nib
    blob = header + codes + bytes(adv_table) + b"".join(b for _, _, b in entries)
    assert len(blob) <= budget_bytes
    return blob


def build_pack(code: str, name: str, build_id: str, en_texts: list[str], trans_map: dict[str, str], base_cps: set[int], f_cjk, base_cjk: int, notdef_cache: dict):
    # Section 1: translated FTXT entries (only non-empty when translated & different from English)
    txt_count = len(en_texts)
    sec1_strings = []
    sec1_translated = 0
    for s in en_texts:
        tr = trans_map.get(s)
        if tr and tr != s:
            b = tr.encode("utf-8")[:255]
            sec1_strings.append(b)
            sec1_translated += 1
        else:
            sec1_strings.append(b"")

    # Section 2: short pure-ASCII UI strings (1..=64 bytes, containing at least one ASCII letter)
    ui_pairs = []
    seen_hashes = {}
    for en, tr in trans_map.items():
        en_b = en.encode("utf-8")
        if not tr or tr == en or not (1 <= len(en_b) <= 64):
            continue
        if not all(0x20 <= c < 0x7F for c in en_b):
            continue
        if not any((0x41 <= c <= 0x5A) or (0x61 <= c <= 0x7A) for c in en_b):
            continue
        tr_b = tr.encode("utf-8")
        if len(tr_b) > 64:
            continue
        h = fnv1a_32(en_b)
        if h in seen_hashes:
            raise ValueError(f"FNV-1a collision in {code}: {seen_hashes[h]!r} vs {en!r}")
        seen_hashes[h] = en
        ui_pairs.append((h, tr_b))
    ui_pairs.sort(key=lambda x: x[0])
    ui_count = len(ui_pairs)

    # Layout:
    # 0..48                         FLG1 header
    # 48 .. 48 + 4*txt_count        Section 1 index
    # ui_table_off .. + 8*ui_count  Section 2 sorted index
    # data_start ..                 UTF-8 string pool (Section 1 + Section 2 deduplicated)
    # glyph_off ..                  Section 3 optional CJKF v4 mini-table (4-byte aligned)
    ui_table_off = 48 + 4 * txt_count
    data_start = ui_table_off + 8 * ui_count
    pool = bytearray()
    pool_map = {}

    def intern(b: bytes) -> int:
        if not b:
            return 0
        if b not in pool_map:
            off = data_start + len(pool)
            pool.extend(b)
            pool_map[b] = (off & 0xFFFFFF) | (len(b) << 24)
        return pool_map[b]

    sec1_idx = b"".join(struct.pack("<I", intern(b)) for b in sec1_strings)
    sec2_idx = b"".join(struct.pack("<II", h, intern(tr_b)) for h, tr_b in ui_pairs)

    text_end = data_start + len(pool)
    pad = (4 - (text_end & 3)) & 3
    glyph_off_candidate = text_end + pad
    budget = BODY_MAX - glyph_off_candidate

    extra = extra_chars_for(code, trans_map, base_cps)
    glyph_blob = build_extra_glyph_table(extra, budget, f_cjk, base_cjk, notdef_cache) if extra else b""
    glyph_off = glyph_off_candidate if glyph_blob else 0

    code_b = code.encode("ascii")[:8].ljust(8, b"\x00")
    name_b = name.encode("utf-8")[:24].ljust(24, b"\x00")
    flg_header = struct.pack(
        "<4s8s24sHHII",
        b"FLG1",
        code_b,
        name_b,
        txt_count,
        ui_count,
        ui_table_off,
        glyph_off,
    )
    assert len(flg_header) == 48
    body = flg_header + sec1_idx + sec2_idx + bytes(pool) + (b"\x00" * pad + glyph_blob if glyph_blob else b"")
    assert len(body) <= BODY_MAX, f"{code}: body {len(body)} > {BODY_MAX}"

    # Wrap with standard 32-byte part::HEADER (magic FLNG)
    build_b = build_id.encode("ascii")[:16].ljust(16, b"\x00")
    crc = zlib.crc32(body) & 0xFFFFFFFF
    part_hdr = struct.pack("<4sHH16sII", b"FLNG", PART_FORMAT, 0, build_b, len(body), crc)
    extra_n = struct.unpack_from("<H", glyph_blob, 8)[0] if glyph_blob else 0
    return part_hdr + body, sec1_translated, ui_count, extra_n


def main():
    ap = argparse.ArgumentParser(description="Build official UPD-35 FLNG language packs for Ferrite.")
    ap.add_argument("--parts", required=True, help="Directory with ferrite-mkparts output (must contain text-en.bin)")
    ap.add_argument("--out", required=True, help="Output directory for languages.json and lang-*.bin")
    ap.add_argument("--cjk-font", help="Optional CJK TTF/OTF font for Section 3 extra glyphs")
    args = ap.parse_args()

    build_id, en_texts = read_text_pack(os.path.join(args.parts, "text-en.bin"))
    base_cps = read_base_codepoints(os.path.join(REPO, "tools", "cjk-font", "cjk-font.bin"))
    cjk_path = mkcjk.find_font(args.cjk_font, mkcjk.DEFAULT_CJK_FONTS, "CJK")
    f_cjk = mkcjk.load_font(cjk_path, mkcjk.PX, 550)
    cjk_asc, _ = f_cjk.getmetrics()
    base_cjk = min(cjk_asc - 1, mkcjk.PX - 2)
    notdef_cache = {}

    os.makedirs(args.out, exist_ok=True)
    manifest = []
    print(f"Building UPD-35 FLNG language packs for build {build_id} (FTXT={len(en_texts)}, base glyphs={len(base_cps)}):")
    for code, name in dict_data.LANGUAGES:
        trans = dict_data.DICTS[code]
        blob, n_txt, n_ui, n_gl = build_pack(code, name, build_id, en_texts, trans, base_cps, f_cjk, base_cjk, notdef_cache)
        fname = f"lang-{code}.bin"
        with open(os.path.join(args.out, fname), "wb") as fp:
            fp.write(blob)
        manifest.append({"option": code, "name": name, "file": fname})
        print(f"  {fname:16s} ({name:6s}): {len(blob):7,} B / {LANGUAGES_MAX:,} B  (FTXT={n_txt}, UI={n_ui}, extra_glyphs={n_gl})")

    with open(os.path.join(args.out, "languages.json"), "w", encoding="utf-8") as fp:
        json.dump(manifest, fp, ensure_ascii=False, indent=2)


if __name__ == "__main__":
    main()
