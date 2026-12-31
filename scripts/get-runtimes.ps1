# geneva: fetches the two runtimes the layer needs from their publishers, checks each file against its pinned SHA-256 and puts them in
# runtimes\ (or -To). Nothing else is downloaded, and nothing is run.
#   get-runtimes.ps1 [-To <folder>]
# D3D12\D3D12Core.dll  Microsoft's Direct3D 12 Agility SDK 1.620.2 (the layer needs buffer views by byte offset, ID3D12Device15)
# xess\libxess.dll     Intel's XeSS SDK 3.0.2 (upscaler = xess), and from the same kit
# xess\libxess_fg.dll, xess\libxell.dll   the pictures between the title's own (frame_generator = xess)
[CmdletBinding()]
param([string] $To = '')
$ErrorActionPreference = 'Stop'
# (Started from a window of PowerShell 7 through another program, Windows' own one inherits a list of modules it cannot load: its own list again.)
if ($PSVersionTable.PSVersion.Major -lt 6) { $env:PSModulePath = "$env:ProgramFiles\WindowsPowerShell\Modules;$PSHOME\Modules" }
$ProgressPreference = 'SilentlyContinue'
# (Not as the default above: there $PSScriptRoot is still empty in Windows' own PowerShell.)
if (-not $To) { $To = Join-Path (Split-Path -Parent $PSScriptRoot) 'runtimes' }
# (A whole path: .NET does not go by the folder PowerShell stands in.)
$To = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($To)
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
Add-Type -AssemblyName System.IO.Compression.FileSystem

$sets = @(
  @{ Name = 'Microsoft Direct3D 12 Agility SDK 1.620.2'; Folder = 'D3D12'
    Url = 'https://api.nuget.org/v3-flatcontainer/microsoft.direct3d.d3d12/1.620.2/microsoft.direct3d.d3d12.1.620.2.nupkg'
    Sha = '70489669C2BBEAF318B62D72B0AC3E753D521387BFC848C9763791C4E920BFCC'
    Files = @(
      @('build/native/bin/x64/D3D12Core.dll', 'D3D12Core.dll', '70A6D47D335B4A15180544C01A35B84474522A369DC582D85FE057313A3AEAA0'),
      @('LICENSE.txt', 'LICENSE.txt', 'C30B054818F141F016901BBB6260069BED3BDB0EE30BBAD52F389258EC1A50AF')) },
  @{ Name = 'Intel XeSS SDK 3.0.2'; Folder = 'xess'
    Url = 'https://github.com/intel/xess/releases/download/v3.0.2/XeSS_SDK_3.0.2.zip'
    Sha = '88B8A373F30E33F3558A77A93E634F11B8132FC3047EA1A8EDEEAD32B8471990'
    Files = @(
      @('bin/libxess.dll', 'libxess.dll', '251659DD84A3E84DE67C886A4186E01F3ECA49B00641906FE38BB6B807E5D5B7'),
      @('bin/libxess_fg.dll', 'libxess_fg.dll', 'EC5E0C65E075570C6EDE72618BB666D0BE0C2E10B2EA9762C0FE8CB8E375AB27'),
      @('bin/libxell.dll', 'libxell.dll', 'D2030DCD694FDA8F2EC7E044B13E6DB8F0B56D4BA9113A5EFAD334E3F3DED8C7'),
      @('LICENSE.txt', 'LICENSE-XeSS.txt', '784BE42C39A4A4D03CF85D88E15E59D75828FCA773CE45B8DBFFFBD7EAF208DF')) }
)
foreach ($set in $sets) {
  $folder = Join-Path $To $set.Folder
  $open = @($set.Files | Where-Object { $f = Join-Path $folder $_[1]; -not (Test-Path -LiteralPath $f) -or (Get-FileHash -LiteralPath $f -Algorithm SHA256).Hash -ne $_[2] })
  if (-not $open.Count) { "there already: $($set.Name)"; continue }
  New-Item -ItemType Directory -Force $folder | Out-Null
  $archive = Join-Path ([IO.Path]::GetTempPath()) ("geneva-" + [guid]::NewGuid().ToString('N') + '.zip')
  try {
    "fetching $($set.Name)"
    Invoke-WebRequest -Uri $set.Url -OutFile $archive -UseBasicParsing
    if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $set.Sha) { throw "$($set.Name): the archive is not the pinned one. Nothing was taken from it." }
    $zip = [IO.Compression.ZipFile]::OpenRead($archive)
    try {
      foreach ($file in $set.Files) {
        # (Archives name their entries with / or \, some under a folder of their own.)
        $entry = @($zip.Entries | Where-Object { $n = $_.FullName.Replace('\', '/'); $n -eq $file[0] -or $n.EndsWith('/' + $file[0]) } | Sort-Object { $_.FullName.Length })[0]
        if (-not $entry) { throw "$($set.Name): no $($file[0]) in the archive" }
        $part = Join-Path $folder ($file[1] + '.part')
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $part, $true)
        if ((Get-FileHash -LiteralPath $part -Algorithm SHA256).Hash -ne $file[2]) { Remove-Item -LiteralPath $part; throw "$($set.Name): $($file[1]) is not the pinned one" }
        Move-Item -LiteralPath $part -Destination (Join-Path $folder $file[1]) -Force
        "  $($set.Folder)\$($file[1])"
      }
    } finally { $zip.Dispose() }
  } finally { Remove-Item -LiteralPath $archive -ErrorAction SilentlyContinue }
}
