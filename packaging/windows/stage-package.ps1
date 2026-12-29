# The CLI and the desktop launcher are built separately. Check the actual files
# before packaging so a stale target directory cannot silently label an old build.
param(
  [Parameter(Mandatory)] [string] $Directory,
  [string] $Version,
  [ValidateSet("x64", "arm64", "")] [string] $Arch = $env:SNAPOLEON_WINDOWS_ARCH
)
$ErrorActionPreference = "Stop"
if (-not $Version) {
  $config = Get-Content -LiteralPath (Join-Path $PSScriptRoot "Packager.toml") -Raw
  if ($config -notmatch '(?m)^version\s*=\s*"([^"]+)"') { throw "Missing Windows package version" }
  $Version = $Matches[1]
}
if (-not $Arch) {
  $hostInfo = rustc -vV
  if ($hostInfo -match '^host: aarch64-pc-windows-msvc$') { $Arch = "arm64" }
  elseif ($hostInfo -match '^host: x86_64-pc-windows-msvc$') { $Arch = "x64" }
  else { throw "Set SNAPOLEON_WINDOWS_ARCH to x64 or arm64 for this toolchain" }
}
$machine = if ($Arch -eq "arm64") { 0xAA64 } else { 0x8664 }
foreach ($name in "snapoleon.exe", "snapoleon-gui.exe") {
  $file = Get-Item -LiteralPath (Join-Path $Directory $name)
  $info = $file.VersionInfo
  if ($info.OriginalFilename -ne $name -or $info.ProductVersion -ne $Version) {
    throw "Expected $name $Version, found $($info.OriginalFilename) $($info.ProductVersion). Rebuild both binaries."
  }
  # The PE machine field follows the four-byte signature at e_lfanew.
  $reader = [IO.BinaryReader]::new($file.OpenRead())
  try {
    $reader.BaseStream.Position = 0x3c
    $reader.BaseStream.Position = $reader.ReadUInt32()
    if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne $machine) {
      throw "$name is not a Windows $Arch executable"
    }
  } finally { $reader.Dispose() }
}
python -I -S -X utf8 (Join-Path $PSScriptRoot "stage-notices.py") $Directory $Arch
if ($LASTEXITCODE -ne 0) { throw "Failed to package Sokol notices" }
