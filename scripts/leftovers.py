#!/usr/bin/env python3
"""Keeps SAFE-TO-DELETE.txt true to the disk, and moves what it lists to the Trash.

  scripts/leftovers.py check                       drop gone and unsafe lines, report what is left
  scripts/leftovers.py add [--reason T] <paths>    list paths (absolute, or relative to the CWD), then check
  scripts/leftovers.py delete [--dry-run]          check, then move every listed path to the Trash

The list is SAFE-TO-DELETE.txt at the repo root: one literal absolute path per line, '#' lines are comments.
LEFTOVERS_LIST=<file> points the script at another list (for testing). Safety rules are in judge() and run on
add, check and delete. The tool never removes anything itself; it only calls /usr/bin/trash.
"""
import argparse
import functools
import os
import sqlite3
import subprocess
import sys
import unicodedata
from datetime import date
from urllib.parse import quote

REPO = os.path.realpath(os.path.join(os.path.dirname(os.path.realpath(__file__)), ".."))
LIST = os.environ.get("LEFTOVERS_LIST") or os.path.join(REPO, "SAFE-TO-DELETE.txt")
TMP = "/private/tmp"
SUPPORT = os.path.expanduser("~/Library/Application Support")
DBS = [f"{SUPPORT}/Mirume/library.sqlite", f"{SUPPORT}/Mirume Debug/library.sqlite"]
PROTECTED = ["inspiration-for-edit", ".claude", ".git", "App/Mirume.xcodeproj"]

HEADER = """\
# SAFE-TO-DELETE.txt: leftovers that are safe to remove. Machine-specific, git-ignored.
# One literal absolute path per line; lines starting with # are comments and are never deleted.
# Agents do not delete. They list a path:  scripts/leftovers.py add --reason "..." <path>
# The user deletes everything listed:      scripts/leftovers.py delete   (moves to the Trash, undoable)
# Check against the disk, drop what is gone: scripts/leftovers.py check
# Only paths under <repo>/build/, inside a .build directory, or under /private/tmp/ are ever accepted, and never
# a git-tracked path, a library source root (or anything holding one), a protected folder or a root itself.

# WAITING — safe later (comments, never deleted)

# BY HAND — not deletable by this tool (comments)
"""


def norm(p):
    return unicodedata.normalize("NFC", p).casefold()  # APFS is case-insensitive


def inside(p, root):
    p, root = norm(p), norm(root).rstrip("/")
    return p == root or p.startswith(root + "/")


@functools.cache
def library_roots():
    """(realpaths of every library root, reason they are unknown or None)."""
    roots = []
    for db in DBS:
        if not os.path.exists(db):
            continue
        try:
            con = sqlite3.connect(f"file:{quote(db)}?mode=ro", uri=True, timeout=1)
            roots += [os.path.realpath(r[0]) for r in con.execute("select path from root")]
            con.close()
        except sqlite3.Error as e:
            return roots, f"cannot read {db}: {e}"
    return roots, None


def git_tracked(path):
    r = subprocess.run(["git", "--literal-pathspecs", "-C", REPO, "ls-files", "-z", "--", path],
                       capture_output=True, text=True)
    return None if r.returncode != 0 else bool(r.stdout)


def judge(path):
    """Reason the path is not safe to delete, or None when it passes every rule."""
    if not os.path.isabs(path):
        return "not an absolute path"
    real = os.path.realpath(path)
    for p in PROTECTED:
        if inside(real, os.path.join(REPO, p)):
            return f"protected: {p}"
    allowed_roots = [os.path.join(REPO, "build"), os.path.join(REPO, ".build"), TMP]
    claude_tmp = os.path.dirname(real) == TMP and norm(os.path.basename(real)).startswith("claude-")
    if claude_tmp or any(inside(r, real) for r in allowed_roots):
        return "an allowed root itself or an ancestor of one"
    in_repo = inside(real, REPO)
    rel = norm(os.path.relpath(real, REPO)).split("/") if in_repo else []
    if not (inside(real, TMP) or (in_repo and (rel[0] == "build" or ".build" in rel))):
        return "outside the allowed roots (<repo>/build, any .build directory, /private/tmp)"
    if in_repo or inside(path, REPO):
        for p in {real, os.path.abspath(path)}:
            t = git_tracked(p)
            if t is None:
                return "git ls-files failed; cannot tell whether it is tracked"
            if t:
                return "git-tracked, or contains tracked files"
    roots, unknown = library_roots()
    if unknown and not inside(real, TMP):
        return f"library roots unknown ({unknown}); only /private/tmp is accepted"
    for r in roots:
        if inside(real, r):
            return f"is or is inside the library source root {r!r}"
        if inside(r, real):
            return f"contains the library source root {r!r}"
    return None


def is_path(line):
    return line.strip() != "" and not line.startswith("#")


def read():
    if not os.path.exists(LIST):
        write(HEADER.splitlines())
    with open(LIST, encoding="utf-8") as f:
        return f.read().rstrip("\n").split("\n")


def write(lines):
    tmp = f"{LIST}.tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        f.write("\n".join(lines).rstrip("\n") + "\n")
    os.replace(tmp, LIST)


def size_kb(paths):
    total = 0
    for p in paths:  # one du call per path; a failing path counts as 0
        out = subprocess.run(["du", "-sk", p], capture_output=True, text=True).stdout.split("\t")[0]
        total += int(out) if out.strip().isdigit() else 0
    return total


def mb(kb):
    return f"{kb / 1024:.1f} MB"


def tidy(lines):
    """Drop '# added' headings that no longer head any path."""
    out = []
    for i, line in enumerate(lines):
        if line.startswith("# added "):
            rest = lines[i + 1:]
            nxt = next((l for l in rest if l.strip() != ""), "")
            if not is_path(nxt):
                continue
        out.append(line)
    return out


def check():
    kept, live, gone, refused, seen = [], [], 0, [], set()
    for line in read():
        if not is_path(line):
            kept.append(line)
            continue
        p = line.strip()
        if p in seen:
            continue
        seen.add(p)
        if os.path.isabs(p) and not os.path.lexists(p):
            gone += 1
        elif (why := judge(p)) is not None:
            refused.append((p, why))
        else:
            kept.append(p)
            live.append(p)
    write(tidy(kept))
    print(f"{len(live)} paths listed ({mb(size_kb(live))}); {gone} already gone, dropped; {len(refused)} refused, dropped")
    for p, why in refused:
        print(f"  REFUSED {p!r}: {why}")
    return live


def add(paths, reason):
    lines = read()
    have = {l.strip() for l in lines if is_path(l)}
    fresh = []
    for a in paths:
        p = os.path.abspath(os.path.expanduser(a))
        if (why := judge(p)) is not None:
            print(f"  REFUSED {p!r}: {why}")
        elif not os.path.lexists(p):
            print(f"  SKIPPED {p!r}: does not exist")
        elif p not in have:
            fresh.append(p)
            have.add(p)
    if fresh:
        heading = f"# added {date.today().isoformat()}" + (f" — {reason}" if reason else "")
        write([*lines, "", heading, *fresh])
    print(f"added {len(fresh)}")
    check()


def delete(dry_run):
    live = check()
    if dry_run:
        for p in live:
            print(f"  would move {p!r}")
        print(f"would move {len(live)} paths ({mb(size_kb(live))}) to the Trash; nothing changed")
        return
    failed = []
    for p in live:
        r = subprocess.run(["/usr/bin/trash", p], capture_output=True, text=True)
        if r.returncode != 0 or os.path.lexists(p):
            failed.append(f"{p!r}: {(r.stderr or r.stdout).strip() or 'still on disk'}")
    print(f"moved {len(live) - len(failed)} of {len(live)} to the Trash")
    for f in failed:
        print(f"  FAILED {f}")
    check()


def main():
    ap = argparse.ArgumentParser(description="Maintain SAFE-TO-DELETE.txt and move its paths to the Trash.")
    sub = ap.add_subparsers(dest="cmd")
    sub.add_parser("check")
    a = sub.add_parser("add")
    a.add_argument("--reason", default="")
    a.add_argument("paths", nargs="+")
    d = sub.add_parser("delete")
    d.add_argument("--dry-run", action="store_true")
    args = ap.parse_args()
    if args.cmd == "add":
        add(args.paths, args.reason)
    elif args.cmd == "delete":
        delete(args.dry_run)
    else:
        check()


if __name__ == "__main__":
    sys.exit(main())
