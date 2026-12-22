"""Linux-only disposable LazyFS durability checks. Run from the repository root."""
import argparse
from collections import Counter
from contextlib import contextmanager
import json
import os
from pathlib import Path
import random
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import time
import zlib

TEST = "engine::faults::lazyfs_power_loss"
CONCURRENT = "engine::faults::loss_tests::concurrent_loss"
PHASES = {"unsynced": 89, "before": 86, "rename": 88, "after": 87}


def binary(reserve=False):
    command = ["cargo", "test", "--release", "--locked", "--offline", "--lib",
               "--no-run", "--message-format=json"]
    if reserve:
        command.extend(["--features", "linux-wal-reserve"])
    output = subprocess.check_output(command, text=True)
    return next(x["executable"] for x in map(json.loads, output.splitlines())
                if x.get("executable") and x["target"]["name"] == "pulsedb")


@contextmanager
def mounted(server, base, seed=None, fault=None):
    mount, root = base / "mount", base / "backing"
    mount.mkdir()
    root.mkdir()
    if seed:
        shutil.copytree(seed, root / "store")
    # With the FUSE subdir module, injection paths name backing files.
    injection = ""
    if fault:
        wal = root / "store/pulse.wal"
        injection = f'\n[[injection]]\noccurrence={fault["occurrence"]}\n'
        if fault["op"] == "torn-op":
            injection += (f'type="torn-op"\nfile={json.dumps(str(wal))}\n'
                          f'parts={fault["parts"]}\npersist={fault["persist"]}\n')
        else:
            injection += (f'type="clear-cache"\nfrom={json.dumps(str(wal))}\ncrash=true\n'
                          f'op="{fault["op"]}"\ntiming="{fault["timing"]}"\n')
    # This LazyFS revision ignores --config-path if a random path contains "-o".
    config = base / "config/default.toml"
    config.parent.mkdir()
    config.write_text(f'''[faults]
fifo_path="{base}/faults"
[cache]
apply_eviction=false
[cache.simple]
custom_size="64mb"
blocks_per_page=1
[filesystem]
log_all_operations=false
logfile=""
''' + injection)
    with (base / "lazy.log").open("w") as log:
        proc = subprocess.Popen([server, str(mount), "-o", "modules=subdir",
                                 "-o", f"subdir={root}", "-s", "-f"],
                                cwd=base, stdout=log, stderr=subprocess.STDOUT)
        try:
            for _ in range(500):
                if proc.poll() is not None:
                    raise RuntimeError((base / "lazy.log").read_text())
                if os.path.ismount(mount):
                    break
                time.sleep(.01)
            else:
                raise RuntimeError("LazyFS mount timed out")
            with (mount / "control").open("wb", buffering=0) as f:
                f.write(b"durable")
                os.fsync(f.fileno())
                f.write(b"volatile")
            if (mount / "control").read_bytes() != b"durablevolatile":
                raise RuntimeError("control was not written")
            yield mount, root, proc
        except Exception:
            log.flush()
            print((base / "lazy.log").read_text(errors="replace")[-2000:], file=sys.stderr)
            raise
        finally:
            # Discard this process's entire writeback cache without clean shutdown.
            if proc.poll() is None:
                proc.kill()
            proc.wait(timeout=10)
            # stat(2) on a disconnected FUSE mount can return ENOTCONN.
            # Check the kernel mount table instead of stat after the kill.
            if any(line.split()[4] == str(mount).replace(" ", r"\040")
                   for line in Path("/proc/self/mountinfo").read_text().splitlines()):
                subprocess.run(["fusermount3", "-u", str(mount)], check=True)
    if (root / "control").read_bytes() != b"durable":
        raise RuntimeError("fault did not discard exactly the unsynced suffix")


def child(exe, test, phase, root, oracle=None, code=0, verify=False):
    env = dict(os.environ, PULSE_LOSS_PHASE=phase, PULSE_LOSS_ROOT=str(root))
    env.pop("PULSE_LOSS_VERIFY", None)
    if verify:
        env["PULSE_LOSS_VERIFY"] = "1"
    if oracle:
        env["PULSE_LOSS_ORACLE"] = str(oracle)
    result = subprocess.run([exe, "--ignored", "--exact", test, "--nocapture"],
                            env=env, timeout=60, stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True)
    if result.returncode != code or (not code and "1 passed" not in result.stdout):
        raise RuntimeError(f"{phase} returned {result.returncode}, expected {code}\n{result.stdout}")


def test_case(server, exe, phase, code):
    with tempfile.TemporaryDirectory(prefix="pulse-loss-") as tmp:
        with mounted(server, Path(tmp)) as (mount, root, proc):
            child(exe, TEST, phase, mount, code=code)
            if proc.poll() is not None:
                raise RuntimeError("LazyFS stopped before the controlled cache loss")
        child(exe, TEST, phase, root, verify=True)
    print(f"{phase} passed with verified cache loss", flush=True)


def torn_boundary(data):
    """Classify a synthetic WAL independently, before the engine touches it."""
    if not data.startswith(b"PULSE01\0"):
        raise RuntimeError("lost the synced WAL header")
    pos = 8
    while pos < len(data):
        if len(data) - pos < 20:
            return "tail", pos
        magic, size, _, crc = struct.unpack_from("<4sIQI", data, pos)
        if magic != b"TX01" or crc != zlib.crc32(data[pos:pos+16]):
            return "corrupt", pos
        end = pos + 28 + size
        if end > len(data):
            return "tail", pos
        crc, done = struct.unpack_from("<I4s", data, end - 8)
        if done != b"DONE" or crc != zlib.crc32(data[pos+20:end-8]):
            return "corrupt", pos
        pos = end
    return "boundary", pos


def random_case(server, exe, seed, fault):
    with tempfile.TemporaryDirectory(prefix="pulse-loss-") as tmp:
        base = Path(tmp)
        oracle = base / "receipts"
        oracle.mkdir()
        with mounted(server, base, seed, fault) as (mount, root, proc):
            child(exe, CONCURRENT, "write", mount, oracle)
            if proc.wait(timeout=5) != -signal.SIGKILL:
                raise RuntimeError("no injected LazyFS crash")
        store = root / "store"
        torn = fault["op"] == "torn-op"
        data = (store / "pulse.wal").read_bytes()
        outcome, pos = torn_boundary(data)
        log = (base / "lazy.log").read_text(errors="replace")
        if torn:
            if log.count("will persist ") != len(fault["persist"]):
                raise RuntimeError("missing LazyFS split-write evidence")
        elif outcome != "boundary":
            raise RuntimeError("unexpected WAL damage on cache loss")
        if outcome == "corrupt":
            # A write can cross a FUSE request boundary. A later persisted
            # fragment can leave a zero-filled hole. Never repair this image.
            child(exe, CONCURRENT, "reject", root, oracle)
            # Check every receipt against a separate copy of the complete,
            # checksummed prefix. This is not a successful automatic recovery.
            root = base / "prefix"
            store = root / "store"
            store.mkdir(parents=True)
            (store / "pulse.wal").write_bytes(data[:pos])
        child(exe, CONCURRENT, "verify", root, oracle)
        archived = [p.read_bytes() for p in store.glob("tail-*.bin")]
        if archived != ([data[pos:]] if outcome == "tail" else []):
            raise RuntimeError("unexpected recovery evidence")
        return outcome, len(list(oracle.iterdir()))


def randomized(server, exe, count, seed):
    rng = random.Random(seed)
    outcomes = Counter()
    operations = Counter()
    acknowledged = Counter()
    with tempfile.TemporaryDirectory(prefix="pulse-seed-") as tmp:
        base = Path(tmp)
        child(exe, CONCURRENT, "seed", base, base)
        for i in range(count):
            op = rng.choice(["write", "fsync", "torn-op"])
            fault = dict(op=op, occurrence=rng.randint(4, 18))
            if op == "torn-op":
                # With two writers a group often contains two equal frames.
                # A half-write could leave exactly one whole frame and no tear.
                parts = rng.choice([3, 5, 7])
                persist = list(range(1, rng.randint(2, parts)))
                if rng.randrange(4) == 0:
                    persist = [1, parts]
                fault.update(parts=parts, persist=persist)
            else:
                fault["timing"] = rng.choice(["before", "after"])
            print(json.dumps(dict(seed=seed, iteration=i, **fault)), flush=True)
            outcome, receipts = random_case(server, exe, base / "store", fault)
            outcomes[outcome] += 1
            operations[op] += 1
            acknowledged[outcome] += receipts
            print(json.dumps(dict(outcome=outcome, receipts=receipts)), flush=True)
    print(json.dumps(dict(iterations=count, seed=seed, operations=operations,
                          outcomes=outcomes, receipts_by_outcome=acknowledged)), flush=True)


if __name__ == "__main__":
    os.environ.pop("DATABASE_URL", None)
    if sys.platform != "linux" or os.geteuid() == 0:
        sys.exit("Run as a regular Linux user with python3 scripts/lazyfs.py /path/to/lazyfs")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("server", type=Path)
    parser.add_argument("--random", type=int, default=0, help="additional concurrent WAL crashes")
    parser.add_argument("--seed", type=int, default=1701)
    parser.add_argument("--linux-wal-reserve", action="store_true")
    options = parser.parse_args()
    if not 0 <= options.random <= 100000:
        parser.error("--random must be between 0 and 100000")
    server = str(options.server.resolve(strict=True))
    executable = binary(options.linux_wal_reserve)
    for name, expected in PHASES.items():
        test_case(server, executable, name, expected)
    if options.random:
        randomized(server, executable, options.random, options.seed)
