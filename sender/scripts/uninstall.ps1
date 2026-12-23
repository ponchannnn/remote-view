# sender の常駐をやめ、インストールしたファイルを消す。設定ファイルとログは残す。
param([string]$TaskName = 'remote-view-sender')
$ErrorActionPreference = 'Stop'

$installDir = Join-Path $env:LOCALAPPDATA 'Programs\remote-view'
if (Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue) {
    Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
}
Get-Process -Name 'remote-view-sender' -ErrorAction SilentlyContinue |
    Where-Object Path -eq (Join-Path $installDir 'remote-view-sender.exe') |
    ForEach-Object {
        Stop-Process -InputObject $_ -Force
        $_.WaitForExit()
    }
if (Test-Path $installDir) { Remove-Item $installDir -Recurse -Force }
Write-Output 'アンインストールしました。設定ファイルとログは残しています。'
