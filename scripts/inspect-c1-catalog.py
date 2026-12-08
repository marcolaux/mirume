#!/usr/bin/env python3
"""Read-only Capture One catalog (.cocatalog / .cocatalogdb) schema & structure extractor.

By default, consistently scrambles all real folder paths, volume names,
usernames, filenames, collection names, and free-text criteria into realistic
fake equivalents while preserving:
  - exact table schemas (DDL) and Core Data entity tables
  - parent/child hierarchy and foreign-key relationships
  - path separator style (`/` vs `\\`), drive letters, `/Volumes/`, `/Users/`,
    `Originals`, relative vs. absolute structure, and common prefix sharing
  - file extensions (`.ARW`, `.RAF`, `.CR3`, `.MOV`, etc.)
  - Smart Album XML structure, rule Keys, Operators, MatchOperators, and numeric
    criteria (ratings, ISO, aperture, focal length, etc.)

Usage:
    ./scripts/inspect-c1-catalog.py "/path/to/MyCatalog.cocatalog" -o c1-catalog-schema.md
"""

from __future__ import annotations

import argparse
import re
import sqlite3
import sys
import urllib.parse
import xml.etree.ElementTree as ET
from collections import Counter
from pathlib import Path

# Standard Capture One built-in collection names that carry structural meaning
# and no personal information.
BUILTIN_COLLECTION_NAMES = {
    "All Images",
    "Recent Imports",
    "Recent Captures",
    "Catalog Trash",
    "Trash",
    "In Catalog",
    "Folders",
    "User Collections",
    "Catalog Collections",
    "Five Stars",
    "Green Tag",
    "Red Tag",
    "Yellow Tag",
    "Orange Tag",
    "Blue Tag",
    "Purple Tag",
    "Pink Tag",
}

# Structural OS / Capture One path segments preserved verbatim so path shapes
# remain unmistakable without leaking personal names.
PRESERVED_PATH_SEGMENTS = {
    "Volumes",
    "Users",
    "home",
    "mnt",
    "media",
    "Originals",
    "DCIM",
    "Capture",
    "Selects",
    "Output",
    "Trash",
}

YEAR_RE = re.compile(r"^(19|20)\d{2}$")
DATE_PREFIX_RE = re.compile(r"^((19|20)\d{2})([-_.]?)(\d{2})([-_.]?)(\d{2})(.*)$")
YEAR_MONTH_RE = re.compile(r"^((19|20)\d{2})([-_.]?)(\d{2})(.*)$")
DRIVE_RE = re.compile(r"^([A-Za-z]):$")
ISO_DATE_RE = re.compile(r"^\d{4}-\d{2}-\d{2}([T ]\d{2}:\d{2}(:\d{2})?(\.\d+)?(Z|[+-]\d{2}:?\d{2})?)?$")
NUMBER_RE = re.compile(r"^[+-]?(\d+(\.\d+)?|\.\d+)$")
UUID_RE = re.compile(r"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$")


class Scrambler:
    """Deterministic, structure-preserving pseudonymizer for catalog dumps."""

    def __init__(self, enabled: bool = True) -> None:
        self.enabled = enabled
        self._maps: dict[str, dict[str, str]] = {}
        self._counters: Counter[str] = Counter()

    def _next(self, bucket: str, raw: str, fmt: str) -> str:
        table = self._maps.setdefault(bucket, {})
        if raw not in table:
            self._counters[bucket] += 1
            table[raw] = fmt.format(n=self._counters[bucket])
        return table[raw]

    def volume(self, raw: str) -> str:
        if not self.enabled or not raw:
            return raw
        return self._next("volume", raw, "Volume_{n:02d}")

    def user(self, raw: str) -> str:
        if not self.enabled or not raw:
            return raw
        return self._next("user", raw, "user_{n:02d}")

    def drive(self, letter: str) -> str:
        if not self.enabled:
            return letter
        table = self._maps.setdefault("drive", {})
        key = letter.upper()
        if key not in table:
            idx = len(table)
            # Map drives to X, Y, Z, W, V, ...
            fake_letters = "XYZWVUTSRQPONMLKJIHGFEDCBA"
            table[key] = fake_letters[idx % len(fake_letters)]
        return table[key]

    def year(self, raw_year: str) -> str:
        if not self.enabled:
            return raw_year
        table = self._maps.setdefault("year", {})
        if raw_year not in table:
            table[raw_year] = str(2001 + len(table))
        return table[raw_year]

    def fake_date(self, raw: str) -> str:
        if not self.enabled:
            return raw
        table = self._maps.setdefault("date", {})
        if raw not in table:
            n = len(table) + 1
            month = ((n - 1) % 12) + 1
            day = ((n - 1) % 28) + 1
            year = 2001 + ((n - 1) // 12)
            suffix = "T12:00:00Z" if ("T" in raw or ":" in raw) else ""
            table[raw] = f"{year:04d}-{month:02d}-{day:02d}{suffix}"
        return table[raw]

    def filename(self, raw: str) -> str:
        if not self.enabled or not raw:
            return raw
        if "." in raw and not raw.startswith("."):
            stem, ext = raw.rsplit(".", 1)
            if 1 <= len(ext) <= 12 and ext.isalnum():
                fake_stem = self._next("file", stem, "IMG_{n:05d}")
                return f"{fake_stem}.{ext}"
        return self._next("file", raw, "file_{n:05d}")

    def folder_segment(self, seg: str) -> str:
        if not self.enabled or not seg or seg in (".", ".."):
            return seg
        if seg in PRESERVED_PATH_SEGMENTS:
            return seg
        if seg.endswith(".cocatalog"):
            return self._next("catalog", seg, "Catalog_{n:02d}.cocatalog")
        if seg.endswith(".cocatalogdb"):
            return self._next("catalogdb", seg, "Catalog_{n:02d}.cocatalogdb")
        if YEAR_RE.match(seg):
            return self.year(seg)
        m = DATE_PREFIX_RE.match(seg)
        if m:
            y, sep1, mo, sep2, d, rest = m.group(1), m.group(3), m.group(4), m.group(5), m.group(6), m.group(7)
            fake_d = self.fake_date(f"{y}-{mo}-{d}")
            fy, fmo, fd = fake_d.split("-")
            fake_rest = ""
            if rest.strip(" -_"):
                prefix_sep = rest[: len(rest) - len(rest.lstrip(" -_"))]
                fake_rest = prefix_sep + self._next("dir_suffix", rest.lstrip(" -_"), "Event_{n:03d}")
            return f"{fy}{sep1}{fmo}{sep2}{fd}{fake_rest}"
        m2 = YEAR_MONTH_RE.match(seg)
        if m2:
            y, sep1, mo, rest = m2.group(1), m2.group(3), m2.group(4), m2.group(5)
            fy = self.year(y)
            fake_rest = ""
            if rest.strip(" -_"):
                prefix_sep = rest[: len(rest) - len(rest.lstrip(" -_"))]
                fake_rest = prefix_sep + self._next("dir_suffix", rest.lstrip(" -_"), "Folder_{n:03d}")
            return f"{fy}{sep1}{mo}{fake_rest}"
        return self._next("dir", seg, "Folder_{n:03d}")

    def path(self, raw: str | None, *, last_is_file: bool = False) -> str | None:
        if not self.enabled or raw is None or raw == "":
            return raw
        sep = "\\" if ("\\" in raw and "/" not in raw) else "/"
        # Handle UNC paths like \\server\share\...
        unc_prefix = ""
        work = raw
        if work.startswith("\\\\"):
            unc_prefix = "\\\\"
            work = work[2:]
        parts = work.split(sep)
        out: list[str] = []
        for i, seg in enumerate(parts):
            if seg == "":
                out.append("")
                continue
            m_drive = DRIVE_RE.match(seg)
            if i == 0 and m_drive:
                out.append(f"{self.drive(m_drive.group(1))}:")
                continue
            if unc_prefix and i == 0:
                out.append(self._next("host", seg, "server_{n:02d}"))
                continue
            if unc_prefix and i == 1:
                out.append(self.volume(seg))
                continue
            prev = parts[i - 1] if i > 0 else ""
            if prev == "Volumes":
                out.append(self.volume(seg))
                continue
            if prev in ("Users", "home"):
                out.append(self.user(seg))
                continue
            is_last = i == len(parts) - 1
            if is_last and last_is_file:
                out.append(self.filename(seg))
                continue
            # Also detect file-like last segments (e.g. .cocatalogdb or media file)
            if is_last and "." in seg and not seg.startswith("."):
                ext = seg.rsplit(".", 1)[-1]
                if ext.lower() in {
                    "jpg", "jpeg", "png", "tif", "tiff", "heic", "heif", "webp",
                    "arw", "raf", "cr2", "cr3", "nef", "dng", "orf", "rw2", "pef", "iiq", "fff",
                    "mov", "mp4", "m4v", "mts", "mxf", "avi", "xmp", "cos", "eip", "cocatalogdb",
                }:
                    out.append(self.filename(seg))
                    continue
            out.append(self.folder_segment(seg))
        return unc_prefix + sep.join(out)

    def collection_name(self, raw: str | None) -> str | None:
        if not self.enabled or raw is None or raw == "":
            return raw
        if raw in BUILTIN_COLLECTION_NAMES:
            return raw
        # If the collection name itself looks like a path, scramble as a path
        if "/" in raw or "\\" in raw:
            return self.path(raw)
        # If it looks like a folder/date name, keep the date pattern consistency
        if YEAR_RE.match(raw) or DATE_PREFIX_RE.match(raw) or YEAR_MONTH_RE.match(raw):
            return self.folder_segment(raw)
        return self._next("collection", raw, "Collection_{n:03d}")

    def uuid_str(self, raw: str) -> str:
        if not self.enabled:
            return raw
        return self._next("uuid", raw, "00000000-0000-4000-8000-{n:012d}")

    def generic_text(self, raw: str, bucket: str = "text", prefix: str = "Value") -> str:
        if not self.enabled or not raw:
            return raw
        stripped = raw.strip()
        if not stripped:
            return raw
        if stripped.lower() in ("true", "false", "yes", "no", "and", "or", "all", "any", "none", "null"):
            return raw
        if NUMBER_RE.match(stripped):
            return raw
        if UUID_RE.match(stripped):
            return self.uuid_str(stripped)
        if ISO_DATE_RE.match(stripped):
            return self.fake_date(stripped)
        if "/" in stripped or "\\" in stripped:
            return self.path(stripped) or raw
        return self._next(bucket, stripped, f"{prefix}_{{n:03d}}")


def resolve_db_path(input_path: Path) -> Path:
    if input_path.is_file():
        return input_path
    if input_path.is_dir():
        candidates = sorted(input_path.glob("*.cocatalogdb"))
        if candidates:
            return candidates[0]
        for ext in ("*.db", "*.sqlite", "*.sqlite3"):
            found = sorted(input_path.glob(ext))
            if found:
                return found[0]
    raise FileNotFoundError(f"Could not locate a .cocatalogdb file at: {input_path}")


def open_readonly(db_path: Path) -> sqlite3.Connection:
    encoded = urllib.parse.quote(str(db_path.resolve()))
    for uri in (
        f"file:{encoded}?mode=ro&immutable=1",
        f"file:{encoded}?mode=ro",
    ):
        try:
            conn = sqlite3.connect(uri, uri=True)
            conn.execute("SELECT name FROM sqlite_master LIMIT 1").fetchone()
            return conn
        except sqlite3.Error:
            continue
    raise RuntimeError(f"Failed to open SQLite database read-only: {db_path}")


def quote_ident(name: str) -> str:
    return '"' + name.replace('"', '""') + '"'


def md_escape(value: object) -> str:
    if value is None:
        return ""
    return str(value).replace("|", "\\|").replace("\n", " ")


def scramble_cell(col_name: str, value: object, scrambler: Scrambler) -> object:
    if not scrambler.enabled or value is None or not isinstance(value, str):
        return value
    if value == "":
        return ""
    upper = col_name.upper()
    if upper in ("ZNAME", "ZTITLE", "ZDISPLAYNAME"):
        return scrambler.collection_name(value)
    if any(k in upper for k in ("VOLUME", "VOLNAME")):
        return scrambler.volume(value)
    if any(k in upper for k in ("MACROOT", "WINROOT", "PATH", "ROOT", "FOLDER", "DIR", "LOCATION", "URI", "URL")):
        return scrambler.path(value)
    if any(k in upper for k in ("FILENAME", "IMAGEFILENAME", "FILE")):
        return scrambler.filename(value)
    if "UUID" in upper or "GUID" in upper or UUID_RE.match(value):
        return scrambler.uuid_str(value)
    if any(k in upper for k in ("EXT", "FORMAT", "TYPE", "KIND", "UTI", "MIME", "CAMERA", "MAKE", "MODEL", "LENS")):
        # Keep non-personal technical identifiers (extensions, formats, camera/lens model names)
        return value
    return scrambler.generic_text(value)


SAFE_XML_ATTRS = {
    "key",
    "operator",
    "kind",
    "enabled",
    "match",
    "type",
    "version",
    "invert",
    "negate",
    "casesensitive",
    "id",
    "field",
    "mode",
}

PRESERVED_XML_TAGS = {"key", "operator", "kind", "enabled", "type", "matchoperator", "version"}


def scramble_xml_element(elem: ET.Element, scrambler: Scrambler, current_key: str = "") -> None:
    key = elem.attrib.get("Key") or elem.attrib.get("key") or current_key
    if not key:
        k_child = elem.find("Key")
        if k_child is not None and k_child.text:
            key = k_child.text.strip()

    tag_lower = elem.tag.lower()
    if elem.text and elem.text.strip() and tag_lower not in PRESERVED_XML_TAGS:
        # Preserve pure numbers, booleans, and camera/lens/format tokens; scramble free-text/paths/dates
        if any(k in key.upper() for k in ("CAMERA", "LENS", "FORMAT", "EXT", "RATING", "URGENCY", "COLOR", "ISO", "APERTURE", "SHUTTER", "FOCAL", "WIDTH", "HEIGHT")):
            txt = elem.text.strip()
            if "/" in txt or "\\" in txt:
                elem.text = scrambler.path(txt)
            # else keep technical value (e.g. rating "5", color tag, camera model, format)
        elif any(k in key.upper() for k in ("PATH", "FOLDER", "DIR")):
            elem.text = scrambler.path(elem.text.strip())
        elif any(k in key.upper() for k in ("FILE", "NAME")):
            elem.text = scrambler.filename(elem.text.strip())
        elif any(k in key.upper() for k in ("KEYWORD", "TAG")):
            elem.text = scrambler.generic_text(elem.text.strip(), bucket="keyword", prefix="Keyword")
        else:
            elem.text = scrambler.generic_text(elem.text.strip())

    for attr, val in list(elem.attrib.items()):
        if attr.lower() not in SAFE_XML_ATTRS:
            elem.attrib[attr] = scrambler.generic_text(val)

    for child in elem:
        scramble_xml_element(child, scrambler, current_key=key)


def format_xml(raw: str, scrambler: Scrambler) -> tuple[str, list[tuple[str, str]], list[str]]:
    keys_ops: list[tuple[str, str]] = []
    match_kinds: list[str] = []
    try:
        root = ET.fromstring(raw.strip())
    except ET.ParseError:
        return (scrambler.generic_text(raw.strip()), keys_ops, match_kinds)

    for el in root.iter():
        tag = el.tag
        if "match" in tag.lower():
            kind = el.attrib.get("Kind") or el.attrib.get("kind") or el.attrib.get("Type") or ""
            if kind:
                match_kinds.append(f"{tag}:{kind}")
        if "condition" in tag.lower() or "rule" in tag.lower():
            key = el.attrib.get("Key") or el.attrib.get("key") or ""
            op = el.attrib.get("Operator") or el.attrib.get("operator") or ""
            if not key:
                k_child = el.find("Key")
                if k_child is not None and k_child.text:
                    key = k_child.text.strip()
            if not op:
                o_child = el.find("Operator")
                if o_child is not None and o_child.text:
                    op = o_child.text.strip()
            if key or op:
                keys_ops.append((key or "<none>", op or "<none>"))

    if scrambler.enabled:
        scramble_xml_element(root, scrambler)

    ET.indent(root, space="  ")
    return (ET.tostring(root, encoding="unicode"), keys_ops, match_kinds)


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Extract Capture One .cocatalogdb schema, collections, paths, and smart criteria to Markdown with consistent fake path/name scrambling."
    )
    parser.add_argument("catalog", type=Path, help="Path to .cocatalog bundle or .cocatalogdb file")
    parser.add_argument(
        "-o",
        "--output",
        type=Path,
        default=Path("c1-catalog-schema.md"),
        help="Output Markdown file path (default: ./c1-catalog-schema.md)",
    )
    parser.add_argument(
        "--no-scramble",
        action="store_true",
        help="Disable scrambling and write raw unredacted values (local private use only)",
    )
    args = parser.parse_args()

    scrambler = Scrambler(enabled=not args.no_scramble)
    db_path = resolve_db_path(args.catalog)
    size_mb = db_path.stat().st_size / (1024 * 1024)
    conn = open_readonly(db_path)

    lines: list[str] = []
    lines.append("# Capture One Catalog Structure Report\n")
    lines.append(f"- **Source database:** `{scrambler.path(str(db_path.resolve()), last_is_file=True)}`")
    lines.append(f"- **Database size:** {size_mb:.1f} MiB")
    user_version = conn.execute("PRAGMA user_version").fetchone()[0]
    lines.append(f"- **SQLite `user_version`:** {user_version}")
    lines.append(
        f"- **Scrambling:** {'ENABLED (paths, volumes, users, folder/album names & free-text values consistently replaced with fake equivalents)' if scrambler.enabled else 'DISABLED (--no-scramble)'}\n"
    )

    # 1. All tables & row counts
    tables = conn.execute(
        "SELECT name, sql FROM sqlite_master WHERE type = 'table' ORDER BY name"
    ).fetchall()
    table_names = {t[0] for t in tables}

    lines.append("## 1. Tables & Row Counts\n")
    lines.append("| Table | Rows |")
    lines.append("|---|---:|")
    for name, _ in tables:
        try:
            count = conn.execute(f"SELECT COUNT(*) FROM {quote_ident(name)}").fetchone()[0]
        except sqlite3.Error:
            count = -1
        lines.append(f"| `{name}` | {count:,} |")
    lines.append("")

    # 2. Entities / Z_PRIMARYKEY / ZENTITIES
    entity_map: dict[int, str] = {}
    for ent_table in ("Z_PRIMARYKEY", "ZENTITIES"):
        if ent_table in table_names:
            cols = [r[1] for r in conn.execute(f"PRAGMA table_info({quote_ident(ent_table)})")]
            rows = conn.execute(f"SELECT * FROM {quote_ident(ent_table)}").fetchall()
            lines.append(f"## 2. `{ent_table}`\n")
            lines.append("| " + " | ".join(cols) + " |")
            lines.append("|" + "|".join(["---"] * len(cols)) + "|")
            for row in rows:
                lines.append("| " + " | ".join(md_escape(v) for v in row) + " |")
                if len(row) >= 2 and isinstance(row[0], int) and isinstance(row[1], str):
                    entity_map[row[0]] = row[1]
            lines.append("")

    # 3. Complete DDL for every table
    lines.append("## 3. Complete Table Schemas (DDL)\n")
    for name, sql in tables:
        if not sql:
            continue
        lines.append(f"### `{name}`\n")
        lines.append("```sql")
        lines.append(sql.strip() + ";")
        lines.append("```\n")

    # 4. Complete ZCOLLECTION dump (with scrambled names & paths)
    if "ZCOLLECTION" in table_names:
        cols = [r[1] for r in conn.execute("PRAGMA table_info(ZCOLLECTION)")]
        xml_like = {
            c
            for c in cols
            if any(k in c.upper() for k in ("CRIT", "RULE", "PREDICATE", "SMART", "FILTER", "DATA", "BLOB"))
        }
        display_cols = [c for c in cols if c not in xml_like]
        lines.append("## 4. Complete `ZCOLLECTION` Entries\n")
        if display_cols:
            col_expr = ", ".join(quote_ident(c) for c in display_cols)
            rows = conn.execute(f"SELECT {col_expr} FROM ZCOLLECTION ORDER BY Z_PK").fetchall()
            header = display_cols + (["EntityName"] if "Z_ENT" in display_cols and entity_map else [])
            lines.append("| " + " | ".join(header) + " |")
            lines.append("|" + "|".join(["---"] * len(header)) + "|")
            ent_idx = display_cols.index("Z_ENT") if "Z_ENT" in display_cols else -1
            for row in rows:
                cells = [md_escape(scramble_cell(c, v, scrambler)) for c, v in zip(display_cols, row)]
                if ent_idx >= 0 and entity_map:
                    ent_val = row[ent_idx]
                    cells.append(md_escape(entity_map.get(ent_val, "")))
                lines.append("| " + " | ".join(cells) + " |")
            lines.append("")

    # 5. Complete Path Locations (with consistently scrambled paths/volumes/folders)
    for path_table in sorted(n for n in table_names if "PATH" in n.upper()):
        cols = [r[1] for r in conn.execute(f"PRAGMA table_info({quote_ident(path_table)})")]
        lines.append(f"## 5. Complete `{path_table}` Entries\n")
        col_expr = ", ".join(quote_ident(c) for c in cols)
        rows = conn.execute(f"SELECT {col_expr} FROM {quote_ident(path_table)}").fetchall()
        lines.append(f"Total rows: {len(rows):,}\n")
        lines.append("| " + " | ".join(cols) + " |")
        lines.append("|" + "|".join(["---"] * len(cols)) + "|")
        for row in rows:
            cells = [md_escape(scramble_cell(c, v, scrambler)) for c, v in zip(cols, row)]
            lines.append("| " + " | ".join(cells) + " |")
        lines.append("")

    # 6. Complete Smart Album / Filter Criteria (with scrambled free-text/paths)
    xml_columns: list[tuple[str, str]] = []
    for name in sorted(table_names):
        for r in conn.execute(f"PRAGMA table_info({quote_ident(name)})"):
            col_name = r[1]
            if any(k in col_name.upper() for k in ("CRIT", "RULE", "PREDICATE", "SMART", "FILTER")):
                xml_columns.append((name, col_name))

    lines.append("## 6. Complete Smart Album / Filter Criteria\n")
    found_any_xml = False
    for tbl, col in xml_columns:
        tbl_cols = {r[1] for r in conn.execute(f"PRAGMA table_info({quote_ident(tbl)})")}
        pk_col = "Z_PK" if "Z_PK" in tbl_cols else "rowid"
        name_col = "ZNAME" if "ZNAME" in tbl_cols else None
        select_cols = [quote_ident(pk_col)]
        if name_col:
            select_cols.append(quote_ident(name_col))
        select_cols.append(quote_ident(col))

        rows = conn.execute(
            f"SELECT {', '.join(select_cols)} FROM {quote_ident(tbl)} WHERE {quote_ident(col)} IS NOT NULL ORDER BY {quote_ident(pk_col)}"
        ).fetchall()
        if not rows:
            continue

        entries: list[tuple[object, str, str]] = []
        for row in rows:
            pk = row[0]
            label = scrambler.collection_name(str(row[1])) or "" if (name_col and row[1] is not None) else ""
            val = row[-1]
            if isinstance(val, bytes):
                try:
                    val = val.decode("utf-8", errors="replace")
                except Exception:
                    continue
            if isinstance(val, str) and val.strip():
                entries.append((pk, label, val))

        if not entries:
            continue
        found_any_xml = True
        lines.append(f"### `{tbl}.{col}` ({len(entries)} entries)\n")

        key_op_counts: Counter[tuple[str, str]] = Counter()
        match_counts: Counter[str] = Counter()
        formatted_entries: list[tuple[object, str, str]] = []

        for pk, label, blob in entries:
            if "<" in blob and ">" in blob:
                formatted, kops, mkinds = format_xml(blob, scrambler)
                for ko in kops:
                    key_op_counts[ko] += 1
                for mk in mkinds:
                    match_counts[mk] += 1
                formatted_entries.append((pk, label, formatted))
            else:
                formatted_entries.append((pk, label, scrambler.generic_text(blob.strip())))

        if match_counts:
            lines.append(
                "**Match operators seen:** "
                + ", ".join(f"`{k}` ({v})" for k, v in match_counts.most_common())
                + "\n"
            )

        if key_op_counts:
            lines.append("| Rule Key | Operator | Occurrences |")
            lines.append("|---|---|---:|")
            for (k, op), cnt in key_op_counts.most_common():
                lines.append(f"| `{k}` | `{op}` | {cnt} |")
            lines.append("")

        for pk, label, content in formatted_entries:
            title = f"`{pk}` — {label}" if label else f"`{pk}`"
            lines.append(f"#### {title}\n")
            fence = "xml" if content.startswith("<") else "text"
            lines.append(f"```{fence}")
            lines.append(content)
            lines.append("```\n")

    if not found_any_xml:
        lines.append("_No criteria columns with data were detected._\n")

    # 7. Sample image / link rows (first 5 rows per image/link table, scrambled)
    sample_tables = [
        n
        for n in sorted(table_names)
        if any(k in n.upper() for k in ("ZIMAGE", "ZVARIANT", "ZSTACK", "COLLECTIONIMAGE", "IMAGELINK"))
    ]
    if sample_tables:
        lines.append("## 7. Sample Rows (First 5 Rows per Image/Link Table)\n")
        for tbl in sample_tables:
            cols = [r[1] for r in conn.execute(f"PRAGMA table_info({quote_ident(tbl)})")]
            rows = conn.execute(f"SELECT * FROM {quote_ident(tbl)} LIMIT 5").fetchall()
            if not rows:
                continue
            lines.append(f"### `{tbl}`\n")
            lines.append("| " + " | ".join(cols) + " |")
            lines.append("|" + "|".join(["---"] * len(cols)) + "|")
            for row in rows:
                cells = []
                for c, v in zip(cols, row):
                    if isinstance(v, bytes):
                        cells.append(f"<BLOB {len(v)} bytes>")
                    else:
                        s = md_escape(scramble_cell(c, v, scrambler))
                        cells.append(s if len(s) <= 200 else s[:200] + "…")
                lines.append("| " + " | ".join(cells) + " |")
            lines.append("")

    conn.close()
    args.output.write_text("\n".join(lines), encoding="utf-8")
    print(f"Wrote report to {args.output}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
