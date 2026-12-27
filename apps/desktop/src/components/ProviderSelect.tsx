import { useLocale } from "../i18n";
import type { LlmProvider } from "../lib/tauri-commands";

export function ProviderSelect({
  provider,
  disabled,
  onChange,
}: {
  provider: LlmProvider | null;
  disabled: boolean;
  onChange: (provider: LlmProvider) => void;
}) {
  const { t } = useLocale();
  return (
    <label className="block mb-3 text-caption text-text-muted">
      {t("settings.modelProvider")}
      <select
        className="block w-full mt-1 px-4 py-2 rounded-input bg-bg-input border border-border-primary text-text-primary"
        value={provider ?? ""}
        disabled={disabled || provider === null}
        onChange={(event) => onChange(event.target.value as LlmProvider)}
      >
        {provider === null && <option value="">{t("settings.providerLoading")}</option>}
        <option value="anthropic">Anthropic (Claude)</option>
        <option value="openai">OpenAI</option>
        <option value="deepseek">DeepSeek</option>
        <option value="mistral">Mistral</option>
      </select>
    </label>
  );
}
