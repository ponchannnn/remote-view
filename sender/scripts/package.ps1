# 別の PC に入れるためのセットアップ exe を作る。同じ内容の zip も作り、自動更新で使う。
#
# sender/sender.toml があれば、その設定も入れる。このファイルは token を含み、git には入らない。
$ErrorActionPreference = 'Stop'

$root = Split-Path $PSScriptRoot -Parent
Push-Location $root
try {
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw 'ビルドに失敗しました。' }
} finally {
    Pop-Location
}

$stage = Join-Path $root 'target\package\remote-view-sender'
$zip = Join-Path $root 'target\remote-view-sender.zip'
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Force "$stage\app", "$stage\scripts" | Out-Null
$files = 'remote-view-sender.exe', 'remote-view-launcher.exe', 'avcodec-63.dll', 'avformat-63.dll', 'avutil-61.dll', 'swresample-7.dll'
Copy-Item ($files | ForEach-Object { Join-Path $root "target\release\$_" }) "$stage\app"
Copy-Item (Join-Path $root 'vendor\ffmpeg\LICENSE.txt') "$stage\app\FFmpeg-LICENSE.txt"
Copy-Item "$PSScriptRoot\install.ps1", "$PSScriptRoot\uninstall.ps1" "$stage\scripts"
Copy-Item "$PSScriptRoot\setup.cmd", "$PSScriptRoot\uninstall.cmd" $stage

$config = Join-Path $root 'sender.toml'
$hasConfig = Test-Path $config
Copy-Item $(if ($hasConfig) { $config } else { Join-Path $root 'sender.example.toml' }) "$stage\sender.toml"
Compress-Archive $stage $zip -Force
# zip を後ろにつなげ、1つの exe でセットアップできるようにする。
$setup = Join-Path $root 'target\remote-view-sender-setup.exe'
$output = [IO.File]::Create($setup)
try {
    foreach ($part in (Join-Path $root 'target\release\remote-view-setup.exe'), $zip) {
        $bytes = [IO.File]::ReadAllBytes($part)
        $output.Write($bytes, 0, $bytes.Length)
    }
} finally {
    $output.Close()
}
# token の写しを残さない。
Remove-Item $stage -Recurse -Force

Write-Output "作成しました: $setup"
Write-Output "作成しました: $zip"
if ($hasConfig) {
    Write-Output '注意：token が入っています。他人に渡したり、公開の場所に置いたりしないでください。'
} else {
    Write-Output 'sender\sender.toml がないので、見本の設定を入れました。セットアップ中に入力します。'
}
