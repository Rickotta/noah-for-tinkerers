# OpenAI integration — implementation and acceptance plan

Status: implementation on the `openai-integration` branch. Scope: add selectable native OpenAI API support while preserving Anthropic support, tool routing, journal and approval gates. No new diagnostic or remote-control features.

## Implementation
- `apps/desktop/src-tauri/src/agent/llm_client.rs`: introduce explicit provider selection and a provider-specific request/response transport. Preserve the existing internal Message, ContentBlock, ToolDef and Response interfaces where possible. Convert system instructions, text, function definitions (JSON Schema), function calls and their corresponding results to the OpenAI Responses API. Preserve all call IDs, ordering and error results. Validate names and arguments before passing them to the existing orchestrator. Never execute commands in provider code.
- Route all six current LLM entry points through the selected provider: generate_title, generate_session_summary, generate_context_summary, analyze_diagnostics, triage_health_issues, send_message. Make main and inexpensive auxiliary model IDs configurable; verify model capabilities against current OpenAI documentation. Preserve context compression and bounded retries. Handle 401, 403, 429, server errors, incomplete output and malformed responses without retrying tool side effects.
- `apps/desktop/src-tauri/src/lib.rs`, `commands/settings.rs` and corresponding React settings/setup UI: persist the selected provider independently of its credential. Existing Anthropic installations keep their behavior. Support OPENAI_API_KEY for development; for the new OpenAI credential prefer an OS secret store or environment-only fallback rather than silently saving plaintext. Keep provider credentials separate; never send an OpenAI key to Anthropic, a user-configured endpoint, telemetry, or update services. Never put secrets in git or traces. Do not rely on key prefixes alone for routing.
- `agent/orchestrator.rs`: retain all current tool validation, approval, blocked actions, journal and cancellation behavior; update provider-facing status messages only where necessary. Never bypass approvals on an API error or retry. Keep diagnostic result sharing visible to users; avoid secrets in provider inputs; use store:false for OpenAI requests where supported.
- Keep upstream licensing and attribution. Do not merge main, publish releases, or alter the upstream update channel as part of the initial integration; later fork builds must not auto-replace themselves with upstream binaries.

## Acceptance checks
1. Unit tests for mapping text, multiple tool calls, matched call IDs, tool results and errors; malformed/unknown tool calls must fail closed. No live API calls in CI.
2. Mock HTTP tests: provider URL/auth routing, no cross-provider credential leakage, API errors, model selection, usage, context limits, all six LLM entry points.
3. Regression: existing Anthropic mode and legacy settings still work; approval gates cannot be bypassed by provider-specific responses.
4. Run cargo test --workspace and frontend type-check per AGENTS.md. Run Windows build before installer delivery.
5. On a disposable Windows VM, make a small authorized OpenAI API test with a user-supplied key configured outside git; verify read-only diagnostics and journal first, then an explicitly approved reversible operation, and verify denied actions do not run.
6. No API billing, release or production-computer test without the operator's authorization.

Reference: https://platform.openai.com/docs/guides/function-calling and https://platform.openai.com/docs/api-reference/responses.

## Configuration

New installations default to **OpenAI**. Set `OPENAI_API_KEY` in the desktop
application's launch environment. Existing installations retain their saved
provider or default to **Anthropic (Claude)** if they predate provider
selection. You can switch providers from setup or Settings. The provider is
saved in the journal settings. The OpenAI key is held in memory for the current launch.
`NOAH_OPENAI_MODEL` and `NOAH_OPENAI_AUX_MODEL` override the defaults
(`gpt-5.4` and `gpt-5.4-mini`). Use Responses API models that default to no reasoning, with
function calling for the main model. Legacy Anthropic environment overrides
apply in Claude mode.
