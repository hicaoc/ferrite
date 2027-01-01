#!/usr/bin/env python3
"""BH4RPN release signing and feed generator (pure-Python Ed25519 minisign, RFC 8032 + BLAKE2b-512).

Private key is stored strictly outside the repository (default: ~/.bh4rpn-minisign/bh4rpn-release.key).
Never commit the private key to git.

Usage:
    python3 tools/sign_release.py keygen [--key PATH] [--pub minisign.pub]
    python3 tools/sign_release.py sign IN.ffw OUT.ffw --comment "BH4RPN Mod 0.9.20 (8666f52)" [--key PATH]
    python3 tools/sign_release.py feed SIGNED.ffw OUT_LATEST.json --version 0.9.20 --console-version 0.9.20 --url HTTPS_URL
"""
import argparse
import base64
import hashlib
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(HERE)
sys.path.insert(0, HERE)

import ffw

DEFAULT_KEY = os.path.join(os.path.expanduser("~"), ".bh4rpn-minisign", "bh4rpn-release.key")
DEFAULT_PUB = os.path.join(REPO, "minisign.pub")


def keygen(key_path: str, pub_path: str):
    if os.path.exists(key_path):
        with open(key_path, "r", encoding="utf-8") as fp:
            k = json.load(fp)
        key_id = bytes.fromhex(k["key_id"])
        pk = bytes.fromhex(k["public"])
        print(f"Reusing existing key at {key_path} (key ID {key_id[::-1].hex().upper()})")
    else:
        os.makedirs(os.path.dirname(os.path.abspath(key_path)), exist_ok=True)
        seed = os.urandom(32)
        key_id = os.urandom(8)
        h = hashlib.sha512(seed).digest()
        a = int.from_bytes(h[:32], "little")
        a &= (1 << 254) - 8
        a |= 1 << 254
        pk = ffw._compress(ffw._mul(a, ffw._G))
        payload = {"format": "bh4rpn-minisign-1", "key_id": key_id.hex(), "seed": seed.hex(), "public": pk.hex()}
        with open(key_path, "w", encoding="utf-8") as fp:
            json.dump(payload, fp, indent=2)
        try:
            os.chmod(key_path, 0o600)
        except OSError:
            pass
        print(f"Generated new private key at {key_path} (key ID {key_id[::-1].hex().upper()})")

    pub_b64 = base64.b64encode(b"Ed" + key_id + pk).decode("ascii")
    pub_text = f"untrusted comment: minisign public key: {key_id[::-1].hex().upper()}\n{pub_b64}\n"
    with open(pub_path, "w", encoding="utf-8", newline="\n") as fp:
        fp.write(pub_text)
    print(f"Wrote public key to {pub_path}:")
    print(pub_text.strip())
    print("Tauri updater pubkey (base64 of .pub):", base64.b64encode(pub_text.encode("utf-8")).decode("ascii"))
    return pub_b64, pub_text


def sign_bytes(key_path: str, data: bytes, comment: str) -> str:
    with open(key_path, "r", encoding="utf-8") as fp:
        k = json.load(fp)
    key_id = bytes.fromhex(k["key_id"])
    seed = bytes.fromhex(k["seed"])
    sig, pk = ffw.ed25519_sign(seed, hashlib.blake2b(data, digest_size=64).digest())
    assert pk == bytes.fromhex(k["public"]), "public key mismatch in key file"
    glob, _ = ffw.ed25519_sign(seed, sig + comment.encode("utf-8"))
    return (
        f"untrusted comment: signature from BH4RPN release key\n"
        f"{base64.b64encode(b'ED' + key_id + sig).decode('ascii')}\n"
        f"trusted comment: {comment}\n"
        f"{base64.b64encode(glob).decode('ascii')}\n"
    )


def sign_ffw(in_path: str, out_path: str, key_path: str, pub_path: str, comment: str):
    import zipfile

    with zipfile.ZipFile(in_path, "r") as z:
        manifest_bytes = z.read("manifest.json")
        names = [n for n in z.namelist() if n != "manifest.minisig"]
        entries = [(n, z.read(n)) for n in names]

    sig_text = sign_bytes(key_path, manifest_bytes, comment)
    pub_text = open(pub_path, "r", encoding="utf-8").read()
    probs = ffw.minisign_verify(pub_text, manifest_bytes, sig_text)
    if probs:
        sys.exit(f"signature self-check failed: {probs}")

    os.makedirs(os.path.dirname(os.path.abspath(out_path)), exist_ok=True)
    with zipfile.ZipFile(out_path, "w", compression=zipfile.ZIP_STORED) as z:
        z.writestr("manifest.json", manifest_bytes)
        z.writestr("manifest.minisig", sig_text.encode("utf-8"))
        for n, data in entries:
            if n != "manifest.json":
                z.writestr(n, data)

    # Full installer check WITHOUT dev_unsigned!
    with open(out_path, "rb") as fp:
        m, _, signed = ffw.check(fp, dev_unsigned=False, pubkey_text=pub_text)
    assert signed, "expected signed .ffw"
    h = hashlib.sha256(open(out_path, "rb").read()).hexdigest()
    print(f"Signed {out_path} ({os.path.getsize(out_path):,} B, sha256={h}, trusted={signed!r})")
    return h


def make_feed(ffw_path: str, out_json: str, version: str, console_version: str, url: str, notes: list):
    data = open(ffw_path, "rb").read()
    sha = hashlib.sha256(data).hexdigest()
    feed = {
        "format": "ferrite-feed-1",
        "ferrite": {
            "version": version,
            "protocol": 2,
            "file": os.path.basename(ffw_path),
            "url": url,
            "sha256": sha,
            "models": ["rt950"],
            "notes": notes,
        },
        "console": {
            "version": console_version,
        },
    }
    os.makedirs(os.path.dirname(os.path.abspath(out_json)), exist_ok=True)
    with open(out_json, "w", encoding="utf-8", newline="\n") as fp:
        json.dump(feed, fp, ensure_ascii=False, indent=2)
        fp.write("\n")
    print(f"Wrote feed {out_json} -> {url} (sha256={sha})")


def main():
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)

    g = sub.add_parser("keygen")
    g.add_argument("--key", default=DEFAULT_KEY)
    g.add_argument("--pub", default=DEFAULT_PUB)

    s = sub.add_parser("sign")
    s.add_argument("input")
    s.add_argument("output")
    s.add_argument("--comment", required=True)
    s.add_argument("--key", default=DEFAULT_KEY)
    s.add_argument("--pub", default=DEFAULT_PUB)

    f = sub.add_parser("feed")
    f.add_argument("ffw")
    f.add_argument("output")
    f.add_argument("--version", required=True)
    f.add_argument("--console-version", required=True)
    f.add_argument("--url", required=True)

    args = ap.parse_args()
    if args.cmd == "keygen":
        keygen(args.key, args.pub)
    elif args.cmd == "sign":
        sign_ffw(args.input, args.output, args.key, args.pub, args.comment)
    elif args.cmd == "feed":
        notes = [
            {
                "version": args.version,
                "date": "2027-01-01",
                "markdown": "\n".join([
                    f"### BH4RPN Mod (Unofficial, built from Ferrite {args.version})",
                    f"- Synced with upstream Ferrite v{args.version} (SSTV pictures over Bluetooth, RM-08 updates, settings & stability fixes)",
                    "- Official UPD-35 7-language packs in one `.ffw` (`zh-CN`, `zh-TW`, `ja`, `de`, `fr`, `es`, `ru`) with instant on-radio toggle (`MENU 0 7 1 3`)",
                    "- Universal 18x18 2-bit AA multilingual proportional font (5,176 base glyphs + per-language extra glyphs up to 7,325)",
                    "- Wireless Bluetooth OTA firmware updates with sector resume and `.ota_ram` two-pass verifier",
                ]),
            }
        ]
        make_feed(args.ffw, args.output, args.version, args.console_version, args.url, notes)


if __name__ == "__main__":
    main()
