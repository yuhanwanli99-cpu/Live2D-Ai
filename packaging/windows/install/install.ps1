<#
.SYNOPSIS
  Per-user Windows installation and upgrade for Live2D-Ai.
.NOTES
  0 成功；2 输入/校验失败；3 有进程在运行；4 已安装，快捷方式失败；
  5 目录切换失败，旧版保留；6 无法完成事务；7 已安装，启动失败。
#>
[CmdletBinding()]
param(
  [string]$SourceDir,
  [string]$InstallDir = '',
  [string]$DesktopDir = '',
  [string]$StartMenuDir = '',
  [switch]$ForceStop,
  [switch]$NoLaunch,
  [switch]$NoShortcut,
  [switch]$DryRun
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'install-common.ps1')
$lock = $null
$stage = ''
$backup = ''

function Stop-Install([int]$code, [string]$reason) {
  Write-Host "[install] $reason" -ForegroundColor Red
  exit $code
}

function Confirm-PayloadEntry([string]$path, $entry) {
  $file = Get-Item -LiteralPath $path -Force
  if ($file.PSIsContainer -or $file.Length -ne [long]$entry.bytes -or
      (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $entry.sha256) {
    throw "文件大小或哈希不符：$($entry.path)"
  }
}

function Read-Payload([string]$source) {
  Assert-PlainPath (Join-Path $source 'pack-manifest.json')
  $manifest = Read-InstallManifest $source
  if ($manifest.platform -cne 'windows-x86_64' -or
      [string]$manifest.variant -notmatch '^[a-z0-9][a-z0-9-]*$' -or
      $manifest.files -isnot [array] -or $manifest.files.Count -eq 0) {
    throw '发行清单缺少 Windows 平台、包类型或文件列表。'
  }

  $names = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
  $bootstrap = @('pack-manifest.json', 'install.ps1', 'install-and-launch.cmd')
  foreach ($entry in $manifest.files) {
    $relative = [string]$entry.path
    if ($relative -in $bootstrap -or $relative -eq '.install-info.json' -or
        $entry.bytes -isnot [ValueType] -or [string]$entry.bytes -notmatch '^\d+$' -or
        [string]$entry.sha256 -notmatch '^[a-f0-9]{64}$' -or -not $names.Add($relative)) {
      throw "清单文件记录无效或重复：$relative"
    }
    foreach ($segment in $relative.Split('/')) {
      if (-not $segment -or $segment -match '[<>:"\\|?*\x00-\x1f]|[. ]$' -or
          $segment -match '^(CON|PRN|AUX|NUL|COM[1-9¹²³]|LPT[1-9¹²³])(\.|$)') {
        throw "清单文件的相对路径无效：$relative"
      }
    }
    $path = Join-Path $source $relative
    Assert-PlainPath $path
    Confirm-PayloadEntry $path $entry
  }
  foreach ($required in $Live2DProgramFiles + $Live2DMaintenanceFiles + @('file_selector_windows_plugin.dll', 'live2d-ai.toml')) {
    if (-not $names.Contains($required)) { throw "发行清单缺少必需文件：$required" }
  }
  foreach ($file in Get-PlainTreeFiles $source) {
    $relative = $file.FullName.Substring($source.Length + 1).Replace('\', '/')
    if ($relative -notin $bootstrap -and -not $names.Contains($relative)) {
      throw "安装来源包含清单之外的文件：$relative"
    }
  }
  return $manifest
}

function Set-InstallShortcut([string]$path, [string]$target, [string]$workingDirectory) {
  New-Item -ItemType Directory -Path (Split-Path -Parent $path) -Force | Out-Null
  Assert-PlainPath $path
  $shell = New-Object -ComObject WScript.Shell
  $shortcut = $shell.CreateShortcut($path)
  if ($shortcut.TargetPath -and -not [string]::Equals($shortcut.TargetPath, $target, [StringComparison]::OrdinalIgnoreCase)) {
    throw "已有同名快捷方式指向另一个安装目录：$path"
  }
  $shortcut.TargetPath = $target
  $shortcut.WorkingDirectory = $workingDirectory
  $shortcut.Save()
}

try {
  try {
    if (-not $SourceDir) { $SourceDir = $PSScriptRoot }
    $source = Get-LocalFullPath $SourceDir
    if (-not $InstallDir) { $InstallDir = Join-Path $env:LOCALAPPDATA 'Live2D-Ai' }
    $install = Get-LocalFullPath $InstallDir
    $parent = Split-Path -Parent $install
    Assert-SeparateDirectories $source $install
    Assert-PlainPath $source
    Assert-PlainPath $install
    $manifest = Read-Payload $source
    if (Test-Path -LiteralPath $install) { Assert-ManagedInstall $install -AllowLegacy }
  } catch { Stop-Install 2 $_.Exception.Message }

  if ($DryRun) {
    Write-Host "[install] 预览：$($manifest.version)；$source → $install；不会停止进程、加锁或写入文件。"
    exit 0
  }

  try {
    New-Item -ItemType Directory -Path $parent -Force | Out-Null
    $lock = Open-InstallLock $install
    if (Test-Path -LiteralPath $install) { Assert-ManagedInstall $install -AllowLegacy }
  } catch { Stop-Install 2 "无法打开安装事务：$($_.Exception.Message)" }
  try { Stop-InstallProcesses $install -ForceStop:$ForceStop }
  catch { Stop-Install 3 $_.Exception.Message }

  $stage = Join-Path $parent ('.live2d-ai-stage-' + [guid]::NewGuid().ToString('N'))
  New-Item -ItemType Directory -Path $stage | Out-Null
  foreach ($entry in $manifest.files) {
    $target = Join-Path $stage $entry.path
    New-Item -ItemType Directory -Path (Split-Path -Parent $target) -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $source $entry.path) -Destination $target
    Confirm-PayloadEntry $target $entry
  }
  Copy-Item -LiteralPath (Join-Path $source 'pack-manifest.json') -Destination $stage
  if (Test-Path -LiteralPath $install) { Copy-InstallUserData $install $stage }
  [ordered]@{
    product = $Live2DProduct
    version = [string]$manifest.version
    variant = [string]$manifest.variant
    installed_at = (Get-Date).ToUniversalTime().ToString('o')
    manifest = 'pack-manifest.json'
    install_root = $install
  } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $stage '.install-info.json') -Encoding UTF8

  # Check again after copying in case the application restarted while files were staged.
  try { Stop-InstallProcesses $install }
  catch { Stop-Install 3 $_.Exception.Message }
  try {
    if (Test-Path -LiteralPath $install) {
      $backup = $install + '.backup-' + (Get-Date).ToString('yyyyMMdd-HHmmssfff')
      [IO.Directory]::Move($install, $backup)
    }
    [IO.Directory]::Move($stage, $install)
    $stage = ''
  } catch {
    $failure = $_.Exception.Message
    if ($backup -and (Test-Path -LiteralPath $backup) -and -not (Test-Path -LiteralPath $install)) {
      try { [IO.Directory]::Move($backup, $install) }
      catch { Stop-Install 6 "无法恢复旧安装，请保留备份 $backup。$($_.Exception.Message)" }
    }
    Stop-Install 5 "无法切换安装目录：$failure"
  }

  $launcher = Join-Path $install 'live2d-ai-launcher.exe'
  $shortcutFailures = @()
  if (-not $NoShortcut) {
    if (-not $DesktopDir) { $DesktopDir = [Environment]::GetFolderPath('Desktop') }
    if (-not $StartMenuDir) { $StartMenuDir = [Environment]::GetFolderPath('Programs') }
    try { Set-InstallShortcut (Join-Path $DesktopDir 'Live2D-Ai.lnk') $launcher $install }
    catch { $shortcutFailures += $_.Exception.Message }
    try { Set-InstallShortcut (Join-Path $StartMenuDir 'Live2D-Ai.lnk') $launcher $install }
    catch { $shortcutFailures += $_.Exception.Message }
    try { Set-InstallShortcut (Get-MaintenanceShortcutPath $StartMenuDir) (Join-Path $install 'uninstall.cmd') $env:TEMP }
    catch { $shortcutFailures += $_.Exception.Message }
  }

  # Startup is separate from the committed installation. Other maintenance can proceed.
  $lock.Dispose()
  $lock = $null
  Write-Host "[install] 安装完成：$install"
  if ($backup) { Write-Host "[install] 旧版本备份：$backup" }
  $launchFailure = ''
  if (-not $NoLaunch) {
    try { Start-Process -FilePath $launcher -WorkingDirectory $install | Out-Null }
    catch { $launchFailure = $_.Exception.Message }
  }
  foreach ($message in $shortcutFailures) { Write-Warning "已安装，快捷方式未创建：$message" }
  if ($launchFailure) {
    Write-Warning "已安装，请手动双击 $launcher。启动失败：$launchFailure"
    exit 7
  }
  if ($shortcutFailures.Count -gt 0) { exit 4 }
  exit 0
} catch {
  Stop-Install 6 $_.Exception.Message
} finally {
  if ($stage -and (Test-Path -LiteralPath $stage)) {
    Assert-PlainPath $stage
    $null = Get-PlainTreeFiles $stage
    Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
  }
  if ($lock) { $lock.Dispose() }
}
