"""Reproducible, bounded, local libFuzzer campaigns on synthetic decoder data."""
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import zlib

body = b'{"op":"get","key":17}'
header = struct.pack("<4sIQ", b"TX01", len(body), 1)
frame = (header + struct.pack("<I", zlib.crc32(header)) + body
         + struct.pack("<I4s", zlib.crc32(body), b"DONE"))
seeds = {
    "wal": [frame, frame[:-1]],
    "segment": [bytes(3), b"\x01\x00\x02"],
    "page": [struct.pack("<HIQ", 1, 2, 1) + b"a{}", b"\x03\0\0\0a\0b"],
    "protocol": [struct.pack(">I", len(body)) + body, b"\0\0\0\x02{}"],
}


def main():
    os.environ.pop("DATABASE_URL", None)
    runs = int(sys.argv[1]) if len(sys.argv) > 1 else 10000
    if not 1 <= runs <= 1000000:
        sys.exit("Specify 1 to 1000000 executions per target")
    for name, inputs in seeds.items():
        corpus = Path("fuzz/corpus") / name
        corpus.mkdir(parents=True, exist_ok=True)
        for i, data in enumerate(inputs):
            (corpus / f"seed{i}").write_bytes(data)
        print(json.dumps(dict(target=name, runs=runs)), flush=True)
        subprocess.run(["cargo", "+nightly", "fuzz", "run", "--dev",
                        "--sanitizer", "address", name, "--", "-seed=1701",
                        f"-runs={runs}", "-max_len=4096", "-timeout=10",
                        "-rss_limit_mb=2048"], check=True)


if __name__ == "__main__":
    main()
