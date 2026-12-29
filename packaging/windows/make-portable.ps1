<#
 Builds the portable zip with the desktop launcher, CLI, notices and an empty `portable` marker file.
 Requires Python 3 and the rust-docs component for the Sokol dependency licenses.
 snap_core::paths detects the marker next to the executable and keeps config, data,
 history and captures in .\data instead of %APPDATA% / %LOCALAPPDATA%.

 usage: make-portable.ps1 -Exe target\release\snapoleon.exe -Version 0.1.0 -Arch x64 -Out dist
#>
param(
  [Parameter(Mandatory)] [string] $Exe,
  [Parameter(Mandatory)] [ValidatePattern('^[0-9A-Za-z][0-9A-Za-z.+-]*$')] [string] $Version,
  [ValidateSet("x64", "arm64")] [string] $Arch = "x64",
  [string] $Out = "dist"
)
$ErrorActionPreference = "Stop"
$name = "Snapoleon-$Version-windows-$Arch-portable"
# A concurrent package must never clean up another build's files, even for the same version.
New-Item -ItemType Directory -Force $Out | Out-Null
$outDir = (Get-Item -LiteralPath $Out).FullName
$stage = Join-Path $outDir ([IO.Path]::GetRandomFileName())
New-Item -ItemType Directory -Path $stage | Out-Null
try {
  $dir = Join-Path $stage "Snapoleon"
  New-Item -ItemType Directory -Force $dir | Out-Null
  Copy-Item $Exe (Join-Path $dir "snapoleon.exe")
  Copy-Item (Join-Path (Split-Path $Exe) "snapoleon-gui.exe") $dir
  New-Item -ItemType File (Join-Path $dir "portable") | Out-Null
  Copy-Item (Join-Path $PSScriptRoot "..\..\LICENSE-MIT") $dir
  Copy-Item (Join-Path $PSScriptRoot "..\..\LICENSE-APACHE") $dir
  python -I -S -X utf8 (Join-Path $PSScriptRoot "stage-notices.py") $dir $Arch
  if ($LASTEXITCODE -ne 0) { throw "Failed to package Sokol notices" }
  $readme = @(
    "Snapoleon portable",
    "Open snapoleon-gui.exe for the desktop app. Use snapoleon.exe in a terminal. Settings, history and captures are stored in the 'data' folder next to it.",
    "Move the 'portable' file and the 'data' folder elsewhere to switch to a normal per-user profile."
  )
  Set-Content (Join-Path $dir "README-portable.txt") $readme
  # Avoid the backslash entry names that Windows PowerShell 5.1's Compress-Archive writes.
  Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
  $zip = Join-Path $outDir "$name.zip"
  $tmp = Join-Path $stage "$name.zip"
  $archive = [IO.Compression.ZipFile]::Open($tmp, [IO.Compression.ZipArchiveMode]::Create)
  try {
    foreach ($f in Get-ChildItem -LiteralPath $dir -File) {
      [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $f.FullName, "Snapoleon/$($f.Name)") | Out-Null
    }
  } finally { $archive.Dispose() }
  if ([IO.File]::Exists($zip)) {
    [IO.File]::Replace($tmp, $zip, (Join-Path $stage "previous.zip"))
  } else {
    [IO.File]::Move($tmp, $zip)
  }
  Write-Host $zip
} finally {
  Remove-Item -LiteralPath $stage -Recurse -Force
}
