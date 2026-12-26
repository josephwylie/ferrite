# The two-process restart proofs (crates/ferrite-server/tests/
# restart_handover.rs): a real `ferrited server` restarted mid-turn, by a
# window and by `ferrited restart`, hands the turn to its successor. Builds
# them and the stand-in CLI here, then runs them outside any job, as
# Windows starts a Server's successor breaking away from its own job.
# Their output goes to -Out, which this prints once they are done.
#
#   restart-proof.ps1 [-Out <file>]
[CmdletBinding()]
param(
    [string] $Out = (Join-Path ([System.IO.Path]::GetTempPath()) "ferrite-restart-proof.log")
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$repo = Split-Path -Parent $PSScriptRoot

# The executable `$name` of those `cargo` builds for `-p $package --test $test`:
# the test itself, or the package's own binary it runs.
function Get-Executable([string] $package, [string] $test, [string] $name = $test) {
    $built = cargo test -p $package --test $test --no-run --message-format=json 2>$null |
        ForEach-Object { $_ | ConvertFrom-Json } |
        Where-Object { $_.reason -eq "compiler-artifact" -and $_.target.name -eq $name -and $_.executable }
    if ($LASTEXITCODE -ne 0 -or -not $built) {
        throw "cargo could not build $name for $package's $test test"
    }
    return @($built)[-1].executable
}

Push-Location $repo
try {
    $proof = Get-Executable "ferrite-server" "restart_handover"
    $ferrited = Get-Executable "ferrite-server" "restart_handover" "ferrited"
    $standin = Get-Executable "ferrite-engine" "it"
} finally {
    Pop-Location
}

Remove-Item -Force -ErrorAction SilentlyContinue $Out
$command = "cmd.exe /d /c set FERRITE_PROOF_STANDIN=$standin&& " +
    "set CARGO_BIN_EXE_ferrited=$ferrited&& " +
    "`"$proof`" --ignored --exact --nocapture " +
    "a_restarted_server_hands_its_running_turn_to_its_successor " +
    "ferrited_restart_mid_turn_exits_0_once_the_successor_runs_the_turn_on > `"$Out`" 2>&1"
$started = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
    CommandLine = $command
    CurrentDirectory = $repo
}
if ($started.ReturnValue -ne 0) {
    throw "Win32_Process.Create failed: $($started.ReturnValue)"
}
while (Get-Process -Id $started.ProcessId -ErrorAction SilentlyContinue) {
    Start-Sleep -Milliseconds 200
}
Get-Content $Out
if (-not (Select-String -Quiet -Path $Out -Pattern "test result: ok. 2 passed")) {
    exit 1
}
