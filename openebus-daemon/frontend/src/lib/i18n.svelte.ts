/** The chosen interface language, reactive; remembered in the browser. */
import { detectLanguage, translate, type Language, type MessageKey, type Params } from "./i18n";

const STORAGE_KEY = "openebus-daemon.language";

function stored(): string | null {
  try {
    return localStorage.getItem(STORAGE_KEY);
  } catch {
    return null;
  }
}

class I18n {
  lang = $state<Language>(detectLanguage(stored(), typeof navigator === "undefined" ? [] : navigator.languages));

  constructor() {
    this.apply();
  }

  set(lang: Language) {
    this.lang = lang;
    this.apply();
    try {
      localStorage.setItem(STORAGE_KEY, lang);
    } catch {
      // storage unavailable: the choice holds until reload
    }
  }

  private apply() {
    if (typeof document !== "undefined") document.documentElement.lang = this.lang;
  }
}

export const i18n = new I18n();

/** The message `key` in the current language. */
export function t(key: MessageKey, params?: Params): string {
  return translate(i18n.lang, key, params);
}
