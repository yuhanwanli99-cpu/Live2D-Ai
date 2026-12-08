<#
.SYNOPSIS
  Remove a managed Live2D-Ai installation. Use uninstall.cmd for the interactive entry.
.NOTES
  0 成功；2 输入/标识/事务锁失败；3 有进程在运行；5 删除失败；6 无法完成事务。
#>
[CmdletBinding()]
param(
  [string]$InstallDir,
  [string]$DesktopDir = '',
  [string]$StartMenuDir = '',
  [switch]$ForceStop,
  [switch]$KeepData,
  [switch]$DryRun,
  [switch]$Interactive
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'install-common.ps1')
$lock = $null

function Exit-Uninstall([int]$code, [string]$message) {
  Write-Host "[uninstall] $message"
  if ($Interactive -and -not $DryRun) { $null = Read-Host '按 Enter 关闭' }
  exit $code
}

function Remove-ManagedShortcut([string]$link, [string]$target) {
  if (-not (Test-Path -LiteralPath $link -PathType Leaf)) { return }
  Assert-PlainPath $link
  $shell = New-Object -ComObject WScript.Shell
  $shortcut = $shell.CreateShortcut($link)
  if ([string]::Equals($shortcut.TargetPath, $target, [StringComparison]::OrdinalIgnoreCase)) {
    Remove-Item -LiteralPath $link -Force
  }
}

try {
  try {
    if (-not $InstallDir) { $InstallDir = $PSScriptRoot }
    $install = Get-LocalFullPath $InstallDir
    Assert-ManagedInstall $install
    # Before a directory can be moved or recursively deleted, stop on any reparse point.
    $null = Get-PlainTreeFiles $install
  } catch { Exit-Uninstall 2 $_.Exception.Message }

  if ($DryRun) {
    Exit-Uninstall 0 "预览：$install；保留安装目录里的用户数据：$([bool]$KeepData)。未写入文件或停止进程。"
  }
  if ($Interactive) {
    Write-Host "卸载 $Live2DProduct：$install"
    Write-Host '1 保留设置、密钥、模型和功能包的副本，并卸载'
    Write-Host '2 删除此安装目录及其数据，并卸载'
    $choice = Read-Host '输入 1 或 2；按 Enter 取消'
    if ($choice -notin @('1', '2')) { Exit-Uninstall 0 '已取消。' }
    $KeepData = $choice -eq '1'
  }

  # Do not hold the install directory as the current directory while renaming it.
  Set-Location -LiteralPath ([IO.Path]::GetTempPath())
  try {
    $lock = Open-InstallLock $install
    Assert-ManagedInstall $install
  } catch { Exit-Uninstall 2 "无法打开卸载事务：$($_.Exception.Message)" }
  try { Stop-InstallProcesses $install -ForceStop:$ForceStop }
  catch { Exit-Uninstall 3 $_.Exception.Message }

  $stamp = (Get-Date).ToString('yyyyMMdd-HHmmssfff')
  $dataBackup = ''
  if ($KeepData) {
    $dataBackup = $install + '-userdata-' + $stamp
    Write-Host "[uninstall] 保留数据到：$dataBackup"
    New-Item -ItemType Directory -Path $dataBackup | Out-Null
    Copy-InstallUserData $install $dataBackup
  }

  try { Stop-InstallProcesses $install }
  catch { Exit-Uninstall 3 $_.Exception.Message }

  # A sibling rename makes the application unavailable before removing files from disk.
  $removing = $install + '.removing-' + $stamp
  try {
    Assert-PlainPath $install
    $null = Get-PlainTreeFiles $install
    [IO.Directory]::Move($install, $removing)
    Assert-PlainPath $removing
    $null = Get-PlainTreeFiles $removing
    Remove-Item -LiteralPath $removing -Recurse -Force
  } catch {
    $remaining = if (Test-Path -LiteralPath $removing) { $removing } else { $install }
    Exit-Uninstall 5 "无法完全删除程序目录。剩余目录：$remaining。$($_.Exception.Message)"
  }

  if (-not $DesktopDir) { $DesktopDir = [Environment]::GetFolderPath('Desktop') }
  if (-not $StartMenuDir) { $StartMenuDir = [Environment]::GetFolderPath('Programs') }
  try {
    Remove-ManagedShortcut (Join-Path $DesktopDir 'Live2D-Ai.lnk') (Join-Path $install 'live2d-ai-launcher.exe')
    Remove-ManagedShortcut (Join-Path $StartMenuDir 'Live2D-Ai.lnk') (Join-Path $install 'live2d-ai-launcher.exe')
    Remove-ManagedShortcut (Get-MaintenanceShortcutPath $StartMenuDir) (Join-Path $install 'uninstall.cmd')
  } catch { Write-Warning "程序已经卸载；请手动移除旧快捷方式。$($_.Exception.Message)" }
  if ($dataBackup) { Write-Host "[uninstall] 用户数据备份：$dataBackup" }
  Exit-Uninstall 0 '卸载完成。'
} catch {
  Exit-Uninstall 6 $_.Exception.Message
} finally {
  if ($lock) { $lock.Dispose() }
}
