<#
.SYNOPSIS
  Live2D-Ai 原生 Windows 卸载（per-user，可保留用户数据）。
.NOTES
  退出码：0 成功；2 输入/锁失败；3 进程仍在运行；5 删除失败。
#>
[CmdletBinding()]
param(
  [string]$InstallDir = '',
  [string]$DesktopDir = '',
  [switch]$ForceStop,
  [switch]$KeepData,
  [switch]$DryRun
)

$ErrorActionPreference = 'Stop'
$LockStream = $null

function Write-Step([string]$message) { Write-Host "[uninstall] $message" }
function Stop-WithCode([int]$code, [string]$message) {
  Write-Host "[uninstall] 错误：$message" -ForegroundColor Red
  exit $code
}
function Resolve-FullPath([string]$path) {
  if (-not $path) { return '' }
  return ([System.IO.Path]::GetFullPath($path)).TrimEnd([System.IO.Path]::DirectorySeparatorChar)
}
function Get-InstallProcesses([string]$installDir) {
  $prefix = $installDir + '\'
  try {
    return @(Get-CimInstance Win32_Process -ErrorAction Stop |
      Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith($prefix, [System.StringComparison]::OrdinalIgnoreCase) } |
      ForEach-Object { [pscustomobject]@{ Id = [int]$_.ProcessId; Name = [string]$_.Name } })
  } catch {
    return @()
  }
}

function Copy-UserData([string]$from, [string]$to) {
  New-Item -ItemType Directory -Path $to -Force | Out-Null
  foreach ($name in @('live2d-ai.toml', '.env', 'mods.json', 'model_registry.json')) {
    $src = Join-Path $from $name
    if (Test-Path -LiteralPath $src) { Copy-Item -LiteralPath $src -Destination (Join-Path $to $name) -Force }
  }
  foreach ($rel in @('assets\models', 'mods-packages', 'logs', 'home')) {
    $src = Join-Path $from $rel
    if (Test-Path -LiteralPath $src) {
      $dst = Join-Path $to $rel
      if (-not (Test-Path -LiteralPath $dst)) { New-Item -ItemType Directory -Path $dst -Force | Out-Null }
      Get-ChildItem -LiteralPath $src -Force | ForEach-Object {
        Copy-Item -LiteralPath $_.FullName -Destination $dst -Recurse -Force
      }
    }
  }
}

try {
  $install = Resolve-FullPath $InstallDir
  if (-not $install) { $install = Join-Path $env:LOCALAPPDATA 'Live2D-Ai' }
  if (-not (Test-Path -LiteralPath $install)) { Stop-WithCode 2 "安装目录不存在：$install" }
  if (-not $DesktopDir) { $DesktopDir = [Environment]::GetFolderPath('Desktop') }
  $desktop = Resolve-FullPath $DesktopDir

  $running = @(Get-InstallProcesses $install)
  if ($running.Count -gt 0) {
    $list = ($running | ForEach-Object { "$($_.Name)(PID $($_.Id))" }) -join '、'
    if (-not $ForceStop) {
      Stop-WithCode 3 "安装目录下仍有进程在运行：$list。请先关闭；或加 -ForceStop。"
    }
    foreach ($p in $running) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
    Start-Sleep -Milliseconds 800
  }

  $lockPath = "$install.install.lock"
  if ($DryRun) {
    Write-Step "[DryRun] 将删除：$install；桌面快捷方式：$(Join-Path $desktop 'Live2D-Ai.lnk')；保留用户数据：$([bool]$KeepData)"
    exit 0
  }
  try {
    $LockStream = [System.IO.File]::Open($lockPath, [System.IO.FileMode]::OpenOrCreate,
      [System.IO.FileAccess]::ReadWrite, [System.IO.FileShare]::None)
  } catch {
    Stop-WithCode 2 "另一个安装/卸载正在进行（锁：$lockPath）。"
  }

  $userDataBackup = ''
  if ($KeepData) {
    $userDataBackup = Join-Path $env:LOCALAPPDATA ('Live2D-Ai-userdata-' + (Get-Date).ToString('yyyyMMdd-HHmmss'))
    Write-Step "保留用户数据到：$userDataBackup"
    Copy-UserData $install $userDataBackup
  }

  $lnk = Join-Path $desktop 'Live2D-Ai.lnk'
  if (Test-Path -LiteralPath $lnk) { Remove-Item -LiteralPath $lnk -Force }

  $removing = $install + '.removing-' + (Get-Date).ToString('yyyyMMdd-HHmmss')
  try {
    [System.IO.Directory]::Move($install, $removing)
    Remove-Item -LiteralPath $removing -Recurse -Force
  } catch {
    Stop-WithCode 5 "删除安装目录失败：$($_.Exception.Message)（目录在 $removing）"
  }

  Write-Step '卸载完成'
  if ($userDataBackup) { Write-Step "用户数据已保留：$userDataBackup" }
  exit 0
} catch {
  Write-Host "[uninstall] 未预期失败：$($_.Exception.Message)" -ForegroundColor Red
  exit 6
} finally {
  if ($LockStream) {
    try { $LockStream.Dispose() } catch { }
    Remove-Item -LiteralPath "$install.install.lock" -Force -ErrorAction SilentlyContinue
  }
}
