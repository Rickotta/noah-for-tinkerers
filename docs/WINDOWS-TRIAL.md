# Noah OpenAI Trial for Windows x64

Download the installer and `SHA256SUMS.txt` from the [Windows trial prerelease](https://github.com/Rickotta/noah-for-tinkerers/releases/tag/windows-trial-e035a912ee66).
Run this command in the download directory and compare the hash with the entry for the installer:

```powershell
Get-FileHash -Algorithm SHA256 .\Noah-OpenAI-Trial-Windows-x64-setup.exe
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

## Manual acceptance

With explicit authorization for live API use, start with a read-only
diagnostic on the disposable VM. Verify that the diagnostic result is
visible and that session history is recorded. Then separately verify an
approved reversible change and a denied change. Confirm the denied change
did not run. Live calls may incur charges.

## Verification for this build

- Frontend on Linux: TypeScript check, production Vite build and all 75 tests passed.
- [GitHub Windows runner](https://github.com/Rickotta/noah-for-tinkerers/actions/runs/52016513302):
  TypeScript check, frontend tests, the native Windows x64 MSVC release build
  and unsigned NSIS packaging passed. The installer was published from
  commit `e035a91`.
- After downloading the published installer, we matched its SHA-256 checksum
  to `SHA256SUMS.txt`, inspected the NSIS payload to confirm the x64
  executable and playbooks, and confirmed the installer has no
  Authenticode signature.
- Rust workspace on Linux: the complete run hit two pre-existing playbook failures,
  `test_builtin_playbooks_not_stale` and `test_reload_picks_up_new_playbooks`.
  Both reproduced on the branch's original revision. The remaining 313 tests
  passed when those two tests were filtered out.
- OpenAI transport tests used local HTTP mocks, including the test that denies
  a proposed tool action. Live OpenAI calls and the interactive Windows VM
  acceptance checks were outside this build verification.
