# sender のビルドに使う FFmpeg（NVENC / libopus 有効、LGPL 共有版）を sender/vendor/ffmpeg に用意する。
# バージョンを変えるときは、下の3つを揃えて更新する。
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$tag = 'autobuild-2026-11-30-12-45'
$name = 'ffmpeg-n9.1-7-gb19b76de55-win64-lgpl-shared-9.1'
$sha256 = '6a8af335105d39a89a4314b03d913e5e2d37a54301ba3c88e9d4a02b04fdced7'

$vendor = Join-Path (Split-Path $PSScriptRoot -Parent) 'vendor'
$target = Join-Path $vendor 'ffmpeg'
$marker = Join-Path $target '.version'
if ((Test-Path $marker) -and ((Get-Content $marker) -eq $name)) {
    Write-Output "already installed: $name"
    exit 0
}

$work = Join-Path $vendor "tmp-$PID"
New-Item -ItemType Directory -Force $work | Out-Null
try {
    $zip = Join-Path $work 'ffmpeg.zip'
    Invoke-WebRequest -UseBasicParsing -OutFile $zip "https://github.com/BtbN/FFmpeg-Builds/releases/download/$tag/$name.zip"
    $actual = (Get-FileHash $zip -Algorithm SHA256).Hash
    if ($actual -ne $sha256) { throw "SHA-256 mismatch: $actual" }

    Expand-Archive $zip $work
    if (Test-Path $target) { Remove-Item -Recurse -Force $target }
    Move-Item (Join-Path $work $name) $target
    Set-Content -Encoding ascii $marker $name
    Write-Output "installed: $name"
} finally {
    Remove-Item -Recurse -Force $work
}
