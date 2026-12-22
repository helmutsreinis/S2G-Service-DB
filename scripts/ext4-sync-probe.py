"""Compare appending and overwriting on temporary ext4 files. No database access."""
import json
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time

BLOCK = 8192
WARMUP = 12
COUNT = 100


def measure(directory, mode, sync):
    # Write different bytes on every iteration, outside the initial zero fill.
    blocks = [os.urandom(BLOCK) for _ in range(WARMUP + COUNT)]
    with tempfile.NamedTemporaryFile(dir=directory, buffering=0) as f:
        if mode == "overwrite":
            size = BLOCK * len(blocks)
            if f.write(bytes(size)) != size:
                raise IOError("short initialization")
            f.seek(0)
        os.fsync(f.fileno())
        elapsed = []
        for i, block in enumerate(blocks):
            start = time.perf_counter_ns()
            if f.write(block) != BLOCK:
                raise IOError("short write")
            sync(f.fileno())
            if i >= WARMUP:
                elapsed.append((time.perf_counter_ns() - start) / 1e6)
        if os.fstat(f.fileno()).st_size != BLOCK * len(blocks):
            raise IOError("unexpected file size")
        return {"mode": mode, "sync": sync.__name__, "block": BLOCK, "n": COUNT,
                "p50_ms": round(statistics.median(elapsed), 4),
                "p95_ms": round(sorted(elapsed)[94], 4)}


if __name__ == "__main__":
    directory = Path(os.environ["TMPDIR"]).resolve(strict=True)
    filesystem = subprocess.check_output(
        ["findmnt", "-n", "-o", "FSTYPE", "-T", str(directory)], text=True).strip()
    if filesystem != "ext4":
        raise SystemExit("TMPDIR must be on ext4")
    cases = [(mode, sync) for mode in ("append", "overwrite")
             for sync in (os.fsync, os.fdatasync)]
    for trial in range(4):
        for mode, sync in cases[trial:] + cases[:trial]:
            print(json.dumps({"trial": trial + 1, **measure(directory, mode, sync)}), flush=True)
