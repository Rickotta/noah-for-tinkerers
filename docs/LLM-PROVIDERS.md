# Models and API usage

Choose the provider and model in **Settings**. Start with **Mistral 5 Nano**
for routine diagnostics, log analysis and maintenance. Select **Mistral 5
Flash** or **DeepSeek V4.1 Flash** for more involved work. OpenAI and Claude
remain available. Noah uses the selection until you change it. The Anthropic
default is now Claude Sonnet 4.6 because [Sonnet 4 was retired](https://platform.claude.com/docs/en/about-claude/model-deprecations).
A saved choice of the retired bundled model falls back to this Anthropic
default. Explicit development model overrides are still honored.

Set `MISTRAL_API_KEY` in the launch environment when using Mistral. Use the
[Windows trial launcher](WINDOWS-TRIAL.md) with the Mistral variable in both
places and enter the key at the masked prompt. Each provider has its own key.
Noah uses the official [Mistral Chat Completions API](https://docs.mistral.ai/api/endpoint/chat)
with the [Nano and Flash public-preview models](https://docs.mistral.ai/resources/release-notes/2026-12-17-mistral-5-nano-and-flash-public-preview).

Mistral uses the same selected model for conversation, diagnostics, triage and
summaries. Noah leaves the optional reasoning parameter unset by default. When enabled
for conversations on a compatible model, Noah requests `high` effort and keeps thinking
chunks in session memory for tool continuation. Titles, summaries and
diagnostic analysis leave this parameter unset. Existing output caps and
history compression apply. All tool execution still passes through Noah's
existing validation, approval and journal code.

## Add a model or change tariffs

The bundled [model catalog](../apps/desktop/src-tauri/src/agent/model-catalog.json)
drives the choices in Settings. To add a compatible model or replace an
existing entry, create `llm-models.json` in Noah's app data directory next to
`journal.db`, then restart. On Windows, the trial data directory is
`%APPDATA%\app.onnoah.openai-trial`. Use the selected provider's exact API
model ID. These entries configure models and rates only. API hosts and
credential sources are fixed by the provider implementation.

```json
[
  {
    "provider": "mistral",
    "id": "mistral-5-nano",
    "label": "Mistral 5 Nano",
    "reasoning": true,
    "aliases": ["mistral-5-0-nano"],
    "rates": {"input": 0.105, "cached_input": 0.0125, "output": 0.30}
  }
]
```

Rates are USD per million tokens. Use `cache_write` where the provider bills
cache creation separately. `aliases` are optional IDs a provider may report
for the same model. Match the reasoning flag to documented support.
OpenAI and Claude retain their existing environment defaults unless you
select a conversation model. A model without rates still records tokens and
duration. Never put API keys in the catalog.

The defaults are published standard rates for
[Mistral](https://docs.mistral.ai/resources/release-notes/2026-12-17-mistral-5-nano-and-flash-public-preview),
[OpenAI](https://developers.openai.com/api/docs/pricing),
[Claude](https://platform.claude.com/docs/en/about-claude/pricing) and
[DeepSeek](https://api-docs.deepseek.com/quick_start/pricing).
DeepSeek uses the documented peak rates as a conservative estimate. Override
them for a known tariff or time window. Estimates can differ from invoices
because of discounts, service tiers, off-peak rates or other billing terms.

## Inspect measured interventions

Noah records one row per chat intervention and per requested session summary
in the local journal database. A chat intervention includes its tool
round trips, any context summary and any generated title. Duration is
elapsed wall time, including approval waits. The record includes input and
output counts, reported cached and reasoning tokens when available, and
each request's estimated cost. Reasoning tokens already included in output
tokens are never charged twice.

Inspect your local records with an SQLite reader.

```sql
SELECT timestamp, session_id, kind, status, duration_ms,
       json_extract(usage_json, '$.input_tokens') AS input_tokens,
       json_extract(usage_json, '$.output_tokens') AS output_tokens,
       json_extract(usage_json, '$.estimated_usd') AS estimated_usd
FROM llm_interventions
ORDER BY timestamp DESC;
```

An incomplete estimate is `null`. The available subtotal is stored as
`known_cost_usd`, with counts of unpriced requests and missing usage.
Token totals cover the usage the provider reported. Missing usage can occur,
for example, on a timed-out request.
