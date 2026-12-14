#!/usr/bin/env python3
"""Generate or verify Mirume's per-platform auto-update JSON manifest and SHA256SUMS.

Usage (generate):
  python3 scripts/ci/make-update-manifest.py generate \
    --repo marcolaux/mirume \
    --version 0.2.0 \
    --build 10 \
    --tag v0.2.0 \
    --out-dir build/stage \
    --manifest latest-windows.json \
    --sums SHA256SUMS-windows.txt \
    --asset installer=build/stage/Mirume-0.2.0-windows-x64-setup.exe \
    --asset portable=build/stage/Mirume-0.2.0-windows-x64-portable.zip

Usage (verify):
  python3 scripts/ci/make-update-manifest.py verify \
    --dir build/publish-stage \
    --manifest latest-windows.json
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import pathlib
import sys


def sha256_file(path: pathlib.Path) -> tuple[str, int]:
    h = hashlib.sha256()
    size = 0
    with path.open("rb") as f:
        while chunk := f.read(1024 * 1024):
            h.update(chunk)
            size += len(chunk)
    return h.hexdigest(), size


def cmd_generate(args: argparse.Namespace) -> int:
    out_dir = pathlib.Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    manifest: dict[str, object] = {
        "version": args.version,
        "build": args.build,
        "tag": args.tag,
        "pub_date": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "release_notes_url": f"https://github.com/{args.repo}/releases/tag/{args.tag}",
    }
    sums_lines: list[str] = []

    for spec in args.asset:
        if "=" not in spec:
            print(f"error: --asset must be kind=path, got {spec!r}", file=sys.stderr)
            return 2
        kind, raw_path = spec.split("=", 1)
        path = pathlib.Path(raw_path)
        if not path.is_file():
            print(f"error: missing asset {path}", file=sys.stderr)
            return 1
        digest, size = sha256_file(path)
        manifest[kind] = {
            "url": f"https://github.com/{args.repo}/releases/download/{args.tag}/{path.name}",
            "sha256": digest,
            "size": size,
        }
        sums_lines.append(f"{digest}  {path.name}")

    manifest_path = out_dir / args.manifest
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")

    sums_path = out_dir / args.sums
    sums_path.write_text("\n".join(sums_lines) + "\n", encoding="utf-8")
    print(f"Wrote {manifest_path} and {sums_path}")
    return 0


def cmd_verify(args: argparse.Namespace) -> int:
    stage_dir = pathlib.Path(args.dir)
    manifest_path = stage_dir / args.manifest
    data = json.loads(manifest_path.read_text(encoding="utf-8"))
    checked = 0
    for kind in ("installer", "portable", "appimage", "tarball"):
        entry = data.get(kind)
        if not entry:
            continue
        url = entry["url"]
        name = url.rsplit("/", 1)[-1]
        file_path = stage_dir / name
        if not file_path.is_file():
            print(f"error: {args.manifest} references missing file {file_path}", file=sys.stderr)
            return 1
        digest, size = sha256_file(file_path)
        if digest.lower() != entry["sha256"].lower():
            print(
                f"error: sha256 mismatch for {name}: expected {entry['sha256']}, got {digest}",
                file=sys.stderr,
            )
            return 1
        if entry.get("size") and size != entry["size"]:
            print(
                f"error: size mismatch for {name}: expected {entry['size']}, got {size}",
                file=sys.stderr,
            )
            return 1
        checked += 1
        print(f"Verified {name} ({size} bytes, sha256 {digest[:12]}...)")

    if checked == 0:
        print(f"error: {args.manifest} contained no verifiable assets", file=sys.stderr)
        return 1
    return 0


def main() -> int:
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="cmd", required=True)

    g = sub.add_parser("generate")
    g.add_argument("--repo", default="marcolaux/mirume")
    g.add_argument("--version", required=True)
    g.add_argument("--build", type=int, required=True)
    g.add_argument("--tag", required=True)
    g.add_argument("--out-dir", required=True)
    g.add_argument("--manifest", required=True)
    g.add_argument("--sums", required=True)
    g.add_argument("--asset", action="append", required=True)

    v = sub.add_parser("verify")
    v.add_argument("--dir", required=True)
    v.add_argument("--manifest", required=True)

    args = parser.parse_args()
    if args.cmd == "generate":
        return cmd_generate(args)
    return cmd_verify(args)


if __name__ == "__main__":
    raise SystemExit(main())
