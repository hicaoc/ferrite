#!/usr/bin/env python3
"""Generate full GB2312 (Level 1 + Level 2) + common GBK/Traditional CJK 2-bit AA SPI font parts:
    - tools/cjk-font/cjk-font.bin  (header + sorted u16 code table + glyphs 0..split0, fits 192 KB FONTS slot)
    - tools/cjk-font/cjk-lg0.bin   (glyphs split0..split1, fits 192 KB LANGUAGES slot)
    - tools/cjk-font/cjk-lg1.bin   (glyphs split1..count, fits 192 KB SCREENS slot)

    python3 tools/cjk-font/mkcjk.py [--font PATH]

Body format of `cjk-font.bin` (little-endian, magic `CJKF`, version 3):
    0..4   "CJKF"
    4      version = 3
    5      px = 18 (18x18, 2-bit AA packed MSB-first, 81 bytes/glyph)
    6      bpp = 2 (pixel values 0..3 -> 4-bit coverage 0, 5, 10, 15; 12x12 downsampled on the fly via 3:2 box filter)
    7      reserved = 0
    8..10  count (u16): total glyphs (~6,900, max 7,105)
    10..12 split0 (u16): glyph index where cjk-lg0 starts
    12..14 split1 (u16): glyph index where cjk-lg1 starts
    14..16 reserved = 0

Followed in `cjk-font.bin` by:
    - sorted u16 Unicode code points (`count * 2` bytes)
    - glyphs `0..split0` (`split0 * 81` bytes)

`cjk-lg0.bin` holds `(split1 - split0) * 81` bytes; `cjk-lg1.bin` holds `(count - split1) * 81` bytes.

Uses Noto Sans SC (SIL Open Font License 1.1) rendered with a shared baseline (`anchor="ls"`).
"""
import argparse
import os
import struct
import sys

from PIL import Image, ImageDraw, ImageFont

HERE = os.path.dirname(os.path.abspath(__file__))
DEFAULT_OUT = os.path.join(HERE, "cjk-font.bin")
DEFAULT_LG0 = os.path.join(HERE, "cjk-lg0.bin")
DEFAULT_LG1 = os.path.join(HERE, "cjk-lg1.bin")
SLOT_MAX_BODY = 192 * 1024 - 32  # 192 KB slot minus 32-byte part header

PX = 18
GLYPH_BYTES = (PX * PX * 2 + 7) // 8  # 81 bytes
PER_LG_SLOT = SLOT_MAX_BODY // GLYPH_BYTES  # 2426 glyphs per 192 KB part

# Common CJK punctuation/symbols (all >= U+2000 and <= U+FFFF)
CJK_PUNCT = "\u2014\u3001\u3002\u300a\u300b\u3010\u3011\uff01\uff08\uff09\uff0c\uff1a\uff1b\uff1f"

# Common GBK / place-name / surname / Traditional ham-radio characters outside GB2312
EXTRA_CHARS = (
    # Common GBK names, geography, and modern usage
    "喆镕琪琦珺璟赟淼犇垚焱堃昇旻昱晗晞炜烨炫煜煊祺祯禧翊翀翰翱茗茜萱蓉蕙薇蕾薰"
    "岑峤峄峒峋峥峻崎崖崚崛嵘峯邨陂坂寮濠埔坪塘坝湾港澳沪浙粤闽赣湘鄂皖苏鲁冀豫晋陕甘青宁新藏桂琼渝"
    "祎玮珏珮瑜瑾瑶璇璐璟瑛琳琅琥珀璀璨璨"
    "昊晟睿轩宸宇航泽楷熙涵汐沐泽霖汐澄澈"
    "囧槑玊巭孬嫑夯"
    # High-frequency Traditional characters (HK/TW/ham radio repeaters & places)
    "臺灣香港澳門廣東臺北臺中臺南高雄桃園新竹基隆花蓮屏東宜蘭嘉義彰化苗栗南投雲林"
    "無線電中繼臺業餘應急救援頻道頻率測試區域號碼站車機網聯通訊華國龍鳳門陽陰開關點線縣鎮鄉"
    "橋樓園場館院廠礦壩嶺峰峽灘湖河江海溪泉溝營寨堡驛郵警醫學鐵航頭總隊分隊團會社協"
    "雙單頻段手臺車臺基地氣象衛星信標通話呼叫監聽掃描亞音數字模擬高功率低功率"
)

DEFAULT_FONTS = [
    os.path.join(HERE, "..", "..", "fonts", "NotoSansSC-VF.ttf"),
    os.path.join(HERE, "..", "..", "fonts", "NotoSansSC-Medium.otf"),
    "C:/Windows/Fonts/NotoSansSC-VF.ttf",
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Medium.ttc",
    "/usr/share/fonts/noto-cjk/NotoSansCJK-Medium.ttc",
]


def full_charset():
    """All 6,763 GB2312 (Level 1 + Level 2) Hanzi + punctuation + common GBK/Traditional extras."""
    chars = set(CJK_PUNCT) | set(EXTRA_CHARS)
    # GB2312 Level 1 (0xB0..0xD7) + Level 2 (0xD8..0xF7)
    for b1 in range(0xB0, 0xF8):
        for b2 in range(0xA1, 0xFF):
            if b1 == 0xD7 and b2 >= 0xFA:
                continue
            try:
                ch = bytes([b1, b2]).decode("gb2312")
            except UnicodeDecodeError:
                continue
            if len(ch) == 1 and 0x2000 <= ord(ch) <= 0xFFFF:
                chars.add(ch)
    return sorted((c for c in chars if 0x2000 <= ord(c) <= 0xFFFF), key=ord)


def load_font(path, px, weight=550):
    f = ImageFont.truetype(path, px, layout_engine=ImageFont.Layout.BASIC)
    try:
        f.set_variation_by_axes([weight])
    except Exception:
        pass
    return f


def rasterize_2bit(ch, font, sz, baseline_y):
    """Render `ch` into an `sz x sz` 2-bit anti-aliased bitmap using a shared baseline."""
    im = Image.new("L", (sz, sz), 0)
    d = ImageDraw.Draw(im)
    adv = font.getlength(ch)
    ox = int(round((sz - adv) / 2.0))
    d.text((ox, baseline_y), ch, font=font, fill=255, anchor="ls")
    vals = list(im.get_flattened_data())
    out = bytearray(GLYPH_BYTES)
    for i, v in enumerate(vals):
        q = (v * 3 + 127) // 255
        if q:
            out[i >> 2] |= q << (6 - 2 * (i & 3))
    return bytes(out)


def find_font(explicit):
    if explicit:
        if not os.path.exists(explicit):
            sys.exit(f"font not found: {explicit}")
        return explicit
    for p in DEFAULT_FONTS:
        if os.path.exists(p):
            return p
    sys.exit("no CJK font found; pass --font PATH (e.g. NotoSansSC-VF.ttf)")


def main():
    ap = argparse.ArgumentParser(description="Generate Ferrite full GB2312+GBK 2-bit AA CJK SPI font parts.")
    ap.add_argument("--font", help="Path to CJK TTF/OTF font (default: NotoSansSC)")
    ap.add_argument("--weight", type=int, default=550, help="Variable font weight axis (default: 550)")
    args = ap.parse_args()

    font_path = find_font(args.font)
    chars = full_charset()
    count = len(chars)
    off0 = 16 + count * 2
    cap0 = (SLOT_MAX_BODY - off0) // GLYPH_BYTES
    max_total = cap0 + 2 * PER_LG_SLOT
    assert count <= max_total, f"{count} glyphs exceed {max_total} capacity across 3 parts"

    split0 = min(count, cap0)
    split1 = min(count, split0 + PER_LG_SLOT)

    font = load_font(font_path, PX, args.weight)
    asc, _ = font.getmetrics()
    base_y = min(asc - 1, PX - 2)

    header = struct.pack("<4sBBBBHHHH", b"CJKF", 3, PX, 2, 0, count, split0, split1, 0)
    codes = b"".join(struct.pack("<H", ord(c)) for c in chars)
    glyphs = [rasterize_2bit(c, font, PX, base_y) for c in chars]

    sm_data = header + codes + b"".join(glyphs[:split0])
    lg0_data = b"".join(glyphs[split0:split1])
    lg1_data = b"".join(glyphs[split1:])

    assert len(sm_data) <= SLOT_MAX_BODY
    assert len(lg0_data) <= SLOT_MAX_BODY
    assert len(lg1_data) <= SLOT_MAX_BODY

    for path, blob in [(DEFAULT_OUT, sm_data), (DEFAULT_LG0, lg0_data), (DEFAULT_LG1, lg1_data)]:
        os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
        with open(path, "wb") as fp:
            fp.write(blob)
    print(f"generated {count} full GB2312+GBK {PX}x{PX} 2-bit AA glyphs from {font_path}:")
    print(f"  cjk-font.bin (0..{split0}):      {len(sm_data):,} B / {SLOT_MAX_BODY:,} B")
    print(f"  cjk-lg0.bin  ({split0}..{split1}):   {len(lg0_data):,} B / {SLOT_MAX_BODY:,} B")
    print(f"  cjk-lg1.bin  ({split1}..{count}):   {len(lg1_data):,} B / {SLOT_MAX_BODY:,} B")


if __name__ == "__main__":
    main()
