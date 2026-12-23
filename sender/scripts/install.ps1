# sender を現在のユーザーにインストールし、常駐させる。管理者権限は不要。更新時も同じ手順で上書きする。
#
# Windows サービスは使わない。サービスは独立したセッションで動き、デスクトップの画面を取得できないため。
param([string]$TaskName = 'remote-view-sender')
$ErrorActionPreference = 'Stop'

$source = Join-Path (Split-Path $PSScriptRoot -Parent) 'target\release'
$installDir = Join-Path $env:LOCALAPPDATA 'Programs\remote-view'
$exe = Join-Path $installDir 'remote-view-sender.exe'
$files = @(
    'remote-view-sender.exe'
    'avcodec-63.dll', 'avformat-63.dll', 'avutil-61.dll', 'swresample-7.dll'
) | ForEach-Object { Join-Path $source $_ }
foreach ($file in $files) {
    if (-not (Test-Path $file)) {
        throw "$file がありません。先に cargo build --release を実行してください。"
    }
}

# 動作中の実行ファイルは上書きできないので、先に止める。
if (Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue) {
    Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
}
Get-Process -Name 'remote-view-sender' -ErrorAction SilentlyContinue |
    Where-Object Path -eq $exe |
    ForEach-Object {
        Stop-Process -InputObject $_ -Force
        $_.WaitForExit()
    }

New-Item -ItemType Directory -Force $installDir | Out-Null
Copy-Item $files $installDir -Force

# 1分ごとに起動を試み、動作中なら何もしない。ログオン後の自動起動と、異常終了からの復帰を兼ねる。
$trigger = New-ScheduledTaskTrigger -Once -At (Get-Date) -RepetitionInterval (New-TimeSpan -Minutes 1)
$action = New-ScheduledTaskAction -Execute $exe -WorkingDirectory $installDir
$principal = New-ScheduledTaskPrincipal -UserId "$env:USERDOMAIN\$env:USERNAME" -LogonType Interactive
$settings = New-ScheduledTaskSettingsSet `
    -MultipleInstances IgnoreNew `
    -ExecutionTimeLimit ([TimeSpan]::Zero) `
    -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -DontStopOnIdleEnd `
    -Priority 4 # 既定の 7 は、CPU と I/O の優先度が下げられる
Register-ScheduledTask -TaskName $TaskName -Trigger $trigger -Action $action `
    -Principal $principal -Settings $settings | Out-Null
Start-ScheduledTask -TaskName $TaskName

Write-Output "インストールしました: $installDir"
$config = Join-Path $env:ProgramData 'remote-view\sender.toml'
if (-not (Test-Path $config)) {
    Write-Output "次に、sender.example.toml を $config に置いて編集してください。"
}
Write-Output "ログ: $(Join-Path $env:LOCALAPPDATA 'remote-view\logs')"
