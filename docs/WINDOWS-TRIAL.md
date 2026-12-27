# Noah Trial for Windows x64

Download the installer and `SHA256SUMS.txt` from the [Windows x64 prerelease for build e1a7d4c](https://github.com/Rickotta/noah-for-tinkerers/releases/tag/windows-trial-e1a7d4c36123).
Run this command in the download directory and compare the hash with the entry for the installer:

```powershell
Get-FileHash -Algorithm SHA256 .\Noah-Trial-Windows-x64-setup.exe
```

Install on a disposable Windows x64 VM. The installer is unsigned and Windows
may show a publisher warning. Confirm the installer came from the fork and
that its SHA-256 hash matches before proceeding. The trial uses its own app identifier, install name and local
data directory. It has no built-in updater and uses manual downloads from
the fork for replacement builds.

## Supply the OpenAI key for one launch

Use a key scoped to a dedicated OpenAI project. Open PowerShell in a trusted
session and run the following after closing any running trial instance.
Enter the key at the masked prompt. If you chose a different install
location, set `$noahPath` to that executable.

```powershell
$noahPath = Join-Path $env:LOCALAPPDATA 'Noah OpenAI Trial\noah-desktop.exe'
if (-not (Test-Path -LiteralPath $noahPath -PathType Leaf)) {
    throw 'Set $noahPath to the installed Noah OpenAI Trial executable.'
}
$key = Read-Host 'OpenAI API key' -AsSecureString
try {
    $env:OPENAI_API_KEY = [pscredential]::new('OpenAI', $key).GetNetworkCredential().Password
    Start-Process -FilePath $noahPath
} finally {
    Remove-Item Env:OPENAI_API_KEY -ErrorAction SilentlyContinue
    $key.Dispose()
}
```

The app reads the variable at launch, removes it from its environment before
starting child processes, and holds the key in memory for that run. Use the
launcher each time. Keep the key out of command history, persistent
environment variables, files, screenshots and issue reports. Revoke the
trial key after testing. Choose **OpenAI** in Settings if the VM already
has a saved provider choice.

## Use DeepSeek Flash

In the launcher above, replace both instances of `OPENAI_API_KEY` with
`DEEPSEEK_API_KEY` and enter a DeepSeek API key at the masked prompt. In Noah,
choose **DeepSeek** in Settings and select **DeepSeek Flash**. The Windows app
keeps the existing trial install name and location. The key stays in memory
for that launch. OpenAI and Claude retain their own credential settings.

DeepSeek uses the official [Chat Completions API](https://api-docs.deepseek.com/api/create-chat-completion)
with the [`deepseek-flash` alias for V4.1 Flash](https://api-docs.deepseek.com/quick_start/pricing).
Reasoning is off by default. If enabled in Settings, conversations use
[low reasoning effort](https://api-docs.deepseek.com/guides/thinking_mode)
and replay the opaque continuation required for tool calls from session memory.
The continuation is kept out of the journal and debug output. Routine
diagnostics, triage, titles and summaries use the same Flash model with
thinking off and the existing per-request output caps. The selected provider
does not change automatically.

Noah keeps the request prefix stable for DeepSeek's
[automatic context caching](https://api-docs.deepseek.com/guides/kv_cache)
and records reported cache-hit and reasoning token counts alongside total
input and output usage in conversation traces. Request caps, bounded history compression and
limited retries also apply in DeepSeek mode.

## Use Mistral 5 Nano or Flash

In the launcher, substitute `MISTRAL_API_KEY` for `OPENAI_API_KEY` in both
places. Choose **Mistral** in Settings and select **Mistral 5 Nano** or
**Mistral 5 Flash**. See the [provider and usage guide](LLM-PROVIDERS.md)
for catalog overrides and local usage records.

## Manual acceptance

With explicit authorization for live use of the selected provider, start with a read-only
diagnostic on the disposable VM. Verify that the diagnostic result is
visible and that session history is recorded. Then separately verify an
approved reversible change and a denied change. Confirm the denied change
did not run. Live calls may incur charges.

## Nano tool-argument diagnostics

In live Windows testing, Flash worked and Nano returned a local tool-schema
error after the prompt “My pc is slow”. This error occurs after Mistral
returns a completion. The previous build collapsed different schema
violations into one message, so the exact rejected field from that session
is unavailable.

Nano now gets explicit JSON argument instructions and requests a fresh
response for the same task after a recoverable argument rejection. It makes
at most two correction requests per intervention. Rejected calls and model
output are discarded, and the next response goes through the same schema,
tool and approval checks. No alternative model is selected automatically.

To reproduce, enable local debug as described below, select Mistral 5 Nano,
open a fresh chat and enter “My pc is slow”. If Nano emits invalid arguments,
the local `mistral-tool-rejection.json` contains the tool and the first failed
schema rule, without the argument values. A failed correction writes to
`mistral-tool-repair-rejection.json`. Share just the tool and the rule if you
report a live recurrence.

## Language

New profiles start in Italian. Choose **English** (or another existing
language) in **Impostazioni → Lingua**. A saved language choice remains in
effect and applies on the next assistant turn, including resumed chats.
The interface and the live diagnostic guidance follow the selected language.
The offline Knowledge viewer includes Italian renderings of the bundled
Windows printing and Windows Update procedures. Other reference documents
retain their source text.

## Mistral 400 diagnostics

The direct PowerShell request to Nano succeeded during the Windows trial.
The build from `daa6132` still returned HTTP 400 on the first chat message.
The exact cause of that historical HTTP 400 was not captured. The debug
mode records safe request metadata and the vendor response structure.
Settings shows the active model ID and the full source commit.

### Enable local debug and export the synthetic fixture

Close Noah first. In the PowerShell launcher above, set
`$env:NOAH_MISTRAL_DEBUG = '1'` before `Start-Process` and remove it in
`finally` with `Remove-Item Env:NOAH_MISTRAL_DEBUG`. Use the Mistral key
variable and check the model and reasoning setting in Noah. Debug mode is
off by default and lasts for that launch.

Under `%APPDATA%\app.onnoah.openai-trial`, Noah creates `mistral-probe.json`
at startup. It contains the shipped system instructions with synthetic
machine context, plus the exact tool definitions registered by that build.
No chat is needed to generate the fixture. The app writes
`mistral-chat-error.json` after a failed chat request,
`mistral-chat-response.json` after a successful HTTP chat response, and
`mistral-auxiliary.json` for operations such as titles. Each file keeps the
latest exchange in its category. These reports include HTTP status, safe
validation details, request structure and token counts when available.
Headers, keys, raw API messages, local machine details, prompts, tool
arguments, tool results and reasoning content are excluded. The files are
local. Close Noah and delete the files when finished.

### Reproduce against the official API

Use [test-mistral.ps1](https://raw.githubusercontent.com/Rickotta/noah-for-tinkerers/cb6506b939038e92c2c86034b3250e3cb5e9f21f/scripts/test-mistral.ps1) from a trusted copy of the
fork. First run the script without `-Live` to print the sequence without
contacting the API. It finds the synthetic fixture in the default trial
data directory. Use `-Fixture` to point to a different location. Use only a
fixture exported by Noah for this diagnostic. Never use a chat export.

```powershell
.\test-mistral.ps1
.\test-mistral.ps1 -Live -IsolateTools -VerifyToolCalls
```

The live run may incur charges. It reads `MISTRAL_API_KEY` from the process
environment or prompts for it with hidden input. The first call sends only
the model and a fixed user message. The next requests add the system prompt,
`max_tokens`, `stream: false`, a basic function, `strict: false`, and the
Windows tool catalog. The run stops at the first rejection. With
`-IsolateTools`, a catalog rejection triggers bounded subdivision of the
catalog. `-VerifyToolCalls` checks the API's response for the read-only
`win_system_info` function and sends a synthetic result back with the same
call ID. The script never executes a tool. Add `-Reasoning` to also test
`reasoning_effort: high` and replay the assistant reasoning chunks. Add
`-Model mistral-5-flash` to test Flash.

To report the result, share the `stage=…` lines through the first failing
stage and the matching `mistral-chat-error.json` if available. If every
synthetic stage passes but Noah still returns 400, the chat report can show
where the real request diverges. Do not send the key, local logs or the raw
API response. An end-to-end live test on Windows is still required.

The unsigned installer includes the offline Microsoft WebView2 runtime.

## Verification for build `e1a7d4c`

- 88 focused Rust tests and 59 focused frontend tests passed. TypeScript
  checking and the production frontend build passed. The full Rust suite
  reported 267 passed and the same two pre-existing playbook failures
  documented below.
- Simulated provider tests covered successful and exhausted Nano repairs,
  unchanged Flash routing and the approval gate after a repaired call.
  The Italian catalog matched every English UI key and the localized Windows
  procedures preserved their command literals.
- The [Windows runner](https://github.com/Rickotta/noah-for-tinkerers/actions/runs/52118625820)
  passed the frontend checks and built the native x64 NSIS installer.
  The downloaded installer matched SHA-256
  `9813312ea47627a1532bb0fbbe189761cef1e8d3d7c99df7068df15ac2f9cd11`.
  It contains the x64 Noah executable with build commit
  `e1a7d4c36123de857b8c2f843349c2ef9bd12975` and the complete offline Microsoft
  WebView2 Runtime Installer. The setup executable is unsigned.
- No live provider calls were made during these checks. The exact field
  rejected in the reported Nano session and the behavior of the repair
  flow against the live API still require a test on Windows.

## Verification for build `cb6506b`

- 66 focused Rust tests and 18 focused frontend tests passed. TypeScript
  checking and the production frontend build passed.
- The full Rust suite reported 264 passed and two pre-existing playbook
  failures, `test_builtin_playbooks_not_stale` and
  `test_reload_picks_up_new_playbooks`.
- Local HTTP mocks covered the PowerShell plan, staged requests, rejection
  isolation, credential redaction and synthetic tool-result replay. The
  Windows runner passed its offline script check and built the installer.
  [Windows build log](https://github.com/Rickotta/noah-for-tinkerers/actions/runs/52113755346)
- The published installer matched SHA-256
  `298dbaab3e0f64210d6c550e1c78c005690abfa93fa893fd1003ed174db94054`.
  Its unsigned NSIS payload contains the x64 Noah executable with commit
  `cb6506b939038e92c2c86034b3250e3cb5e9f21f` and the full offline WebView2 installer.
- No live Mistral requests were made during these checks. The first-message
  HTTP 400 and live compatibility of the Windows tool catalog still require
  a test with a Mistral key.
