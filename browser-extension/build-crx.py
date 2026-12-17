#!/usr/bin/env python3
"""Build a CRX3 package for Chromium-based browsers.

The extension key (``chrome-key.pem``) is also embedded in the manifest, so
rebuilding keeps the same extension ID and browser profile data survives an
upgrade. Only the RSA/SHA-256 proof is emitted, which every current Chromium
build accepts.
"""

import argparse
import struct
import subprocess
import sys
from pathlib import Path


def varint(value: int) -> bytes:
    out = bytearray()
    while True:
        byte = value & 0x7F
        value >>= 7
        if value:
            out.append(byte | 0x80)
        else:
            out.append(byte)
            return bytes(out)


def length_delimited(field: int, payload: bytes) -> bytes:
    return bytes([field << 3 | 2]) + varint(len(payload)) + payload


def build(zip_path: Path, pem_path: Path, der_path: Path, out_path: Path) -> None:
    public_key = der_path.read_bytes()
    zip_data = zip_path.read_bytes()

    proof_unsigned = length_delimited(1, public_key)
    header_unsigned = length_delimited(2, proof_unsigned)

    signed_data = (
        b"CRX3 SignedData\x00"
        + struct.pack("<I", len(header_unsigned))
        + header_unsigned
    )

    # Sign with openssl so the build does not need a Python crypto module.
    with subprocess.Popen(
        [
            "openssl",
            "dgst",
            "-sha256",
            "-sign",
            str(pem_path),
        ],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    ) as process:
        signature, error = process.communicate(signed_data)
        if process.returncode != 0:
            raise SystemExit(f"openssl signing failed: {error.decode(errors='replace')}")

    proof_signed = proof_unsigned + length_delimited(2, signature)
    header_signed = length_delimited(2, proof_signed)

    crx = (
        b"Cr24"
        + struct.pack("<I", 3)
        + struct.pack("<I", len(header_signed))
        + header_signed
        + zip_data
    )
    out_path.write_bytes(crx)
    print(f"wrote {out_path} ({len(crx)} bytes)")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--zip", required=True, type=Path)
    parser.add_argument("--key", required=True, type=Path)
    parser.add_argument("--der", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()

    for path in (args.zip, args.key, args.der):
        if not path.is_file():
            print(f"missing input: {path}", file=sys.stderr)
            return 1

    build(args.zip, args.key, args.der, args.output)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
