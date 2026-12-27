# Windows. Start the Host in its own console so it survives the lobby.
param(
    [Parameter(Position = 0)]
    [ValidateNotNullOrEmpty()]
    [string]$DataDir,
    [Parameter(Position = 1)]
    [ValidateSet('start', 'stop')]
    [string]$Action = 'start'
)

$ErrorActionPreference = 'Stop'
if ($DataDir -in 'start', 'stop') {
    if ($PSBoundParameters.ContainsKey('Action')) {
        throw 'Usage: runtime.ps1 [directory] [start|stop]'
    }
    $Action = $DataDir
    $DataDir = $null
}
if (!$DataDir) { $DataDir = $env:AIDESK_DATA_DIR }
if (!$DataDir) { $DataDir = Join-Path $HOME '.aidesk\aidesk' }
if ($DataDir -eq '~') { $DataDir = $HOME }
elseif ($DataDir -match '^~[\\/]') { $DataDir = Join-Path $HOME $DataDir.Substring(2) }
$bin = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\target\debug\aidesk-runtime.exe'))
$build = 'Build first: cargo build -p aidesk-runtime --features desktop --locked'
if (!(Test-Path -LiteralPath $bin -PathType Leaf)) { throw $build }
& $bin host-stop --help *> $null
if ($LASTEXITCODE -ne 0) { throw $build }
if ($Action -eq 'start') {
    & $bin __rc-view --help *> $null
    if ($LASTEXITCODE -ne 0) { throw $build }
}

function Test-AIDeskHost {
    # A missing Host is expected on the first probe.
    $ErrorActionPreference = "Continue"
    & $bin host-status *> $null
    return $LASTEXITCODE -eq 0
}

$previousDir = $env:AIDESK_DATA_DIR
$previousServer = $env:AIDESK_SERVER_URL
try {
    $env:AIDESK_DATA_DIR = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($DataDir)
    $dir = $env:AIDESK_DATA_DIR.TrimEnd('\') + '\.'
    $lobbyArgs = '--data-dir "' + $dir + '" lobby'
    if ($Action -eq 'stop') {
        $session = (Get-Process -Id $PID).SessionId
        $windows = Get-CimInstance Win32_Process -Filter "Name = 'aidesk-runtime.exe' AND SessionId = $session"
        foreach ($window in $windows) {
            if ($window.ExecutablePath -ne $bin -or
                $window.CommandLine -notin @(('"' + $bin + '" ' + $lobbyArgs), ($bin + ' ' + $lobbyArgs))) { continue }
            $process = Get-Process -Id $window.ProcessId -ErrorAction SilentlyContinue
            if (!$process) { continue }
            # WM_CLOSE invokes the native lobby's shutdown handler.
            taskkill.exe /PID $process.Id
            if (!$process.WaitForExit(20000)) { throw "Lobby is still running." }
        }
        & $bin host-stop
        if ($LASTEXITCODE -ne 0) { throw "Host shutdown failed." }
        return
    }
    if (!$env:AIDESK_SERVER_URL) { $env:AIDESK_SERVER_URL = 'http://47.122.109.66:8080' }
    if (Test-AIDeskHost) {
        Write-Host "Reusing Host: $env:AIDESK_DATA_DIR"
    } else {
        $node = Start-Process -FilePath $bin -ArgumentList '--no-proxy', 'host' -PassThru
        Write-Host "Host PID $($node.Id)"
        $timer = [Diagnostics.Stopwatch]::StartNew()
        while (!(Test-AIDeskHost)) {
            if ($node.HasExited -or $timer.Elapsed.TotalSeconds -ge 30) {
                throw "Host did not become ready. Check the Host console."
            }
            Start-Sleep -Milliseconds 250
        }
    }
    Start-Process -FilePath $bin -ArgumentList $lobbyArgs
} finally {
    $env:AIDESK_DATA_DIR = $previousDir
    $env:AIDESK_SERVER_URL = $previousServer
}
