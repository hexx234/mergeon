#!/usr/bin/env python3
"""Reparte el tamaño de `mergeon.exe` por crate y por gramática de tree-sitter.

Usa el `.map` que puede generar lld-link (`-C link-arg=/MAP:<archivo>`) y calcula
el tamaño de cada símbolo por rangos de direcciones dentro de su sección (lld no
escribe tamaños por símbolo).

    # construir con mapa (sin LTO ni strip, para que el mapa sea granular)
    CARGO_PROFILE_RELEASE_STRIP=false CARGO_PROFILE_RELEASE_LTO=false \
      RUSTFLAGS="-C link-arg=/MAP:/tmp/mergeon.map" \
      cargo xwin build --release --target x86_64-pc-windows-msvc -p mergeon

    python3 native/tools/size-report.py --map /tmp/mergeon.map [--exe <exe>]

Con `--exe` también imprime las secciones del ejecutable (necesita `llvm-readobj`
en el PATH).
"""

from __future__ import annotations

import argparse
import collections
import pathlib
import re
import subprocess
import sys

SECTION_RE = re.compile(
    r"^\s+([0-9a-f]{4}):([0-9a-f]{8})\s+([0-9a-f]{8,16})H\s+(\S+)\s+(\w+)"
)
SYMBOL_RE = re.compile(
    r"^\s+([0-9a-f]{4}):([0-9a-f]{8})\s+(\S+)\s+([0-9a-f]{16})\s+(\S+:\S+)$"
)
# `libmergeon_app-2209f2af95e409f3.mergeon_app...rcgu.o` o `libfoo-<hash>.rlib(bar.o)`
CRATE_RE = re.compile(r"lib([A-Za-z0-9_]+?)-[0-9a-f]{8,16}[.:]")

GROUPS = {
    "tree-sitter (gramáticas)": ("tree_sitter",),
    "gpui + zed + gpui-kit": ("gpui", "zed_", "scap"),
    "windows-rs / accesskit": ("windows", "winapi", "accesskit"),
    "mergeon (propio)": ("mergeon",),
    "SVG + imágenes": (
        "usvg", "resvg", "tiny_skia", "image", "exr", "gif", "png", "jpeg",
        "zune", "weezl", "fdeflate", "flate2", "miniz", "qoi",
    ),
    "TLS (rustls/ring/webpki)": ("rustls", "ring", "webpki", "untrusted"),
    "regex": ("regex", "aho_corasick", "memchr"),
    "serde/json/url": ("serde", "json", "url", "idna", "percent"),
    "texto/fuentes": ("rustybuzz", "swash", "font", "ttf", "cosmic"),
    "markdown/html": ("pulldown", "markup5ever", "markdown", "html5ever", "tendril"),
}


def parse_map(path: pathlib.Path):
    sections: dict[tuple[str, str], tuple[int, int]] = {}
    section_class: dict[str, str] = {}
    rows: list[tuple[str, int, str]] = []
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        match = SECTION_RE.match(line)
        if match:
            number, offset, size, name, class_ = match.groups()
            sections[(number, name)] = (int(offset, 16), int(size, 16))
            section_class[number] = class_
            continue
        match = SYMBOL_RE.match(line)
        if match:
            number, offset, _name, _addr, origin = match.groups()
            rows.append((number, int(offset, 16), origin))
    return sections, section_class, rows


def attribute(sections, section_class, rows):
    section_end: dict[str, int] = collections.defaultdict(int)
    for (number, _name), (offset, size) in sections.items():
        section_end[number] = max(section_end[number], offset + size)

    by_number: dict[str, list[tuple[str, int, str]]] = collections.defaultdict(list)
    for row in rows:
        by_number[row[0]].append(row)

    text: collections.Counter[str] = collections.Counter()
    data: collections.Counter[str] = collections.Counter()
    for number, entries in by_number.items():
        entries.sort(key=lambda row: row[1])
        end = section_end[number]
        is_code = section_class.get(number) == "CODE"
        for index, (_number, offset, origin) in enumerate(entries):
            next_offset = entries[index + 1][1] if index + 1 < len(entries) else end
            size = max(0, next_offset - offset)
            found = CRATE_RE.search(origin)
            crate = found.group(1) if found else origin.split(":", 1)[-1].split(".")[0]
            (text if is_code else data)[crate] += size
    return text, data


def group(counter, prefixes) -> int:
    return sum(size for crate, size in counter.items() if crate.startswith(prefixes))


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--map", required=True, type=pathlib.Path)
    parser.add_argument("--exe", type=pathlib.Path)
    parser.add_argument("--top", type=int, default=25)
    args = parser.parse_args()

    sections, section_class, rows = parse_map(args.map)
    text, data = attribute(sections, section_class, rows)
    total = sum(text.values()) + sum(data.values())
    tree = group(text, ("tree_sitter",)) + group(data, ("tree_sitter",))

    print(f"total: {total / 1e6:.1f} MB · tree-sitter: {tree / 1e6:.1f} MB "
          f"({tree * 100 / total:.1f}%)\n")

    print("== gramáticas tree-sitter ==")
    grammars = sorted(
        ((crate, text[crate] + data[crate]) for crate in set(text) | set(data)
         if crate.startswith("tree_sitter")),
        key=lambda item: -item[1],
    )
    for crate, size in grammars:
        print(f"{size / 1e6:8.2f} MB  {crate}")

    print(f"\n== {args.top} crates más grandes (sin tree-sitter) ==")
    crates = sorted(
        ((crate, text[crate] + data[crate]) for crate in set(text) | set(data)),
        key=lambda item: -item[1],
    )
    shown = 0
    for crate, size in crates:
        if crate.startswith("tree_sitter"):
            continue
        print(f"{size / 1e6:8.2f} MB  {crate}")
        shown += 1
        if shown >= args.top:
            break

    print("\n== grupos (texto / datos) ==")
    for label, prefixes in GROUPS.items():
        print(f"{label:40} {group(text, prefixes) / 1e6:7.2f} / "
              f"{group(data, prefixes) / 1e6:7.2f} MB")

    if args.exe:
        out = subprocess.run(
            ["llvm-readobj", "--sections", str(args.exe)],
            capture_output=True,
            text=True,
        )
        if out.returncode == 0:
            print("\n== secciones ==")
            name = None
            for line in out.stdout.splitlines():
                line = line.strip()
                if line.startswith("Name:"):
                    name = line.split("(", 1)[0].replace("Name:", "").strip()
                elif line.startswith("RawDataSize:") and name:
                    print(f"{int(line.split(':')[1]) / 1e6:8.2f} MB  {name}")
                    name = None
    return 0


if __name__ == "__main__":
    sys.exit(main())
