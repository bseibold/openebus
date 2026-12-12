#!/usr/bin/env python3
"""A draft of the release notes, for tools/release.sh.

usage: tools/pages/release_notes.py <tag> <signed-dir> <repository>

Writes Markdown to stdout: what the release is, how to install it, the
boards and their images (from <signed-dir>), how it was signed, and the
commits since the previous tag as a starting point for "What's new", which
is meant to be rewritten by hand.
"""

import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from build_flasher import BOARDS  # noqa: E402


def git(*args: str) -> str:
    return subprocess.run(["git", *args], capture_output=True, text=True, check=False).stdout.strip()


def main() -> None:
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    tag, signed, repository = sys.argv[1], Path(sys.argv[2]), sys.argv[3]
    version = tag.removeprefix("v")
    prerelease = "-" in version
    owner, name = repository.split("/", 1)
    site = f"https://{owner}.github.io/{name}"
    channel = "beta" if prerelease else "release"

    previous = git("describe", "--tags", "--abbrev=0", "--match", "v[0-9]*", f"{tag}^")
    if previous:
        log = git("log", "--no-merges", "--format=- %s", f"{previous}..{tag}")
        since = f"since {previous}"
    else:
        log = ""
        since = ""

    rows = []
    for board, (title, family, tested) in BOARDS.items():
        images = sorted(signed.glob(f"openebus-{board}-{version}-*.bin"))
        if not images:
            continue
        files = ", ".join(f"`{i.name}`" for i in images)
        status = "tested" if tested else "untested board file"
        rows.append(f"| {title} ({family}) | {files} | {status} |")

    out = [f"openebus {version}: firmware for ESP32-based eBUS adapters, with host library, command line tool and daemon in the repository."]
    if prerelease:
        out += ["", "This is a **pre-release**: only adapters on the `beta` channel get it."]
    out += [
        "",
        "## What's new",
        "",
        f"<!-- rewrite for people; the commits {since} as a starting point: -->"
        if log
        else "<!-- what this release brings, for people -->",
    ]
    if log:
        out += [log]
    out += [
        "",
        "## Install",
        "",
        f"- **Web flasher:** {site}/install/ — connect the adapter over USB, pick the board and the `{channel}` channel. WiFi is set up right after installing.",
        "- **Already running openebus:** upload the image under *Update* in the adapter's web interface, or let it update itself (automatic updates, channel "
        f"`{channel}`).",
        "",
        "## Boards",
        "",
        "| Board | Image | Status |",
        "|---|---|---|",
        *rows,
        "",
        "The `boot-*.bin` files are bootloader and partition table for a first install over USB (the web flasher writes them for you).",
        "",
        "## Signatures and verifying",
        "",
        f"The images are reproducible builds of tag `{tag}`, rebuilt independently, compared with the release workflow's build and signed with the release key. "
        f"Build provenance of the unsigned build: `gh attestation verify <image> --repo {repository}`. "
        f"See [Releases]({site}/docs/releases.html).",
        "",
        "## Documentation",
        "",
        f"{site}/docs/",
    ]
    print("\n".join(out))


if __name__ == "__main__":
    main()
