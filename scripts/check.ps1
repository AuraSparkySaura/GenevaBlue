# The gate: every change passes this before it is handed on. The tests in both modes, then the release build without a warning.
#   check.ps1             all of it (about 10 minutes from cold)
#   check.ps1 -Part x     one part (plain, diagnostics or build); with a CARGO_TARGET_DIR each they can run side by side
# It never starts the title. Exit code 0 only when everything passed.
[CmdletBinding()]
param([ValidateSet('all', 'plain', 'diagnostics', 'build')] [string] $Part = 'all')
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (Get-Process -Name larp, geneva -ErrorAction SilentlyContinue) { throw 'The layer is running. The gate does not run beside the title.' }

function Invoke-Cargo([string[]] $Flags) {
  # (cargo speaks on the error channel, which must not end this script.)
  $ErrorActionPreference = 'Continue'
  $said = @(& cargo @Flags 2>&1 | ForEach-Object { "$_" })
  $code = $LASTEXITCODE
  $ErrorActionPreference = 'Stop'
  @{ Said = $said; Code = $code }
}
function Test-Mode([string] $Mode) {
  $flags = @('test', '--release', '--locked', '--workspace')
  if ($Mode -eq 'diagnostics') { $flags += '--features', 'larp/diagnostics' }
  $r = Invoke-Cargo $flags
  $passed = 0; $failed = 0; $ignored = 0
  foreach ($line in $r.Said) {
    if ($line -match '^test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored') { $passed += [int]$Matches[1]; $failed += [int]$Matches[2]; $ignored += [int]$Matches[3] }
  }
  if ($r.Code -or $failed -or -not $passed) {
    $r.Said | Where-Object { $_ -match 'FAILED|panicked|^error|^test .* failed' } | Select-Object -First 40 | Out-Host
    throw "Tests (${Mode}): $passed passed, $failed failed, exit code $($r.Code)"
  }
  "ok  tests, ${Mode}: $passed passed, 0 failed, $ignored ignored"
}

Push-Location (Join-Path $root 'larp')
try {
  if ($Part -in 'all', 'plain') { Test-Mode plain }
  if ($Part -in 'all', 'diagnostics') { Test-Mode diagnostics }
  if ($Part -in 'all', 'build') {
    $r = Invoke-Cargo @('build', '--release', '--locked', '-p', 'larp')
    if ($r.Code) { $r.Said | Select-Object -Last 30 | Out-Host; throw 'The release build failed' }
    $warnings = @($r.Said | Where-Object { $_ -match '^warning' })
    if ($warnings.Count) { $warnings | Select-Object -First 10 | Out-Host; throw "The release build has $($warnings.Count) warnings" }
    'ok  release build, no warnings'
  }
} finally { Pop-Location }
if ($Part -eq 'all') { 'GATE PASSED' } else { "PART PASSED: $Part" }
