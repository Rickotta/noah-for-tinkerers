[CmdletBinding()]
param([string]$Fixture)

$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'Run this test on Windows x64.' }
if (!$Fixture) { $Fixture = Join-Path ([System.IO.Path]::GetTempPath()) ("NoahRunnerLab-" + [guid]::NewGuid().ToString('N')) }
New-Item -ItemType Directory -Path $Fixture -Force | Out-Null
$Fixture = (Resolve-Path -LiteralPath $Fixture).Path
$harness = Join-Path $Fixture 'noah-portable-tests.exe'
$repository = Split-Path -Parent $PSScriptRoot

Push-Location $repository
try {
    $messages = cargo test --locked --release --target x86_64-pc-windows-msvc -p noah-desktop --lib --features tauri/custom-protocol --no-run --message-format json
    if ($LASTEXITCODE -ne 0) { throw 'Failed to compile the native test harness. Build the frontend first with pnpm --filter @noah/desktop exec vite build.' }
    $tests = $messages | ForEach-Object { $_ | ConvertFrom-Json } | Where-Object { $_.reason -eq 'compiler-artifact' -and $_.target.name -eq 'noah_desktop_lib' -and $_.profile.test -and $_.executable }
    if (@($tests).Count -ne 1) { throw 'Expected exactly one native test harness.' }
    Copy-Item -LiteralPath $tests.executable -Destination $harness
} finally { Pop-Location }

$manifest = Join-Path $Fixture 'controls.manifest'
@'
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*" />
    </dependentAssembly>
  </dependency>
</assembly>
'@ | Set-Content -LiteralPath $manifest -Encoding ascii
$sdkBins = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits/10/bin/*/x64/mt.exe'
$mt = Get-ChildItem $sdkBins | Sort-Object FullName | Select-Object -Last 1
if (-not $mt) { throw 'Windows SDK manifest tool not found.' }
& $mt.FullName -nologo -manifest $manifest "-outputresource:$harness;#1"
if ($LASTEXITCODE -ne 0) { throw 'Failed to embed the Common Controls manifest.' }

$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
$vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (!$vs) { throw 'The Visual Studio command-line C++ build tools are required for the synthetic probe.' }
Import-Module (Join-Path $vs 'Common7/Tools/Microsoft.VisualStudio.DevShell.dll')
Enter-VsDevShell -VsInstallPath $vs -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64' | Out-Null
$source = Join-Path $PSScriptRoot 'portable-runner-probe.c'
Push-Location $Fixture
try {
    & cl.exe /nologo /W4 /O2 /MT $source /Fe:probe.exe /link /SUBSYSTEM:CONSOLE
    if ($LASTEXITCODE -ne 0) { throw 'Failed to build the CLI fixture.' }
    & cl.exe /nologo /W4 /O2 /MT /DGUI_FIXTURE $source /Fe:gui.exe /link /SUBSYSTEM:WINDOWS user32.lib
    if ($LASTEXITCODE -ne 0) { throw 'Failed to build the GUI fixture.' }
    Copy-Item -LiteralPath 'probe.exe' -Destination 'admin.exe'
    @'
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security><requestedPrivileges><requestedExecutionLevel level="requireAdministrator" uiAccess="false"/></requestedPrivileges></security>
  </trustInfo>
</assembly>
'@ | Set-Content -LiteralPath 'admin.manifest' -Encoding ascii
    & $mt.FullName -nologo -manifest 'admin.manifest' '-outputresource:admin.exe;#1'
    if ($LASTEXITCODE -ne 0) { throw 'Failed to build the UAC fixture.' }
} finally { Pop-Location }

$env:NOAH_NATIVE_FIXTURES = $Fixture
$env:NOAH_TEST_SECRET = 'synthetic-only'
try {
    & $harness
    if ($LASTEXITCODE -ne 0) { throw ('Windows Rust baseline failed with 0x{0:X8}.' -f $LASTEXITCODE) }
    & $harness portable_tools:: --ignored --nocapture
    if ($LASTEXITCODE -ne 0) { throw ('Windows native process fixtures failed with 0x{0:X8}.' -f $LASTEXITCODE) }
    & $harness report_overdue_playbook_reviews --ignored --nocapture
    if ($LASTEXITCODE -ne 0) { throw 'The playbook maintenance inventory failed.' }
} finally {
    Remove-Item Env:NOAH_NATIVE_FIXTURES, Env:NOAH_TEST_SECRET
}
