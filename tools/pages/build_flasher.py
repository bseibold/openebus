#!/usr/bin/env python3
"""Builds the web flasher of the project's GitHub Pages site.

usage: tools/pages/build_flasher.py <site> <boot-dir> <esp-web-tools-dir> <repository>

  <site>               the site: <site>/updates/<board>/<channel>/manifest.json
                       and the signed image next to it must exist already
                       (`openebus image publish --server-dir <site>/updates`)
  <boot-dir>           boot-<board>-<version>.bin of those images
                       (tools/repro/build-inside.sh, CI's dev builds)
  <esp-web-tools-dir>  dist/web of the esp-web-tools npm package
  <repository>         owner/name on GitHub, for the links to the source

Writes into <site>/updates/ what a USB install needs besides the image:
the boot file next to each image (<board>/<channel>/boot-<board>-<version>.bin)
and an empty otadata (otadata-empty.bin); adapters ignore both. Writes
<site>/install/ (the flasher page, one ESP Web Tools manifest per board and
channel, <board>-<channel>.json, and the installer in esp-web-tools/, served
from this site) and <site>/downloads/index.html (the same files to download
for flashing by hand, with checksums). A USB
install writes the same as tools/flash.sh: bootloader and partition table at
0x0, the signed app at 0x10000 (ota_0) and an empty otadata, so the chip
starts ota_0; the settings (NVS) stay unless the user chooses to erase.
See docs/releases.md.
"""

import hashlib
import html
import time
from collections import Counter
import json
import re
import shutil
import sys
from pathlib import Path

from build_enclosure import file_links
from common import SCRIPT, STYLE, footer, header, t

APP_OFFSET = 0x10000
OTADATA_OFFSET = 0x3D0000
OTADATA_SIZE = 0x2000
BOOT_SIZE = 0x9000
OTADATA = "otadata-empty.bin"  # in <site>/updates/, the same for every board

# board id: (name, chip family for ESP Web Tools, tested)
BOARDS = {
    "ebus-v5": ("eBUS Adapter Shield v5", "ESP32-C3", True),
    "ebus-c6": ("eBUS Adapter C6 Shield / C6 Stick", "ESP32-C6", False),
    "ebus-c5": ("eBUS Adapter C5 Shield", "ESP32-C5", False),
    # development boards: shown only if a build of them is published
    "devkit-c3": ("ESP32-C3 development board", "ESP32-C3", True),
    "devkit-c6": ("ESP32-C6 development board", "ESP32-C6", True),
}
CHANNELS = ("release", "beta", "dev")
# the downloads page's preselected tab (if it has builds, else the first);
# beta until the first release, then switch to release by hand
DEFAULT_CHANNEL = "beta"


def main() -> None:
    if len(sys.argv) != 5:
        sys.exit(__doc__)
    site, boot_dir, ewt_dir, repository = (
        Path(sys.argv[1]),
        Path(sys.argv[2]),
        Path(sys.argv[3]),
        sys.argv[4],
    )
    updates = site / "updates"
    install = site / "install"
    install.mkdir(parents=True, exist_ok=True)
    shutil.copytree(ewt_dir, install / "esp-web-tools", dirs_exist_ok=True)
    updates.mkdir(parents=True, exist_ok=True)
    (updates / OTADATA).write_bytes(b"\xff" * OTADATA_SIZE)

    entries = []  # (board, channel, version, manifest file)
    for board in BOARDS:
        for channel in CHANNELS:
            update = updates / board / channel / "manifest.json"
            if not update.exists():
                continue
            m = json.loads(update.read_text())
            version = m["version"]
            boot_name = f"boot-{board}-{version}.bin"
            boot = boot_dir / boot_name
            if not boot.exists():
                sys.exit(f"missing {boot} for {board} {channel} {version}")
            if boot.stat().st_size != BOOT_SIZE:
                sys.exit(f"{boot}: {boot.stat().st_size} bytes, expected {BOOT_SIZE}")
            shutil.copy(boot, update.parent / boot_name)
            name, family, _ = BOARDS[board]
            manifest = {
                "name": f"openebus {version} for the {name}",
                "version": version,
                "new_install_prompt_erase": True,
                "builds": [
                    {
                        "chipFamily": family,
                        "parts": [
                            # relative to the manifest in install/
                            {"path": f"../updates/{board}/{channel}/{boot_name}", "offset": 0},
                            {
                                "path": f"../updates/{board}/{channel}/{m['file']}",
                                "offset": APP_OFFSET,
                            },
                            {"path": f"../updates/{OTADATA}", "offset": OTADATA_OFFSET},
                        ],
                    }
                ],
            }
            file = f"{board}-{channel}.json"
            (install / file).write_text(json.dumps(manifest, indent=2) + "\n")
            entries.append((board, channel, version, m["commit"], file, m["file"], boot_name,
                            m.get("build_time", 0)))
            print(f"flasher: {board} {channel} {version}")
    if not entries:
        print("flasher: no published images (the page says so)")
    (install / "index.html").write_text(page(entries, repository))
    (site / "downloads").mkdir(exist_ok=True)
    (site / "downloads" / "index.html").write_text(downloads_page(site, entries, repository))


def page(entries, repository: str) -> str:
    rows = []
    for board, (name, family, tested) in BOARDS.items():
        if not any(e[0] == board for e in entries):
            continue
        cells = []
        for channel in CHANNELS:
            found = [e for e in entries if e[0] == board and e[1] == channel]
            if not found:
                cells.append(
                    f'<td class="muted" data-channel="{channel}">{t("not available", "nicht verfügbar")}</td>'
                )
                continue
            _, _, version, _, file, *_ = found[0]
            cls = "primary" if channel == "release" else ""
            cells.append(
                f'<td data-channel="{channel}"><esp-web-install-button manifest="{html.escape(file)}">'
                f'<button slot="activate" class="{cls}">{t("Install", "Installieren")}</button>'
                f'<span slot="unsupported" class="muted">–</span>'
                f'<span slot="not-allowed" class="muted">–</span>'
                f'</esp-web-install-button><div class="ver num muted">{html.escape(version)}</div></td>'
            )
        badges = f'<span class="badge">{family}</span>'
        if not tested:
            badges += f' <span class="badge warn">{t("untested board file", "ungetestete Board-Datei")}</span>'
        rows.append(
            f'<tr><th scope="row">{html.escape(name)}<div class="badges">{badges}</div></th>'
            + "".join(cells)
            + "</tr>"
        )
    if not rows:
        rows.append(
            f'<tr><td colspan="{1 + len(CHANNELS)}" class="muted">'
            + t("No firmware is published yet.", "Noch keine Firmware veröffentlicht.")
            + "</td></tr>"
        )
    return (
        TEMPLATE.replace("{{rows}}", "\n".join(rows))
        .replace("{{header}}", header("install", "../", repository))
        .replace("{{footer}}", footer("../", repository, ESP_WEB_TOOLS))
    )


TEMPLATE = """<!doctype html>
<html lang="en" data-ui="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>openebus – install the firmware</title>
<script type="module" src="esp-web-tools/install-button.js"></script>
{{style}}
<style>
  main { max-width: 1100px; }
</style>
</head>
<body>
{{header}}

<main>
  <p class="banner" id="unsupported" hidden>{{unsupported}}</p>

  <section class="card">
    <h2>{{install_title}}</h2>
    <table>
      <thead><tr><th>{{board}}</th><th>release</th><th>beta</th><th>dev</th></tr></thead>
      <tbody>
{{rows}}
      </tbody>
    </table>
  </section>

  <div class="grid">
    <section class="card">
      <h2>{{how_title}}</h2>
      <ol>
        <li>{{how_boot}}</li>
        <li>{{how_3}}</li>
        <li>{{how_4}}</li>
        <li>{{how_5}}</li>
      </ol>
      <p class="muted" style="margin-top:10px">{{how_help}}</p>
    </section>
    <section class="card">
      <h2>{{channels_title}}</h2>
      <p>{{channels}}</p>
    </section>
  </div>
</main>

{{footer}}

{{script}}
<script>
  const unsupported = document.getElementById("unsupported");
  if (unsupported && (!("serial" in navigator) || !window.isSecureContext)) {
    unsupported.hidden = false;
  }
</script>
</body>
</html>
"""

ESP_WEB_TOOLS = t(
    'The installer is <a href="https://github.com/esphome/esp-web-tools">ESP Web Tools</a> (Apache License 2.0).',
    'Als Installer dient <a href="https://github.com/esphome/esp-web-tools">ESP Web Tools</a> (Apache License 2.0).',
)

TEXTS = {
    "style": STYLE,
    "script": SCRIPT,
    "board": t("Board", "Board"),
    "install_title": t("Install the firmware over USB", "Firmware per USB installieren"),
    "unsupported": t(
        "This browser cannot install: it needs Web Serial, which desktop browsers based on Chromium (Chrome, Edge, …) and Firefox from version 151 have; not on phones, and only over HTTPS.",
        "Dieser Browser kann nichts installieren: Dafür ist Web Serial nötig. Das bieten Desktop-Browser auf Chromium-Basis (Chrome, Edge, …) und Firefox ab Version 151, Smartphone-Browser dagegen nicht, und es funktioniert nur über HTTPS.",
    ),
    "how_title": t("How it works", "So geht's"),
    "how_boot": t(
        "Connect the adapter with a USB data cable (not a charging-only cable), click the install button of your board and channel, then choose the adapter's serial port. The installer switches the chip into download mode by itself; the adapter can stay on the bus.",
        "Adapter mit einem USB-Datenkabel anschließen (kein reines Ladekabel), in der Zeile des Boards beim gewünschten Kanal auf „Installieren“ klicken und den seriellen Port des Adapters auswählen. Der Installer versetzt den Chip selbst in den Download-Modus; der Adapter kann am Bus bleiben.",
    ),
    "how_3": t(
        "For an update leave “Erase device” unchecked: the adapter keeps its WiFi, password and settings.",
        "Bei einem Update die Option „Erase device“ nicht aktivieren: Der Adapter behält dann WLAN, Passwort und Einstellungen.",
    ),
    "how_4": t(
        "<b>WiFi:</b> after the install the installer offers <i>Connect to Wi-Fi</i> with the networks the adapter sees, and then shows its address.",
        "<b>WLAN:</b> Nach der Installation bietet der Installer <i>Connect to Wi-Fi</i> an. Er listet die Netzwerke auf, die der Adapter empfängt, und zeigt anschließend dessen Adresse.",
    ),
    "how_help": t(
        "If the installer cannot connect to the chip (a new or broken board): disconnect the adapter from the eBUS (the chip reads the button only when it powers up), <b>hold the button while plugging in USB</b>, then install. The chip then stays in download mode until it loses power, so unplug and replug it after the install and click the install button again for the WiFi setup.",
        "Erreicht der Installer den Chip nicht (neues oder defektes Board): Adapter vom eBUS trennen (der Chip wertet den Taster nur beim Einschalten aus), <b>den Taster gedrückt halten und dabei das USB-Kabel einstecken</b>, dann installieren. Danach bleibt der Chip im Download-Modus, bis er stromlos wird: nach der Installation das USB-Kabel abziehen und wieder anstecken und für die WLAN-Einrichtung erneut auf „Installieren“ klicken.",
    ),
    "how_5": t(
        "Alternatively, without a saved WiFi network the adapter opens the setup access point <code>openebus-…</code>: connect to it and choose your network.",
        "Alternativ: Ohne gespeichertes WLAN öffnet der Adapter zur Einrichtung den Zugangspunkt <code>openebus-…</code>. Mit diesem verbinden und das eigene Netzwerk auswählen.",
    ),
    "channels_title": t("Channels", "Kanäle"),
    "channels": t(
        "<b>release</b> is the stable firmware, <b>beta</b> gets pre-releases and every stable release; both are signed offline with the project's release keys. <b>dev</b> is built from every change that passes the automatic tests, signed automatically with the development key: untested, for trying out new things. A dev adapter accepts release images too, an adapter on release or beta does not accept dev images. Adapters with automatic updates switched on fetch updates of their channel from this site.",
        "<b>release</b> ist die stabile Firmware. <b>beta</b> enthält Vorabversionen und jede stabile Version; beide sind offline mit den Release-Schlüsseln des Projekts signiert. <b>dev</b> wird aus jeder Änderung gebaut, die die automatischen Tests besteht, und automatisch mit dem Entwicklungsschlüssel signiert – ungetestet, zum Ausprobieren neuer Funktionen. Ein Adapter auf dev akzeptiert auch Release-Images; ein Adapter auf release oder beta akzeptiert keine Dev-Images. Adapter mit aktivierten automatischen Updates beziehen die Updates ihres Kanals von dieser Seite.",
    ),
}
for key, value in TEXTS.items():
    TEMPLATE = TEMPLATE.replace("{{" + key + "}}", value)


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def size_text(path: Path) -> str:
    n = path.stat().st_size
    return f"{n / 1024 / 1024:.2f} MB" if n >= 1024 * 1024 else f"{n / 1024:.0f} KB"


# the board groups of the downloads page, by the start of the board id; the
# last one (development boards) is folded away
BOARD_GROUPS = (
    ("", t("openebus adapters", "openebus-Adapter")),
    ("ebus-", t("eBUS Adapter (third party, adapter.ebusd.eu)", "eBUS Adapter (Drittanbieter, adapter.ebusd.eu)")),
    ("devkit-", t("Development boards (no eBUS hardware)", "Entwicklungsboards (ohne eBUS-Hardware)")),
)

CHANNEL_TEXTS = {
    "release": t(
        "The stable firmware, signed offline with a release key. Use this one.",
        "Die stabile Firmware, offline mit einem Release-Schlüssel signiert. Die richtige Wahl.",
    ),
    "beta": t(
        "Pre-releases and every stable release, signed offline with a release key.",
        "Vorabversionen und jede stabile Version, offline mit einem Release-Schlüssel signiert.",
    ),
    "dev": t(
        "Built from every change that passes the automatic tests, signed with the development key: untested, for trying out new things. An adapter on dev also takes release images; one on release or beta never takes dev images.",
        "Aus jeder Änderung gebaut, die die automatischen Tests besteht, mit dem Entwicklungsschlüssel signiert: ungetestet, zum Ausprobieren. Ein Adapter auf dev nimmt auch Release-Images; einer auf release oder beta nie Dev-Images.",
    ),
}


def board_group(board: str) -> int:
    """Index in BOARD_GROUPS: the first whose prefix matches, else the catch-all."""
    for i, (prefix, _) in enumerate(BOARD_GROUPS):
        if prefix and board.startswith(prefix):
            return i
    return next(i for i, (prefix, _) in enumerate(BOARD_GROUPS) if not prefix)


# stands for the site's address in the commands: the build writes the GitHub
# Pages address; the page's script puts in the one it is served from
SITE_PLACEHOLDER = "\x00SITE\x00"


def command_box(command: str, site_url: str) -> str:
    """A command line with a copy button (shown by the page's script)."""
    text = html.escape(command).replace(SITE_PLACEHOLDER, f'<span class="site">{html.escape(site_url)}</span>')
    return (
        f'<div class="cmd"><pre><code>{text}</code></pre>'
        f'<button type="button" class="copy" hidden>{t("Copy", "Kopieren")}</button></div>'
    )


def downloads_page(site: Path, entries, repository: str) -> str:
    """The files of every published build, for flashing by hand
    (docs/manual-flashing.md): a tab per channel, a row per board."""
    owner, _, name = repository.partition("/")
    site_url = f"https://{owner}.github.io/{name}/"
    channels = [c for c in CHANNELS if any(e[1] == c for e in entries)]
    tabs, panels = [], []
    for channel in channels:
        found = {e[0]: e for e in entries if e[1] == channel}
        # the channel's version: what most boards have (normally all)
        version, _ = Counter(e[2] for e in found.values()).most_common(1)[0]
        ref = next(e for e in found.values() if e[2] == version)
        built = time.strftime("%Y-%m-%d", time.gmtime(ref[7])) if ref[7] else ""
        default = DEFAULT_CHANNEL if DEFAULT_CHANNEL in channels else channels[0]
        checked = " checked" if channel == default else ""
        tabs.append(
            f'<input type="radio" name="channel" id="ch-{channel}" value="{channel}"{checked}>'
            f'<label for="ch-{channel}">{channel} <span class="num muted">{html.escape(version)}</span></label>'
        )
        groups = [[] for _ in BOARD_GROUPS]
        for board, (name, family, tested) in BOARDS.items():
            if board not in found:
                continue
            _, _, ver, commit, _, app_name, boot_name, _ = found[board]
            chip = family.lower().replace("-", "")
            app = (f"../updates/{board}/{channel}/{app_name}", site / "updates" / board / channel / app_name)
            boot = (f"../updates/{board}/{channel}/{boot_name}", site / "updates" / board / channel / boot_name)
            badges = f'<span class="badge">{family}</span>'
            if not tested:
                badges += f' <span class="badge warn">{t("untested board file", "ungetestete Board-Datei")}</span>'
            if ver != version:
                badges += f' <span class="badge num">{html.escape(ver)}</span>'
            otadata = (f"../updates/{OTADATA}", site / "updates" / OTADATA)
            files = (
                (app, app_name, "0x10000", t("Firmware", "Firmware")),
                (boot, boot_name, "0x0", t("Bootloader and partition table", "Bootloader und Partitionstabelle")),
                (otadata, "otadata-empty.bin", hex(OTADATA_OFFSET),
                 t("Empty otadata, so the chip starts the new firmware", "Leere otadata, damit der Chip die neue Firmware startet")),
            )
            items = "".join(
                f'<li>{what}: <a href="{html.escape(href)}" download>{html.escape(label)}</a> '
                f'<span class="muted num">{size_text(path)} · {offset}</span>'
                f'<div class="sha"><code>sha256 {sha256(path)}</code></div></li>'
                for (href, path), label, offset, what in files
            )
            fetch = "curl -fL" + "".join(
                f" \\\n  -O {SITE_PLACEHOLDER}{href[3:]}" for (href, _), *_ in files
            )
            fetch += "\nsha256sum -c <<'EOF'\n" + "".join(
                f"{sha256(path)}  {label}\n" for (_, path), label, *_ in files
            ) + "EOF"
            flash_cmd = (
                f"esptool --chip {chip} --port /dev/ttyACM0 write_flash \\\n"
                f"  0x0 {boot_name} \\\n"
                f"  0x10000 {app_name} \\\n"
                f"  {OTADATA_OFFSET:#x} otadata-empty.bin"
            )
            groups[board_group(board)].append(
                f'<details class="board"><summary>'
                f'<span class="name">{html.escape(name)}<span class="badges">{badges}</span></span>'
                f'<span class="more muted">{t("Files, commands", "Dateien, Befehle")}</span>'
                f'</summary><div class="body"><ul class="sums">{items}</ul>'
                f'<h4>{t("Download and check (Linux, macOS)", "Herunterladen und prüfen (Linux, macOS)")}</h4>'
                f"{command_box(fetch, site_url)}"
                f'<h4>{t("Flash (in download mode; your serial port)", "Flashen (im Download-Modus; eigener serieller Port)")}</h4>'
                f"{command_box(flash_cmd, site_url)}</div></details>"
            )
        body = []
        for i, ((_, title), rows) in enumerate(zip(BOARD_GROUPS, groups)):
            if not rows:
                continue
            if i == len(BOARD_GROUPS) - 1:
                body.append(f'<details class="group"><summary><h3>{title} <span class="muted num">{len(rows)}</span></h3></summary>'
                            f'{"".join(rows)}</details>')
            else:
                body.append(f'<div class="group"><h3>{title}</h3>{"".join(rows)}</div>')
        meta = " · ".join(x for x in (
            f'<b class="num">{html.escape(version)}</b>',
            built and f'<span class="num">{built}</span>',
            f'<a href="https://github.com/{html.escape(repository)}/commit/{html.escape(ref[3])}"><code>{html.escape(ref[3][:8])}</code></a>',
        ) if x)
        panels.append(
            f'<div class="panel" data-channel="{channel}"><p class="meta">{meta}</p>'
            f'<p class="muted">{CHANNEL_TEXTS.get(channel, "")}</p>{"".join(body)}</div>'
        )
    if not panels:
        firmware = '<p class="muted">' + t("No firmware is published yet.", "Noch keine Firmware veröffentlicht.") + "</p>"
    else:
        firmware = f'<div class="tabs" role="radiogroup">{"".join(tabs)}{"".join(panels)}</div>'
    out = (
        DOWNLOADS_TEMPLATE.replace("{{firmware}}", firmware)
        .replace("{{tab_css}}", "\n".join(
            f'  #ch-{c}:checked ~ .panel[data-channel="{c}"] {{ display: block; }}' for c in channels))
        .replace("{{enclosure_files}}", file_links("../enclosure/files/"))
        .replace("{{dl_older}}", DOWNLOAD_TEXTS["dl_older"].replace(
            "{{releases}}", f"https://github.com/{html.escape(repository)}/releases"))
        .replace("{{header}}", header("downloads", "../", repository))
        .replace("{{footer}}", footer("../", repository))
    )
    for key, value in {**TEXTS, **DOWNLOAD_TEXTS}.items():
        out = out.replace("{{" + key + "}}", value)
    return out


DOWNLOADS_TEMPLATE = """<!doctype html>
<html lang="en" data-ui="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>openebus downloads</title>
{{style}}
<style>
  .group { margin-top: 18px; }
  .group h3 { margin: 0 0 2px; padding: 6px 12px; font-size: 0.95rem; background: var(--surface-2);
    border-left: 3px solid var(--accent); border-radius: 4px 8px 8px 4px; }
  .group details.board { margin-left: 14px; }
  .group h3 + details.board, .group > summary + details.board { border-top: 0; }
  .tabs > input { position: absolute; opacity: 0; pointer-events: none; }
  .tabs > label { display: inline-flex; gap: 6px; align-items: baseline; padding: 6px 14px;
    margin: 0 4px 0 0; border: 1px solid var(--border); border-radius: 999px; cursor: pointer;
    font-weight: 600; }
  .tabs > label:hover { border-color: var(--accent); }
  .tabs > input:checked + label { background: var(--accent); border-color: var(--accent); color: var(--accent-text); }
  .tabs > input:checked + label .muted { color: inherit; opacity: 0.8; }
  .tabs > input:focus-visible + label { outline: 2px solid var(--accent); outline-offset: 2px; }
  .panel { display: none; margin-top: 12px; }
{{tab_css}}
  .meta { margin: 0 0 2px; }
  .older { margin-top: 14px; }
  details.board { border-top: 1px solid var(--border); }
  details.board > summary { list-style: none; display: grid; align-items: center; gap: 4px 18px;
    grid-template-columns: minmax(0, 1fr) auto; padding: 9px 4px; cursor: pointer; }
  details.board > summary::-webkit-details-marker { display: none; }
  details.board > summary:hover { background: var(--surface-2); }
  .name { font-weight: 600; display: flex; flex-wrap: wrap; align-items: center; gap: 4px 10px; }
  .name .badges { margin: 0; font-weight: 400; }
  .more { font-size: 0.85rem; white-space: nowrap; }
  .more::after { content: " ▸"; }
  details.board[open] .more::after { content: " ▾"; }
  .body { padding: 2px 4px 14px; }
  .body h4 { margin: 12px 0 0; font-size: 0.85rem; color: var(--text-muted); }
  .sums { list-style: none; margin: 0; padding: 0; display: grid; gap: 8px; }
  .sums a { overflow-wrap: anywhere; }
  .cmd { position: relative; }
  .cmd pre { padding-right: 84px; }
  .copy { position: absolute; top: 6px; right: 6px; font-size: 0.8rem; padding: 3px 10px; }
  .sha { font-size: 0.75rem; word-break: break-all; }
  details.group > summary { list-style: none; cursor: pointer; }
  details.group > summary::-webkit-details-marker { display: none; }
  details.group > summary h3::after { content: " ▸"; }
  details.group[open] > summary h3::after { content: " ▾"; }
  .parts-files { list-style: none; margin: 0; padding: 0; display: grid; gap: 8px;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 280px), 1fr)); }
  .parts-files li { font-weight: 600; }
  .parts-files div { font-weight: 400; }
  .parts-files .size { color: var(--text-muted); font-size: 0.85rem; }
  pre { margin: 6px 0 0; padding: 10px 12px; overflow-x: auto; background: var(--surface-2);
    border: 1px solid var(--border); border-radius: 8px; }
  @media (max-width: 640px) {
    details.board > summary { display: flex; flex-wrap: wrap; gap: 4px 16px; }
    .name, .more { flex-basis: 100%; }
    .cmd { display: flex; flex-direction: column; }
    .cmd pre { padding-right: 12px; }
    .copy { position: static; order: -1; align-self: flex-end; margin-top: 6px; }
  }
</style>
</head>
<body>
{{header}}

<main>
  <section class="card" id="enclosure">
    <h2>{{enc_title}}</h2>
    <p class="muted" style="margin-bottom:10px">{{enc_intro}}</p>
    {{enclosure_files}}
  </section>

  <section class="card">
    <h2>{{dl_title}}</h2>
    <p class="muted" style="margin-bottom:10px">{{dl_intro}}</p>
    {{firmware}}
    <p class="muted older">{{dl_older}}</p>
  </section>

  <div class="grid">
    <section class="card">
      <h2>{{dl_how_title}}</h2>
      <ol>
        <li>{{dl_how_1}}</li>
        <li>{{dl_how_2}}</li>
        <li>{{dl_how_3}}</li>
      </ol>
      <p class="muted" style="margin-top:10px">{{dl_how_more}}</p>
    </section>
    <section class="card">
      <h2>{{dl_check_title}}</h2>
      <p>{{dl_check}}</p>
    </section>
  </div>

</main>

{{footer}}

{{script}}
<script>
  // a link to downloads/#dev opens that channel's tab
  (() => {
    const tab = document.getElementById("ch-" + location.hash.slice(1));
    if (tab) tab.checked = true;
    document.querySelectorAll('.tabs > input').forEach((input) =>
      input.addEventListener("change", () => history.replaceState(null, "", "#" + input.value)));
    // the commands use the address this page is served from
    const site = new URL("../", location.href).href;
    document.querySelectorAll(".cmd .site").forEach((el) => { el.textContent = site; });
    // copy buttons (the clipboard API needs https; else select and copy)
    document.querySelectorAll(".cmd").forEach((box) => {
      const button = box.querySelector(".copy");
      const code = box.querySelector("code");
      button.hidden = false;
      const done = () => {
        button.classList.add("primary");
        setTimeout(() => button.classList.remove("primary"), 1200);
      };
      button.addEventListener("click", () => {
        const text = code.textContent;
        if (navigator.clipboard && window.isSecureContext) {
          navigator.clipboard.writeText(text).then(done);
          return;
        }
        const area = document.createElement("textarea");
        area.value = text;
        area.style.position = "fixed";
        area.style.opacity = "0";
        document.body.appendChild(area);
        area.select();
        if (document.execCommand("copy")) done();
        area.remove();
      });
    });
  })();
</script>
</body>
</html>
"""

DOWNLOAD_TEXTS = {
    "dl_title": t("Firmware files for flashing by hand", "Firmware-Dateien zum manuellen Flashen"),
    "dl_intro": t(
        "The same files the web flasher writes. Use them when your browser has no Web Serial or you prefer the command line. Pick a channel, then open your board.",
        "Dieselben Dateien, die auch der Web-Flasher schreibt – für Browser ohne Web Serial oder für die Kommandozeile. Kanal wählen, dann das Board aufklappen.",
    ),
    "dl_older": t(
        'Older versions: every release and beta stays on <a href="{{releases}}">GitHub Releases</a> (signed images, boot files, checksums; the empty otadata is the one above). Dev builds are kept 90 days as artifacts of the CI runs on GitHub (download needs a GitHub login).',
        'Ältere Versionen: jede Release- und Beta-Version bleibt auf <a href="{{releases}}">GitHub Releases</a> (signierte Images, Boot-Dateien, Prüfsummen; die leere otadata ist dieselbe wie oben). Dev-Builds bleiben 90 Tage als Artefakte der CI-Läufe auf GitHub (Download nur mit GitHub-Login).',
    ),
    "dl_how_title": t("Flashing by hand", "Manuell flashen"),
    "dl_how_1": t(
        "Pick the channel and open your board: download its three files into one folder (or use the download command, which also checks them).",
        "Kanal wählen und das Board aufklappen: seine drei Dateien in einen Ordner herunterladen (oder mit dem Download-Befehl, der sie auch prüft).",
    ),
    "dl_how_2": t(
        "Put the chip into download mode and run the board's <code>esptool</code> command with your serial port. It writes the bootloader at 0x0, the firmware at 0x10000 and an empty <code>otadata</code> at 0x3d0000; the settings (WiFi, password) are kept.",
        "Chip in den Download-Modus versetzen und den <code>esptool</code>-Befehl des Boards ausführen (den seriellen Port anpassen). Er schreibt den Bootloader nach 0x0, die Firmware nach 0x10000 und eine leere <code>otadata</code> nach 0x3d0000; die Einstellungen (WLAN, Passwort) bleiben erhalten.",
    ),
    "dl_how_3": t(
        "Reset the chip, open the serial console and set up the WiFi (<code>wifi \"name\" \"password\"</code>), or join the access point <code>openebus-…</code>.",
        "Chip zurücksetzen, die serielle Konsole öffnen und das WLAN einrichten (<code>wifi \"Name\" \"Passwort\"</code>) – oder sich mit dem Zugangspunkt <code>openebus-…</code> verbinden.",
    ),
    "dl_how_more": t(
        'Download mode, a clean install, the serial console and troubleshooting: <a href="../docs/manual-flashing.html">manual flashing guide</a>.',
        'Download-Modus, saubere Neuinstallation, serielle Konsole und Fehlersuche: <a href="../docs/manual-flashing.html">Anleitung zum manuellen Flashen</a>.',
    ),
    "dl_check_title": t("Check the download", "Download prüfen"),
    "enc_title": t("3D-printable enclosure for the Raspberry Pi Zero versions", "3D-druckbares Gehäuse für die Raspberry-Pi-Zero-Versionen"),
    "enc_intro": t(
        'For the openebus adapters as Raspberry Pi Zero HATs (basic and plus), with or without the Pi. STL to print (the lids lie upside down, ready to print), STEP to edit. The boards are still being designed and nothing has been printed and tested yet. See them in the <a href="../enclosure/">3D view</a>.',
        'Für die openebus-Adapter als Raspberry-Pi-Zero-HAT (basic und plus), mit oder ohne Pi. STL zum Drucken (die Deckel liegen kopfüber, druckfertig), STEP zum Bearbeiten. Die Platinen sind noch in Arbeit, gedruckt und getestet ist noch nichts. Ansehen in der <a href="../enclosure/">3D-Ansicht</a>.',
    ),
    "dl_check": t(
        "Compare the SHA-256 of the files with the values shown. The firmware is also signed: <code>openebus image verify --trust &lt;key&gt; &lt;file&gt;</code> checks the signature against a public key from <code>firmware/keys</code> in the repository (release and beta images: a release key, dev images: the dev key). The adapter checks the signature itself and refuses an image it does not trust.",
        "Die SHA-256-Werte der Dateien mit den angezeigten vergleichen. Die Firmware ist außerdem signiert: <code>openebus image verify --trust &lt;Schlüssel&gt; &lt;Datei&gt;</code> prüft die Signatur gegen einen öffentlichen Schlüssel aus <code>firmware/keys</code> im Repository (Release- und Beta-Images: ein Release-Schlüssel, Dev-Images: der Dev-Schlüssel). Der Adapter prüft die Signatur selbst und weist ein Image ab, dem er nicht vertraut.",
    ),
}


if __name__ == "__main__":
    main()
