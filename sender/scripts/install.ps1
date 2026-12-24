# sender を現在のユーザーにインストールし、常駐させる。管理者権限は不要。更新時も同じ手順で上書きする。
#
# Windows サービスは使わない。サービスは独立したセッションで動き、デスクトップの画面を取得できないため。
param(
    [string]$TaskName = 'remote-view-sender',
    # 省略すると、必要なときに画面で聞く。
    [string]$ConnectionCode,
    [switch]$SkipFirewall
)
$ErrorActionPreference = 'Stop'
# 原因だけを表示して終わる。
trap {
    Write-Output "エラー：$_"
    exit 1
}

# 接続コードから URL と token を取り出す。形式は docs/protocol.md。
function Read-ConnectionCode([string]$Text) {
    $parts = ($Text -replace '\s').Split('.')
    if ($parts.Count -ne 3 -or $parts[0] -cne 'rv1' -or $parts[1] -notmatch '^[\w-]+$') {
        throw '接続コードの形式が正しくありません。'
    }
    $body = $parts[1].Replace('-', '+').Replace('_', '/')
    $body += '=' * ((4 - $body.Length % 4) % 4)
    try { $bytes = [Convert]::FromBase64String($body) } catch { throw '接続コードの形式が正しくありません。' }
    $sha = [Security.Cryptography.SHA256]::Create().ComputeHash($bytes)
    if ((-join ($sha[0..3] | ForEach-Object { $_.ToString('x2') })) -cne $parts[2]) {
        throw '接続コードが途中で欠けているか、変わっています。もう一度コピーしてください。'
    }
    $url, $token = [Text.Encoding]::UTF8.GetString($bytes).Split("`n")
    # 設定ファイルの引用符を壊す文字は受け付けない。
    if ($url -notmatch "^wss?://[^\s']+$" -or $token -notmatch "^[^\s']+$") {
        throw '接続コードの内容が正しくありません。'
    }
    @{ Url = $url; Token = $token }
}

$root = Split-Path $PSScriptRoot -Parent
# 配布用の zip では app、リポジトリでは target\release にある。
$source = @('app', 'target\release') | ForEach-Object { Join-Path $root $_ } |
    Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $source) { throw '実行ファイルがありません。先に cargo build --release を実行してください。' }
$installDir = Join-Path $env:LOCALAPPDATA 'Programs\remote-view'
$exe = Join-Path $installDir 'remote-view-sender.exe'
# sender を起動し、自動更新のときにファイルを入れ替える。
$launcher = Join-Path $installDir 'remote-view-launcher.exe'
$files = @(
    'remote-view-sender.exe', 'remote-view-launcher.exe'
    'avcodec-63.dll', 'avformat-63.dll', 'avutil-61.dll', 'swresample-7.dll'
) | ForEach-Object { Join-Path $source $_ }
foreach ($file in $files) {
    if (-not (Test-Path $file)) {
        throw "$file がありません。"
    }
}

# 設定。すでにあれば変えない。
$configDir = Join-Path $env:ProgramData 'remote-view'
$config = Join-Path $configDir 'sender.toml'
if (Test-Path $config) {
    Write-Output "既存の設定をそのまま使います: $config"
} else {
    New-Item -ItemType Directory -Force $configDir | Out-Null
    $template = Join-Path $root 'sender.toml'
    # 設定入りで作った zip なら、それを使う。見本のままなら接続コードを聞く。
    if ((Test-Path $template) -and
        (Get-Content $template -Raw -Encoding UTF8) -notmatch 'rv\.example\.com|signaling\.env の') {
        Copy-Item $template $config
    } else {
        if ($ConnectionCode) {
            $connection = Read-ConnectionCode $ConnectionCode
        } else {
            Write-Output 'RPi のセットアップの最後に表示された接続コード（rv1. で始まる文字列）が必要です。'
        }
        while (-not $connection) {
            $text = Read-Host '接続コードを貼り付けて Enter（やめるときは何も入れずに Enter）'
            if (-not $text) { throw '接続コードが入力されませんでした。' }
            try { $connection = Read-ConnectionCode $text } catch { Write-Output "$_" }
        }
        $lines = "signaling_url = '$($connection.Url)'", "token = '$($connection.Token)'"
        # BOM を付けない。sender が読めなくなる。
        [IO.File]::WriteAllLines($config, $lines)
    }
    Write-Output "設定を置きました: $config"
}
# token を含むので、自分、管理者、SYSTEM だけが読めるようにする。
$me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
icacls $config /inheritance:r /grant:r "*${me}:F" '*S-1-5-32-544:F' '*S-1-5-18:F' | Out-Null
if ($LASTEXITCODE -ne 0) { throw "$config の読み取りを制限できません。" }

# 動作中の実行ファイルは上書きできないので、先に止める。
if (Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue) {
    Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
}
# launcher を先に止めないと、sender が起動し直されることがある。
Get-Process -Name 'remote-view-launcher', 'remote-view-sender' -ErrorAction SilentlyContinue |
    Where-Object Path -in $launcher, $exe |
    Sort-Object Name |
    ForEach-Object {
        Stop-Process -InputObject $_ -Force
        $_.WaitForExit()
    }

New-Item -ItemType Directory -Force $installDir | Out-Null
Copy-Item $files $installDir -Force
Copy-Item (Join-Path $PSScriptRoot 'uninstall.ps1') $installDir -Force
# 途中だった自動更新は取り消す。
$updateDir = Join-Path $installDir 'update'
if (Test-Path $updateDir) { Remove-Item $updateDir -Recurse -Force }

# ファイアウォールの確認画面を、最初の視聴のときではなくここで出す。答えると規則ができる。
$hasRule = {
    [bool](Get-NetFirewallApplicationFilter -ErrorAction SilentlyContinue |
        Where-Object Program -eq $exe)
}
if (-not $SkipFirewall -and -not (& $hasRule)) {
    Write-Output 'ファイアウォールの確認画面が出たら「許可」を押してください（最大60秒待ちます）。'
    Start-Process $exe '--request-firewall' -Wait
    $until = (Get-Date).AddSeconds(60)
    while (-not (& $hasRule) -and (Get-Date) -lt $until) { Start-Sleep -Seconds 1 }
    if (-not (& $hasRule)) {
        Write-Output '応答がありませんでした。最初の視聴のときに、もう一度表示されることがあります。'
    }
}

# Windows の「インストールされているアプリ」からアンインストールできるようにする。
$uninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$TaskName"
New-Item $uninstallKey -Force | Out-Null
$uninstall = "powershell -NoProfile -ExecutionPolicy Bypass -File `"$installDir\uninstall.ps1`""
if ($TaskName -ne 'remote-view-sender') { $uninstall += " -TaskName `"$TaskName`"" }
@{
    DisplayName = 'Remote View（送信側）'
    DisplayIcon = $exe
    InstallLocation = $installDir
    UninstallString = $uninstall
}.GetEnumerator() | ForEach-Object { Set-ItemProperty $uninstallKey $_.Key $_.Value }
@('NoModify', 'NoRepair') | ForEach-Object { Set-ItemProperty $uninstallKey $_ 1 -Type DWord }

if (-not (Test-Path "$env:SystemRoot\System32\nvEncodeAPI64.dll")) {
    Write-Output '注意：NVIDIA のドライバーが見つかりません。映像を送るには NVIDIA の GPU が必要です。'
}

# 1分ごとに起動を試み、動作中なら何もしない。ログオン後の自動起動と、異常終了からの復帰を兼ねる。
$trigger = New-ScheduledTaskTrigger -Once -At (Get-Date) -RepetitionInterval (New-TimeSpan -Minutes 1)
$action = New-ScheduledTaskAction -Execute $launcher -WorkingDirectory $installDir
$principal = New-ScheduledTaskPrincipal -UserId "$env:USERDOMAIN\$env:USERNAME" -LogonType Interactive
$settings = New-ScheduledTaskSettingsSet `
    -MultipleInstances IgnoreNew `
    -ExecutionTimeLimit ([TimeSpan]::Zero) `
    -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -DontStopOnIdleEnd `
    -Priority 4 # 既定の 7 は、CPU と I/O の優先度が下げられる
Register-ScheduledTask -TaskName $TaskName -Trigger $trigger -Action $action `
    -Principal $principal -Settings $settings | Out-Null
# 今回の起動より後のログだけを見られるよう、起動前の行数を覚えておく。
$logDir = Join-Path $env:LOCALAPPDATA 'remote-view\logs'
$readLog = {
    Get-ChildItem $logDir -Filter '*.log' -ErrorAction SilentlyContinue | Sort-Object Name |
        ForEach-Object { Get-Content $_.FullName -Encoding UTF8 }
}
$oldLines = @(& $readLog).Count
Start-ScheduledTask -TaskName $TaskName

Write-Output "インストールしました: $installDir"

# サーバーに登録できたかを、ログで確かめる。
$until = (Get-Date).AddSeconds(20)
do {
    Start-Sleep -Seconds 1
    $recent = @(& $readLog | Select-Object -Skip $oldLines)
    $registered = [bool]($recent -match '登録しました')
} until ($registered -or (Get-Date) -gt $until)
if ($registered) {
    Write-Output '完了：サーバーに接続できました。receiver の一覧にこの PC が出ます。'
} else {
    Write-Output "サーバーに接続できていません。設定を直すと自動で再接続します: $config"
    Write-Output '接続コードを入れ直すときは、このファイルを消してから、もう一度セットアップを実行してください。'
    $recent | Select-Object -Last 5
}
Write-Output "ログ: $logDir"
