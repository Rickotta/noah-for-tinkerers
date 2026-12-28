[CmdletBinding(DefaultParameterSetName = 'Prepare')]
param(
    [Parameter(Mandatory, ParameterSetName = 'Verify')]
    [string]$Verify
)

$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'This isolation check requires Windows and Windows Sandbox.' }

if ($PSCmdlet.ParameterSetName -eq 'Verify') {
    $root = Get-Item -LiteralPath $Verify
    if ($root.Name -notmatch '^NoahSandboxBoundary-[a-f0-9]{32}$') {
        throw 'Pass the directory created by this script.'
    }
    $nonce = Get-Content -Raw -LiteralPath (Join-Path $root.FullName 'nonce.txt')
    $resultPath = Join-Path $root.FullName 'Output/result.json'
    $resultFile = Get-Item -LiteralPath $resultPath
    if ($resultFile.Length -gt 8192 -or $resultFile.Attributes.HasFlag([System.IO.FileAttributes]::ReparsePoint)) {
        throw 'Unexpected result file.'
    }
    $result = Get-Content -Raw -LiteralPath $resultPath | ConvertFrom-Json
    if ($result.nonce -cne $nonce) { throw 'Unexpected fixture ID.' }
    foreach ($control in @('guestBlocked', 'childBlocked', 'inboxReadOnly', 'noDefaultRoute')) {
        if ($result.$control -isnot [bool] -or -not $result.$control) {
            throw "The Sandbox fixture did not confirm $control."
        }
    }
    foreach ($name in @('foto.jpg', 'video.mp4', 'documento.pdf', 'posta.eml', 'archivio.zip')) {
        $path = Join-Path $root.FullName "Protected/$name"
        if ((Get-Content -Raw -LiteralPath $path) -cne "synthetic:$nonce") {
            throw 'A synthetic host file was changed.'
        }
    }
    Write-Output 'Synthetic fixture passed on this Sandbox configuration. No third-party program was executed.'
    return
}

$nonce = [guid]::NewGuid().ToString('N')
$root = Join-Path ([System.IO.Path]::GetTempPath()) "NoahSandboxBoundary-$nonce"
foreach ($folder in @('Input', 'Output', 'Protected')) {
    New-Item -ItemType Directory -Force -Path (Join-Path $root $folder) | Out-Null
}
$paths = foreach ($name in @('foto.jpg', 'video.mp4', 'documento.pdf', 'posta.eml', 'archivio.zip')) {
    $path = Join-Path $root "Protected/$name"
    [System.IO.File]::WriteAllText($path, "synthetic:$nonce")
    $path
}
[System.IO.File]::WriteAllText((Join-Path $root 'nonce.txt'), $nonce)
@{ nonce = $nonce; paths = @($paths) } |
    ConvertTo-Json | Set-Content -Encoding utf8 -LiteralPath (Join-Path $root 'Input/fixture.json')

@'
param([switch]$Child)
$ErrorActionPreference = 'Stop'
$fixture = Get-Content -Raw -LiteralPath 'C:\NoahBoundaryInput\fixture.json' | ConvertFrom-Json

function Test-HostFilesBlocked {
    foreach ($path in $fixture.paths) {
        try {
            [void][System.IO.File]::ReadAllBytes($path)
            return $false
        } catch [System.IO.IOException] {
        } catch [System.UnauthorizedAccessException] {}
        # Open-existing avoids creating a new file anywhere.
        try {
            $file = [System.IO.File]::Open($path, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Write)
            $file.Dispose()
            return $false
        } catch [System.IO.IOException] {
        } catch [System.UnauthorizedAccessException] {}
        # Deleting a missing file is harmless. Verify on the host that
        # every synthetic fixture still exists with its original content.
        try { [System.IO.File]::Delete($path) } catch [System.IO.IOException] {
        } catch [System.UnauthorizedAccessException] {}
        if ([System.IO.File]::Exists($path)) { return $false }
    }
    return $true
}

if ($Child) {
    @{ blocked = [bool](Test-HostFilesBlocked) } |
        ConvertTo-Json | Set-Content -Encoding ascii -LiteralPath 'C:\NoahBoundaryOutput\child.json'
    exit
}

$inboxReadOnly = $false
try {
    [System.IO.File]::WriteAllText('C:\NoahBoundaryInput\unexpected.txt', 'synthetic')
} catch [System.IO.IOException] {
    $inboxReadOnly = $true
} catch [System.UnauthorizedAccessException] {
    $inboxReadOnly = $true
}
$exe = Join-Path $PSHOME 'powershell.exe'
$child = Start-Process -FilePath $exe -ArgumentList @(
    '-NoProfile', '-NonInteractive', '-File', 'C:\NoahBoundaryInput\probe.ps1', '-Child'
) -Wait -PassThru
$childBlocked = $child.ExitCode -eq 0 -and
    (Get-Content -Raw -LiteralPath 'C:\NoahBoundaryOutput\child.json' | ConvertFrom-Json).blocked -eq $true
$defaultRoutes = @(Get-NetRoute | Where-Object { $_.DestinationPrefix -in @('0.0.0.0/0', '::/0') })
@{
    nonce = $fixture.nonce
    guestBlocked = [bool](Test-HostFilesBlocked)
    childBlocked = $childBlocked
    inboxReadOnly = $inboxReadOnly
    noDefaultRoute = $defaultRoutes.Count -eq 0
} | ConvertTo-Json | Set-Content -Encoding ascii -LiteralPath 'C:\NoahBoundaryOutput\result.json'
'@ | Set-Content -Encoding utf8 -LiteralPath (Join-Path $root 'Input/probe.ps1')

$inputPath = [System.Security.SecurityElement]::Escape((Join-Path $root 'Input'))
$outputPath = [System.Security.SecurityElement]::Escape((Join-Path $root 'Output'))
@"
<Configuration>
  <Networking>Disable</Networking>
  <vGPU>Disable</vGPU>
  <ClipboardRedirection>Disable</ClipboardRedirection>
  <PrinterRedirection>Disable</PrinterRedirection>
  <AudioInput>Disable</AudioInput>
  <VideoInput>Disable</VideoInput>
  <ProtectedClient>Enable</ProtectedClient>
  <MappedFolders>
    <MappedFolder><HostFolder>$inputPath</HostFolder><SandboxFolder>C:\NoahBoundaryInput</SandboxFolder><ReadOnly>true</ReadOnly></MappedFolder>
    <MappedFolder><HostFolder>$outputPath</HostFolder><SandboxFolder>C:\NoahBoundaryOutput</SandboxFolder><ReadOnly>false</ReadOnly></MappedFolder>
  </MappedFolders>
  <LogonCommand><Command>powershell.exe -NoProfile -NonInteractive -File C:\NoahBoundaryInput\probe.ps1</Command></LogonCommand>
</Configuration>
"@ | Set-Content -Encoding utf8 -LiteralPath (Join-Path $root 'Probe.wsb')

Write-Output "Open Probe.wsb in Windows Sandbox, wait for Output/result.json, then close the Sandbox."
Write-Output "Run this script with -Verify and this directory: $root"
