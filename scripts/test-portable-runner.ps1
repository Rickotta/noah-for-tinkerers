[CmdletBinding()]
param(
    [ValidateSet('All', 'Prepare', 'CpuZ')]
    [string]$Mode = 'All',
    [string]$CpuZExecutable,
    [string]$Fixture
)

$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'Run this test on Windows x64.' }
if (!$Fixture) { $Fixture = Join-Path ([System.IO.Path]::GetTempPath()) ("NoahRunnerLab-" + [guid]::NewGuid().ToString('N')) }
New-Item -ItemType Directory -Path $Fixture -Force | Out-Null
$Fixture = (Resolve-Path -LiteralPath $Fixture).Path
$harness = Join-Path $Fixture 'noah-portable-tests.exe'
$probe = Join-Path $Fixture 'probe.exe'
$repository = Split-Path -Parent $PSScriptRoot

function Invoke-ProbeTests {
    & $harness portable_tools::tests
    if ($LASTEXITCODE -ne 0) { throw ('Native catalog tests exited with 0x{0:X8}.' -f $LASTEXITCODE) }
    & $harness windows_runner::tests --ignored --nocapture
    if ($LASTEXITCODE -ne 0) { throw ('The LPAC trial exited with 0x{0:X8}.' -f $LASTEXITCODE) }
}

if ($Mode -ne 'CpuZ') {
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
    Push-Location $Fixture
    try {
        & cl.exe /nologo /W4 /O1 /GS- (Join-Path $PSScriptRoot 'portable-runner-probe.c') /Fe:probe.exe /link /NODEFAULTLIB /SUBSYSTEM:CONSOLE /ENTRY:ProbeEntry kernel32.lib
        if ($LASTEXITCODE -ne 0) { throw 'Failed to compile the synthetic access probe.' }
    } finally { Pop-Location }
    Write-Output "Windows probe host session: $((Get-Process -Id $PID).SessionId), interactive: $([Environment]::UserInteractive)"
    $env:NOAH_PORTABLE_PROBE = $probe
    $env:NOAH_TEST_SECRET = 'synthetic-only'
    try { Invoke-ProbeTests } finally {
        Remove-Item Env:NOAH_PORTABLE_PROBE, Env:NOAH_TEST_SECRET
    }
}

if ($Mode -eq 'Prepare') {
    Write-Output "Windows runner fixture: $Fixture"
    return
}
if (!$CpuZExecutable) { throw 'Supply the official portable CPU-Z x64 executable with -CpuZExecutable.' }
if (!(Test-Path -LiteralPath $harness -PathType Leaf)) { throw 'The Windows lab harness was not built.' }
$exe = Get-Item -LiteralPath $CpuZExecutable
$sig = Get-AuthenticodeSignature -LiteralPath $exe.FullName
if ($exe.Name -ine 'cpuz_x64.exe' -or $sig.Status -ne 'Valid' -or $sig.SignerCertificate.Subject -notmatch '(?i)(^|,\s*)(CN|O)\s*=\s*CPUID(\s*,|$)') {
    throw 'Expected an official Authenticode-verified CPUID CPU-Z x64 executable.'
}
Write-Output "CPUID image SHA-256: $((Get-FileHash -Algorithm SHA256 -LiteralPath $exe.FullName).Hash)"
$env:NOAH_CPUZ_LAB = $exe.FullName
try {
    & $harness runner_tool::tests --include-ignored --nocapture
    if ($LASTEXITCODE -ne 0) { throw ('CPU-Z qualification exited with 0x{0:X8}.' -f $LASTEXITCODE) }
    & $harness windows_portable_cpu_z_chat_runs_the_official_image --ignored --nocapture
    if ($LASTEXITCODE -ne 0) { throw ('CPU-Z chat qualification exited with 0x{0:X8}.' -f $LASTEXITCODE) }
} finally { Remove-Item Env:NOAH_CPUZ_LAB }
