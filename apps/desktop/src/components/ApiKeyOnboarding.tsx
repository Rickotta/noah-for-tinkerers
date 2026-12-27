import { useCallback, useEffect, useState } from "react";
import { ArrowRight, ExternalLink, KeyRound } from "lucide-react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { NoahIcon } from "./NoahIcon";
import { useLocale } from "../i18n";
import * as commands from "../lib/tauri-commands";
import { ProviderSelect } from "./ProviderSelect";

const CONSOLE_URL = "https://console.anthropic.com/settings/keys";

interface ApiKeyOnboardingProps {
  /** Called once a valid key has been saved. */
  onComplete: () => void;
  portable?: boolean;
  onTools?: () => void;
}

/** First-run provider and credential setup. */
export function ApiKeyOnboarding({ onComplete, portable = false, onTools }: ApiKeyOnboardingProps) {
  const { t } = useLocale();
  const [provider, setProvider] = useState<commands.LlmProvider | null>(null);
  const [value, setValue] = useState("");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    commands.getLlmProvider()
      .then(setProvider)
      .catch(() => setError(t("settings.providerLoadError")));
  }, [t]);

  async function changeProvider(next: commands.LlmProvider) {
    setSaving(true);
    setError(null);
    setValue("");
    try {
      const configured = await commands.setLlmProvider(next);
      setProvider(next);
      if (configured) onComplete();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  }

  const handleSave = useCallback(async () => {
    if (!provider || (!portable && provider !== "anthropic") || saving) return;
    setError(null);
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
      setValue("");
      onComplete();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setSaving(false);
    }
  }, [provider, saving, value, t, onComplete, portable]);

  return (
    <div
      className="relative h-screen overflow-hidden"
      style={{
        background:
          "radial-gradient(ellipse 80% 55% at 50% 0%, rgba(120, 120, 128, 0.16) 0%, transparent 70%), " +
          "radial-gradient(ellipse 50% 45% at 90% 100%, rgba(120, 120, 128, 0.08) 0%, transparent 65%), " +
          "var(--color-bg-primary)",
      }}
    >
      {/* Drag region — no MainTitleBar on pre-app screens (macOS overlay). */}
      <div data-tauri-drag-region="" className="absolute top-0 left-0 right-0 h-9 z-20" />

      <div className="absolute inset-0 overflow-y-auto">
        <div className="min-h-full flex flex-col items-center justify-center px-6 py-8">
          <div className="relative w-full max-w-[440px]">
            <div className="flex flex-col items-center text-center mb-7">
              <div className="relative mb-4">
                <div
                  aria-hidden
                  className="absolute inset-0 rounded-2xl blur-2xl opacity-70"
                  style={{ background: "rgba(120, 120, 128, 0.32)" }}
                />
                <NoahIcon className="relative w-16 h-16 rounded-2xl shadow-xl" alt="Noah" />
              </div>
              <span className="eyebrow mb-3">
                <KeyRound size={12} style={{ marginRight: 4, verticalAlign: "-1px" }} />
                {t("onboarding.key.eyebrow")}
              </span>
              <h1 className="text-title font-bold text-text-primary">{t("onboarding.key.providerTitle")}</h1>
              <p className="text-body text-text-muted mt-2 leading-relaxed">
                {t(portable ? "portable.keyDescription" : provider === "mistral"
                  ? "settings.mistralKeyDesc"
                  : provider === "deepseek"
                  ? "settings.deepSeekKeyDesc"
                  : provider === "openai" ? "settings.openAiKeyDesc" : "onboarding.key.subtitle")}
              </p>
            </div>

            <div className="card-soft px-5 py-5">
              <ProviderSelect provider={provider} disabled={saving} onChange={changeProvider} />
              {provider && (portable || provider === "anthropic") && (
                <>
                  <input
                    type="password"
                    autoComplete="off"
                    aria-label={t("settings.apiKey")}
                    value={value}
                    autoFocus
                    onChange={(e) => {
                      setValue(e.target.value);
                      setError(null);
                    }}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") handleSave();
                    }}
                    placeholder={t(portable ? "portable.keyPlaceholder" : "settings.apiKeyPlaceholder")}
                    className="w-full px-4 py-2.5 rounded-input bg-bg-input border border-border-primary text-sm text-text-primary placeholder-text-muted outline-none focus:border-border-focus transition-colors"
                  />
                  <button
                    onClick={handleSave}
                    disabled={saving}
                    className="btn-launch w-full mt-3 inline-flex items-center justify-center gap-2 rounded-btn px-5 py-3 text-body font-semibold cursor-pointer disabled:opacity-60"
                  >
                    {saving ? t("settings.apiKeySaving") : t(portable ? "portable.keyUse" : "onboarding.key.save")}
                    {!saving && <ArrowRight size={16} />}
                  </button>
                </>
              )}
              {error && <p className="text-caption text-accent-red mt-2">{error}</p>}
            </div>

            {portable && <button className="text-caption mt-4" onClick={onTools}>{t("portable.title")}</button>}
            {!portable && provider === "anthropic" && <div className="mt-5 flex flex-col items-center gap-2 text-center">
              <p className="text-caption text-text-muted leading-relaxed">{t("onboarding.key.where")}</p>
              <button
                onClick={() => openUrl(CONSOLE_URL).catch(() => {})}
                className="inline-flex items-center gap-1.5 text-caption font-semibold text-accent-indigo hover:underline cursor-pointer"
              >
                {t("onboarding.key.getKey")}
                <ExternalLink size={13} />
              </button>
            </div>}
          </div>
        </div>
      </div>
    </div>
  );
}
