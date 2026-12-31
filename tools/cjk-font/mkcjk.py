#!/usr/bin/env python3
"""Generate Ferrite's universal multilingual BMP 2-bit AA proportional SPI font parts (CJKF v4):
    - tools/cjk-font/cjk-font.bin  (header + sorted u16 code table + packed 4-bit advance table + glyphs 0..split0, 192 KB FONTS slot)
    - tools/cjk-font/cjk-lg0.bin   (glyphs split0..split1, 192 KB LANGUAGES slot)
    - tools/cjk-font/cjk-lg1.bin   (glyphs split1..count, 224 KB SCREENS slot at 0x248000..0x280000)

    python3 tools/cjk-font/mkcjk.py [--cjk-font PATH] [--latin-font PATH] [--cyr-font PATH] [--kr-font PATH]

Covers (100% SIL Open Font License 1.1 fonts):
    - Latin-1 Supplement + Latin Extended-A + Vietnamese core (French, German, Spanish, Portuguese, Italian,
      Dutch, Nordic, Polish, Czech, Slovak, Hungarian, Turkish, Romanian, Croatian, Baltic, Vietnamese)
    - Greek (monotonic/modern Greek alphabet)
    - Cyrillic (Russian, Ukrainian, Belarusian, Bulgarian, Serbian)
    - Japanese Hiragana + Katakana (+ Kanji shared with CJK)
    - Full GB2312 (Level 1 + Level 2) + common GBK / Traditional Chinese (~6,874 glyphs)
    - Optional Korean Hangul syllables when `--kr-font` (e.g. NotoSansKR) and `--preset` are provided

Body format of `cjk-font.bin` (little-endian, magic `CJKF`, version 4):
    0..4   "CJKF"
    4      version = 4 (proportional advance width per glyph)
    5      px = 18 (18x18, 2-bit AA packed MSB-first, 81 bytes/glyph)
    6      bpp = 2 (pixel values 0..3 -> 4-bit coverage 0, 5, 10, 15; 12x12 downsampled on the fly via 3:2 box filter)
    7      flags = 0
    8..10  count (u16): total glyphs (max ~7,450 across the 3 slots)
    10..12 split0 (u16): glyph index where cjk-lg0 starts
    12..14 split1 (u16): glyph index where cjk-lg1 starts
    14..16 reserved = 0

Followed in `cjk-font.bin` by:
    - sorted u16 Unicode code points (`count * 2` bytes, U+0080..U+FFFF)
    - packed 4-bit advance widths (`(count + 1) // 2` bytes; nibble `n` at index `i` = `(byte >> ((i & 1) * 4)) & 0xF`,
      native 18 px advance = `n + 4` in `4..=19` px; bitmaps are left-aligned inside 18x18 for narrow glyphs)
    - glyphs `0..split0` (`split0 * 81` bytes)

`cjk-lg0.bin` holds `(split1 - split0) * 81` bytes; `cjk-lg1.bin` holds `(count - split1) * 81` bytes.
"""
import argparse
import os
import struct
import sys

from PIL import Image, ImageDraw, ImageFont

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.abspath(os.path.join(HERE, "..", ".."))
DEFAULT_OUT = os.path.join(HERE, "cjk-font.bin")
DEFAULT_LG1 = os.path.join(HERE, "cjk-lg1.bin")
DEFAULT_LG2 = os.path.join(HERE, "cjk-lg2.bin")
DEFAULT_LG3 = os.path.join(HERE, "cjk-lg3.bin")
DEFAULT_LG4 = os.path.join(HERE, "cjk-lg4.bin")

SLOT0_MAX_BODY = 192 * 1024 - 32  # 192 KB FONTS slot minus 32-byte part header
SLOT2_MAX_BODY = 96 * 1024 - 32   # 96 KB FREE slot (0x0C8000..0x0E0000)
SLOT3_MAX_BODY = 64 * 1024 - 32   # 64 KB MAILBOX slot (0x0A0000..0x0B0000)
SLOT4_MAX_BODY = 40 * 1024 - 32   # 40 KB SCREENS tail after BOOT_PICTURE (0x276000..0x280000)
SLOT5_MAX_BODY = 32 * 1024 - 32   # 32 KB SCREENS gap between LOGO and BOOT_PICTURE (0x248000..0x250000)

PX = 18
GLYPH_BYTES = (PX * PX * 2 + 7) // 8  # 81 bytes
PER_LG1_SLOT = SLOT2_MAX_BODY // GLYPH_BYTES  # 1213 glyphs
PER_LG2_SLOT = SLOT3_MAX_BODY // GLYPH_BYTES  # 808 glyphs
PER_LG3_SLOT = SLOT4_MAX_BODY // GLYPH_BYTES  # 505 glyphs
PER_LG4_SLOT = SLOT5_MAX_BODY // GLYPH_BYTES  # 404 glyphs

# Common CJK punctuation/symbols
CJK_PUNCT = "\u2014\u3001\u3002\u300a\u300b\u3010\u3011\uff01\uff08\uff09\uff0c\uff1a\uff1b\uff1f"

# Common GBK / place-name / surname / Traditional & Japanese ham-radio characters outside GB2312 Level 1
EXTRA_CJK = (
    "喆镕琪琦珺璟赟淼犇垚焱堃昇旻昱晗晞炜烨炫煜煊祺祯禧翊翀翰翱茗茜萱蓉蕙薇蕾薰"
    "岑峤峄峒峋峥峻崎崖崚崛嵘峯邨陂坂寮濠埔坪塘坝湾港澳沪浙粤闽赣湘鄂皖苏鲁冀豫晋陕甘青宁新藏桂琼渝"
    "闵莞佘衢鑫祎玮珏珮瑜瑾瑶璇璐璟瑛琳琅琥珀璀璨"
    "昊晟睿轩宸宇航泽楷熙涵汐沐泽霖澄澈囧槑玊巭孬嫑夯"
    "臺灣香港澳門廣東臺北臺中臺南高雄桃園新竹基隆花蓮屏東宜蘭嘉義彰化苗栗南投雲林"
    "無線電中繼臺業餘應急救援頻道頻率測試區域號碼站車機網聯通訊華國龍鳳門陽陰開關點線縣鎮鄉"
    "橋樓園場館院廠礦壩嶺峰峽灘湖河江海溪泉溝營寨堡驛郵警醫學鐵航頭總隊分隊團會社協"
    "雙單頻段手臺車臺基地氣象衛星信標通話呼叫監聽掃描亞音數字模擬高功率低功率"
    "設定韌體藍牙即時畫面寫頻線檔案訊息聯絡人儲存載入預設搜尋日誌硬體軟體網路資訊記憶體螢幕視窗圖示"
    "選單選項支援重新整理升級擷取自訂僅後裡啟閉語種切換鍵盤鎖定靜噪調諧步進發射接收偏移功率壓縮"
    "日本語表示音量明るさ充電電池時計時刻設定履歴削除編集保存読込書込接続切断待機受信送信探索"
)

# Vietnamese core Latin Extended-B letters (Đ/đ are already in Latin Extended-A)
VIET_CORE = "\u01A0\u01A1\u01AF\u01B0"

DEFAULT_LATIN_FONTS = [
    os.path.join(REPO, "fonts", "BarlowSemiCondensed-SemiBold.ttf"),
    os.path.join(REPO, "fonts", "JetBrainsMono-Medium.ttf"),
]

DEFAULT_CYR_FONTS = [
    os.path.join(REPO, "fonts", "JetBrainsMono-Medium.ttf"),
]

DEFAULT_CJK_FONTS = [
    os.path.join(REPO, "fonts", "NotoSansSC-VF.ttf"),
    os.path.join(REPO, "fonts", "NotoSansSC-Medium.otf"),
    "C:/Windows/Fonts/NotoSansSC-VF.ttf",
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Medium.ttc",
    "/usr/share/fonts/noto-cjk/NotoSansCJK-Medium.ttc",
]


def is_european(cp):
    return (0x00A1 <= cp <= 0x024F) or (0x1E00 <= cp <= 0x1EFF)


def is_greek_or_cyrillic(cp):
    return (0x0370 <= cp <= 0x052F)


def european_chars():
    chars = set(VIET_CORE)
    # Latin-1 Supplement letters/symbols (skip soft hyphen U+00AD)
    for cp in range(0x00A1, 0x0100):
        if cp != 0x00AD:
            chars.add(chr(cp))
    # Full Latin Extended-A (Polish, Czech, Slovak, Turkish, Hungarian, Croatian, Baltic, Romanian, etc.)
    for cp in range(0x0100, 0x0180):
        chars.add(chr(cp))
    return chars


def greek_and_cyrillic_chars():
    chars = set()
    # Modern Greek (monotonic accented + uppercase + lowercase)
    for cp in (
        list(range(0x0386, 0x038B))
        + [0x038C, 0x038E, 0x038F]
        + list(range(0x0390, 0x03A2))
        + list(range(0x03A3, 0x03CF))
    ):
        chars.add(chr(cp))
    # Cyrillic (Russian, Ukrainian, Belarusian, Bulgarian, Serbian)
    for cp in list(range(0x0400, 0x0460)) + [0x0490, 0x0491]:
        chars.add(chr(cp))
    return chars


def kana_chars():
    chars = set()
    # Hiragana (U+3041..U+3096) + voiced marks + Katakana (U+30A1..U+30FA) + prolonged sound mark (U+30FC)
    for cp in list(range(0x3041, 0x3097)) + [0x309B, 0x309C] + list(range(0x30A1, 0x30FB)) + [0x30FC]:
        chars.add(chr(cp))
    return chars


def gb2312_level1_chars():
    """All 3,755 GB2312 Level 1 Hanzi (zones 16-55, 0xB0A1..0xD7F9)."""
    chars = []
    for b1 in range(0xB0, 0xD8):
        for b2 in range(0xA1, 0xFF):
            if b1 == 0xD7 and b2 >= 0xFA:
                continue
            try:
                ch = bytes([b1, b2]).decode("gb2312")
            except UnicodeDecodeError:
                continue
            if len(ch) == 1 and 0x0080 <= ord(ch) <= 0xFFFF:
                chars.append(ch)
    return chars


def gb2312_level2_chars():
    """All 3,008 GB2312 Level 2 Hanzi (zones 56-87, 0xD8A1..0xF7FE)."""
    chars = []
    for b1 in range(0xD8, 0xF8):
        for b2 in range(0xA1, 0xFF):
            try:
                ch = bytes([b1, b2]).decode("gb2312")
            except UnicodeDecodeError:
                continue
            if len(ch) == 1 and 0x0080 <= ord(ch) <= 0xFFFF:
                chars.append(ch)
    return chars


def base_chars(max_glyphs=5180):
    """Base universal multilingual set fitting in 5 slots outside LANGUAGES (424 KB):
    100% Latin-1/Ext-A/Viet + Greek + Cyrillic + Kana + GB2312 Level 1 + curated GBK/Trad/Kanji + top Level 2."""
    chars = european_chars() | greek_and_cyrillic_chars() | kana_chars() | set(CJK_PUNCT) | set(EXTRA_CJK) | set(gb2312_level1_chars())
    for ch in gb2312_level2_chars():
        if len(chars) >= max_glyphs:
            break
        chars.add(ch)
    return chars


def load_font(path, px, weight=550):
    f = ImageFont.truetype(path, px, layout_engine=ImageFont.Layout.BASIC)
    try:
        f.set_variation_by_axes([weight])
    except Exception:
        pass
    return f


def has_glyph(font, ch, notdef_cache):
    fid = id(font)
    if fid not in notdef_cache:
        notdef_cache[fid] = bytes(font.getmask("\ufffe"))
    m = bytes(font.getmask(ch))
    return bool(m) and m != notdef_cache[fid] and any(m)


def find_font(explicit, candidates, label):
    if explicit:
        if not os.path.exists(explicit):
            sys.exit(f"{label} font not found: {explicit}")
        return explicit
    for p in candidates:
        if os.path.exists(p):
            return p
    sys.exit(f"no {label} font found; pass explicit path")


def rasterize_2bit(ch, font, sz, baseline_y, is_wide):
    """Render `ch` into an `sz x sz` 2-bit AA bitmap and return `(adv18, bitmap_bytes)`."""
    im = Image.new("L", (sz, sz), 0)
    d = ImageDraw.Draw(im)
    raw_adv = font.getlength(ch)
    if is_wide:
        adv18 = max(4, min(19, int(round(raw_adv))))
        ox = int(round((sz - raw_adv) / 2.0))
        d.text((ox, baseline_y), ch, font=font, fill=255, anchor="ls")
    else:
        # Proportional Latin / Greek / Cyrillic: render left-aligned so narrow letters pack cleanly.
        bbox = font.getbbox(ch, anchor="ls")
        left = bbox[0] if bbox else 0
        ox = -left if left < 0 else 0
        d.text((ox, baseline_y), ch, font=font, fill=255, anchor="ls")
        ink_r = (bbox[2] + ox) if bbox else int(round(raw_adv))
        adv18 = max(4, min(19, max(int(round(raw_adv)), ink_r + 1)))
    vals = list(im.get_flattened_data())
    out = bytearray(GLYPH_BYTES)
    for i, v in enumerate(vals):
        q = (v * 3 + 127) // 255
        if q:
            out[i >> 2] |= q << (6 - 2 * (i & 3))
    return adv18, bytes(out)


def main():
    ap = argparse.ArgumentParser(description="Generate Ferrite universal multilingual 2-bit AA SPI font parts (CJKF v4).")
    ap.add_argument("--cjk-font", "--font", dest="cjk_font", help="Path to CJK/Kana TTF/OTF font (default: NotoSansSC)")
    ap.add_argument("--latin-font", help="Path to Latin Extended TTF/OTF font (default: BarlowSemiCondensed-SemiBold)")
    ap.add_argument("--cyr-font", help="Path to Greek/Cyrillic TTF/OTF font (default: JetBrainsMono-Medium)")
    ap.add_argument("--kr-font", help="Optional path to Hangul TTF/OTF font (e.g. NotoSansKR)")
    ap.add_argument("--weight", type=int, default=550, help="Variable font weight axis for CJK font (default: 550)")
    args = ap.parse_args()

    cjk_path = find_font(args.cjk_font, DEFAULT_CJK_FONTS, "CJK")
    latin_path = find_font(args.latin_font, DEFAULT_LATIN_FONTS, "Latin")
    cyr_path = find_font(args.cyr_font, DEFAULT_CYR_FONTS, "Cyrillic/Greek")

    f_cjk = load_font(cjk_path, PX, args.weight)
    f_latin = load_font(latin_path, PX)
    f_cyr = load_font(cyr_path, PX - 2)  # JetBrainsMono is slightly taller at 18 px; 16 px matches cap height cleanly
    f_kr = load_font(args.kr_font, PX) if args.kr_font else None

    cjk_asc, _ = f_cjk.getmetrics()
    base_cjk = min(cjk_asc - 1, PX - 2)
    base_lat = PX - 4  # leaves 3 px below baseline for descenders (ç, ğ, ş, р, у, μ) and room above for accents (É, Ё, Ǘ)

    chars_set = base_chars()
    notdef_cache = {}

    entries = []
    for ch in sorted(chars_set, key=ord):
        cp = ord(ch)
        if cp < 0x0080 or cp > 0xFFFF:
            continue
        if is_european(cp):
            font, base, wide = (f_latin, base_lat, False) if has_glyph(f_latin, ch, notdef_cache) else (f_cyr, base_lat, False)
        elif is_greek_or_cyrillic(cp):
            font, base, wide = (f_cyr, base_lat, False)
        elif 0xAC00 <= cp <= 0xD7A3 and f_kr is not None:
            font, base, wide = (f_kr, base_cjk, True)
        else:
            font, base, wide = (f_cjk, base_cjk, True)
        if not has_glyph(font, ch, notdef_cache):
            continue
        adv18, blob = rasterize_2bit(ch, font, PX, base, wide)
        entries.append((cp, adv18, blob))

    count = len(entries)
    adv_bytes_len = (count + 1) // 2
    off0 = 16 + count * 2 + adv_bytes_len
    cap0 = (SLOT0_MAX_BODY - off0) // GLYPH_BYTES
    max_total = cap0 + PER_LG1_SLOT + PER_LG2_SLOT + PER_LG3_SLOT + PER_LG4_SLOT
    assert count <= max_total, f"{count} glyphs exceed {max_total} capacity across 5 parts outside LANGUAGES"

    split0 = min(count, cap0)
    # split1 == split0 (no CJK_LG0 in LANGUAGES; LANGUAGES 0x210000..0x240000 is reserved for UPD-35 FLNG packs)
    split1 = split0
    split2 = min(count, split1 + PER_LG1_SLOT)
    split3 = min(count, split2 + PER_LG2_SLOT)
    split4 = min(count, split3 + PER_LG3_SLOT)

    header = struct.pack("<4sBBBBHHHH", b"CJKF", 4, PX, 2, 0, count, split0, split1, 0)
    codes = b"".join(struct.pack("<H", cp) for cp, _, _ in entries)
    adv_table = bytearray(adv_bytes_len)
    for i, (_, adv18, _) in enumerate(entries):
        nibble = max(0, min(15, adv18 - 4))
        if i & 1:
            adv_table[i >> 1] |= nibble << 4
        else:
            adv_table[i >> 1] |= nibble

    glyphs = [blob for _, _, blob in entries]
    sm_data = header + codes + bytes(adv_table) + b"".join(glyphs[:split0])
    lg1_data = b"".join(glyphs[split1:split2])
    lg2_data = b"".join(glyphs[split2:split3])
    lg3_data = b"".join(glyphs[split3:split4])
    lg4_data = b"".join(glyphs[split4:])

    parts_out = [
        (DEFAULT_OUT, sm_data, SLOT0_MAX_BODY, f"0..{split0}"),
        (DEFAULT_LG1, lg1_data, SLOT2_MAX_BODY, f"{split1}..{split2}"),
        (DEFAULT_LG2, lg2_data, SLOT3_MAX_BODY, f"{split2}..{split3}"),
        (DEFAULT_LG3, lg3_data, SLOT4_MAX_BODY, f"{split3}..{split4}"),
        (DEFAULT_LG4, lg4_data, SLOT5_MAX_BODY, f"{split4}..{count}"),
    ]
    for path, blob, limit, _ in parts_out:
        assert len(blob) <= limit, f"{path}: {len(blob)} > {limit}"
        os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
        with open(path, "wb") as fp:
            fp.write(blob)

    n_eu = sum(1 for cp, _, _ in entries if is_european(cp))
    n_gc = sum(1 for cp, _, _ in entries if is_greek_or_cyrillic(cp))
    n_kana = sum(1 for cp, _, _ in entries if 0x3040 <= cp <= 0x30FF)
    n_cjk = count - n_eu - n_gc - n_kana
    print(f"generated {count} universal multilingual {PX}x{PX} 2-bit AA glyphs (CJKF v4):")
    print(f"  scripts: Latin-Ext={n_eu}, Greek+Cyrillic={n_gc}, Japanese Kana={n_kana}, CJK+Punct={n_cjk}")
    for path, blob, limit, rng in parts_out:
        print(f"  {os.path.basename(path):12s} ({rng:10s}): {len(blob):,} B / {limit:,} B")


if __name__ == "__main__":
    main()
