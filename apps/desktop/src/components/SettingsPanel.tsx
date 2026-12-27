import { useState, useEffect, useCallback } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { useTheme, type ThemePreference } from "../hooks/useTheme";
import * as commands from "../lib/tauri-commands";
import { ProviderSelect } from "./ProviderSelect";
import { LOCALE_OPTIONS, useLocale, type LocalePreference } from "../i18n";

/**
 * BYOK Settings — single stacked column at 760px:
 *   1. AI provider and API key (BYOK).
 *   2. Appearance — segmented control with a sliding aurora thumb.
 *   3. Privacy — anonymous usage statistics opt-out.
 *   4. Help & feedback — quiet action rows.
 *
 * Aurora is reserved strictly for the commit moment.
 */
export function SettingsPanel({ portable = false }: { portable?: boolean }) {
  const [version, setVersion] = useState("");
  const [commit, setCommit] = useState<string | null>(null);

  useEffect(() => {
    commands.getAppVersion().then(setVersion).catch(() => {});
    commands.getBuildCommit().then(setCommit).catch(() => {});
  }, []);

  const { preference: themePref, setTheme } = useTheme();
  const { t, preference: language, setLocale } = useLocale();

  const handleReportProblem = useCallback(async () => {
    const subject = encodeURIComponent("Noah feedback");
    const body = encodeURIComponent(
      `\n\n\n---\nNoah v${version || "?"} — please describe the issue above this line.`,
    );
    await openUrl(`mailto:support@onnoah.app?subject=${subject}&body=${body}`);
  }, [version]);

  const handleOpenHelp = useCallback(async () => {
    await openUrl("https://help.onnoah.app");
  }, []);

  return (
    <div className="flex-1 min-h-0 overflow-y-auto bg-bg-primary">
      <div className="mx-auto w-full max-w-[760px] px-6 py-10 pb-16">
        {/* Page header */}
        <header className="mb-7">
          <SectionEyebrow>{t("settings.eyebrow")}</SectionEyebrow>
          <h1 className="text-display font-bold tracking-[-0.028em] text-text-primary mt-2 mb-1">
            {t("settings.title")}
          </h1>
          <p className="text-caption text-text-secondary leading-[1.55]">
            {t("settings.subtitle")}
          </p>
        </header>

        <div className="space-y-[18px]">
          {/* ── API key card ─────────────────────────────────────── */}
          <ApiKeySection t={t} portable={portable} />

          {/* ── Appearance card ──────────────────────────────────── */}
          <SettingsCard>
            <div className="px-[22px] py-5">
              <div className="flex items-center justify-between mb-3">
                <SectionEyebrow>{t("settings.appearance")}</SectionEyebrow>
                <span className="text-micro text-text-muted whitespace-nowrap">
                  {themePref === "system"
                    ? t("settings.followsOSShort")
                    : themePref === "light"
                      ? t("settings.alwaysLightShort")
                      : t("settings.alwaysDarkShort")}
                </span>
              </div>
              <AppearanceToggle value={themePref} onChange={setTheme} t={t} />
            </div>
          </SettingsCard>

          <SettingsCard>
            <div className="px-[22px] py-5">
              <label className="block text-caption text-text-muted">
                {t("settings.language")}
                <select
                  className="block w-full mt-1 px-4 py-2 rounded-input bg-bg-input border border-border-primary text-text-primary"
                  value={language}
                  onChange={(event) => setLocale(event.target.value as LocalePreference)}
                >
                  {LOCALE_OPTIONS.map((option) => (
                    <option key={option.value} value={option.value}>{t(option.labelKey)}</option>
                  ))}
                </select>
              </label>
            </div>
          </SettingsCard>

          {/* ── Privacy card ─────────────────────────────────────── */}
          {!portable && <PrivacySection t={t} />}

          {/* ── Help & feedback card ─────────────────────────────── */}
          <SettingsCard>
            <div className="px-[14px] pt-[18px] pb-3">
              <div className="px-2 pb-2">
                <SectionEyebrow>{t("settings.helpFeedback")}</SectionEyebrow>
              </div>
              <ActionLink
                onClick={handleReportProblem}
                icon={<MailIcon />}
                label={t("settings.contactSupport")}
              />
              <ActionLink
                onClick={handleOpenHelp}
                icon={<HelpIcon />}
                label={t("settings.helpAndFaq")}
              />
            </div>
          </SettingsCard>

          {/* ── About / Update ───────────────────────────────────── */}
          <AboutCard version={version} commit={commit} t={t} />
        </div>
      </div>
    </div>
  );
}

// ── API key (BYOK) card ──────────────────────────────────────────────
//
// TODO(byok-ux): let users set the API key from Settings with good
// ergonomics, not by hand-editing api_key.txt. This is the minimal
// in-app entry point — paste a key, save, done.
function ApiKeySection({ t, portable }: { t: Tt; portable: boolean }) {
  const [hasKey, setHasKey] = useState<boolean | null>(null);
  const [provider, setProvider] = useState<commands.LlmProvider | null>(null);
  const [model, setModel] = useState<commands.LlmModelOptions | null>(null);
  const [value, setValue] = useState("");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);

  useEffect(() => {
    commands.getLlmProvider()
      .then(setProvider)
      .catch(() => setError(t("settings.providerLoadError")));
    commands.hasApiKey().then(setHasKey).catch(() => setHasKey(false));
  }, [t]);

  useEffect(() => {
    if (!provider) return;
    let active = true;
    commands.getLlmModel(provider)
      .then((preferences) => { if (active) setModel(preferences); })
      .catch(() => { if (active) setError(t("settings.modelLoadError")); });
    return () => { active = false; };
  }, [provider, t]);

  async function changeModel(preferences: commands.LlmModelPreferences) {
    if (!provider || saving) return;
    setSaving(true);
    setError(null);
    try {
      await commands.setLlmModel(provider, preferences);
      setModel((previous) => previous ? { ...previous, ...preferences } : previous);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  }

  function selectModel(id: string) {
    if (!model) return;
    const candidate = model.options.find((option) => option.id === (id || model.default_model));
    void changeModel({ model: id || null, reasoning: Boolean(candidate?.reasoning && model.reasoning) });
  }

  async function changeProvider(next: commands.LlmProvider) {
    setSaving(true);
    setError(null);
    setValue("");
    setSaved(false);
    try {
      const configured = await commands.setLlmProvider(next);
      setModel(null);
      setProvider(next);
      setHasKey(configured);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  }

  const handleSave = useCallback(async () => {
    if (!provider || (!portable && provider !== "anthropic") || saving) return;
    setError(null);
    setSaved(false);
    const trimmed = value.trim();
    if (!trimmed) {
      setError(t("settings.apiKeyEmpty"));
      return;
    }
    if (provider === "anthropic" && !trimmed.startsWith("sk-ant-")) {
      setError(t("settings.apiKeyInvalid"));
      return;
    }
    setSaving(true);
    try {
      await commands.setApiKey(trimmed);
      setHasKey(true);
      setValue("");
      setSaved(true);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  }, [provider, saving, value, t, portable]);

  return (
    <SettingsCard>
      <div className="px-[22px] py-5">
        <div className="flex items-center justify-between mb-3">
          <SectionEyebrow>{t("settings.apiKey")}</SectionEyebrow>
          <span className="text-micro text-text-muted whitespace-nowrap">
            {hasKey
              ? t("settings.apiKeySet")
              : t("settings.apiKeyNotSet")}
          </span>
        </div>
        <ProviderSelect provider={provider} disabled={saving} onChange={changeProvider} />
        {provider && model && (
          <>
            <label className="block mb-3 text-caption text-text-muted">
              {t("settings.model")}
              <select
                className="block w-full mt-1 px-4 py-2 rounded-input bg-bg-input border border-border-primary text-text-primary"
                value={model.model ?? ""}
                disabled={saving}
                onChange={(event) => selectModel(event.target.value)}
              >
                <option value="">{t("settings.defaultModel")} ({model.default_model})</option>
                {model.options.map((option) => <option key={option.id} value={option.id}>{option.label}</option>)}
              </select>
            </label>
            <p className="mb-3 text-caption text-text-muted">
              {t("settings.activeModel", { model: model.model ?? model.default_model })}
            </p>
            {model.options.some((option) => option.id === (model.model ?? model.default_model) && option.reasoning) && (
              <label className="flex items-center gap-2 mb-3 text-caption text-text-muted">
                <input
                  type="checkbox"
                  checked={model.reasoning}
                  disabled={saving}
                  onChange={(event) => void changeModel({ model: model.model, reasoning: event.target.checked })}
                />
                {t("settings.providerReasoning")}
              </label>
            )}
          </>
        )}
        {!portable && provider === "mistral" && (
          <p className="text-caption text-text-muted leading-relaxed">{t("settings.mistralKeyDesc")}</p>
        )}
        {!portable && provider === "deepseek" && (
          <p className="text-caption text-text-muted leading-relaxed">{t("settings.deepSeekKeyDesc")}</p>
        )}
        {!portable && provider === "openai" && (
          <p className="text-caption text-text-muted leading-relaxed">{t("settings.openAiKeyDesc")}</p>
        )}
        {(provider === "anthropic" || portable) && (
          <>
            <p className="text-caption text-text-muted leading-relaxed mb-3">
              {t(portable ? "portable.keyDescription" : "settings.apiKeyDesc")}
            </p>
            <input
              type="password"
              autoComplete="off"
              value={value}
              onChange={(e) => {
                setValue(e.target.value);
                setSaved(false);
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter") handleSave();
              }}
              placeholder={t(portable ? "portable.keyPlaceholder" : "settings.apiKeyPlaceholder")}
              className="w-full px-4 py-2.5 rounded-xl bg-bg-input border border-border-primary text-sm text-text-primary placeholder-text-muted outline-none focus:border-border-focus transition-colors"
            />
            {saved && (
              <p className="text-xs text-accent-green mt-2">
                {t("settings.apiKeySaved")}
              </p>
            )}
            <button
              onClick={handleSave}
              disabled={saving}
              className="btn-commit mt-3 px-3.5 py-2 rounded-input text-caption font-semibold cursor-pointer disabled:opacity-50"
            >
              {saving ? t("settings.apiKeySaving") : t(portable ? "portable.keyUse" : "settings.apiKeySave")}
            </button>
          </>
        )}
        {error && <p className="text-xs text-accent-red mt-2">{error}</p>}
      </div>
    </SettingsCard>
  );
}

// ── Privacy card — anonymous usage statistics opt-out (default ON) ────
function PrivacySection({ t }: { t: Tt }) {
  const [enabled, setEnabled] = useState<boolean | null>(null);

  useEffect(() => {
    commands.getByokTelemetryEnabled().then(setEnabled).catch(() => setEnabled(true));
  }, []);

  const toggle = useCallback(async () => {
    const next = !(enabled ?? true);
    setEnabled(next);
    try {
      await commands.setByokTelemetryEnabled(next);
    } catch {
      // Revert on failure so the toggle reflects persisted state.
      setEnabled(!next);
    }
  }, [enabled]);

  const on = enabled ?? true;

  return (
    <SettingsCard>
      <div className="px-[22px] py-5">
        <div className="flex items-center justify-between gap-4">
          <div className="min-w-0">
            <SectionEyebrow>{t("settings.privacy")}</SectionEyebrow>
            <p className="text-caption font-medium text-text-primary mt-2">
              {t("settings.shareUsage")}
            </p>
            <p className="text-caption text-text-muted leading-relaxed mt-1">
              {t("settings.shareUsageDesc")}
            </p>
          </div>
          <button
            role="switch"
            aria-checked={on}
            aria-label={t("settings.shareUsage")}
            onClick={toggle}
            className="relative inline-flex h-6 w-11 flex-shrink-0 items-center rounded-full transition-colors cursor-pointer"
            style={{
              background: on
                ? "var(--color-accent-indigo)"
                : "var(--color-bg-tertiary)",
            }}
          >
            <span
              className="inline-block h-5 w-5 rounded-full bg-white shadow transition-transform"
              style={{ transform: on ? "translateX(22px)" : "translateX(2px)" }}
            />
          </button>
        </div>
      </div>
    </SettingsCard>
  );
}

function AboutCard({ version, commit, t }: { version: string; commit: string | null; t: Tt }) {
  return (
    <SettingsCard>
      <div className="px-[22px] py-5">
        <SectionEyebrow>{t("settings.about")}</SectionEyebrow>
        <div className="mt-3 flex items-center gap-3.5">
          <NoahMark size={28} />
          <div>
            <div className="text-body font-semibold text-text-primary">Noah</div>
            <div className="text-caption text-text-muted mt-0.5">
              {t("settings.versionLine", { version: version || "…" })}
            </div>
            {commit && (
              <div className="text-caption text-text-muted mt-0.5 break-all">
                {t("settings.buildCommit", { commit })}
              </div>
            )}
          </div>
        </div>
      </div>
    </SettingsCard>
  );
}

// ── Card primitive ────────────────────────────────────────────────────
function SettingsCard({ children }: { children: React.ReactNode }) {
  return (
    <section
      className="rounded-2xl bg-bg-secondary overflow-hidden"
      style={{
        border: "1px solid var(--color-surface-card-border)",
        boxShadow: "var(--shadow-card)",
      }}
    >
      {children}
    </section>
  );
}

// ── Section eyebrow with aurora hairline ─────────────────────────────
function SectionEyebrow({ children }: { children: React.ReactNode }) {
  return (
    <span className="inline-flex items-center gap-[7px] text-micro font-bold uppercase tracking-[0.14em] text-text-muted whitespace-nowrap">
      <span
        className="block w-3 h-[2px] rounded-[1px]"
        style={{ background: "var(--aurora)" }}
      />
      {children}
    </span>
  );
}

// ── Appearance segmented control with sliding aurora thumb ───────────
type Tt = (key: string, vars?: Record<string, string | number>) => string;
function AppearanceToggle({
  value,
  onChange,
  t,
}: {
  value: ThemePreference;
  onChange: (v: ThemePreference) => void;
  t: Tt;
}) {
  const opts: { id: ThemePreference; label: string; icon: React.ReactNode }[] = [
    { id: "system", label: t("settings.system"), icon: <SystemIcon /> },
    { id: "light", label: t("settings.light"), icon: <SunIcon /> },
    { id: "dark", label: t("settings.dark"), icon: <MoonIcon /> },
  ];
  const idx = Math.max(
    0,
    opts.findIndex((o) => o.id === value),
  );
  return (
    <div
      className="relative grid grid-cols-3 p-1 rounded-xl bg-bg-primary"
      style={{ border: "1px solid var(--color-surface-card-border)" }}
    >
      {/* sliding thumb — easing matches Apple's "sub-100ms feel" curve */}
      <div
        className="absolute top-1 bottom-1 rounded-input pointer-events-none"
        style={{
          left: `calc(${(idx / 3) * 100}% + 4px)`,
          width: `calc(${100 / 3}% - 8px)`,
          background: "var(--color-bg-secondary)",
          border: "1px solid rgba(120, 120, 128, 0.35)",
          boxShadow:
            "0 1px 2px rgba(15,23,41,0.06), 0 0 0 3px rgba(120, 120, 128, 0.08)",
          transition: "left 220ms cubic-bezier(0.32, 0.72, 0, 1)",
        }}
      />
      {opts.map((o) => {
        const active = o.id === value;
        return (
          <button
            key={o.id}
            onClick={() => onChange(o.id)}
            className={`relative inline-flex items-center justify-center gap-[7px] py-2 px-1.5 rounded-input text-caption cursor-pointer transition-colors ${
              active
                ? "font-semibold"
                : "font-medium text-text-muted hover:text-text-secondary"
            }`}
            style={
              active
                ? { color: "var(--color-accent-indigo)" }
                : undefined
            }
          >
            {o.icon}
            {o.label}
          </button>
        );
      })}
    </div>
  );
}

// ── Quiet action row — icon-in-aurora-square + label + chevron ───────
function ActionLink({
  icon,
  label,
  onClick,
}: {
  icon: React.ReactNode;
  label: string;
  onClick: () => void;
}) {
  return (
    <button
      onClick={onClick}
      className="flex items-center gap-3 w-full px-3.5 py-3 rounded-input text-left cursor-pointer transition-colors hover:bg-bg-primary group"
    >
      <span
        className="inline-flex items-center justify-center w-7 h-7 rounded-lg flex-shrink-0"
        style={{
          background: "var(--color-accent-blue-soft)",
          color: "var(--color-accent-indigo)",
        }}
      >
        {icon}
      </span>
      <span className="flex-1 text-caption font-medium text-text-primary tracking-[-0.005em]">
        {label}
      </span>
      <ChevronIcon className="text-text-muted group-hover:text-text-secondary transition-colors" />
    </button>
  );
}

// ── Icons (small, inline, no external deps) ──────────────────────────
function SystemIcon() {
  // "auto" / monitor — represents OS-derived theme
  return (
    <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <rect x="3" y="4" width="18" height="12" rx="2" />
      <path d="M8 20h8M12 16v4" />
    </svg>
  );
}
function SunIcon() {
  return (
    <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <circle cx="12" cy="12" r="4" />
      <path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M4.93 19.07l1.41-1.41M17.66 6.34l1.41-1.41" />
    </svg>
  );
}
function MoonIcon() {
  return (
    <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z" />
    </svg>
  );
}
function MailIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <rect x="3" y="5" width="18" height="14" rx="2" />
      <path d="m3 7 9 6 9-6" />
    </svg>
  );
}
function HelpIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <circle cx="12" cy="12" r="10" />
      <path d="M9.09 9a3 3 0 0 1 5.83 1c0 2-3 3-3 3" />
      <line x1="12" y1="17" x2="12.01" y2="17" />
    </svg>
  );
}
function ChevronIcon({ className }: { className?: string }) {
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      className={className}
    >
      <path d="m9 18 6-6-6-6" />
    </svg>
  );
}
function NoahMark({ size = 14 }: { size?: number }) {
  // Aurora bead — bigger when used in About row (sits next to text),
  // smaller for an inline mention.
  const radius = Math.max(4, Math.round(size * 0.3));
  return (
    <span
      className="inline-block flex-shrink-0"
      style={{
        width: size,
        height: size,
        borderRadius: radius,
        background: "var(--aurora)",
        boxShadow: "0 0 0 1px rgba(120, 120, 128, 0.15)",
      }}
    />
  );
}
