#!/usr/bin/env python3
"""Builds the documentation of the project's GitHub Pages site with mdBook.

usage: tools/pages/build_docs.py <out-dir> <repository>

  <out-dir>     where the HTML goes (the site's docs/, e.g. site/docs)
  <repository>  owner/name on GitHub, for links to source files

Needs `mdbook` and `mdbook-mermaid` in PATH (the versions of
.github/workflows/pages.yml). The book is assembled in a temporary directory
from README.md, docs/*.md and the READMEs of some directories (CHAPTERS);
links between them are rewritten to the book's pages, links to anything else
in the repository go to GitHub. Mermaid diagrams are rendered in the browser
by mermaid.js, served from the site itself (no CDN). See docs/releases.md.
"""

import os
import posixpath
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

# (part title or None, [(repository path, page name in the book)])
CHAPTERS = [
    (None, [("README.md", "index.md")]),
    (
        "Using openebus",
        [
            ("docs/getting-started.md", "getting-started.md"),
            ("docs/manual-flashing.md", "manual-flashing.md"),
            ("docs/adapter.md", "adapter.md"),
            ("docs/updates.md", "updates.md"),
            ("docs/firmware-signing.md", "firmware-signing.md"),
            ("docs/standalone.md", "standalone.md"),
            ("openebus-daemon/README.md", "daemon.md"),
            ("definitions/FORMAT.md", "definitions.md"),
            ("definitions/README.md", "device-library.md"),
            ("docs/selling-devices.md", "selling-devices.md"),
        ],
    ),
    (
        "How it works",
        [
            ("docs/ebus-basics.md", "ebus-basics.md"),
            ("docs/architecture.md", "architecture.md"),
            ("docs/websocket-api.md", "websocket-api.md"),
        ],
    ),
    (
        "Development",
        [
            ("docs/development.md", "development.md"),
            ("docs/releases.md", "releases.md"),
            ("firmware/keys/README.md", "firmware-keys.md"),
            ("hardware/README.md", "hardware.md"),
            ("CONTRIBUTING.md", "contributing.md"),
            ("docs/todo.md", "todo.md"),
        ],
    ),
]

PAGES = {src: page for _, chapters in CHAPTERS for src, page in chapters}
# titles in the table of contents other than the file's first heading
TITLES = {"definitions/README.md": "Device library"}

# [text](target) and [label]: target, outside code
INLINE_LINK = re.compile(r"\[([^\]]*)\]\(([^)\s]+)\)")
REFERENCE_LINK = re.compile(r"^(\s*\[[^\]]+\]:\s*)(\S+)(.*)$", re.M)
FENCE = re.compile(r"^(```|~~~)")


def title_of(src: str) -> str:
    if src in TITLES:
        return TITLES[src]
    for line in (ROOT / src).read_text().splitlines():
        if line.startswith("# "):
            return line[2:].strip()
    return Path(src).stem


def rewrite(target: str, source: str, repository: str) -> str:
    """A link of the file `source` (repository path) as the book needs it."""
    if re.match(r"^[a-z][a-z0-9+.-]*:", target) or target.startswith("#"):
        return target  # absolute URL, mailto:, anchor on the same page
    path, _, anchor = target.partition("#")
    resolved = posixpath.normpath(posixpath.join(posixpath.dirname(source), path))
    anchor = f"#{anchor}" if anchor else ""
    if resolved in PAGES:
        return PAGES[resolved] + anchor
    kind = "tree" if (ROOT / resolved).is_dir() else "blob"
    return f"https://github.com/{repository}/{kind}/main/{resolved}{anchor}"


def link(m: re.Match, source: str, repository: str) -> str:
    """An inline link; a text that only names the file becomes the page title."""
    text, target = m.group(1), m.group(2)
    new = rewrite(target, source, repository)
    path = target.partition("#")[0]
    resolved = posixpath.normpath(posixpath.join(posixpath.dirname(source), path))
    if path and resolved in PAGES and text.strip("`") in (path, posixpath.basename(path), resolved):
        text = title_of(resolved)
    return f"[{text}]({new})"


def convert(text: str, source: str, repository: str) -> str:
    """Rewrites the links outside code blocks (link texts may span lines)."""
    out, prose, code = [], [], False

    def flush():
        block = "".join(prose)
        block = INLINE_LINK.sub(lambda m: link(m, source, repository), block)
        block = REFERENCE_LINK.sub(
            lambda m: m.group(1) + rewrite(m.group(2), source, repository) + m.group(3),
            block,
        )
        out.append(block)
        prose.clear()

    for line in text.splitlines(keepends=True):
        if FENCE.match(line.lstrip()):
            if not code:
                flush()
            code = not code
            out.append(line)
        elif code:
            out.append(line)
        else:
            prose.append(line)
    flush()
    return "".join(out)


def summary() -> str:
    lines = ["# Summary", ""]
    for part, chapters in CHAPTERS:
        if part is None:
            for src, page in chapters:
                lines.append(f"[{title_of(src)}]({page})")
        else:
            lines += ["", f"# {part}", ""]
            for src, page in chapters:
                lines.append(f"- [{title_of(src)}]({page})")
    return "\n".join(lines) + "\n"


BOOK_TOML = """[book]
title = "openebus"
language = "en"
src = "src"

[preprocessor.mermaid]
command = "mdbook-mermaid"

[output.html]
git-repository-url = "https://github.com/{repository}"
site-url = "/{name}/docs/"
additional-css = ["openebus.css"]
default-theme = "light"
preferred-dark-theme = "navy"
"""

# the accent of the adapter's web interface (firmware-ui/src/app.css)
CSS = """:root { --links: #0b6bcb; --sidebar-active: #0b6bcb; }
.navy, .coal, .ayu { --links: #5aa6f5; --sidebar-active: #5aa6f5; }
"""


def main() -> None:
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    out, repository = Path(sys.argv[1]).resolve(), sys.argv[2]
    for src in PAGES:
        if not (ROOT / src).is_file():
            sys.exit(f"missing {src}")
    with tempfile.TemporaryDirectory() as tmp:
        book = Path(tmp)
        (book / "src").mkdir()
        for src, page in PAGES.items():
            text = (ROOT / src).read_text()
            (book / "src" / page).write_text(convert(text, src, repository))
        (book / "src" / "SUMMARY.md").write_text(summary())
        name = repository.split("/")[-1]
        (book / "book.toml").write_text(BOOK_TOML.format(repository=repository, name=name))
        (book / "openebus.css").write_text(CSS)
        # mermaid.js and its init script into the book, registered in book.toml
        subprocess.run(["mdbook-mermaid", "install", str(book)], check=True)
        if out.exists():
            shutil.rmtree(out)
        subprocess.run(["mdbook", "build", str(book), "--dest-dir", str(out)], check=True)
    print(f"docs: {len(PAGES)} pages in {os.path.relpath(out)}")


if __name__ == "__main__":
    main()
