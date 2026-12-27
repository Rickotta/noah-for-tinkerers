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

## Manual acceptance

With explicit authorization for live use of the selected provider, start with a read-only
diagnostic on the disposable VM. Verify that the diagnostic result is
visible and that session history is recorded. Then separately verify an
approved reversible change and a denied change. Confirm the denied change
did not run. Live calls may incur charges.

## Verification

- On Linux, TypeScript, the production Vite build and all 75 frontend tests passed.
- The full Rust workspace run hit the two previously reproduced playbook
  failures, `test_builtin_playbooks_not_stale` and `test_reload_picks_up_new_playbooks`.
  The other 320 tests passed when those cases were filtered out.
- Local HTTP mocks covered all six DeepSeek entry points, thinking on and off,
  replay of multiple tool calls and results, replay across turns, malformed
  calls, authentication errors and a denied action through the real approval
  gate. OpenAI and Anthropic regression tests also ran.
- The [GitHub Windows runner](https://github.com/Rickotta/noah-for-tinkerers/actions/runs/52078170337)
  passed the frontend checks and built the native x64 MSVC release and
  unsigned NSIS installer from commit `1bf7440`.
- After downloading the published NSIS installer, we matched its SHA-256
  checksum and confirmed that the payload contains the x64 executable and
  playbooks. The installer has no Authenticode signature.
- The interactive Windows VM acceptance checks require a separate run and
  authorization for any live API usage.
