"""Boot isolated Linux guests to check PC17 publication and ext4 journal replay."""
import argparse
import json
import os
from pathlib import Path
import re
import select
import shutil
import struct
import subprocess
import sys
import tempfile
import time

from lazyfs import TEST, binary

PHASES = {"before": 86, "rename": 88, "after": 87}
SIZE = 64 << 20
INIT = """#!/bin/busybox sh
export PATH=/bin
/bin/busybox --install -s /bin
mount -t devtmpfs devtmpfs /dev || exit 1
exec </dev/console >/dev/console 2>&1
mount -t proc proc /proc || exit 1
mount -t sysfs sys /sys || exit 1
mount -t ext4 -o nodiscard /dev/vda /mnt || exit 1
export PULSE_LOSS_ROOT=/mnt
if [ "$recover" = 1 ]; then
    export PULSE_LOSS_VERIFY=1
    active=$(find /mnt/store -name '*.active' | wc -l)
    pending=$(find /mnt/store -name '*.pending' | wc -l)
    echo "PULSE-MARKERS $active $pending"
fi
/bin/suite --ignored --exact TEST_NAME --nocapture
echo "PULSE-EXIT $?"
sleep 180
"""


def initramfs(work, root, reserve):
    tree = work / "initramfs"
    for subdir in ["bin", "tmp", "dev", "proc", "sys", "mnt"]:
        (tree / subdir).mkdir(parents=True)
    (tree / "init").write_text(INIT.replace("TEST_NAME", TEST))
    (tree / "init").chmod(0o755)
    suite = Path(binary(reserve)).resolve(strict=True)
    shutil.copy(suite, tree / "bin/suite")
    shutil.copy(root / "usr/bin/busybox", tree / "bin/busybox")
    libs = subprocess.check_output(["ldd", suite], text=True)
    for lib in (Path(s) for s in libs.split() if s.startswith("/")):
        target = tree / lib.relative_to("/")
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(lib, target)
    archive = work / "init.cpio"
    names = [str(p.relative_to(tree)) for p in sorted(tree.rglob("*"))]
    with archive.open("xb") as dest:
        subprocess.run([root / "usr/bin/cpio", "-o", "-H", "newc", "--owner=0:0", "--quiet"],
                       input="\n".join(names) + "\n", text=True, cwd=tree, stdout=dest, check=True)
    return archive


def boot(options, archive, disk, phase, log=None):
    root = options.root
    image = {"driver": "file", "filename": str(disk)}
    if log is not None:
        with log.open("xb") as f:
            f.truncate(SIZE)
        image = {"driver": "blklogwrites", "file": image, "log-super-update-interval": 1,
                 "log": {"driver": "file", "filename": str(log)}}
    image["node-name"] = "test-disk"
    args = [root / "usr/bin/qemu-system-x86_64", "-L", root / "usr/share/qemu",
            "-bios", root / "usr/share/seabios/bios-256k.bin",
            "-machine", "pc,accel=tcg", "-cpu", "max", "-smp", "2", "-m", "512",
            "-nodefaults", "-no-reboot", "-nic", "none", "-display", "none",
            "-serial", "stdio", "-monitor", "none",
            "-kernel", options.kernel, "-initrd", archive,
            "-append", f"console=ttyS0 quiet panic=1 PULSE_LOSS_PHASE={phase} recover={int(log is None)}",
            "-blockdev", json.dumps(image), "-device", "virtio-blk-pci,drive=test-disk"]
    env = os.environ.copy()
    if root != Path("/"):
        env["LD_LIBRARY_PATH"] = str(root / "usr/lib/x86_64-linux-gnu")
        env["QEMU_MODULE_DIR"] = str(root / "usr/lib/x86_64-linux-gnu/qemu")
    output = bytearray()
    deadline = time.monotonic() + 120
    with subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT, env=env) as guest:
        try:
            while time.monotonic() < deadline:
                if not select.select([guest.stdout], [], [], 1)[0]:
                    continue
                chunk = os.read(guest.stdout.fileno(), 8192)
                if not chunk:
                    break
                output.extend(chunk)
                if re.search(rb"PULSE-EXIT [0-9]+\r*\n", output):
                    break
        finally:
            # Drop this guest's kernel cache without an orderly unmount.
            if guest.poll() is None:
                guest.kill()
            guest.wait(timeout=10)
    text = output.decode(errors="replace").replace("\r", "")
    code = PHASES[phase] if log is not None else 0
    if f"PULSE-EXIT {code}\n" not in text or "running 1 test" not in text:
        raise RuntimeError(f"expected exit {code} during {phase}\n{text[-4000:]}")
    if log is None:
        match = re.search(r"PULSE-MARKERS\s+(\d+)\s+(\d+)", text)
        if not match or "1 passed" not in text:
            raise RuntimeError(text[-4000:])
        return tuple(map(int, match.groups()))


def replay(original, log, disk):
    """Reconstruct issued writes and retain the image at the preceding flush."""
    data = bytearray(original.read_bytes())
    with log.open("rb") as f:
        magic, version, count, sector = struct.unpack("<QQQI", f.read(28))
        if (magic, version, sector) != (0x6A736677736872, 1, 512) or not 1 <= count <= SIZE // 512:
            raise RuntimeError("invalid log-writes superblock")
        f.seek(sector)
        previous = latest = None
        flushes = 0
        for i in range(count):
            block, length, flags, extra = struct.unpack_from("<QQQQ", f.read(sector))
            if flags not in (0, 1) or extra or block + length > SIZE // sector:
                raise RuntimeError(f"unsupported block request at {i}")
            if flags == 1:
                if length:
                    raise RuntimeError("unexpected data on flush")
                previous, latest = latest, (i + 1, bytes(data))
                flushes += 1
            else:
                chunk = f.read(length * sector)
                if len(chunk) != length * sector:
                    raise RuntimeError("short block trace")
                data[block*sector:(block+length)*sector] = chunk
    if data != disk.read_bytes() or previous is None:
        raise RuntimeError("trace did not reconstruct the exact cut image")
    return count, flushes, previous


def main():
    if sys.platform != "linux" or os.geteuid() == 0:
        sys.exit("Run as an ordinary Linux user")
    os.environ.pop("DATABASE_URL", None)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path("/"), help="optional extracted tool packages")
    parser.add_argument("--kernel", type=Path, required=True, help="x86_64 with built-in virtio and ext4")
    parser.add_argument("--phase", choices=PHASES, action="append")
    parser.add_argument("--linux-wal-reserve", action="store_true")
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pulse-ext4-") as tmp:
        work = Path(tmp)
        archive = initramfs(work, options.root, options.linux_wal_reserve)
        original = work / "fresh.raw"
        with original.open("xb") as f:
            f.truncate(SIZE)
        subprocess.run(["mkfs.ext4", "-q", "-E", "lazy_itable_init=0,lazy_journal_init=0,nodiscard",
                        original], check=True)
        for phase in options.phase or PHASES:
            with tempfile.TemporaryDirectory(dir=work) as trial:
                disk = Path(trial) / "store.raw"
                log = Path(trial) / "writes.log"
                shutil.copyfile(original, disk)
                boot(options, archive, disk, phase, log)
                count, flushes, (index, earlier) = replay(original, log, disk)
                markers = boot(options, archive, disk, phase)
                expected = {"before": [(2, 1)], "rename": [(2, 1), (3, 0)], "after": [(3, 0)]}
                if markers not in expected[phase]:
                    raise RuntimeError(f"unexpected recovered names {phase}: {markers}")
                print(json.dumps(dict(phase=phase, requests=count, flushes=flushes,
                                      active=markers[0], pending=markers[1])), flush=True)
                if phase == "after":
                    prefix = Path(trial) / "prefix.raw"
                    prefix.write_bytes(earlier)
                    markers = boot(options, archive, prefix, phase)
                    if markers not in expected["rename"]:
                        raise RuntimeError(f"unexpected replayed names: {markers}")
                    print(json.dumps(dict(phase="previous-flush", requests=index,
                                          active=markers[0], pending=markers[1])), flush=True)


if __name__ == "__main__":
    main()
