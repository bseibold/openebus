/** Translations of the interface, pure part (tested). The reactive part is i18n.svelte.ts. */

export const LANGUAGES = ["en", "de"] as const;
export type Language = (typeof LANGUAGES)[number];

/** Name of each language in itself, for the language switch. */
export const LANGUAGE_NAMES: Record<Language, string> = { en: "English", de: "Deutsch" };

const en = {
  "app.skip": "Skip to content",
  "app.language": "Language",
  "app.unreachable": "Cannot reach the daemon: {error}",
  "app.unknown_page": "Unknown page, showing the overview.",
  "nav.main": "Main",
  "route.overview": "Overview",
  "route.monitor": "Bus monitor",
  "route.send": "Send",
  "route.system": "System",
  "status.adapter": "Adapter: {state}",
  "status.connected": "connected",
  "status.disconnected": "disconnected",
  "status.no_signal": "no bus signal",
  "status.stream": "Stream: {state}",
  "stream.connecting": "connecting",
  "stream.open": "open",
  "stream.closed": "closed",

  "overview.no_values": "No values yet.",
  "overview.other": "Other",
  "overview.cop": "COP while heating",
  "overview.computed": "computed",
  "overview.technical_name": "Name: {name}",

  "monitor.filter": "Filter",
  "monitor.address": "Address",
  "monitor.command": "Command",
  "monitor.device_value": "Device / value",
  "monitor.decoded": "Decoded",
  "monitor.all": "all",
  "monitor.only_decoded": "decoded",
  "monitor.not_decoded": "not decoded",
  "monitor.unanswered": "no answer",
  "monitor.rejected": "rejected",
  "monitor.pause": "Pause",
  "monitor.resume": "Resume",
  "monitor.shown": "Newest first; {shown} shown of the last {total} telegrams.",
  "monitor.time": "Time",
  "monitor.from_to": "From → to",
  "monitor.cmd": "Cmd",
  "monitor.data_response": "Data / response",

  "send.intro_1": "Telegrams are sent from the daemon's own master address while it keeps collecting. Writing commands can change settings of the heating system; read commands (e.g.",
  "send.intro_2": "identification,",
  "send.intro_3": "register reads) are harmless.",
  "send.not_allowed": "{user} may not send.",
  "send.login_needed": "Sending needs a login; the browser asks for it on the first send.",
  "send.telegram": "Telegram",
  "send.destination": "Destination",
  "send.data": "Data (hex)",
  "send.send": "Send",
  "send.sending": "Sending…",
  "send.results": "Results",
  "send.response": "response {data}",
  "send.empty": "(empty)",
  "send.sent": "sent",
  "send.login_required": "login required (the browser asks for user and password)",

  "system.adapter": "Adapter",
  "system.connection": "Connection",
  "system.connection_for": "{state} for {age}",
  "system.bus_signal": "Bus signal",
  "system.present": "present",
  "system.none": "none",
  "system.since_start": "Since start",
  "system.started": "Started",
  "system.ago": "{age} ago",
  "system.telegrams": "Telegrams",
  "system.decoded": "Decoded",
  "system.unanswered": "Unanswered",
  "system.unanswered_hint": "Complete telegrams nobody acknowledged, usually because no device has the destination address",
  "system.rejected": "Rejected",
  "system.rejected_hint": "Complete telegrams the receiver answered with NAK (not accepted), e.g. a write it does not support",
  "system.bus_errors": "Bus errors",
  "system.last_error": "Last error",
  "system.plugins": "Plugins",
  "system.no_plugins": "No plugins configured.",
  "system.events": "{count} events",
  "system.dropped": "{count} dropped",
  "system.plugin_error": "last error: {error}",
  "system.access": "Access",
  "system.user": "User",
  "system.anonymous": "anonymous",
  "system.permissions": "Permissions",
  "system.event_stream": "Event stream",
  "system.api": "API description:",
  "plugin.starting": "starting",
  "plugin.running": "running",
  "plugin.stopped": "stopped",
  "plugin.failed": "failed",

  "age.s": "{n} s",
  "age.min": "{n} min",
  "age.h": "{n} h",
  "age.d": "{n} d",
};

export type MessageKey = keyof typeof en;

const de: Record<MessageKey, string> = {
  "app.skip": "Zum Inhalt springen",
  "app.language": "Sprache",
  "app.unreachable": "Daemon nicht erreichbar: {error}",
  "app.unknown_page": "Unbekannte Seite, die Übersicht wird angezeigt.",
  "nav.main": "Hauptmenü",
  "route.overview": "Übersicht",
  "route.monitor": "Busmonitor",
  "route.send": "Senden",
  "route.system": "System",
  "status.adapter": "Adapter: {state}",
  "status.connected": "verbunden",
  "status.disconnected": "getrennt",
  "status.no_signal": "kein Bussignal",
  "status.stream": "Datenstrom: {state}",
  "stream.connecting": "verbindet",
  "stream.open": "offen",
  "stream.closed": "geschlossen",

  "overview.no_values": "Noch keine Werte.",
  "overview.other": "Sonstiges",
  "overview.cop": "COP beim Heizen",
  "overview.computed": "berechnet",
  "overview.technical_name": "Name: {name}",

  "monitor.filter": "Filter",
  "monitor.address": "Adresse",
  "monitor.command": "Befehl",
  "monitor.device_value": "Gerät / Wert",
  "monitor.decoded": "Dekodiert",
  "monitor.all": "alle",
  "monitor.only_decoded": "dekodiert",
  "monitor.not_decoded": "nicht dekodiert",
  "monitor.unanswered": "keine Antwort",
  "monitor.rejected": "abgelehnt",
  "monitor.pause": "Anhalten",
  "monitor.resume": "Fortsetzen",
  "monitor.shown": "Neueste zuerst; {shown} von den letzten {total} Telegrammen angezeigt.",
  "monitor.time": "Zeit",
  "monitor.from_to": "Von → an",
  "monitor.cmd": "Befehl",
  "monitor.data_response": "Daten / Antwort",

  "send.intro_1": "Telegramme werden von der eigenen Master-Adresse des Daemons gesendet, während er weiter mitschreibt. Schreibende Befehle können Einstellungen der Heizung ändern; lesende Befehle (z. B.",
  "send.intro_2": "Identifikation,",
  "send.intro_3": "Register lesen) sind harmlos.",
  "send.not_allowed": "{user} darf nicht senden.",
  "send.login_needed": "Senden erfordert eine Anmeldung; der Browser fragt beim ersten Senden danach.",
  "send.telegram": "Telegramm",
  "send.destination": "Ziel",
  "send.data": "Daten (hex)",
  "send.send": "Senden",
  "send.sending": "Sendet…",
  "send.results": "Ergebnisse",
  "send.response": "Antwort {data}",
  "send.empty": "(leer)",
  "send.sent": "gesendet",
  "send.login_required": "Anmeldung nötig (der Browser fragt nach Benutzer und Passwort)",

  "system.adapter": "Adapter",
  "system.connection": "Verbindung",
  "system.connection_for": "{state} seit {age}",
  "system.bus_signal": "Bussignal",
  "system.present": "vorhanden",
  "system.none": "keins",
  "system.since_start": "Seit dem Start",
  "system.started": "Gestartet",
  "system.ago": "vor {age}",
  "system.telegrams": "Telegramme",
  "system.decoded": "Dekodiert",
  "system.unanswered": "Unbeantwortet",
  "system.unanswered_hint": "Vollständige Telegramme, die niemand bestätigt hat, meist weil kein Gerät die Zieladresse hat",
  "system.rejected": "Abgelehnt",
  "system.rejected_hint": "Vollständige Telegramme, die der Empfänger mit NAK beantwortet hat (nicht angenommen), z. B. ein Schreibzugriff, den er nicht unterstützt",
  "system.bus_errors": "Busfehler",
  "system.last_error": "Letzter Fehler",
  "system.plugins": "Plugins",
  "system.no_plugins": "Keine Plugins konfiguriert.",
  "system.events": "{count} Ereignisse",
  "system.dropped": "{count} verworfen",
  "system.plugin_error": "letzter Fehler: {error}",
  "system.access": "Zugriff",
  "system.user": "Benutzer",
  "system.anonymous": "anonym",
  "system.permissions": "Rechte",
  "system.event_stream": "Datenstrom",
  "system.api": "API-Beschreibung:",
  "plugin.starting": "startet",
  "plugin.running": "läuft",
  "plugin.stopped": "gestoppt",
  "plugin.failed": "fehlgeschlagen",

  "age.s": "{n} s",
  "age.min": "{n} min",
  "age.h": "{n} h",
  "age.d": "{n} T",
};

export const MESSAGES: Record<Language, Record<MessageKey, string>> = { en, de };

export type Params = Record<string, string | number>;

/** The message `key` in `lang`, with `{name}` replaced from `params`. */
export function translate(lang: Language, key: MessageKey, params: Params = {}): string {
  const text = MESSAGES[lang][key] ?? MESSAGES.en[key] ?? key;
  return text.replace(/\{(\w+)\}/g, (all, name: string) => (name in params ? String(params[name]) : all));
}

/** A text of the definitions in `lang`; English, then any, as fallback. */
export function pick(texts: Record<string, string> | null | undefined, lang: Language): string | null {
  if (!texts) return null;
  return texts[lang] ?? texts.en ?? Object.values(texts)[0] ?? null;
}

export function isLanguage(s: unknown): s is Language {
  return typeof s === "string" && (LANGUAGES as readonly string[]).includes(s);
}

/** The stored choice, else the first preferred browser language we have, else English. */
export function detectLanguage(stored: string | null, preferred: readonly string[]): Language {
  if (isLanguage(stored)) return stored;
  for (const p of preferred) {
    const base = p.toLowerCase().split("-")[0];
    if (isLanguage(base)) return base;
  }
  return "en";
}
