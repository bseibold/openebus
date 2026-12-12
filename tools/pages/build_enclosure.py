#!/usr/bin/env python3
"""Builds the 3D view of the Raspberry Pi Zero enclosure for the project's
GitHub Pages site.

usage: tools/pages/build_enclosure.py <site> <three-dir> <repository>

  <site>        the site: writes <site>/enclosure/
  <three-dir>   the unpacked npm package three (its package/ folder)
  <repository>  owner/name on GitHub, for the links to the source

Copies hardware/rpi0-enclosure/web/ (the page, viewer.js and the GLB files of
`enclosure.py --web`, committed) and the parts of three.js the viewer loads
(served from this site, no CDN) with three.js' licence. The page gets the
site's header (common.py) in place of its own, and the download links of
the printable parts (PARTS: STL to print, STEP to edit) in place of
<!-- files -->; the files go to <site>/enclosure/files/. The downloads page
(build_flasher.py) links to them too.
"""

import re
import shutil
import sys
from pathlib import Path

from common import header, t

ROOT = Path(__file__).resolve().parents[2]
ENCLOSURE = ROOT / "hardware" / "rpi0-enclosure"
WEB = ENCLOSURE / "web"
# the printable parts (openebus-<name>.stl and .step of enclosure.py) and
# what they are; the lids' STL lies upside down, ready to print
PARTS = [
    ("rpi0-base-pi", t("Base for the Pi Zero", "Unterteil für den Pi Zero")),
    ("rpi0-base", t("Base, standalone (without Pi; board without the 40-pin socket)",
                    "Unterteil, eigenständig (ohne Pi; Platine ohne die 40-polige Buchse)")),
    ("plus-rpi0-lid", t("Lid for the plus board", "Deckel für die plus-Platine")),
    ("basic-rpi0-lid", t("Lid for the basic board", "Deckel für die basic-Platine")),
    ("rpi0-plate", t("Mounting plate (optional, fits both bases)", "Montageplatte (optional, passt zu beiden Unterteilen)")),
]


def size_text(path: Path) -> str:
    n = path.stat().st_size
    return f"{n / 1e6:.1f} MB" if n >= 1e6 else f"{n / 1e3:.0f} KB"


def file_links(prefix: str) -> str:
    """The parts as a list: name, then STL and STEP with their sizes;
    prefix is the way from the page to the site's enclosure/files/."""
    items = []
    for name, what in PARTS:
        links = " · ".join(
            f'<a href="{prefix}openebus-{name}.{ext}" download>{ext.upper()}</a> '
            f'<span class="size">{size_text(ENCLOSURE / f"openebus-{name}.{ext}")}</span>'
            for ext in ("stl", "step")
        )
        items.append(f"<li>{what}<div>{links}</div></li>")
    return f'<ul class="parts-files">{"".join(items)}</ul>'

# what viewer.js imports, and what those import
THREE = ["build/three.module.js", "build/three.core.js", "LICENSE"]
ADDONS = ["controls/OrbitControls.js", "loaders/GLTFLoader.js", "loaders/DRACOLoader.js",
          "environments/RoomEnvironment.js", "utils/BufferGeometryUtils.js",
          "utils/SkeletonUtils.js", "libs/draco/gltf/draco_decoder.js",
          "libs/draco/gltf/draco_decoder.wasm", "libs/draco/gltf/draco_wasm_wrapper.js"]


def main():
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    site, three, repository = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3]
    out = site / "enclosure"
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True)
    for f in WEB.iterdir():
        if f.suffix in (".html", ".js", ".json", ".glb", ".png"):
            shutil.copy(f, out / f.name)
    page = (out / "index.html").read_text()
    page, n = re.subn(r'<header class="top">.*?</header>', lambda _: header("enclosure", "../", repository),
                      page, count=1, flags=re.S)
    if n != 1 or page.count("<!-- files -->") != 1:
        sys.exit("enclosure: web/index.html needs one <header> and one <!-- files -->")
    page = page.replace("<!-- files -->", file_links("files/"))
    (out / "index.html").write_text(page)
    (out / "files").mkdir()
    for name, _ in PARTS:
        for ext in ("stl", "step"):
            shutil.copy(ENCLOSURE / f"openebus-{name}.{ext}", out / "files")
    (out / "three").mkdir()
    for name in THREE:
        shutil.copy(three / name, out / "three" / Path(name).name)
    for name in ADDONS:
        dst = out / "three" / "addons" / name
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(three / "examples" / "jsm" / name, dst)
    size = sum(f.stat().st_size for f in out.rglob("*") if f.is_file())
    print(f"{out}: {sum(1 for f in out.rglob('*') if f.is_file())} files, {size / 1e6:.1f} MB")


if __name__ == "__main__":
    main()
