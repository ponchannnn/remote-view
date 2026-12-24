# sender の常駐をやめ、インストールしたファイルを消す。設定ファイルとログは残す。
param([string]$TaskName = 'remote-view-sender')
$ErrorActionPreference = 'Stop'
# 消すフォルダの中から実行されると、使用中になって消せない。
Set-Location $env:TEMP
[Environment]::CurrentDirectory = $env:TEMP

$installDir = Join-Path $env:LOCALAPPDATA 'Programs\remote-view'
if (Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue) {
    Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
}
Get-Process -Name 'remote-view-launcher', 'remote-view-sender' -ErrorAction SilentlyContinue |
    Where-Object { $_.Path -and (Split-Path $_.Path) -eq $installDir } |
    Sort-Object Name |
    ForEach-Object {
        Stop-Process -InputObject $_ -Force
        $_.WaitForExit()
    }
Remove-Item "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$TaskName" -Recurse -ErrorAction SilentlyContinue
if (Test-Path $installDir) { Remove-Item $installDir -Recurse -Force }
Write-Output 'アンインストールしました。設定ファイルとログは残しています。'
