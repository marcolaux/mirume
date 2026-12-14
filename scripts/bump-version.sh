#!/bin/sh
# Bumps Mirume's workspace version in Cargo.toml and numeric build number in
# packaging/version.env (plus the website version label when marketing version
# changes, and legacy App/project.yml if present).
#
# Usage:
#   ./scripts/bump-version.sh <patch|minor|major|build|X.Y.Z> [--build N] [--no-website] [--dry-run]
#   ./scripts/bump-version.sh --current
#
# Examples:
#   ./scripts/bump-version.sh patch          # 0.2.0 (10) -> 0.2.1 (11)
#   ./scripts/bump-version.sh minor          # 0.2.0 (10) -> 0.3.0 (11)
#   ./scripts/bump-version.sh major          # 0.2.0 (10) -> 1.0.0 (11)
#   ./scripts/bump-version.sh build          # 0.2.0 (10) -> 0.2.0 (11)
#   ./scripts/bump-version.sh 0.3.0          # 0.2.0 (10) -> 0.3.0 (11)
#   ./scripts/bump-version.sh 0.3.0 --build 15
set -eu
cd "$(dirname "$0")/.."

ACTION=""
EXPLICIT_BUILD=""
UPDATE_WEBSITE=1
DRY_RUN=0

usage() {
    sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'
}

while [ $# -gt 0 ]; do
    case "$1" in
        --current)
            ACTION="current"
            shift
            ;;
        --build)
            [ $# -ge 2 ] || { echo "Error: --build requires a value" >&2; exit 1; }
            EXPLICIT_BUILD="$2"
            shift 2
            ;;
        --no-website)
            UPDATE_WEBSITE=0
            shift
            ;;
        --dry-run)
            DRY_RUN=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        -*)
            echo "Unknown option: $1" >&2
            usage >&2
            exit 1
            ;;
        *)
            if [ -n "$ACTION" ]; then
                echo "Unexpected argument: $1" >&2
                usage >&2
                exit 1
            fi
            ACTION="$1"
            shift
            ;;
    esac
done

if [ -z "$ACTION" ]; then
    usage >&2
    exit 1
fi

python3 - "$ACTION" "$EXPLICIT_BUILD" "$UPDATE_WEBSITE" "$DRY_RUN" <<'PY'
import pathlib
import re
import sys

action, explicit_build, update_website_flag, dry_run_flag = sys.argv[1:5]
update_website = update_website_flag == "1"
dry_run = dry_run_flag == "1"

cargo_toml = pathlib.Path("Cargo.toml")
version_env = pathlib.Path("packaging/version.env")
cargo_text = cargo_toml.read_text(encoding="utf-8")
env_text = version_env.read_text(encoding="utf-8")

m_ver = re.search(r'(?m)^version\s*=\s*"(\d+\.\d+\.\d+)"', cargo_text)
m_bld = re.search(r'(?m)^MIRUME_BUILD_NUMBER=(\d+)\s*$', env_text)
if not m_ver or not m_bld:
    sys.exit("Error: Could not read version from Cargo.toml or MIRUME_BUILD_NUMBER from packaging/version.env")

cur_ver = m_ver.group(1)
cur_build = int(m_bld.group(1))

if action == "current":
    print(f"{cur_ver} ({cur_build})")
    sys.exit(0)

major, minor, patch = (int(p) for p in cur_ver.split("."))

if action == "patch":
    new_ver = f"{major}.{minor}.{patch + 1}"
elif action == "minor":
    new_ver = f"{major}.{minor + 1}.0"
elif action == "major":
    new_ver = f"{major + 1}.0.0"
elif action == "build":
    new_ver = cur_ver
else:
    candidate = action.lstrip("v")
    if not re.fullmatch(r"\d+\.\d+\.\d+", candidate):
        sys.exit(f"Error: Invalid version or bump kind '{action}'. Use patch, minor, major, build, or X.Y.Z.")
    new_ver = candidate

if explicit_build:
    if not re.fullmatch(r"\d+", explicit_build) or int(explicit_build) < 1:
        sys.exit(f"Error: --build must be a positive integer (got '{explicit_build}').")
    new_build = int(explicit_build)
    if new_build <= cur_build:
        print(
            f"Warning: new build number ({new_build}) is not greater than current ({cur_build}); "
            "Sparkle and desktop updaters compare build numbers for same-version updates.",
            file=sys.stderr,
        )
else:
    new_build = cur_build + 1

if new_ver == cur_ver and new_build == cur_build:
    print(f"No change: already at {cur_ver} ({cur_build})")
    sys.exit(0)

prefix = "[dry-run] " if dry_run else ""
print(f"{prefix}Mirume version: {cur_ver} ({cur_build}) -> {new_ver} ({new_build})")

new_cargo = re.sub(
    r'(?m)^(version\s*=\s*")\d+\.\d+\.\d+(")',
    rf'\g<1>{new_ver}\g<2>',
    cargo_text,
    count=1,
)
new_env = re.sub(
    r'(?m)^(MIRUME_BUILD_NUMBER=)\d+(\s*)$',
    rf'\g<1>{new_build}\g<2>',
    env_text,
    count=1,
)

if not dry_run:
    cargo_toml.write_text(new_cargo, encoding="utf-8")
    version_env.write_text(new_env, encoding="utf-8")
print(f"  {prefix}Updated {cargo_toml}")
print(f"  {prefix}Updated {version_env}")

if update_website and new_ver != cur_ver:
    website_files = [
        pathlib.Path("website/index.html"),
        pathlib.Path("website/src/i18n.js"),
    ]
    for path in website_files:
        if not path.exists():
            continue
        content = path.read_text(encoding="utf-8")
        updated = re.sub(r"v\d+\.\d+\.\d+ ·", f"v{new_ver} ·", content)
        if updated != content:
            if not dry_run:
                path.write_text(updated, encoding="utf-8")
            print(f"  {prefix}Updated {path}")
PY

if [ "$ACTION" != "current" ] && [ "$DRY_RUN" -eq 0 ] && command -v cargo >/dev/null 2>&1; then
    cargo metadata --format-version 1 --offline >/dev/null 2>&1 || true
    echo "  Synced Cargo.lock workspace version"
fi
