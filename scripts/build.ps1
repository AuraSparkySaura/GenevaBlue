# geneva: builds the layer and lays out the folder it runs from.
#   build.ps1 [-Out <folder>] [-Zip] [-Diagnostics] [-SkipBuild]
# Needs: Rust (the version of larp\rust-toolchain.toml), Visual Studio's C++ build tools, a Windows SDK (its dxc.exe compiles the shaders; the
# variable DXC names another one), and the two runtimes (get-runtimes.ps1, once).
# -Zip packs the folder as geneva-<version>-win64.zip with SHA256SUMS.txt beside it. -Diagnostics: the build with F8, dumps and trials by hand (slower).
[CmdletBinding()]
param([string] $Out = '', [switch] $Zip, [switch] $Diagnostics, [switch] $SkipBuild)
$ErrorActionPreference = 'Stop'
# (Started from a window of PowerShell 7 through another program, Windows' own one inherits a list of modules it cannot load: its own list again.)
if ($PSVersionTable.PSVersion.Major -lt 6) { $env:PSModulePath = "$env:ProgramFiles\WindowsPowerShell\Modules;$PSHOME\Modules" }
$root = Split-Path -Parent $PSScriptRoot
if (-not $Out) { $Out = Join-Path $root 'dist\geneva' }
# (A whole path: .NET does not go by the folder PowerShell stands in.)
$Out = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Out).TrimEnd('\')
if ($Out -eq $root) { throw 'Not into the source folder itself: its lists and scripts would be replaced' }
$target = $env:CARGO_TARGET_DIR
if (-not $target) { $target = Join-Path $root 'larp\target' }
$runtimes = Join-Path $root 'runtimes'

if (-not $SkipBuild) {
  if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { throw 'No cargo: install Rust from https://rustup.rs first.' }
  $flags = @('build', '--release', '--locked', '-p', 'larp')
  if ($Diagnostics) { $flags += '--features', 'larp/diagnostics' }
  Push-Location (Join-Path $root 'larp')
  try { & cargo @flags; if ($LASTEXITCODE) { throw "The build failed (exit code $LASTEXITCODE)" } } finally { Pop-Location }
}
$exe = Join-Path $target 'release\larp.exe'
if (-not (Test-Path -LiteralPath $exe)) { throw "No $exe" }
foreach ($f in 'D3D12\D3D12Core.dll', 'xess\libxess.dll', 'xess\libxess_fg.dll', 'xess\libxell.dll', 'xess\LICENSE-XeSS.txt') {
  if (-not (Test-Path -LiteralPath (Join-Path $runtimes $f))) { throw "No runtimes\${f}: run scripts\get-runtimes.ps1 once" }
}

# --- the folder. Only what is laid out here is replaced: cache, data and reports of earlier runs stay.
New-Item -ItemType Directory -Force $Out | Out-Null
foreach ($d in 'lists', 'shaders', 'D3D12', 'xess', 'scripts') { $p = Join-Path $Out $d; if (Test-Path -LiteralPath $p) { Remove-Item -LiteralPath $p -Recurse -Force } }
Copy-Item -LiteralPath $exe -Destination (Join-Path $Out 'geneva.exe') -Force
Copy-Item -LiteralPath (Join-Path $root 'config\arc-140t.ini') -Destination (Join-Path $Out 'settings.ini') -Force
Copy-Item -LiteralPath (Join-Path $root 'lists') -Destination $Out -Recurse
New-Item -ItemType Directory -Force (Join-Path $Out 'shaders'), (Join-Path $Out 'scripts') | Out-Null
Copy-Item -LiteralPath (Join-Path $root 'larp\target\shader-replace') -Destination (Join-Path $Out 'shaders\replace') -Recurse
Copy-Item -LiteralPath (Join-Path $root 'larp\target\shader-second') -Destination (Join-Path $Out 'shaders\second') -Recurse
Copy-Item -LiteralPath (Join-Path $runtimes 'D3D12') -Destination $Out -Recurse
Copy-Item -LiteralPath (Join-Path $runtimes 'xess') -Destination $Out -Recurse
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'play.ps1') -Destination (Join-Path $Out 'scripts')
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'play.cmd') -Destination $Out -Force
$text = @{ 'README.md' = 'README.txt'; 'larp\crates\rico\KEYBINDS.txt' = 'KEYS.txt'; 'LICENSE' = 'LICENSE.txt'; 'NOTICES.md' = 'NOTICES.txt'; 'LICENSES-THIRD-PARTY.md' = 'LICENSES-THIRD-PARTY.txt' }
foreach ($t in $text.Keys) { Copy-Item -LiteralPath (Join-Path $root $t) -Destination (Join-Path $Out $text[$t]) -Force }

# --- the settings read once, by the program itself
$ErrorActionPreference = 'Continue'
$read = & (Join-Path $Out 'geneva.exe') --config (Join-Path $Out 'settings.ini') config 2>&1 | ForEach-Object { "$_" }
$code = $LASTEXITCODE
$ErrorActionPreference = 'Stop'
if ($code) { $read | Select-Object -Last 4 | Write-Host; throw 'The settings were refused' }
"laid out: $Out"
"geneva.exe $((Get-FileHash -LiteralPath (Join-Path $Out 'geneva.exe') -Algorithm SHA256).Hash.ToLower())"

if ($Zip) {
  # (Only what was laid out above: a launcher wants one program in the zip, and saves, caches and reports are nobody else's.)
  $ours = @('geneva.exe', 'settings.ini', 'play.cmd', 'lists', 'shaders', 'D3D12', 'xess', 'scripts') + @($text.Values)
  $top = @(Get-ChildItem -LiteralPath $Out | Where-Object { $_.Name -in $ours })
  $version = [regex]::Match([IO.File]::ReadAllText((Join-Path $root 'larp\Cargo.toml')), '(?m)^version\s*=\s*"([^"]+)"').Groups[1].Value
  $name = "geneva-$version-win64.zip"
  $zipFile = Join-Path (Split-Path -Parent $Out) $name
  if (Test-Path -LiteralPath $zipFile) { Remove-Item -LiteralPath $zipFile }
  # (Entry by entry, names with /: Compress-Archive of Windows' own PowerShell writes \, which some unpackers take for a part of the name.)
  Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
  $from = (Resolve-Path -LiteralPath $Out).ProviderPath.TrimEnd('\') + '\'
  # (Not $zip: PowerShell takes that for the switch -Zip, which can hold no archive.)
  $archive = [IO.Compression.ZipFile]::Open($zipFile, 'Create')
  try {
    foreach ($f in $top | ForEach-Object { if ($_.PSIsContainer) { Get-ChildItem -LiteralPath $_.FullName -Recurse -File } else { $_ } } | Sort-Object FullName) {
      $null = [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $f.FullName, $f.FullName.Substring($from.Length).Replace('\', '/'), 'Optimal')
    }
  } finally { $archive.Dispose() }
  # (With the line ends sha256sum -c wants.)
  [IO.File]::WriteAllText((Join-Path (Split-Path -Parent $Out) 'SHA256SUMS.txt'), "$((Get-FileHash -LiteralPath $zipFile -Algorithm SHA256).Hash.ToLower())  $name`n")
  "packed: $zipFile ($([math]::Round((Get-Item -LiteralPath $zipFile).Length / 1MB, 1)) MB)"
}
