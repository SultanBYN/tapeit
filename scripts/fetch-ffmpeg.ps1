# Download the pinned FFmpeg build for a Rust target triple into
# src-tauri/binaries/ffmpeg-<triple>[.exe] (the Tauri externalBin sidecar),
# verifying its SHA-256.
#
#   .\scripts\fetch-ffmpeg.ps1                          # host triple (from rustc)
#   .\scripts\fetch-ffmpeg.ps1 -Target x86_64-pc-windows-msvc
#
# Bundled builds are GPLv3 (libx264); see src-tauri/licenses/FFmpeg-NOTICE.txt.
# Keep this table in sync with scripts/fetch-ffmpeg.sh.
param([string]$Target)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'  # Invoke-WebRequest is very slow with the progress bar

$Release = 'https://github.com/eugeneware/ffmpeg-static/releases/download/b6.1.1'
$Builds = @{
  'x86_64-pc-windows-msvc'   = @{ Asset = 'ffmpeg-win32-x64';    Sha = '04e1307997530f9cf2fe35cba2ca7e8875ca91da02f89d6c7243df819c94ad00'; Ext = '.exe' }
  'aarch64-apple-darwin'     = @{ Asset = 'ffmpeg-darwin-arm64'; Sha = 'a90e3db6a3fd35f6074b013f948b1aa45b31c6375489d39e572bea3f18336584'; Ext = '' }
  'x86_64-apple-darwin'      = @{ Asset = 'ffmpeg-darwin-x64';   Sha = 'ebdddc936f61e14049a2d4b549a412b8a40deeff6540e58a9f2a2da9e6b18894'; Ext = '' }
  'x86_64-unknown-linux-gnu' = @{ Asset = 'ffmpeg-linux-x64';    Sha = 'e7e7fb30477f717e6f55f9180a70386c62677ef8a4d4d1a5d948f4098aa3eb99'; Ext = '' }
}

if (-not $Target) {
  $hostLine = (rustc -vV) | Where-Object { $_ -like 'host:*' }
  if (-not $hostLine) { throw 'fetch-ffmpeg: could not determine the host triple; pass -Target' }
  $Target = $hostLine.Substring(5).Trim()
}
$build = $Builds[$Target]
if (-not $build) { throw "fetch-ffmpeg: no pinned FFmpeg build for target '$Target'" }

$destDir = Join-Path (Split-Path -Parent $PSScriptRoot) 'src-tauri\binaries'
$dest = Join-Path $destDir "ffmpeg-$Target$($build.Ext)"
New-Item -ItemType Directory -Force -Path $destDir | Out-Null

function Get-Sha256([string]$Path) { (Get-FileHash -Algorithm SHA256 -Path $Path).Hash.ToLowerInvariant() }

if ((Test-Path $dest) -and (Get-Item $dest).Length -gt 0 -and (Get-Sha256 $dest) -eq $build.Sha) {
  Write-Host "fetch-ffmpeg: $dest is up to date"
  exit 0
}

$tmp = Join-Path $destDir ".ffmpeg-download.$PID"
try {
  Write-Host "fetch-ffmpeg: downloading $($build.Asset) for $Target"
  Invoke-WebRequest -UseBasicParsing -Uri "$Release/$($build.Asset)" -OutFile $tmp

  $actual = Get-Sha256 $tmp
  if ($actual -ne $build.Sha) {
    throw "fetch-ffmpeg: SHA-256 mismatch for $($build.Asset)`n  expected $($build.Sha)`n  actual   $actual"
  }
  Move-Item -Force -Path $tmp -Destination $dest
  Write-Host "fetch-ffmpeg: wrote $dest ($((Get-Item $dest).Length) bytes)"
} finally {
  if (Test-Path $tmp) { Remove-Item -Force $tmp }
}
