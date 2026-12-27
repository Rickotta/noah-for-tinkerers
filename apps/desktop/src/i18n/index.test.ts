// @vitest-environment jsdom
import printerSource from "../../src-tauri/playbooks/windows-printer-repair.md?raw";
import updateSource from "../../src-tauri/playbooks/windows-update-troubleshooting.md?raw";
import printerItalian from "./playbooks/it/windows-printer-repair.md?raw";
import updateItalian from "./playbooks/it/windows-update-troubleshooting.md?raw";
import en from "./en.json";
import itMessages from "./it.json";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

function setNavigatorLanguage(value: string) {
  Object.defineProperty(window.navigator, "language", {
    configurable: true,
    value,
  });
}

function setNavigatorPlatform(value: string) {
  Object.defineProperty(window.navigator, "platform", {
    configurable: true,
    value,
  });
}

async function loadI18n() {
  vi.resetModules();
  return import("./index");
}

describe("i18n locale resolution", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("starts in Italian without a saved preference and keeps a saved English choice", async () => {
    setNavigatorLanguage("en-US");
    let i18n = await loadI18n();
    expect(i18n.currentLocale()).toBe("it");
    expect(i18n.t("chat.stepOf", { step: 1, total: 3 })).toBe("Passaggio 1 di 3");
    localStorage.setItem("noah-locale", "en");
    i18n = await loadI18n();
    expect(i18n.currentLocale()).toBe("en");
  });

  it("uses Spanish when OS language is Spanish and preference is auto", async () => {
    localStorage.setItem("noah-locale", "auto");
    setNavigatorLanguage("es-ES");
    const i18n = await loadI18n();

    expect(i18n.currentLocale()).toBe("es");
    expect(i18n.t("settings.title")).toBe("Configuración");
  });

  it("respects stored Spanish preference", async () => {
    setNavigatorLanguage("en-US");
    localStorage.setItem("noah-locale", "es");
    const i18n = await loadI18n();

    expect(i18n.currentLocale()).toBe("es");
  });

  it("falls back to English when a Spanish key is not defined", async () => {
    localStorage.setItem("noah-locale", "auto");
    setNavigatorLanguage("es-MX");
    const i18n = await loadI18n();

    // Pick a key that's English-only — `chat.learnPlaceholder` is not in
    // es.json today, so the fallback path is exercised. Update this
    // assertion if/when the key gets translated.
    expect(i18n.t("chat.learnPlaceholder")).toBe(
      "Paste a link to a guide, or type what you'd like me to know...",
    );
  });

  it("exposes Spanish as a selectable language option", async () => {
    const i18n = await loadI18n();

    expect(i18n.LOCALE_OPTIONS.map((opt) => opt.value)).toEqual([
      "auto",
      "it",
      "en",
      "es",
      "zh",
    ]);
  });
});

describe("i18n platform token substitution", () => {
  beforeEach(() => {
    // Tests in the prior describe block leave navigator.language as
    // "es-MX" or similar; force English here so we're testing the
    // {device} substitution against known en.json strings rather than
    // whatever locale happens to load.
    localStorage.clear();
    localStorage.setItem("noah-locale", "en");
    setNavigatorLanguage("en-US");
  });

  afterEach(() => {
    // Restore the test-setup default so other test files aren't surprised.
    setNavigatorPlatform("MacIntel");
  });

  it("substitutes {device} as 'Mac' on macOS", async () => {
    setNavigatorPlatform("MacIntel");
    const i18n = await loadI18n();
    expect(i18n.t("onboarding.greeting")).toBe(
      "Hi, I'm Noah. What's going on with your Mac?",
    );
    expect(i18n.t("onboarding.tile.slow.title")).toBe("My Mac feels slow");
  });

  it("substitutes {device} as 'PC' and {osName} as 'Windows' on Windows", async () => {
    setNavigatorPlatform("Win32");
    const i18n = await loadI18n();
    expect(i18n.t("onboarding.greeting")).toBe(
      "Hi, I'm Noah. What's going on with your PC?",
    );
    expect(i18n.t("onboarding.tile.slow.title")).toBe("My PC feels slow");
    // storage.hint is the one tile that uses {osName} — verifies the
    // OS-named substitution still works on Windows.
    expect(i18n.t("onboarding.tile.storage.hint")).toBe(
      "e.g. Windows says my disk is almost full and I don't know what to delete",
    );
  });
});


it("has a complete Italian UI catalog with the same interpolation variables", () => {
  function check(english: unknown, italian: unknown, key: string) {
    if (typeof english === "string") {
      expect(typeof italian, key).toBe("string");
      const tokens = (text: string) => [...text.matchAll(/\{(\w+)\}/g)]
        .map((match) => match[1]).filter((token) => token !== "s").sort();
      expect(tokens(italian as string), key).toEqual(tokens(english));
      expect((italian as string).trim(), key).not.toBe("");
    } else if (Array.isArray(english)) {
      expect(italian, key).toHaveLength(english.length);
      english.forEach((value, index) => check(value, (italian as unknown[])[index], `${key}[${index}]`));
    } else {
      const expected = english as Record<string, unknown>;
      const actual = italian as Record<string, unknown>;
      expect(Object.keys(actual).sort(), key).toEqual(Object.keys(expected).sort());
      Object.keys(expected).forEach((name) => check(expected[name], actual[name], `${key}.${name}`));
    }
  }
  check(en, itMessages, "locale");
});


it.each([[printerSource, printerItalian], [updateSource, updateItalian]])(
  "preserves Windows procedure commands and identifiers in the Italian rendering",
  (source, localized) => {
    const literals = (markdown: string) => [...markdown.matchAll(/```[\s\S]*?```|`[^`\n]+`/g)]
      .map((match) => match[0]);
    expect(literals(localized)).toEqual(literals(source));
  },
);
