[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Application,
    [Parameter(Mandatory)][string]$Fixture,
    [switch]$AllowPrompt,
    [switch]$ExpectDenial
)
$ErrorActionPreference = 'Stop'
$built = (Resolve-Path -LiteralPath $Application).Path
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$elevated = [Security.Principal.WindowsPrincipal]::new($identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if ($ExpectDenial -and ($elevated -or !$AllowPrompt)) {
    throw 'Use -ExpectDenial with -AllowPrompt from a standard Windows token.'
}
$root = Join-Path $env:TEMP ("NoahUacTest-" + [guid]::NewGuid().ToString('N'))
$tools = Join-Path $root 'Tools'
$capture = Join-Path $root 'Results'
New-Item -ItemType Directory -Path $tools,$capture | Out-Null
try {
    # Cargo can hard-link binaries in target/. Test the same standalone
    # shape distributed by NSIS and the portable ZIP.
    $app = Join-Path $root 'Noah.exe'
    Copy-Item -LiteralPath $built -Destination $app
    $exe = Join-Path $tools 'probe.exe'
    Copy-Item -LiteralPath (Join-Path $Fixture 'probe.exe') -Destination $exe
    $profile = @{
        elevated = $true
        cli = $true
        args = @('arg with space', ('quote"'+[char]0x5c+[char]0x0e17+[char]0x0e49+[char]0x0e32+[char]0x0e22))
    }
    $profile | ConvertTo-Json -Compress | Set-Content -LiteralPath (Join-Path $tools 'probe.noah.json') -Encoding utf8NoBOM
    $request = Join-Path $capture '.uac-request.json'
    @{
        tools = $tools
        parent_pid = $PID
        parent_created = (Get-Process -Id $PID).StartTime.ToFileTimeUtc()
        plan = @{ path = 'probe.exe'; sha256 = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash.ToLowerInvariant(); profile = $profile }
    } | ConvertTo-Json -Depth 6 -Compress | Set-Content -LiteralPath $request -Encoding utf8NoBOM
    $sha = (Get-FileHash -LiteralPath $request -Algorithm SHA256).Hash.ToLowerInvariant()
    $invalid = [Diagnostics.ProcessStartInfo]::new($app)
    $invalid.UseShellExecute = $false
    $invalid.ArgumentList.Add('--noah-diagnostic-uac-prompt')
    $invalid.ArgumentList.Add($request)
    $invalid.ArgumentList.Add(('0' * 64))
    $reject = [Diagnostics.Process]::Start($invalid)
    try {
        if (!$reject.WaitForExit(10000) -or $reject.ExitCode -ne 1 -or
            (Test-Path -LiteralPath (Join-Path $capture '.uac-result.json'))) {
            throw 'The worker did not reject a modified UAC request before launch.'
        }
    } finally { $reject.Dispose() }
    Write-Output 'UAC worker rejected an invalid request digest.'
    if (!$elevated -and !$AllowPrompt) {
        Write-Output 'UAC round trip requires an already elevated CI token or -AllowPrompt for local consent.'
        return
    }
    $start = [Diagnostics.ProcessStartInfo]::new($app)
    $start.UseShellExecute = $false
    $start.ArgumentList.Add('--noah-diagnostic-uac-prompt')
    $start.ArgumentList.Add($request)
    $start.ArgumentList.Add($sha)
    $start.Environment.Clear()
    $start.Environment['SystemRoot'] = $env:SystemRoot
    $start.Environment['NOAH_TEST_SECRET'] = 'synthetic-only'
    $process = [Diagnostics.Process]::Start($start)
    try {
        if (!$process.WaitForExit(60000)) { throw 'Elevation round trip timed out.' }
        $resultFile = Join-Path $capture '.uac-result.json'
        if (!(Test-Path -LiteralPath $resultFile)) {
            throw ('No UAC result was written. Prompt helper exit code: ' + $process.ExitCode)
        }
        $outcome = Get-Content -LiteralPath $resultFile -Raw | ConvertFrom-Json
        if ($ExpectDenial) {
            if ($outcome.launched -or $outcome.status -ne 'elevation_denied' -or
                (Test-Path -LiteralPath (Join-Path $tools 'output.txt'))) {
                throw ('Unexpected outcome after UAC denial: ' + ($outcome | ConvertTo-Json -Compress))
            }
            Write-Output 'UAC denial prevented the diagnostic from launching or writing the report.'
            return
        }
        if (!$outcome.launched -or $outcome.status -ne 'nonzero_exit' -or $outcome.exit_code -ne 7) {
            throw ('Unexpected elevation result: ' + ($outcome | ConvertTo-Json -Compress))
        }
        if ((Get-Content -LiteralPath (Join-Path $capture 'stdout.txt') -Raw).Trim() -ne 'stdout marker') {
            throw 'The worker did not capture elevated stdout.'
        }
        if ((Get-Content -LiteralPath (Join-Path $tools 'output.txt') -Raw) -ne 'private report marker') {
            throw 'The elevated fixture did not produce its report.'
        }
        Write-Output 'Native ShellExecute runas round trip passed with captured results and no inherited synthetic credential in the diagnostic.'
    } finally { $process.Dispose() }
} finally {
    Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue
}
