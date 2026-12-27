param(
    [Parameter(Mandatory)] [string]$Executable,
    [Parameter(Mandatory)] [string]$OutputZip,
    [switch]$SmokeTest
)

$ErrorActionPreference = 'Stop'
$root = Join-Path ([System.IO.Path]::GetTempPath()) ("Noah Portable Prova è-" + [guid]::NewGuid())
$layout = Join-Path $root 'Noah-Portable'
$version = '159.0.4402.72'
$runtimeUrl = "https://msedge.sf.dl.delivery.mp.microsoft.com/filestreamingservice/files/79919857-ef64-47b5-8809-78bb08e2e537/Microsoft.WebView2.FixedVersionRuntime.$version.x64.cab"
$cab = Join-Path $root 'runtime.cab'
$expanded = Join-Path $root 'Expanded'
$runtime = Join-Path $layout 'Runtime'
$outputPath = [System.IO.Path]::GetFullPath($OutputZip)
try {
    foreach ($directory in @($layout, $runtime, $expanded, (Join-Path $layout 'Tools'), (Join-Path $layout 'Config'), (Join-Path $layout 'Sessions'))) {
        New-Item -ItemType Directory -Force -Path $directory | Out-Null
    }
    Copy-Item -LiteralPath $Executable -Destination (Join-Path $layout 'Avvia-Noah.exe')
    Set-Content -LiteralPath (Join-Path $layout 'noah-portable.marker') -Value 'noah-portable-v1' -Encoding ascii
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot '../docs/PORTABLE.md') -Destination (Join-Path $layout 'LEGGIMI.md')
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot '../LICENSE') -Destination $layout
    Invoke-WebRequest -UseBasicParsing -Uri $runtimeUrl -OutFile $cab
    & "$env:SystemRoot\System32\expand.exe" $cab '-F:*' $expanded | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'Microsoft Fixed Version CAB expansion failed.' }
    $candidates = @(Get-ChildItem -LiteralPath $expanded -Filter 'msedgewebview2.exe' -File -Recurse)
    if ($candidates.Count -ne 1) { throw 'Expected one WebView2 executable in the Microsoft CAB.' }
    $browser = $candidates[0]
    $signature = Get-AuthenticodeSignature -LiteralPath $browser.FullName
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation' -or
        $browser.VersionInfo.ProductVersion -notlike "$version*") {
        throw 'WebView2 signature, publisher or release version did not match.'
    }
    Move-Item -LiteralPath $browser.Directory.FullName -Destination (Join-Path $runtime 'WebView2')
    Set-Content -LiteralPath (Join-Path $runtime 'SOURCE.txt') -Encoding ascii -Value @(
        "Microsoft WebView2 Fixed Version x64 $version",
        $runtimeUrl,
        "CAB SHA-256 $((Get-FileHash -LiteralPath $cab -Algorithm SHA256).Hash.ToLowerInvariant())"
    )
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::CreateFromDirectory($layout, $outputPath, [System.IO.Compression.CompressionLevel]::Optimal, $true)
    if ($SmokeTest) {
        # Exercise the actual ZIP from a separate directory. Embedded data
        # directories remain empty even when WebView holds a file at shutdown.
        $testRoot = Join-Path $root 'Test di avvio è'
        [System.IO.Compression.ZipFile]::ExtractToDirectory($outputPath, $testRoot)
        $testLayout = Join-Path $testRoot 'Noah-Portable'
        $app = Start-Process -FilePath (Join-Path $testLayout 'Avvia-Noah.exe') -PassThru
        try {
            $deadline = (Get-Date).AddSeconds(50)
            $ready = $false
            $fixedPath = Join-Path $testLayout 'Runtime\WebView2'
            do {
                Start-Sleep -Seconds 1
                $app.Refresh()
                if ($app.HasExited) { throw "Portable smoke process exited with code $($app.ExitCode)." }
                $journals = @(Get-ChildItem (Join-Path $testLayout 'Sessions') -Recurse -Filter journal.db)
                $renderers = @(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" |
                    Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith($fixedPath, [StringComparison]::OrdinalIgnoreCase) })
                $ready = $app.MainWindowHandle -ne 0 -and $journals.Count -eq 1 -and $renderers.Count -gt 0
            } until ($ready -or (Get-Date) -ge $deadline)
            if (-not $ready) { throw 'Portable smoke did not find the app window, USB-layout journal and fixed WebView2 process.' }
            Write-Output 'Portable ZIP launch verified on the GitHub Windows runner using a path with spaces and Unicode.'
        } finally {
            if (-not $app.HasExited) {
                [void]$app.CloseMainWindow()
                if (-not $app.WaitForExit(7000)) { Stop-Process -Id $app.Id -Force }
            }
        }
    }

} finally {
    if (Test-Path -LiteralPath $root) { Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue }
}
