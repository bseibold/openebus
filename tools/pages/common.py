"""The parts all pages of the project's GitHub Pages site share (except the
mdBook documentation): look, header with the navigation, language switch and
footer. The pages are in English and German (t()); the language is chosen
from the browser and remembered (localStorage "openebus-lang").

Used by build_home.py, build_flasher.py and build_enclosure.py.
"""

import html


def t(en: str, de: str) -> str:
    """Both languages; the page shows one (data-ui on <html>)."""
    return f'<span lang="en">{en}</span><span lang="de">{de}</span>'


# (id, path from the site's root, text); GitHub is added by header()
NAV = [
    ("install", "install/", t("Install", "Installieren")),
    ("downloads", "downloads/", t("Downloads", "Downloads")),
    ("docs", "docs/", t("Documentation", "Dokumentation")),
    ("enclosure", "enclosure/", t("3D enclosure", "3D-Gehäuse")),
]

STYLE = """<style>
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
  .brand { font-size: 1.15rem; color: var(--text); text-decoration: none; }
  nav ul { list-style: none; display: flex; flex-wrap: wrap; gap: 4px; margin: 0; padding: 0; }
  nav a { display: block; padding: 6px 12px; border-radius: 6px; text-decoration: none;
    color: var(--text); font-weight: 600; }
  nav a:hover { background: var(--surface-2); }
  nav a[aria-current="page"] { background: var(--surface-2); color: var(--accent); }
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
  td[data-channel] button { white-space: nowrap; }
  td.muted[data-channel] { white-space: nowrap; }
  .ver { font-size: 0.8rem; margin-top: 3px; overflow-wrap: anywhere; }
  .banner { padding: 8px 12px; border-radius: 8px; background: var(--warn-bg); color: var(--warn);
    font-weight: 500; }
  .banner[hidden] { display: none; }
  table { border-collapse: collapse; width: 100%; }
  th, td { text-align: left; padding: 10px 8px; border-top: 1px solid var(--border); vertical-align: middle; }
  thead th { border-top: 0; padding-top: 0; font-size: 0.85rem; color: var(--text-muted); }
  tbody th { font-weight: 600; }
  ol { margin: 0; padding-left: 1.3rem; display: grid; gap: 6px; }
  footer { max-width: 1100px; margin: 0 auto; padding: 8px 16px 28px; font-size: 0.85rem; display: grid; gap: 4px; }
  @media (max-width: 560px) {
    table, tbody, tr, th, td { display: block; }
    thead { display: none; }
    tr { border-top: 1px solid var(--border); padding: 8px 0; }
    th, td { border: 0; padding: 4px 0; }
    td[data-channel] { display: flex; align-items: center; flex-wrap: wrap; gap: 4px 10px; }
    td[data-channel]::before { content: attr(data-channel); min-width: 4.5rem; font-size: 0.85rem;
      font-weight: 600; color: var(--text-muted); }
  }
</style>"""


def header(active: str, root: str, repository: str) -> str:
    """The header of a page: root is the way from the page to the site's
    root ("" or "../"); active the NAV id of the page ("" on the homepage)."""
    items = "".join(
        f'<li><a href="{root}{path}"{" aria-current=\"page\"" if key == active else ""}>{text}</a></li>'
        for key, path, text in NAV
    )
    items += f'<li><a href="https://github.com/{html.escape(repository)}">GitHub</a></li>'
    return f"""<header class="top">
  <div class="inner">
    <a class="brand" href="{root or './'}">open<strong>ebus</strong></a>
    <nav aria-label="Site">
      <ul>{items}</ul>
    </nav>
    <button type="button" class="language" id="language" aria-label="Language / Sprache"></button>
  </div>
</header>"""


def footer(root: str, repository: str, extra: str = "") -> str:
    """The footer: licence, the links for developers (source and the Rust
    API documentation) and what the page itself needs to say (extra)."""
    repo = html.escape(repository)
    dev = t(
        f'For developers: <a href="https://github.com/{repo}">source code on GitHub</a> · '
        f'<a href="{root}rust/">Rust API documentation</a>',
        f'Für Entwickler: <a href="https://github.com/{repo}">Quellcode auf GitHub</a> · '
        f'<a href="{root}rust/">Rust-API-Dokumentation</a>',
    )
    lic = t(
        "openebus is free software under the GNU GPL version 3. It is not affiliated with any heating system manufacturer.",
        "openebus ist freie Software unter der GNU GPL Version 3 und steht in keiner Verbindung zu einem Heizungshersteller.",
    )
    extra = f"<p>{extra}</p>" if extra else ""
    return f'<footer class="muted"><p>{dev}</p><p>{lic}</p>{extra}</footer>'


# the language switch (the first language: saved, else the browser's)
SCRIPT = """<script>
  (() => {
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
  })();
</script>"""
