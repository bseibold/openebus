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

Writes <site>/index.html (the flasher page), <site>/flash/ (one ESP Web Tools
manifest per board and channel, the boot files, an empty otadata) and
<site>/flash/esp-web-tools/ (the installer, served from this site). A USB
install writes the same as tools/flash.sh: bootloader and partition table at
0x0, the signed app at 0x10000 (ota_0) and an empty otadata, so the chip
starts ota_0; the settings (NVS) stay unless the user chooses to erase.
See docs/releases.md.
"""

import html
import json
import shutil
import sys
from pathlib import Path

APP_OFFSET = 0x10000
OTADATA_OFFSET = 0x200000
OTADATA_SIZE = 0x2000
BOOT_SIZE = 0x9000

# board id: (name, chip family for ESP Web Tools, tested)
BOARDS = {
    "ebus-v5": ("eBUS Adapter Shield v5", "ESP32-C3", True),
    "ebus-c6": ("eBUS Adapter C6 Shield / C6 Stick", "ESP32-C6", False),
    "ebus-c5": ("eBUS Adapter C5 Shield", "ESP32-C5", False),
    # development boards: shown only if a build of them is published
    "devkit-c3": ("ESP32-C3 development board (no eBUS hardware)", "ESP32-C3", True),
    "devkit-c6": ("ESP32-C6 development board (no eBUS hardware)", "ESP32-C6", True),
}
CHANNELS = ("release", "beta", "dev")


def main() -> None:
    if len(sys.argv) != 5:
        sys.exit(__doc__)
    site, boot_dir, ewt_dir, repository = (
        Path(sys.argv[1]),
        Path(sys.argv[2]),
        Path(sys.argv[3]),
        sys.argv[4],
    )
    flash = site / "flash"
    flash.mkdir(parents=True, exist_ok=True)
    shutil.copytree(ewt_dir, flash / "esp-web-tools", dirs_exist_ok=True)
    (flash / "otadata-empty.bin").write_bytes(b"\xff" * OTADATA_SIZE)

    entries = []  # (board, channel, version, manifest file)
    for board in BOARDS:
        for channel in CHANNELS:
            update = site / "updates" / board / channel / "manifest.json"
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
            shutil.copy(boot, flash / boot_name)
            name, family, _ = BOARDS[board]
            manifest = {
                "name": f"openebus {version} for the {name}",
                "version": version,
                "new_install_prompt_erase": True,
                "builds": [
                    {
                        "chipFamily": family,
                        "parts": [
                            {"path": boot_name, "offset": 0},
                            {
                                "path": f"../updates/{board}/{channel}/{m['file']}",
                                "offset": APP_OFFSET,
                            },
                            {"path": "otadata-empty.bin", "offset": OTADATA_OFFSET},
                        ],
                    }
                ],
            }
            file = f"{board}-{channel}.json"
            (flash / file).write_text(json.dumps(manifest, indent=2) + "\n")
            entries.append((board, channel, version, m["commit"], file))
            print(f"flasher: {board} {channel} {version}")
    if not entries:
        print("flasher: no published images (the page says so)")
    (site / "index.html").write_text(page(entries, repository))


def t(en: str, de: str) -> str:
    """Both languages; the page shows one (data-ui on <html>)."""
    return f'<span lang="en">{en}</span><span lang="de">{de}</span>'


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
            _, _, version, _, file = found[0]
            cls = "primary" if channel == "release" else ""
            cells.append(
                f'<td data-channel="{channel}"><esp-web-install-button manifest="flash/{html.escape(file)}">'
                f'<button slot="activate" class="{cls}">{t("Install", "Installieren")} '
                f'<span class="num">{html.escape(version)}</span></button>'
                f'<span slot="unsupported" class="muted">–</span>'
                f'<span slot="not-allowed" class="muted">–</span>'
                "</esp-web-install-button></td>"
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
    repo = html.escape(repository)
    return TEMPLATE.replace("{{rows}}", "\n".join(rows)).replace("{{repo}}", repo)


TEMPLATE = """<!doctype html>
<html lang="en" data-ui="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>openebus flasher</title>
<script type="module" src="flash/esp-web-tools/install-button.js"></script>
<style>
  /* the look of the adapter's web interface (firmware-ui/src/app.css) */
  :root {
    --bg: #f4f6f8; --surface: #ffffff; --surface-2: #eef1f4; --text: #17202a;
    --text-muted: #4d5b69; --border: #d3dae1; --accent: #0b6bcb; --accent-text: #ffffff;
    --focus: #0b6bcb; --warn: #8a5a00; --warn-bg: #fdf0cf; --bad: #b3261e; --bad-bg: #fbe3e1;
    --radius: 10px; --gap: 16px; color-scheme: light;
  }
  @media (prefers-color-scheme: dark) {
    :root {
      --bg: #11161b; --surface: #1a2128; --surface-2: #232c35; --text: #e8edf2;
      --text-muted: #a5b2bf; --border: #35414d; --accent: #5aa6f5; --accent-text: #0a1520;
      --focus: #8fc2fa; --warn: #f0c35a; --warn-bg: #3d3015; --bad: #ff8d84; --bad-bg: #44211e;
      color-scheme: dark;
    }
  }
  *, *::before, *::after { box-sizing: border-box; }
  html { -webkit-text-size-adjust: 100%; }
  body { margin: 0; background: var(--bg); color: var(--text);
    font: 16px/1.45 system-ui, -apple-system, "Segoe UI", Roboto, sans-serif; }
  html[data-ui="en"] [lang="de"], html[data-ui="de"] [lang="en"] { display: none; }
  h1, h2 { line-height: 1.2; margin: 0; }
  h1 { font-size: 1.5rem; }
  h2 { font-size: 1.05rem; margin-bottom: 10px; }
  a { color: var(--accent); }
  :focus-visible { outline: 3px solid var(--focus); outline-offset: 2px; border-radius: 4px; }
  p { margin: 0; }
  .muted { color: var(--text-muted); }
  .num { font-variant-numeric: tabular-nums; }
  code { font-family: ui-monospace, "SF Mono", Menlo, Consolas, monospace; font-size: 0.9em; }
  .top { background: var(--surface); border-bottom: 1px solid var(--border); }
  .inner { max-width: 1100px; margin: 0 auto; padding: 8px 16px; display: flex; flex-wrap: wrap;
    align-items: center; gap: 6px 20px; }
  .brand { font-size: 1.15rem; }
  nav ul { list-style: none; display: flex; flex-wrap: wrap; gap: 4px; margin: 0; padding: 0; }
  nav a { display: block; padding: 6px 12px; border-radius: 6px; text-decoration: none;
    color: var(--text); font-weight: 600; }
  nav a:hover { background: var(--surface-2); }
  .language { margin-left: auto; font: inherit; font-size: 0.8rem; font-weight: 600;
    padding: 1px 9px; border-radius: 999px; min-height: 0; }
  main { max-width: 1100px; margin: 0 auto; padding: 16px; display: grid; gap: var(--gap); }
  .grid { display: grid; gap: var(--gap);
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 320px), 1fr)); align-items: start; }
  .card { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius);
    padding: 14px 16px; min-width: 0; }
  .badge { display: inline-block; padding: 1px 9px; border-radius: 999px; font-size: 0.8rem;
    font-weight: 600; background: var(--surface-2); color: var(--text); border: 1px solid var(--border);
    white-space: nowrap; vertical-align: middle; }
  .badge.warn { background: var(--warn-bg); color: var(--warn); border-color: transparent; }
  .badges { margin-top: 4px; display: flex; flex-wrap: wrap; gap: 4px; }
  button { font: inherit; font-weight: 600; cursor: pointer; min-height: 38px; padding: 6px 14px;
    border-radius: 6px; border: 1px solid var(--border); background: var(--surface-2); color: var(--text); }
  button:hover { border-color: var(--accent); }
  button.primary { background: var(--accent); border-color: var(--accent); color: var(--accent-text); }
  .banner { padding: 8px 12px; border-radius: 8px; background: var(--warn-bg); color: var(--warn);
    font-weight: 500; }
  .banner[hidden] { display: none; }
  table { border-collapse: collapse; width: 100%; }
  th, td { text-align: left; padding: 10px 8px; border-top: 1px solid var(--border); vertical-align: middle; }
  thead th { border-top: 0; padding-top: 0; font-size: 0.85rem; color: var(--text-muted); }
  tbody th { font-weight: 600; }
  ol { margin: 0; padding-left: 1.3rem; display: grid; gap: 6px; }
  footer { max-width: 1100px; margin: 0 auto; padding: 0 16px 24px; font-size: 0.85rem; }
  @media (max-width: 560px) {
    table, tbody, tr, th, td { display: block; }
    thead { display: none; }
    tr { border-top: 1px solid var(--border); padding: 8px 0; }
    th, td { border: 0; padding: 4px 0; }
    td[data-channel] { display: flex; align-items: center; gap: 10px; }
    td[data-channel]::before { content: attr(data-channel); min-width: 4.5rem; font-size: 0.85rem;
      font-weight: 600; color: var(--text-muted); }
  }
</style>
</head>
<body>
<header class="top">
  <div class="inner">
    <span class="brand">openebus-<strong>flasher</strong></span>
    <nav aria-label="Links">
      <ul>
        <li><a href="docs/">{{docs}}</a></li>
        <li><a href="https://github.com/{{repo}}/releases">Releases</a></li>
        <li><a href="https://github.com/{{repo}}">GitHub</a></li>
      </ul>
    </nav>
    <button type="button" class="language" id="language"></button>
  </div>
</header>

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

<footer class="muted">{{footer}}</footer>

<script>
  const root = document.documentElement;
  const button = document.getElementById("language");
  const set = (lang) => {
    root.dataset.ui = lang;
    root.lang = lang;
    button.textContent = lang === "de" ? "EN" : "DE";
    try { localStorage.setItem("openebus-lang", lang); } catch {}
  };
  let saved = null;
  try { saved = localStorage.getItem("openebus-lang"); } catch {}
  const browser = (navigator.language || "en").toLowerCase().startsWith("de") ? "de" : "en";
  set(saved === "de" || saved === "en" ? saved : browser);
  button.addEventListener("click", () => set(root.dataset.ui === "de" ? "en" : "de"));
  if (!("serial" in navigator) || !window.isSecureContext) {
    document.getElementById("unsupported").hidden = false;
  }
</script>
</body>
</html>
"""

TEXTS = {
    "docs": t("Documentation", "Dokumentation"),
    "board": t("Board", "Board"),
    "install_title": t("Install the firmware over USB", "Firmware per USB installieren"),
    "unsupported": t(
        "This browser cannot install: it needs Web Serial, which desktop browsers based on Chromium (Chrome, Edge, …) and Firefox from version 151 have; not on phones, and only over HTTPS.",
        "Dieser Browser kann nicht installieren: dafür braucht es Web Serial, das Desktop-Browser auf Chromium-Basis (Chrome, Edge, …) und Firefox ab Version 151 haben; nicht auf Smartphones, und nur über HTTPS.",
    ),
    "how_title": t("How it works", "So geht's"),
    "how_boot": t(
        "Connect the adapter with a USB data cable (not a charging-only cable), click the install button of your board and channel, then choose the adapter's serial port. The installer switches the chip into download mode by itself; the adapter can stay on the bus.",
        "Den Adapter mit einem USB-Datenkabel (kein reines Ladekabel) anschließen, den Installieren-Knopf für Board und Kanal drücken und den seriellen Port des Adapters wählen. Der Installer schaltet den Chip selbst in den Download-Modus; der Adapter kann am Bus bleiben.",
    ),
    "how_3": t(
        "For an update leave “Erase device” unchecked: the adapter keeps its WiFi, password and settings.",
        "Für ein Update „Erase device“ nicht ankreuzen: der Adapter behält WLAN, Passwort und Einstellungen.",
    ),
    "how_4": t(
        "<b>WiFi:</b> after the install the installer offers <i>Connect to Wi-Fi</i> with the networks the adapter sees, and then shows its address.",
        "<b>WLAN:</b> nach der Installation bietet der Installer <i>Connect to Wi-Fi</i> mit den Netzen an, die der Adapter sieht, und zeigt danach seine Adresse.",
    ),
    "how_help": t(
        "If the installer cannot connect to the chip (a new or broken board): disconnect the adapter from the eBUS (the chip reads the button only when it powers up), <b>hold the button while plugging in USB</b>, then install. The chip then stays in download mode until it loses power, so unplug and replug it after the install and click the install button again for the WiFi setup.",
        "Wenn der Installer den Chip nicht erreicht (neues oder defektes Board): den Adapter vom eBUS trennen (der Chip liest den Taster nur beim Einschalten), <b>beim Einstecken von USB den Taster gedrückt halten</b>, dann installieren. Der Chip bleibt dann im Download-Modus, bis er stromlos ist: nach der Installation aus- und wieder einstecken und den Installieren-Knopf für die WLAN-Einrichtung erneut drücken.",
    ),
    "how_5": t(
        "Alternatively, without a saved WiFi network the adapter opens the setup access point <code>openebus-…</code>: connect to it and choose your network.",
        "Alternativ öffnet der Adapter ohne gespeichertes WLAN den Einrichtungs-Zugangspunkt <code>openebus-…</code>: damit verbinden und das eigene WLAN wählen.",
    ),
    "channels_title": t("Channels", "Kanäle"),
    "channels": t(
        "<b>release</b> is the stable firmware, <b>beta</b> gets pre-releases and every stable release; both are signed offline with the project's release keys. <b>dev</b> is built from every change that passes the automatic tests, signed automatically with the development key: untested, for trying out new things. A dev adapter accepts release images too, an adapter on release or beta does not accept dev images. Adapters with automatic updates switched on fetch updates of their channel from this site.",
        "<b>release</b> ist die stabile Firmware, <b>beta</b> bekommt Vorabversionen und jede stabile Version; beide sind offline mit den Release-Schlüsseln des Projekts signiert. <b>dev</b> wird aus jeder Änderung gebaut, die die automatischen Tests besteht, und automatisch mit dem Entwicklungsschlüssel signiert: ungetestet, zum Ausprobieren von Neuem. Ein Dev-Adapter nimmt auch Release-Images an, ein Adapter auf release oder beta keine Dev-Images. Adapter mit eingeschalteten automatischen Updates holen die Updates ihres Kanals von dieser Seite.",
    ),
    "footer": t(
        "openebus is free software under the GNU GPL version 3. The installer is <a href=\"https://github.com/esphome/esp-web-tools\">ESP Web Tools</a> (Apache License 2.0).",
        "openebus ist freie Software unter der GNU GPL Version 3. Der Installer ist <a href=\"https://github.com/esphome/esp-web-tools\">ESP Web Tools</a> (Apache License 2.0).",
    ),
}
for key, value in TEXTS.items():
    TEMPLATE = TEMPLATE.replace("{{" + key + "}}", value)


if __name__ == "__main__":
    main()
