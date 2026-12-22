"""Linux-only disposable LazyFS durability checks. Run from the repository root."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

TEST = "engine::faults::lazyfs_power_loss"
PHASES = {"unsynced": 89, "before": 86, "rename": 88, "after": 87}


def binary():
    command = ["cargo", "test", "--release", "--locked", "--offline", "--lib",
               "--no-run", "--message-format=json"]
    output = subprocess.check_output(command, text=True)
    return next(x["executable"] for x in map(json.loads, output.splitlines())
                if x.get("executable") and x["target"]["name"] == "pulsedb")


def test_case(server, exe, phase, code):
    with tempfile.TemporaryDirectory(prefix="pulse-loss-") as tmp:
        base = Path(tmp)
        mount, root = base / "mount", base / "backing"
        mount.mkdir()
        root.mkdir()
        config = base / "lazy.toml"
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
''')
        args = [exe, "--ignored", "--exact", TEST, "--nocapture"]
        env = dict(os.environ, PULSE_LOSS_PHASE=phase, PULSE_LOSS_ROOT=str(mount))
        env.pop("PULSE_LOSS_VERIFY", None)
        with (base / "lazy.log").open("w") as log:
            proc = subprocess.Popen([server, str(mount), "--config-path", str(config),
                                     "-o", "modules=subdir", "-o", f"subdir={root}",
                                     "-s", "-f"], stdout=log, stderr=subprocess.STDOUT)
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
                result = subprocess.run(args, env=env, timeout=60)
                if result.returncode != code or proc.poll() is not None:
                    raise RuntimeError(f"{phase} returned {result.returncode}, expected {code}")
                if (mount / "control").read_bytes() != b"durablevolatile":
                    raise RuntimeError("control was not written")
            finally:
                # Discard this process's entire writeback cache without clean shutdown.
                proc.kill()
                proc.wait(timeout=10)
                # stat(2) on a disconnected FUSE mount can return ENOTCONN.
                # Check the kernel mount table instead of stat after the kill.
                if any(line.split()[4] == str(mount).replace(" ", r"\040")
                       for line in Path("/proc/self/mountinfo").read_text().splitlines()):
                    subprocess.run(["fusermount3", "-u", str(mount)], check=True)
        if (root / "control").read_bytes() != b"durable":
            raise RuntimeError("fault did not discard exactly the unsynced suffix")
        env.update(PULSE_LOSS_VERIFY="1", PULSE_LOSS_ROOT=str(root))
        check = subprocess.run(args, env=env, timeout=60, check=True,
                               stdout=subprocess.PIPE, text=True)
        if "1 passed" not in check.stdout:
            raise RuntimeError("recovery verifier did not run")
        print(f"{phase} passed with verified cache loss", flush=True)


if __name__ == "__main__":
    os.environ.pop("DATABASE_URL", None)
    if len(sys.argv) != 2 or sys.platform != "linux" or os.geteuid() == 0:
        sys.exit("Run as a regular Linux user with python3 scripts/lazyfs.py /path/to/lazyfs")
    executable = binary()
    for name, expected in PHASES.items():
        test_case(str(Path(sys.argv[1]).resolve(strict=True)), executable, name, expected)
