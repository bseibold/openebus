#!/usr/bin/env python3
"""Builds the homepage of the project's GitHub Pages site.

usage: tools/pages/build_home.py <site> <repository>

  <site>        the site: writes <site>/index.html, and <site>/rust/index.html
                (the list of the crates) if <site>/rust holds the Rust API
                documentation (cargo doc)
  <repository>  owner/name on GitHub, for the links to the source

The homepage is for users: what openebus is, what it needs, how to start,
with links to the installer (install/, build_flasher.py), the downloads,
the documentation (docs/, build_docs.py) and the 3D view of the enclosure
(enclosure/, build_enclosure.py). Developers get the links in the footer:
the source on GitHub and the Rust API documentation.
"""

import html
import re
import sys
import tomllib
from pathlib import Path

from common import SCRIPT, STYLE, footer, header, t

ROOT = Path(__file__).resolve().parents[2]


def main() -> None:
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    site, repository = Path(sys.argv[1]), sys.argv[2]
    site.mkdir(parents=True, exist_ok=True)
    out = TEMPLATE
    for key, value in TEXTS.items():
        out = out.replace("{{" + key + "}}", value)
    out = (
        out.replace("{{header}}", header("", "", repository))
        .replace("{{footer}}", footer("", repository))
        .replace("{{repo}}", html.escape(repository))
    )
    left = re.findall(r"\{\{\w+\}\}", out)
    if left:
        sys.exit(f"homepage: not replaced: {left}")
    (site / "index.html").write_text(out)
    print(f"homepage: {site / 'index.html'}")
    if (site / "rust").is_dir():
        (site / "rust" / "index.html").write_text(rust_index(site / "rust", repository))
        print(f"homepage: {site / 'rust' / 'index.html'}")


def rust_index(rust: Path, repository: str) -> str:
    """The workspace's crates whose documentation cargo doc wrote."""
    members = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["members"]
    rows = []
    for member in members:
        package = tomllib.loads((ROOT / member / "Cargo.toml").read_text())["package"]
        crate = package["name"].replace("-", "_")
        if not (rust / crate / "index.html").exists():
            continue
        rows.append(
            f'<li><a href="{crate}/index.html"><code>{html.escape(package["name"])}</code></a>'
            f'<div class="muted">{html.escape(package.get("description", ""))}</div></li>'
        )
    body = f"""<main>
  <section class="card">
    <h1>{t("Rust API documentation", "Rust-API-Dokumentation")}</h1>
    <p class="muted" style="margin:6px 0 12px">{t(
        "The crates of the openebus workspace, documented by <code>cargo doc</code> from the newest state of the main branch. The adapter firmware itself (<code>firmware/</code>) builds for the ESP32 and is not included.",
        "Die Crates des openebus-Workspace, dokumentiert mit <code>cargo doc</code> aus dem neuesten Stand des main-Zweigs. Die Adapter-Firmware selbst (<code>firmware/</code>) wird für den ESP32 gebaut und ist nicht enthalten.",
    )}</p>
    <ul class="crates">{"".join(rows)}</ul>
  </section>
</main>"""
    return f"""<!doctype html>
<html lang="en" data-ui="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>openebus – Rust API documentation</title>
{STYLE}
<style>
  h1 {{ font-size: 1.3rem; }}
  .crates {{ list-style: none; margin: 0; padding: 0; display: grid; gap: 12px; }}
  .crates a {{ font-weight: 600; }}
</style>
</head>
<body>
{header("", "../", repository)}
{body}
{footer("../", repository)}
{SCRIPT}
</body>
</html>
"""


TEMPLATE = """<!doctype html>
<html lang="en" data-ui="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>openebus – your heating system's eBUS as data you can use</title>
<meta name="description" content="Open-source firmware and software for ESP32 eBUS adapters: watch what your heating system says, decode it into values and send them to Home Assistant, MQTT or InfluxDB.">
{{style}}
<style>
  main { gap: 36px; padding-top: 36px; padding-bottom: 36px; }
  section > h2 { font-size: 1.35rem; margin-bottom: 6px; }
  .sub { color: var(--text-muted); margin-bottom: 16px; max-width: 70ch; }
  .hero { background: var(--surface); border-bottom: 1px solid var(--border); }
  .hero .wrap { max-width: 1100px; margin: 0 auto; padding: clamp(24px, 5vw, 56px) 16px;
    display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1.05fr); gap: 32px; align-items: center; }
  .hero h1 { font-size: clamp(1.8rem, 4vw, 2.6rem); line-height: 1.1; letter-spacing: -0.01em;
    text-wrap: balance; }
  .hero .lead { font-size: 1.1rem; color: var(--text-muted); margin: 14px 0 22px; max-width: 46ch; }
  .actions { display: flex; flex-wrap: wrap; gap: 10px; }
  .button { display: inline-flex; align-items: center; min-height: 44px; padding: 8px 18px; border-radius: 8px;
    font-weight: 600; text-decoration: none; border: 1px solid var(--border); background: var(--surface-2);
    color: var(--text); }
  .button:hover { border-color: var(--accent); }
  .button.primary { background: var(--accent); border-color: var(--accent); color: var(--accent-text); }
  .hero svg { width: 100%; height: auto; display: block; }
  .hero .small { font-size: 0.85rem; color: var(--text-muted); margin-top: 14px; }
  svg .box { fill: var(--surface-2); stroke: var(--border); stroke-width: 1.5; }
  svg .accent { fill: var(--accent); }
  svg .wire { stroke: var(--accent); stroke-width: 3; fill: none; }
  svg .wire2 { stroke: var(--text-muted); stroke-width: 3; fill: none; }
  svg .air { stroke: var(--accent); stroke-width: 2.5; fill: none; stroke-linecap: round; opacity: 0.8; }
  svg .pcb { fill: #1f7a46; } svg .chip { fill: #22262b; } svg .pad { fill: #d9b45a; }
  svg text { fill: var(--text); font: 600 13px system-ui, sans-serif; }
  svg text.m { fill: var(--text-muted); font-weight: 500; font-size: 12px; }
  .cards { display: grid; gap: 16px; grid-template-columns: repeat(auto-fit, minmax(min(100%, 230px), 1fr)); }
  .card h3 { font-size: 1.05rem; margin: 0 0 6px; }
  .card p + p, .card p + ul, .card ul + p { margin-top: 8px; }
  .card ul { margin: 0; padding-left: 1.2rem; display: grid; gap: 4px; }
  .icon { width: 40px; height: 40px; border-radius: 10px; display: grid; place-items: center;
    background: var(--surface-2); margin-bottom: 10px; }
  .icon svg { width: 22px; height: 22px; stroke: var(--accent); fill: none; stroke-width: 2;
    stroke-linecap: round; stroke-linejoin: round; }
  .ways { display: grid; gap: 16px; grid-template-columns: repeat(auto-fit, minmax(min(100%, 340px), 1fr)); }
  .way .tag { display: inline-block; font-size: 0.8rem; font-weight: 600; padding: 1px 9px;
    border-radius: 999px; background: var(--surface-2); border: 1px solid var(--border); margin-bottom: 8px; }
  .steps { list-style: none; margin: 0; padding: 0; display: grid; gap: 12px; counter-reset: step;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 200px), 1fr)); }
  .steps li { counter-increment: step; background: var(--surface); border: 1px solid var(--border);
    border-radius: var(--radius); padding: 14px 16px; }
  .steps li::before { content: counter(step); display: grid; place-items: center; width: 28px; height: 28px;
    border-radius: 50%; background: var(--accent); color: var(--accent-text); font-weight: 700;
    margin-bottom: 8px; }
  .steps b { display: block; margin-bottom: 4px; }
  .hw { display: grid; gap: 16px; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); align-items: stretch; }
  .hw figure { margin: 0; background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius);
    overflow: hidden; display: grid; }
  .hw figure img { width: 100%; height: 100%; object-fit: cover; display: block; background: #f4f6f8; }
  .hw figcaption { padding: 10px 16px; font-size: 0.9rem; border-top: 1px solid var(--border); }
  .docs { display: grid; gap: 10px; grid-template-columns: repeat(auto-fit, minmax(min(100%, 240px), 1fr)); }
  .docs a { display: block; padding: 12px 14px; border-radius: var(--radius); border: 1px solid var(--border);
    background: var(--surface); text-decoration: none; color: var(--text); }
  .docs a:hover { border-color: var(--accent); }
  .docs b { display: block; color: var(--accent); }
  .docs span.muted { font-size: 0.9rem; }
  .notes { display: grid; gap: 10px; }
  .notes p { padding-left: 14px; border-left: 3px solid var(--warn); }
  @media (max-width: 760px) {
    .hero .wrap, .hw { grid-template-columns: minmax(0, 1fr); }
  }
</style>
</head>
<body>
{{header}}

<div class="hero">
  <div class="wrap">
    <div>
      <h1>{{hero_title}}</h1>
      <p class="lead">{{hero_lead}}</p>
      <div class="actions">
        <a class="button primary" href="install/">{{cta_install}}</a>
        <a class="button" href="docs/getting-started.html">{{cta_start}}</a>
      </div>
      <p class="small">{{hero_small}}</p>
    </div>
    <svg viewBox="0 0 560 330" role="img" aria-labelledby="pic-title">
      <title id="pic-title">{{pic_title}}</title>
      <!-- heating system -->
      <rect class="box" x="16" y="40" width="120" height="200" rx="14"/>
      <rect x="36" y="62" width="80" height="34" rx="5" class="chip"/>
      <text x="76" y="84" text-anchor="middle" style="fill:#7fe0a7;font-size:14px">52.5 °C</text>
      <path d="M76 132c-14 16-14 30 0 40 14-10 14-24 0-40z" class="accent" opacity="0.9"/>
      <circle cx="52" cy="206" r="6" class="accent" opacity="0.6"/><circle cx="76" cy="206" r="6" class="accent" opacity="0.6"/><circle cx="100" cy="206" r="6" class="accent" opacity="0.6"/>
      <text x="76" y="266" text-anchor="middle"><tspan lang="en">Heating system</tspan><tspan lang="de">Heizung</tspan></text>
      <!-- eBUS -->
      <path class="wire" d="M136 150 H200 Q210 150 210 160 V180 Q210 190 220 190 H250"/>
      <path class="wire2" d="M136 162 H194 Q200 162 200 168 V188 Q200 200 212 200 H250"/>
      <text x="168" y="138" text-anchor="middle">eBUS</text>
      <text x="168" y="226" text-anchor="middle" class="m"><tspan lang="en">2 wires</tspan><tspan lang="de">2 Drähte</tspan></text>
      <!-- adapter -->
      <rect class="pcb" x="250" y="160" width="96" height="62" rx="6"/>
      <rect class="chip" x="282" y="174" width="34" height="30" rx="3"/>
      <rect class="pad" x="254" y="180" width="10" height="22" rx="2"/>
      <rect x="320" y="168" width="20" height="10" rx="2" fill="#c8ced6"/>
      <text x="298" y="246" text-anchor="middle"><tspan lang="en">openebus adapter</tspan><tspan lang="de">openebus-Adapter</tspan></text>
      <text x="298" y="262" text-anchor="middle" class="m">ESP32</text>
      <!-- WiFi -->
      <path class="air" d="M300 150 q0 -12 12 -18"/><path class="air" d="M296 140 q4 -20 24 -28"/><path class="air" d="M292 130 q6 -28 36 -38"/>
      <text x="350" y="104" class="m"><tspan lang="en">WiFi</tspan><tspan lang="de">WLAN</tspan></text>
      <!-- targets -->
      <path class="wire2" d="M346 190 H380" stroke-dasharray="4 5"/>
      <path class="wire2" d="M380 70 V290" stroke-dasharray="4 5"/>
      <g>
        <rect class="box" x="396" y="40" width="148" height="56" rx="10"/>
        <text x="414" y="64">Home Assistant</text><text x="414" y="82" class="m">MQTT</text>
      </g>
      <g>
        <rect class="box" x="396" y="132" width="148" height="56" rx="10"/>
        <text x="414" y="156">InfluxDB · Grafana</text><text x="414" y="174" class="m"><tspan lang="en">history, charts</tspan><tspan lang="de">Verlauf, Diagramme</tspan></text>
      </g>
      <g>
        <rect class="box" x="396" y="224" width="148" height="56" rx="10"/>
        <text x="414" y="248"><tspan lang="en">Web interface</tspan><tspan lang="de">Weboberfläche</tspan></text><text x="414" y="266" class="m"><tspan lang="en">live monitor, values</tspan><tspan lang="de">Live-Monitor, Werte</tspan></text>
      </g>
      <path class="wire2" d="M380 68 H396 M380 160 H396 M380 252 H396" stroke-dasharray="4 5"/>
    </svg>
  </div>
</div>

<main>
  <section>
    <h2>{{what_title}}</h2>
    <p class="sub">{{what_sub}}</p>
    <div class="cards">
      <div class="card">
        <div class="icon"><svg viewBox="0 0 24 24"><path d="M2 12h3l3-8 4 16 3-8h7"/></svg></div>
        <h3>{{listen_title}}</h3>
        <p>{{listen}}</p>
      </div>
      <div class="card">
        <div class="icon"><svg viewBox="0 0 24 24"><path d="M4 6h16M4 12h10M4 18h7"/><circle cx="18" cy="16" r="3"/></svg></div>
        <h3>{{decode_title}}</h3>
        <p>{{decode}}</p>
      </div>
      <div class="card">
        <div class="icon"><svg viewBox="0 0 24 24"><path d="M3 11l9-7 9 7v9H3z"/><path d="M9 20v-6h6v6"/></svg></div>
        <h3>{{integrate_title}}</h3>
        <p>{{integrate}}</p>
      </div>
      <div class="card">
        <div class="icon"><svg viewBox="0 0 24 24"><path d="M12 3l8 3v6c0 5-3.5 8-8 9-4.5-1-8-4-8-9V6z"/><path d="M9 12l2 2 4-4"/></svg></div>
        <h3>{{safe_title}}</h3>
        <p>{{safe}}</p>
      </div>
    </div>
  </section>

  <section>
    <h2>{{ways_title}}</h2>
    <p class="sub">{{ways_sub}}</p>
    <div class="ways">
      <div class="card way">
        <span class="tag">{{way1_tag}}</span>
        <h3>{{way1_title}}</h3>
        <p>{{way1}}</p>
        <ul>{{way1_list}}</ul>
        <p><a href="docs/home-assistant.html">{{way1_link}}</a></p>
      </div>
      <div class="card way">
        <span class="tag">{{way2_tag}}</span>
        <h3>{{way2_title}}</h3>
        <p>{{way2}}</p>
        <ul>{{way2_list}}</ul>
        <p><a href="docs/daemon.html">{{way2_link}}</a></p>
      </div>
    </div>
  </section>

  <section>
    <h2>{{steps_title}}</h2>
    <p class="sub">{{steps_sub}}</p>
    <ol class="steps">
      <li><b>{{s1_title}}</b>{{s1}}</li>
      <li><b>{{s2_title}}</b>{{s2}}</li>
      <li><b>{{s3_title}}</b>{{s3}}</li>
      <li><b>{{s4_title}}</b>{{s4}}</li>
      <li><b>{{s5_title}}</b>{{s5}}</li>
    </ol>
  </section>

  <section>
    <h2>{{hw_title}}</h2>
    <p class="sub">{{hw_sub}}</p>
    <div class="hw">
      <div class="card">
        <h3>{{hw_supported_title}}</h3>
        <p>{{hw_supported}}</p>
        <ul>{{hw_list}}</ul>
        <p>{{hw_other}}</p>
        <h3 style="margin-top:16px">{{hw_own_title}}</h3>
        <p>{{hw_own}}</p>
      </div>
      <figure>
        <a href="enclosure/"><img src="enclosure/preview.png" width="1000" height="617" loading="lazy" alt="{{hw_img_alt}}"></a>
        <figcaption>{{hw_img}}</figcaption>
      </figure>
    </div>
  </section>

  <section>
    <h2>{{notes_title}}</h2>
    <div class="card notes">
      <p>{{note_tx}}</p>
      <p>{{note_net}}</p>
      <p>{{note_upd}}</p>
      <p>{{note_risk}}</p>
    </div>
  </section>

  <section>
    <h2>{{docs_title}}</h2>
    <p class="sub">{{docs_sub}}</p>
    <div class="docs">
      <a href="docs/getting-started.html"><b>{{d_start}}</b><span class="muted">{{d_start_t}}</span></a>
      <a href="docs/home-assistant.html"><b>Home Assistant</b><span class="muted">{{d_ha_t}}</span></a>
      <a href="docs/adapter.html"><b>{{d_adapter}}</b><span class="muted">{{d_adapter_t}}</span></a>
      <a href="docs/ebus-basics.html"><b>{{d_basics}}</b><span class="muted">{{d_basics_t}}</span></a>
      <a href="docs/daemon.html"><b>openebus-daemon</b><span class="muted">{{d_daemon_t}}</span></a>
      <a href="docs/faq.html"><b>{{d_faq}}</b><span class="muted">{{d_faq_t}}</span></a>
      <a href="downloads/"><b>{{d_dl}}</b><span class="muted">{{d_dl_t}}</span></a>
      <a href="docs/updates.html"><b>{{d_upd}}</b><span class="muted">{{d_upd_t}}</span></a>
    </div>
  </section>
</main>

{{footer}}

{{script}}
</body>
</html>
"""


def li(*items: str) -> str:
    return "".join(f"<li>{i}</li>" for i in items)


TEXTS = {
    "style": STYLE,
    "script": SCRIPT,
    "hero_title": t("Your heating system's eBUS, as data you can use", "Der eBUS deiner Heizung als nutzbare Daten"),
    "hero_lead": t(
        "Many heat pumps, boilers and controllers talk to each other over the eBUS. openebus turns a small WiFi adapter on that bus into a window into your heating system: temperatures, operating modes, energy counters and error codes, live in your browser, in Home Assistant or in InfluxDB.",
        "Viele Wärmepumpen, Heizkessel und Regler unterhalten sich über den eBUS. openebus macht aus einem kleinen WLAN-Adapter an diesem Bus ein Fenster in deine Heizung: Temperaturen, Betriebsarten, Energiezähler und Fehlercodes – live im Browser, in Home Assistant oder in InfluxDB.",
    ),
    "cta_install": t("Install the firmware", "Firmware installieren"),
    "cta_start": t("Getting started", "Erste Schritte"),
    "hero_small": t(
        "Free and open source (GPL-3.0). The installer runs in Chrome, Edge or Firefox 151+ on a desktop computer.",
        "Frei und quelloffen (GPL-3.0). Der Installer läuft in Chrome, Edge oder Firefox ab 151 auf einem Desktop-Computer.",
    ),
    "pic_title": t(
        "The heating system talks on the two-wire eBUS; the openebus adapter listens and sends the data over WiFi to Home Assistant, InfluxDB and its web interface.",
        "Die Heizung spricht auf dem zweiadrigen eBUS; der openebus-Adapter hört mit und schickt die Daten per WLAN an Home Assistant, InfluxDB und seine Weboberfläche.",
    ),
    "what_title": t("What openebus does", "Was openebus kann"),
    "what_sub": t(
        "openebus is firmware for ESP32-based eBUS adapters, plus optional software for a computer in your network.",
        "openebus ist eine Firmware für eBUS-Adapter mit ESP32 – dazu gibt es optionale Software für einen Rechner im Netzwerk.",
    ),
    "listen_title": t("Listen", "Mithören"),
    "listen": t(
        "The adapter receives and checks every telegram on the bus and shows them live in its web interface, including bus errors with their raw bytes.",
        "Der Adapter empfängt und prüft jedes Telegramm auf dem Bus und zeigt sie live in seiner Weboberfläche – Busfehler samt Rohdaten inklusive.",
    ),
    "decode_title": t("Understand", "Verstehen"),
    "decode": t(
        "A library of device definitions turns the bytes into named values: outside temperature, flow temperature, operating mode, energy counters. Included: the standard eBUS messages and Wolf heat pumps, boilers, controllers and modules.",
        "Eine Bibliothek von Gerätedefinitionen macht aus den Bytes benannte Werte: Außentemperatur, Vorlauftemperatur, Betriebsart, Energiezähler. Enthalten sind die eBUS-Standardnachrichten sowie Wolf-Wärmepumpen, -Heizkessel, -Regler und -Module.",
    ),
    "integrate_title": t("Integrate", "Einbinden"),
    "integrate": t(
        "Send the values to Home Assistant over MQTT (with automatic discovery), store them in InfluxDB for Grafana, or use them through an HTTP and WebSocket API.",
        "Die Werte per MQTT an Home Assistant senden (mit automatischer Erkennung), in InfluxDB für Grafana speichern oder über eine HTTP- und WebSocket-API nutzen.",
    ),
    "safe_title": t("Safe by default", "Von Haus aus sicher"),
    "safe": t(
        "After installation the adapter only listens. Sending has to be switched on, and the adapter first checks on the live bus that its transmitter works. Firmware updates are signed and roll back if the new version fails.",
        "Nach der Installation hört der Adapter nur zu. Senden muss erst eingeschaltet werden, und der Adapter prüft vorher am laufenden Bus, ob sein Sender funktioniert. Firmware-Updates sind signiert und werden zurückgerollt, wenn die neue Version nicht läuft.",
    ),
    "ways_title": t("Two ways to use it", "Zwei Arten, es zu nutzen"),
    "ways_sub": t(
        "Start with the adapter alone; add the daemon if you want history or more control.",
        "Fang mit dem Adapter allein an; nimm den Daemon dazu, wenn du einen Verlauf oder mehr Kontrolle möchtest.",
    ),
    "way1_tag": t("no server needed", "ohne Server"),
    "way1_title": t("The adapter on its own", "Der Adapter allein"),
    "way1": t(
        "The adapter decodes the telegrams itself and publishes the values to your MQTT broker. Home Assistant finds them by itself.",
        "Der Adapter dekodiert die Telegramme selbst und veröffentlicht die Werte bei deinem MQTT-Broker. Home Assistant findet sie von allein.",
    ),
    "way1_list": li(
        t("Values page in the adapter's web interface", "Seite „Werte“ in der Weboberfläche des Adapters"),
        t("MQTT with Home Assistant discovery, optionally with TLS", "MQTT mit Home-Assistant-Discovery, optional mit TLS"),
        t("Everything set up in the browser", "Alles im Browser eingerichtet"),
    ),
    "way1_link": t("Guide: Home Assistant without a server", "Anleitung: Home Assistant ohne Server"),
    "way2_tag": t("Linux machine, always on", "Linux-Rechner, dauerhaft an"),
    "way2_title": t("With openebus-daemon", "Mit openebus-daemon"),
    "way2": t(
        "The daemon runs on a computer in your network (a server, a Raspberry Pi), connects to the adapter and adds what an adapter cannot do alone. It is built from source for now.",
        "Der Daemon läuft auf einem Rechner im Netzwerk (Server, Raspberry Pi), verbindet sich mit dem Adapter und ergänzt, was ein Adapter allein nicht kann. Er wird derzeit aus dem Quellcode gebaut.",
    ),
    "way2_list": li(
        t("History in InfluxDB, charts in Grafana", "Verlauf in InfluxDB, Diagramme in Grafana"),
        t("Polling of values the heating system does not send by itself", "Abfrage von Werten, die die Heizung nicht von selbst sendet"),
        t("Own device definitions, web UI and REST API", "Eigene Gerätedefinitionen, Web-UI und REST-API"),
    ),
    "way2_link": t("openebus-daemon documentation", "Dokumentation zu openebus-daemon"),
    "steps_title": t("Get started", "Loslegen"),
    "steps_sub": t(
        'Step by step, with every detail: <a href="docs/getting-started.html">Getting started</a>.',
        'Schritt für Schritt mit allen Details: <a href="docs/getting-started.html">Erste Schritte</a> (englisch).',
    ),
    "s1_title": t("Get an adapter", "Adapter besorgen"),
    "s1": t(
        "An eBUS Adapter Shield v5 (ESP32-C3) and a USB data cable.",
        "Einen eBUS Adapter Shield v5 (ESP32-C3) und ein USB-Datenkabel.",
    ),
    "s2_title": t("Install the firmware", "Firmware installieren"),
    "s2": t(
        'Right in the browser with the <a href="install/">installer</a>; nothing to install on your computer.',
        'Direkt im Browser mit dem <a href="install/">Installer</a>; auf dem Computer muss nichts installiert werden.',
    ),
    "s3_title": t("Join your WiFi", "Mit dem WLAN verbinden"),
    "s3": t(
        "The installer sets up the WiFi; or connect to the adapter's access point <code>openebus-…</code>. Then set a password.",
        "Der Installer richtet das WLAN ein – oder du verbindest dich mit dem Zugangspunkt <code>openebus-…</code> des Adapters. Danach ein Passwort setzen.",
    ),
    "s4_title": t("Connect to the bus", "An den Bus anschließen"),
    "s4": t(
        "Connect the adapter to the two eBUS wires. The Monitor page shows the telegrams within a second.",
        "Den Adapter an die beiden eBUS-Adern anschließen. Die Seite „Monitor“ zeigt die Telegramme innerhalb einer Sekunde.",
    ),
    "s5_title": t("Use the values", "Werte nutzen"),
    "s5": t(
        "Tell the adapter which devices are on the bus, then switch on MQTT or connect the daemon.",
        "Dem Adapter sagen, welche Geräte am Bus sind, dann MQTT einschalten oder den Daemon verbinden.",
    ),
    "hw_title": t("Hardware", "Hardware"),
    "hw_sub": t(
        "openebus runs on ESP32 adapters with eBUS hardware. Each board needs a board file in the firmware.",
        "openebus läuft auf ESP32-Adaptern mit eBUS-Hardware. Jedes Board braucht eine Board-Datei in der Firmware.",
    ),
    "hw_supported_title": t("Supported adapters", "Unterstützte Adapter"),
    "hw_supported": t(
        "openebus runs around the clock on a real installation (a Wolf heat pump with controller and mixer module) with:",
        "openebus läuft rund um die Uhr an einer echten Anlage (Wolf-Wärmepumpe mit Regler und Mischermodul) mit:",
    ),
    "hw_list": li(
        t("<b>eBUS Adapter Shield v5</b> (ESP32-C3): tested", "<b>eBUS Adapter Shield v5</b> (ESP32-C3): getestet"),
        t("eBUS Adapter C6 Shield, C6 Stick and C5 Shield: board files exist, untested (no hardware yet)",
          "eBUS Adapter C6 Shield, C6 Stick und C5 Shield: Board-Dateien vorhanden, ungetestet (noch keine Hardware)"),
    ),
    "hw_other": t(
        "If you have one of the untested boards, reports are very welcome on GitHub.",
        "Wer eines der ungetesteten Boards hat: Rückmeldungen auf GitHub sind sehr willkommen.",
    ),
    "hw_own_title": t("openebus' own adapters", "Eigene openebus-Adapter"),
    "hw_own": t(
        "Own open hardware is being designed: a <b>basic</b> adapter that is cheap to order and easy to solder, a <b>plus</b> adapter that takes no power from the bus, and both as a <b>Raspberry Pi Zero HAT</b>, with 3D-printable enclosures. Nothing of it has been built yet.",
        "Eigene offene Hardware ist in Arbeit: ein <b>basic</b>-Adapter, günstig zu bestellen und leicht zu löten, ein <b>plus</b>-Adapter, der keinen Strom vom Bus nimmt, und beide als <b>Raspberry-Pi-Zero-HAT</b>, mit 3D-druckbaren Gehäusen. Gebaut ist davon noch nichts.",
    ),
    # an attribute: one language
    "hw_img_alt": "Exploded view of the enclosure: mounting plate, base with Raspberry Pi Zero, standoffs, eBUS board and lid",
    "hw_img": t(
        'The enclosure for the Raspberry Pi Zero versions. <a href="enclosure/">Open the 3D view</a>: turn it, take it apart, switch boards.',
        'Das Gehäuse für die Raspberry-Pi-Zero-Versionen. <a href="enclosure/">3D-Ansicht öffnen</a>: drehen, zerlegen, Platinen wechseln.',
    ),
    "notes_title": t("Good to know", "Gut zu wissen"),
    "note_tx": t(
        "<b>Sending can change your heating system's settings.</b> Reading is harmless; writing registers changes settings. Sending is off until you switch it on; know what a command does before you send it.",
        "<b>Senden kann Einstellungen der Heizung ändern.</b> Lesen ist harmlos, das Schreiben von Registern ändert Einstellungen. Senden ist aus, bis du es einschaltest; sende nur Befehle, deren Wirkung du kennst.",
    ),
    "note_net": t(
        "<b>Use the adapter in your own network only and set a password.</b> The adapter has no HTTPS; logins use a challenge, so the password itself is never sent, but anyone who can read your network traffic can use a session.",
        "<b>Den Adapter nur im eigenen Netzwerk betreiben und ein Passwort setzen.</b> Der Adapter hat kein HTTPS; die Anmeldung läuft über eine Challenge, das Passwort selbst wird also nie übertragen, aber wer den Netzwerkverkehr mitlesen kann, kann eine Sitzung nutzen.",
    ),
    "note_upd": t(
        "<b>Updates come over WiFi.</b> From the web interface, or automatically from this site on the channel you choose (release, beta or dev). A failed update rolls back.",
        "<b>Updates kommen per WLAN.</b> Über die Weboberfläche oder automatisch von dieser Seite, auf dem gewählten Kanal (release, beta oder dev). Ein fehlgeschlagenes Update wird zurückgerollt.",
    ),
    "note_risk": t(
        "<b>Work on the heating system's wiring is at your own risk.</b> Follow the manufacturer's instructions. openebus is not affiliated with any manufacturer.",
        "<b>Arbeiten an der Verkabelung der Heizung erfolgen auf eigene Gefahr.</b> Beachte die Anleitung des Herstellers. openebus steht in keiner Verbindung zu einem Hersteller.",
    ),
    "docs_title": t("Documentation", "Dokumentation"),
    "docs_sub": t(
        'Everything in one book, with search: <a href="docs/">the openebus documentation</a>.',
        'Alles in einem Buch mit Suche: <a href="docs/">die openebus-Dokumentation</a> (englisch).',
    ),
    "d_start": t("Getting started", "Erste Schritte"),
    "d_start_t": t("From the box to values in Home Assistant", "Vom Auspacken bis zu Werten in Home Assistant"),
    "d_ha_t": t("Values over MQTT, straight from the adapter", "Werte per MQTT, direkt vom Adapter"),
    "d_adapter": t("The adapter", "Der Adapter"),
    "d_adapter_t": t("Web interface, LEDs, button, password, sending", "Weboberfläche, LEDs, Taster, Passwort, Senden"),
    "d_basics": t("eBUS basics", "eBUS-Grundlagen"),
    "d_basics_t": t("How the bus works and how to read a telegram", "Wie der Bus funktioniert und wie man ein Telegramm liest"),
    "d_daemon_t": t("InfluxDB, MQTT, polling, web UI", "InfluxDB, MQTT, Abfragen, Web-UI"),
    "d_faq": t("Questions and answers", "Fragen und Antworten"),
    "d_faq_t": t("Which hardware, which heating systems, is it safe?", "Welche Hardware, welche Heizungen, ist es sicher?"),
    "d_dl": t("Downloads", "Downloads"),
    "d_dl_t": t("Firmware files for flashing by hand", "Firmware-Dateien zum manuellen Flashen"),
    "d_upd": t("Updates", "Updates"),
    "d_upd_t": t("Channels, automatic updates, rollback", "Kanäle, automatische Updates, Rollback"),
}


if __name__ == "__main__":
    main()
