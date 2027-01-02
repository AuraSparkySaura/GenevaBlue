# geneva: starts the title through the layer, notes memory while it runs, and packs the log of the run at the end.
# Works in the PowerShell that comes with Windows (5.1).
#   play.ps1 [settings] [timing] [check] [look] [anyway] [report] [-Game <the title's program>]
# settings: only opens the window with the settings (it also comes before every start, until that is switched off in it).
# timing: with the card's timers on, for the log (5 to 13 ms a frame slower). check: everything but the start itself.
# look: only looks over the saved pipelines and compiles what is missing. anyway: starts with less free memory than is good.
# report: only packs the logs of runs that are not packed yet (those a launcher started, or that ended with the PC).
# (No binding by place: a bare word would be taken for the path.)
[CmdletBinding(PositionalBinding = $false)]
param([Parameter(ValueFromRemainingArguments = $true)] [string[]] $Words = @(), [string] $Game = '')
$ErrorActionPreference = 'Stop'
# (Started from a window of PowerShell 7 this one inherits that one's list of modules, which it cannot load: its own list again.)
if ($PSVersionTable.PSVersion.Major -lt 6) { $env:PSModulePath = "$env:ProgramFiles\WindowsPowerShell\Modules;$PSHOME\Modules" }
$here = Split-Path -Parent $PSScriptRoot
$exe = Join-Path $here 'geneva.exe'

function Stop-Here([string] $why) { Write-Host ''; Write-Host $why -ForegroundColor Yellow; exit 1 }

$known = 'settings', 'timing', 'check', 'look', 'anyway', 'report'
$Words = @($Words | Where-Object { $_ })
foreach ($w in $Words) { if ($w -notin $known) { Stop-Here "Not a word this script knows: $w ($($known -join ', '))" } }

# --- what has to be there
if ($here -match '[\[\]%`]' -or $here.StartsWith('\\')) {
  Stop-Here "Put geneva in a plain folder on this PC, for example C:\geneva. This one has a sign in its name that Windows' tools trip over: $here"
}
$needed = 'geneva.exe', 'settings.ini', 'D3D12\D3D12Core.dll', 'xess\libxess.dll', 'lists\used-draws.txt', 'lists\used-compute.txt', 'lists\drawn.txt', 'lists\quads.txt', 'lists\forms.txt', 'shaders\replace', 'shaders\second'
$set = @(Get-Content -LiteralPath (Join-Path $here 'settings.ini') -Encoding UTF8 -ErrorAction SilentlyContinue)
$cache = Join-Path $here 'cache'
foreach ($l in $set) { if ($l -match '^\s*cache_dir\s*=\s*(.+?)\s*$') { $cache = $Matches[1].Replace('@here\', "$here\") } }
if ($set -match '^\s*frame_generator\s*=\s*xess') { $needed += 'xess\libxess_fg.dll', 'xess\libxell.dll' }
foreach ($f in $needed) {
  if (-not (Test-Path -LiteralPath (Join-Path $here $f))) { Stop-Here "Missing: $f. Unzip the whole package again into a folder of its own, or build it again (scripts\build.ps1)." }
}
foreach ($f in 'msvcp140.dll', 'vcruntime140.dll', 'vcruntime140_1.dll') {
  if (-not (Test-Path -LiteralPath (Join-Path $env:SystemRoot "System32\$f"))) {
    Stop-Here "Missing: $f. Install Microsoft's Visual C++ 2015-2022 Redistributable (x64) first."
  }
}
$v = (Get-Item -LiteralPath (Join-Path $env:SystemRoot 'System32\msvcp140.dll')).VersionInfo
if ($v.FileMajorPart -eq 14 -and $v.FileMinorPart -lt 40) {
  Write-Host "Microsoft's Visual C++ Redistributable (x64) is $($v.FileMajorPart).$($v.FileMinorPart) here, 14.40 or newer is needed: install the newest one if geneva closes at once." -ForegroundColor Yellow
}
try { $probe = Join-Path $here 'write-test.tmp'; Set-Content -LiteralPath $probe 'x'; Remove-Item -LiteralPath $probe }
catch { Stop-Here "This folder cannot be written to: $here. Put geneva in a plain folder, for example C:\geneva." }
$running = 'geneva', 'geneva-first', 'geneva-build'
if (Get-Process -Name $running -ErrorAction SilentlyContinue) { Stop-Here 'geneva is already running (or hangs: then end it in the Task Manager first).' }

# --- the report of one run: its files, with the Windows user name taken out of every path, in one zip
function Save-Report([string] $folder) {
  $zip = Join-Path $here "report-$(Split-Path -Leaf $folder).zip"
  # Pipelines whose making had begun and not ended: the driver's compiler was in one of them if it fell over.
  $journal = Join-Path $folder 'compile-journal.txt'
  if (Test-Path -LiteralPath $journal) {
    $open = @{}
    foreach ($l in [IO.File]::ReadLines($journal)) {
      if ($l.StartsWith('B ')) { $p = $l.Split([char[]]' ', 4); if ($p.Count -eq 4) { $open[$p[1]] = $p[3] } }
      elseif ($l.StartsWith('E ')) { $open.Remove($l.Substring(2).Trim()) }
    }
    [IO.File]::WriteAllLines((Join-Path $folder 'unfinished-pipelines.txt'), [string[]]@($open.Values))
  }
  $home1 = New-Object regex([regex]::Escape($env:USERPROFILE), 'IgnoreCase')
  # (Whatever stands behind \Users\ as well: a short name such as FIRSTN~1, a name whose letters were written in another code page, a folder named otherwise than the account.)
  $name1 = New-Object regex(('(?<=[\\/]Users[\\/]{{1,2}})[^\\/"]+(?=[\\/])|(?<=[\\/]){0}(?=[\\/"''\s]|$)' -f [regex]::Escape($env:USERNAME)), 'IgnoreCase')
  $pack = Join-Path $env:TEMP "geneva-$(Split-Path -Leaf $folder)"
  New-Item -ItemType Directory -Force $pack | Out-Null
  foreach ($f in Get-ChildItem -LiteralPath $folder -File) {
    $reader = New-Object IO.StreamReader([IO.File]::Open($f.FullName, 'Open', 'Read', 'ReadWrite'))
    $writer = New-Object IO.StreamWriter((Join-Path $pack $f.Name))
    while ($null -ne ($text = $reader.ReadLine())) {
      if ($text.IndexOf('\') -ge 0 -or $text.IndexOf('/') -ge 0) { $text = $name1.Replace($home1.Replace($text, 'C:\Users\USER'), 'USER') }
      $writer.WriteLine($text)
    }
    $reader.Close(); $writer.Close()
  }
  # (Moved here only when it is whole: a window closed meanwhile would leave half a file that counts as packed.)
  Compress-Archive -Path (Join-Path $pack '*') -DestinationPath "$pack.zip" -Force
  Move-Item -LiteralPath "$pack.zip" -Destination $zip -Force
  Remove-Item -LiteralPath $pack -Recurse -Force
  Write-Host "The report of this run: $zip ($([math]::Round((Get-Item -LiteralPath $zip).Length / 1MB, 1)) MB)"
}
# (A run that ended with the PC or with this window has none yet.)
foreach ($d in Get-ChildItem -LiteralPath (Join-Path $here 'reports') -Directory -ErrorAction SilentlyContinue) {
  if (((Test-Path -LiteralPath (Join-Path $d.FullName 'play.log')) -or (Test-Path -LiteralPath (Join-Path $d.FullName 'compile-journal.txt'))) -and -not (Test-Path -LiteralPath (Join-Path $here "report-$($d.Name).zip"))) {
    Write-Host "The run of $($d.Name) was not packed yet."
    try { Save-Report $d.FullName } catch { Write-Host "It could not be packed: $_" -ForegroundColor Yellow }
  }
}
if ('report' -in $Words) { Write-Host 'All runs in the folder reports are packed.'; exit 0 }
if ('settings' -in $Words) { & $exe settings; exit $LASTEXITCODE }

# --- the title: asked for once, then remembered (game-path.txt)
$kept = Join-Path $here 'game-path.txt'
if ('look' -notin $Words) {
  if ($Game -and -not (Test-Path -LiteralPath $Game -PathType Leaf)) { Stop-Here "No such file: $Game" }
  if ($Game) { $Game = (Resolve-Path -LiteralPath $Game).ProviderPath }
  if (-not $Game -and (Test-Path -LiteralPath $kept)) { $Game = ([string](Get-Content -LiteralPath $kept -TotalCount 1 -Encoding UTF8)).Trim() }
  if (-not $Game -or -not (Test-Path -LiteralPath $Game -PathType Leaf)) {
    Write-Host 'Choose game_scarlett_master.exe in the folder of your own copy.'
    Add-Type -AssemblyName System.Windows.Forms
    $ask = New-Object System.Windows.Forms.OpenFileDialog
    $ask.Title = 'Your copy: game_scarlett_master.exe'
    $ask.Filter = 'game_scarlett_master.exe|game_scarlett_master.exe'
    if ($ask.ShowDialog() -ne [System.Windows.Forms.DialogResult]::OK) { Stop-Here 'Nothing chosen.' }
    $Game = $ask.FileName
  }
  if ($Game -match '%') { Stop-Here "The folder has a % in its name: rename it. $Game" }
  Set-Content -LiteralPath $kept $Game -Encoding UTF8
  if ((Get-FileHash -LiteralPath $Game -Algorithm SHA256).Hash -ne 'E95020B2FA4A721DB3DF59FDECF75621730AC559D8835252F6C3B658D5A08993') {
    Write-Host 'This is not the version geneva was made for (1.0.2.1): it may not start, or go wrong in odd ways.' -ForegroundColor Yellow
  }
}

# --- the first start or a later one: the title's own list of its pipelines is written by the first
$first = -not (Test-Path -LiteralPath (Join-Path $cache 'pipelines\created-pipelines.bin'))

# --- a folder for this run
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$out = Join-Path $here "reports\$stamp"
New-Item -ItemType Directory -Force $out | Out-Null
$settings = Join-Path $out 'settings.txt'
$lines = $set + '# this run' + "compile_journal = $out\compile-journal.txt"
if ('timing' -in $Words) { $lines += 'arc_pass_times = 1', 'arc_timers = phases', 'card_marks = 1' }
# (Six compiles side by side: with 10 to 12 the driver's compiler ended two runs. Only where thousands are compiled.)
$few = @(if (-not ($lines -match '^\s*pipeline_workers\s*=')) { 'pipeline_workers = 6' })
if ($first) { $lines += $few }
[IO.File]::WriteAllLines($settings, [string[]]$lines)

# What long runs before this one used: compiled behind the loading screen or before the start, not at its first use in a street.
$pipelines = Join-Path $cache 'pipelines'
function Add-Known {
  New-Item -ItemType Directory -Force $pipelines | Out-Null
  $known = @{ 'used-compute.txt' = 'used-compute.txt'; 'drawn.txt' = 'drawn-pipelines.txt'; 'quads.txt' = 'quad-pipelines.txt' }
  foreach ($list in $known.Keys) {
    $wanted = Join-Path $pipelines $known[$list]
    if (-not (Test-Path -LiteralPath $wanted)) { Copy-Item -LiteralPath (Join-Path $here "lists\$list") -Destination $wanted }
  }
}
Add-Known

# (Settings come from the file alone; a switch left in the environment would change what the log holds, or stop the start.)
Get-ChildItem env: | Where-Object { $_.Name -like 'LARP_*' -or $_.Name -eq 'RUST_LOG' } | ForEach-Object { Remove-Item "env:$($_.Name)" }

$os = Get-CimInstance Win32_OperatingSystem
$room = [math]::Round((Get-PSDrive -Name (Split-Path -Qualifier $here).TrimEnd(':')).Free / 1GB)
$freeGb = [math]::Round($os.FreePhysicalMemory / 1MB, 1)
$about = @(
  "geneva: $((Get-FileHash -LiteralPath $exe).Hash.Substring(0, 16).ToLower())"
  "started: $(Get-Date -Format o), words: $($Words -join ' ')"
  "windows: $($os.Caption) $($os.Version)"
  "processor: $((Get-CimInstance Win32_Processor | Select-Object -First 1).Name.Trim())"
  "memory: $([math]::Round($os.TotalVisibleMemorySize / 1MB)) GB, free $freeGb GB"
  "room on this drive: $room GB"
)
$wait = (Get-ItemProperty -LiteralPath 'HKLM:\SYSTEM\CurrentControlSet\Control\GraphicsDrivers' -ErrorAction SilentlyContinue).TdrDelay
$about += "Windows waits for the card: $(if ($null -eq $wait) { '2 s, as it comes' } else { "$wait s, set by hand" })"
$modes = 'SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock', 'SOFTWARE\Policies\Microsoft\Windows\Appx' | ForEach-Object { (Get-ItemProperty -LiteralPath "HKLM:\$_" -ErrorAction SilentlyContinue).AllowDevelopmentWithoutDevLicense }
$about += "Windows' developer mode: $(if ($modes -contains 1) { 'on' } else { 'off' })"
$about += Get-CimInstance Win32_VideoController | ForEach-Object { "card: $($_.Name), driver $($_.DriverVersion), $(([string]$_.PNPDeviceID).Split('\')[1])" }
$computer = Join-Path $out 'computer.txt'
$about | Set-Content -LiteralPath $computer
$about | Write-Host

# (What a program says on its error channel must not end this script: hence Continue.)
$ErrorActionPreference = 'Continue'
$read = & $exe --config $settings config 2>&1 | ForEach-Object { "$_" }
$code = $LASTEXITCODE
$ErrorActionPreference = 'Stop'
$read | Set-Content -LiteralPath (Join-Path $out 'settings-as-read.txt')
if ($code) {
  $read | Select-Object -Last 4 | Write-Host
  Stop-Here 'settings.ini was refused, for the reason above. Each key may stand there once: change its line, do not add a second one. "unknown key": a line of another version, take it out.'
}

# --- what the player wants changed: kept beside the saves, read by every start
if ('check' -notin $Words -and 'look' -notin $Words) {
  $ErrorActionPreference = 'Continue'
  & $exe --config $settings settings --before-a-start 2>&1 | ForEach-Object { "$_" } | Write-Host
  $code = $LASTEXITCODE
  $ErrorActionPreference = 'Stop'
  if ($code -eq 3) { Write-Host 'The settings were closed: nothing was started.'; exit 0 }
  # (Windows' developer mode was switched on: geneva has put away what was made without it.)
  if (-not $first -and -not (Test-Path -LiteralPath (Join-Path $pipelines 'created-pipelines.bin'))) {
    $first = $true
    Add-Known
    [IO.File]::WriteAllLines($settings, [string[]]@($lines + $few))
  }
}

if ($first -and $room -lt 20) { Write-Host 'Less than 20 GB free on this drive: the first start may not fit.' -ForegroundColor Yellow }
if ('check' -in $Words) {
  # The title mapped and bound, its options and the upscaler asked for, and nothing of it run.
  $ErrorActionPreference = 'Continue'
  $tried = & $exe --config $settings run $Game 2>&1 | ForEach-Object { "$_" }
  $code = $LASTEXITCODE
  $ErrorActionPreference = 'Stop'
  $tried | Set-Content -LiteralPath (Join-Path $out 'tried.txt')
  if ($code) { $tried | Select-Object -Last 3 | Write-Host; Stop-Here 'A start would fail, for the reason above.' }
  $tried | Where-Object { $_ -match '^(title  |console|settings|dlss)' } | Write-Host
  Write-Host "Check only: nothing was started. $(if ($first) { 'The next start is the first one: it compiles.' } else { 'Pipelines are saved.' }) $out"
  exit 0
}
if ($first -and 'look' -in $Words) { Stop-Here 'Nothing to look over yet: the first start writes down what there is to compile.' }

# --- later starts: the saved pipelines looked over first, so that none is compiled while the title waits (11 s here; the
# second start still makes 10,500 forms of the models' pipelines, 2 minutes; a new graphics driver refuses the old ones, then all are compiled again)
if (-not $first) {
  $builder = Join-Path $here 'geneva-build.exe'
  Copy-Item -LiteralPath $exe -Destination $builder -Force
  $quiet = Join-Path $out 'look-settings.txt'
  [IO.File]::WriteAllLines($quiet, [string[]]@($lines + $few | ForEach-Object { if ($_ -match '^\s*compile_journal\s*=') { "compile_journal = $out\look-journal.txt" } else { $_ } }))
  $list = Join-Path $here 'lists\used-draws.txt'
  Write-Host ''
  Write-Host 'Looking over the saved pipelines: some seconds, at the second start about 2 minutes.'
  foreach ($pass in 1..3) {
    $began = Get-Date
    $p = Start-Process -FilePath $builder -WorkingDirectory $here -NoNewWindow -PassThru -RedirectStandardOutput "$out\look.txt" -RedirectStandardError "$out\look.log" `
      -ArgumentList ('--config "{0}" load-listed --ask 0 --refresh 0 --plain "{1}"' -f $quiet, $list)
    $null = $p.Handle # (kept open, or the exit code is lost)
    try { $p.PriorityClass = 'BelowNormal' } catch { }
    $short = $false
    while (-not $p.WaitForExit(1000)) {
      if ((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1MB -lt 2) { $short = $true; $p.Kill(); $p.WaitForExit(); break }
    }
    $said = [string](Get-Content -LiteralPath "$out\look.txt" -ErrorAction SilentlyContinue | Where-Object { $_ -like 'after a start of*' } | Select-Object -Last 1)
    if ($short -or $p.ExitCode -ne 0 -or $said -notmatch 'pipelines loaded (\d+), compiled (\d+)') {
      Write-Host "The look over the saved pipelines did not end well ($(if ($short) { 'memory ran short' } else { "code $($p.ExitCode)" }), see $out\look.log). The title starts all the same." -ForegroundColor Yellow
      break
    }
    Write-Host ('Saved pipelines: {0} there, {1} compiled just now, {2:n0} s' -f $Matches[1], $Matches[2], ((Get-Date) - $began).TotalSeconds)
    if ([int]$Matches[2] -eq 0) { break }
  }
  if ('look' -in $Words) { exit 0 }
  $freeGb = [math]::Round((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1MB, 1)
}
$want = 18
foreach ($l in $lines) { if ($l -match '^\s*free_memory_wanted\s*=\s*(\d+)') { $want = [int]$Matches[1] } }
if ($freeGb -lt $want -and 'anyway' -notin $Words) {
  Stop-Here "Only $freeGb GB of memory free, $want wanted (free_memory_wanted in settings.ini). On a 32 GB laptop 22 were good: close the browser first, or start with: play.cmd anyway"
}

Write-Host ''
if ($first) { Write-Host 'The first start compiles some 10,200 pipelines while it loads (about 9 minutes until you stand in the world on an Arc 140T): let it work.' }
Write-Host 'Leave this window open. Close the title as usual (or with Alt+F4) and the log is packed here.'
Write-Host 'If it hangs, end geneva in the Task Manager: the log is packed all the same.'

# --- the run. The log goes straight into a file, through cmd: nothing in between can slow it. The driver keeps a file of its own for each
# program name and loads all of it at every start (half a gigabyte after the first start's compiling), so the first start goes under
# another name than the later ones.
$program = $exe
if ($first) { $program = Join-Path $here 'geneva-first.exe'; Copy-Item -LiteralPath $exe -Destination $program -Force }
$log = Join-Path $out 'play.log'
$line = '/d /s /c ""{0}" --config "{1}" run "{2}" --execute > "{3}" 2>&1"' -f $program, $settings, $Game, $log
$run = Start-Process -FilePath $env:ComSpec -ArgumentList $line -WorkingDirectory $here -NoNewWindow -PassThru
$null = $run.Handle
# (Only now: a program started by one of low priority gets the same.)
try { (Get-Process -Id $PID).PriorityClass = 'BelowNormal' } catch { }
$memory = Join-Path $out 'memory.csv'
'time,free_MB,program_private_MB,program_in_memory_MB,card_own_MB,card_shared_MB' | Set-Content -LiteralPath $memory
$seen = [ordered]@{} # (the title can start itself again in a new process: the last one's code counts)
while ($true) {
  $p = @(Get-Process -Name 'geneva', 'geneva-first' -ErrorAction SilentlyContinue)
  foreach ($one in $p) { if (-not $seen.Contains("$($one.Id)")) { try { $null = $one.Handle } catch { }; $seen["$($one.Id)"] = $one } }
  if ($run.HasExited -and -not $p.Count) { break }
  try {
    $m = (Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1KB
    $own = 0; $shared = 0
    foreach ($one in $p) {
      foreach ($c in Get-CimInstance Win32_PerfFormattedData_GPUPerformanceCounters_GPUProcessMemory -Filter "Name LIKE 'pid_$($one.Id)_%'") { $own += $c.DedicatedUsage; $shared += $c.SharedUsage }
    }
    '{0:HH:mm:ss},{1:0},{2:0},{3:0},{4:0},{5:0}' -f (Get-Date), $m, (($p | Measure-Object PrivateMemorySize64 -Sum).Sum / 1MB), (($p | Measure-Object WorkingSet64 -Sum).Sum / 1MB), ($own / 1MB), ($shared / 1MB) |
      Add-Content -LiteralPath $memory
  } catch { }
  # (Every 20 s: asking Windows for the card's memory takes 0.2 s of a processor.)
  if ($run.HasExited) { Start-Sleep -Seconds 20 } else { $null = $run.WaitForExit(20000) }
}
$codes = @($seen.Values | ForEach-Object { try { '0x{0:X8}' -f $_.ExitCode } catch { 'unknown' } }) -join ', then '
if (-not $codes) { $codes = '0x{0:X8}' -f $run.ExitCode } # (ended before it was seen)
Add-Content -LiteralPath $computer "ended: $(Get-Date -Format o), code $codes"
$bad = [bool]$run.ExitCode
if ($seen.Count) { try { if (@($seen.Values)[-1].ExitCode) { $bad = $true } } catch { } }
if ($bad) {
  Write-Host ''
  Write-Host "It ended with an error (code $codes). The last lines of its log:" -ForegroundColor Yellow
  Get-Content -LiteralPath $log -Tail 5 -Encoding UTF8 -ErrorAction SilentlyContinue | Write-Host
}
Remove-Item -LiteralPath (Join-Path $here 'geneva-first.exe') -ErrorAction SilentlyContinue
Write-Host ''
Save-Report $out
if ($first) { Write-Host 'That was the first start. The next ones look the saved pipelines over first and compile what is still missing: judge the speed from the second start on.' }
