#!/usr/bin/env python3
"""Regenera `native/vendor/gpui-pre-windows/precompiled/shaders_bytes.rs`.

Upstream compila los shaders HLSL de la ventana con `fxc.exe` (solo existe en
host Windows). Este script produce el mismo archivo DXBC 4.1 desde Linux usando
`shaderc.exe` (ver `shaderc.c`) bajo wine, cargando el `D3DCompiler_43.dll`
nativo de Microsoft.

Preparación (una sola vez):

    sudo apt-get install -y cabextract wine
    # DirectX redist de junio de 2010 (contiene D3DCompiler_43.dll x64)
    curl -LO https://download.microsoft.com/download/8/4/A/84A35BF1-DAFE-4AE8-82AF-AD2AE20B6B14/directx_Jun2010_redist.exe
    cabextract -d redist directx_Jun2010_redist.exe
    cabextract -d redist43 redist/Jun2010_D3DCompiler_43_x64.cab
    x86_64-w64-mingw32-gcc -O2 -o shaderc.exe shaderc.c      # native/tools/shaderc.c
    cp redist43/D3DCompiler_43.dll d3dcompiler_43.dll        # junto a shaderc.exe

Uso:

    python3 native/tools/gen-shaders.py --shaderc /ruta/a/shaderc.exe

Requiere que `d3dcompiler_43.dll` esté en el mismo directorio que el
ejecutable de `--shaderc`.
"""

from __future__ import annotations

import argparse
import pathlib
import re
import subprocess
import sys
import tempfile

REPO = pathlib.Path(__file__).resolve().parents[2]
CRATE = REPO / "native/vendor/gpui-pre-windows"
SRC = CRATE / "src"
OUTPUT = CRATE / "precompiled/shaders_bytes.rs"

MODULES = [
    ("shaders.hlsl", "quad"),
    ("shaders.hlsl", "shadow"),
    ("shaders.hlsl", "path_rasterization"),
    ("shaders.hlsl", "path_sprite"),
    ("shaders.hlsl", "underline"),
    ("shaders.hlsl", "monochrome_sprite"),
    ("shaders.hlsl", "subpixel_sprite"),
    ("shaders.hlsl", "polychrome_sprite"),
    ("color_text_raster.hlsl", "emoji_rasterization"),
]

TARGETS = [("vertex", "vs_4_1", "VERTEX"), ("fragment", "ps_4_1", "FRAGMENT")]


def merge_includes(work: pathlib.Path) -> None:
    """Incrusta los `#include` para no depender de un ID3DInclude en wine."""
    for name in ["shaders.hlsl", "color_text_raster.hlsl"]:
        text = (SRC / name).read_text()

        def replace(match: re.Match[str]) -> str:
            return (SRC / match.group(1)).read_text()

        (work / name).write_text(re.sub(r'#include\s+"([^"]+)"', replace, text))


def compile_shader(
    shaderc: pathlib.Path, wineprefix: str, hlsl: pathlib.Path, entry: str, target: str, out
) -> bool:
    result = subprocess.run(
        ["wine", str(shaderc), str(hlsl), entry, target, str(out)],
        env={
            "WINEPREFIX": wineprefix,
            "WINEDEBUG": "-all",
            "WINEDLLOVERRIDES": "mscoree,mshtml=",
            "PATH": "/usr/local/bin:/usr/bin:/bin",
        },
        capture_output=True,
        text=True,
    )
    if result.returncode != 0 or not out.exists():
        print(f"FALLO {hlsl.name} {entry} {target}:\n{result.stderr.strip()[:800]}")
        return False
    return True


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--shaderc", required=True, help="ruta a shaderc.exe")
    parser.add_argument(
        "--wineprefix",
        default=str(pathlib.Path.home() / ".wine-shaders"),
        help="WINEPREFIX a usar (por defecto ~/.wine-shaders)",
    )
    args = parser.parse_args()

    shaderc = pathlib.Path(args.shaderc).resolve()
    if not shaderc.exists():
        print(f"no existe {shaderc}")
        return 1
    if not (shaderc.parent / "d3dcompiler_43.dll").exists():
        print(f"falta {shaderc.parent / 'd3dcompiler_43.dll'} (D3DCompiler_43 de Microsoft)")
        return 1

    lines = [
        "// Generado por native/tools/gen-shaders.py: NO editar a mano.",
        "// DXBC 4.1 producido por D3DCompiler_43 (Microsoft) bajo wine.",
        "// Equivale al `shaders_bytes.rs` que genera build.rs con fxc.exe en Windows.",
        "",
    ]

    with tempfile.TemporaryDirectory() as tmp:
        work = pathlib.Path(tmp)
        merge_includes(work)
        ok = True
        for hlsl_name, module in MODULES:
            for suffix, target, kind in TARGETS:
                blob = work / f"{module}_{suffix}.dxbc"
                entry = f"{module}_{suffix}"
                if not compile_shader(shaderc, args.wineprefix, work / hlsl_name, entry, target, blob):
                    ok = False
                    continue
                data = blob.read_bytes()
                name = f"{module.upper()}_{kind}_BYTES"
                lines.append(f"const {name}: &[u8] = &[{', '.join(str(b) for b in data)}];")
                print(f"ok {name}: {len(data)} bytes")

    if not ok:
        print("error: algún shader no compiló")
        return 1

    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    OUTPUT.write_text("\n".join(lines) + "\n")
    print(f"escrito {OUTPUT} ({OUTPUT.stat().st_size} bytes)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
