# Noah Trial for Windows x64

Download the installer and `SHA256SUMS.txt` from the [Windows trial prerelease](https://github.com/Rickotta/noah-for-tinkerers/releases/tag/windows-trial-1bf74408027f).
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

## Mistral 400 diagnostics

A direct Nano request succeeded during the Windows test, while the first
Noah chat request returned HTTP 400. The original build discarded the error
body, so the exact field rejected by the service remains unconfirmed. The
new payload omits optional `reasoning_effort` for standard requests, keeps
Nano as the default, and reports recognized error fields and reasons in
chat. Raw API text, echoed values and credentials stay out of these errors.

The installer embeds Microsoft's offline WebView2 runtime. Installing
WebView2 no longer depends on downloading it from the test machine.
Using a live provider still requires network access.

## Verification

- 64 focused Rust tests and 23 focused frontend tests passed locally.
  TypeScript checking and the production frontend build also succeeded.
- Request-contract checks and local HTTP mocks covered the initial Nano
  payload, Flash selection, tool calls and redacted validation details.
- The [GitHub Windows runner](https://github.com/Rickotta/noah-for-tinkerers/actions/runs/52108050180)
  passed the frontend checks and built the native x64 NSIS installer from
  commit `daa6132`.
- We downloaded the prerelease, matched the SHA-256 checksum and verified
  the unsigned NSIS payload contains both the x64 Noah executable and the
  full Microsoft WebView2 Runtime Installer.
- A live Windows test is still needed for the first Nano and Flash requests,
  a tool round trip with optional reasoning, and installation on an offline
  Windows VM where WebView2 is absent.
