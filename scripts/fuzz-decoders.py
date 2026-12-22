"""Bounded local libFuzzer campaigns on synthetic fixtures, one budget per target."""
import argparse
import json
import os
from pathlib import Path
import struct
import subprocess
import zlib

body = b'{"op":"get","key":17}'
header = struct.pack("<4sIQ", b"TX01", len(body), 1)
frame = (header + struct.pack("<I", zlib.crc32(header)) + body
         + struct.pack("<I4s", zlib.crc32(body), b"DONE"))
seeds = {
    "wal": [frame, frame[:-1]],
    "segment": [bytes(3), b"\x01\x00\x02",
                b"".join(struct.pack("<HB", i * 127, 1 << (i % 8)) for i in range(32))],
    "page": [struct.pack("<HIQ", 1, 2, 1) + b"a{}", b"\x03\0\0\0a\0b"],
    "protocol": [struct.pack(">I", len(body)) + body, b"\0\0\0\x02{}"],
    "sql": [
        b"select id from d.t where id=@id order by id limit 1",
        b'with active as (select "id" from "d"."t" where n>0) select count(*) from active',
        b"select count(*) filter (where id < 2 or id > 4) as n from d.t where n=1",
        b"select id,row_number() over(order by id desc) as pos from d.t order by pos",
        b"select id from d.t where label ilike 'name\\_%' escape '\\'",
        b"select id from d.t where config::jsonb ? 'example'",
        b"select count(*) from d.t a left join d.u b on a.id=b.id",
        b"create table d.t(id int primary key,n int check(n>=0))",
        b"insert into d.t(id,label) values(1,'it''s a test')",
        b"update d.t set n=@n where id=@id",
        b"explain delete from d.t where id=@id",
    ],
    "session": [b"".join(struct.pack("<Bh", op, n) for n, op in enumerate(ops))
                for ops in [[0, 3, 6, 1, 6], [0, 4, 2, 6], [3, 0, 4, 5, 6],
                            [0, 3, 7, 4, 6, 8, 6, 9, 1, 6],
                            [0, 3, 7, 4, 8, 9, 6, 1, 0, 4, 2, 6, 5, 0, 3, 6] * 2]],
}


def main():
    os.environ.pop("DATABASE_URL", None)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runs", type=int, nargs="?", help="executions per target (default 10000)")
    parser.add_argument("--seconds", type=int, help="wall-clock budget per target instead of runs")
    parser.add_argument("--target", choices=seeds, action="append", help="repeat to select several")
    parser.add_argument("--seed", type=int, default=1701)
    args = parser.parse_args()
    if args.seconds is not None:
        if args.runs is not None or not 1 <= args.seconds <= 86400:
            parser.error("use --seconds 1..86400 without a run count")
        budget = f"-max_total_time={args.seconds}"
    else:
        args.runs = 10000 if args.runs is None else args.runs
        if not 1 <= args.runs <= 10000000:
            parser.error("specify 1..10000000 executions")
        budget = f"-runs={args.runs}"
    if not 1 <= args.seed < 2**32:
        parser.error("seed must be a positive 32-bit integer")
    for name in args.target or seeds:
        corpus = Path("fuzz/corpus") / name
        corpus.mkdir(parents=True, exist_ok=True)
        for i, data in enumerate(seeds[name]):
            (corpus / f"seed{i}").write_bytes(data)
        print(json.dumps(dict(target=name, runs=args.runs, seconds=args.seconds,
                              seed=args.seed)), flush=True)
        subprocess.run(["cargo", "+nightly", "fuzz", "run", "--dev",
                        "--sanitizer", "address", name, "--", f"-seed={args.seed}",
                        budget, f"-max_len={96 if name in ('segment','session') else 4096}",
                        f"-timeout={60 if name == 'session' else 10}",
                        "-rss_limit_mb=2048"], check=True)


if __name__ == "__main__":
    main()
