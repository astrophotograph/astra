#!/usr/bin/env python3
"""Pre-deploy backup of the daemon's SQLite databases, run inside the VM.

Both databases run in WAL mode, so copying the main file alone misses
recent writes. This uses SQLite's online backup API, which captures a
consistent snapshot (WAL included) while the daemon keeps running, then
checks each copy with `PRAGMA integrity_check`.

    python3 -I backup-dbs.py [--data-dir DIR] [--dest DIR] [--keep N] [--label TEXT]

Writes DEST/<UTC timestamp>[-label]/{astra.db,hoardfs-metadata.db} and keeps
the newest N snapshot directories (default 10). Exits non-zero, without
pruning, if any backup fails its integrity check.
"""

from __future__ import annotations

import argparse
import shutil
import sqlite3
import sys
from datetime import UTC, datetime
from pathlib import Path

# Source path relative to the data dir -> file name in the snapshot.
DATABASES = {
    "astra.db": "astra.db",
    "hoardfs/.hoardfs/metadata.db": "hoardfs-metadata.db",
}


def backup(src: Path, dest: Path) -> None:
    source = sqlite3.connect(f"file:{src}?mode=ro", uri=True)
    try:
        target = sqlite3.connect(dest)
        try:
            source.backup(target)
            result = target.execute("PRAGMA integrity_check").fetchone()[0]
        finally:
            target.close()
    finally:
        source.close()
    if result != "ok":
        raise RuntimeError(f"integrity_check failed for {dest}: {result}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--data-dir", type=Path, default=Path("/var/lib/astra/data"))
    parser.add_argument("--dest", type=Path, default=Path("/var/lib/astra/backups"))
    parser.add_argument("--keep", type=int, default=10)
    parser.add_argument("--label", default="")
    args = parser.parse_args()

    stamp = datetime.now(UTC).strftime("%Y%m%dT%H%M%SZ")
    name = f"{stamp}-{args.label}" if args.label else stamp
    snapshot = args.dest / name
    snapshot.mkdir(parents=True, mode=0o700)

    for rel, out_name in DATABASES.items():
        src = args.data_dir / rel
        if not src.exists():
            print(f"error: {src} not found", file=sys.stderr)
            return 1
        out = snapshot / out_name
        try:
            backup(src, out)
        except Exception as e:  # noqa: BLE001 - report and stop the deploy
            print(f"error: backing up {src}: {e}", file=sys.stderr)
            return 1
        print(f"backed up {src} -> {out} ({out.stat().st_size} bytes, integrity ok)")

    snapshots = sorted(p for p in args.dest.iterdir() if p.is_dir())
    for old in snapshots[: max(0, len(snapshots) - args.keep)]:
        shutil.rmtree(old)
        print(f"pruned {old}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
