<#
.SYNOPSIS
  Live2D-Ai 0.8 原生 Windows 安装/升级事务（per-user，可回滚）。

.DESCRIPTION
  设计目标（对应交接 B 批）：
  - 先完整校验、再暂存、最后整目录原子换入；失败回滚旧目录，不留下半安装状态；
  - 升级不覆盖用户数据（.env / live2d-ai.toml / mods.json / model_registry.json /
    assets\models\ / mods-packages\ / logs\ / home\）；
  - 运行中的启动器/宿主必须处理：默认拒绝并给可操作提示，-ForceStop 才结束进程；
  - 快捷方式失败不静默：安装保留，但退出码 4 并打印可操作原因；
  - 安装锁防并发；stale lock 有上限；
  - -DryRun 只校验并打印计划，不改动磁盘。

.PARAMETER SourceDir
  解压后的 payload 目录（含 live2d-ai-launcher.exe / live2d-ai-desktop.exe / pack-manifest.json）。

.PARAMETER InstallDir
  安装目录；缺省 %LOCALAPPDATA%\Live2D-Ai。

.PARAMETER DesktopDir
  桌面目录；缺省系统桌面。测试可指向临时目录。

.PARAMETER ForceStop
  安装目录下的进程仍在运行时，结束它们继续安装（默认拒绝）。

.PARAMETER NoLaunch
  安装完成后不自动启动启动器。

.PARAMETER NoShortcut
  不创建桌面快捷方式（ZIP 用户/测试用）。

.PARAMETER DryRun
  只校验并打印计划，不修改磁盘。

.NOTES
  退出码：0 成功；2 输入/校验失败；3 有进程在运行；4 已安装但快捷方式失败；
  5 事务失败且已回滚；6 其他未预期失败（会尽量回滚）。
#>
[CmdletBinding()]
param(
  [string]$SourceDir = $PSScriptRoot,
  [string]$InstallDir = '',
  [string]$DesktopDir = '',
  [switch]$ForceStop,
  [switch]$NoLaunch,
  [switch]$NoShortcut,
  [switch]$DryRun
)

$ErrorActionPreference = 'Stop'
$LockStream = $null
$StageRoot = ''
$BackupPath = ''

function Write-Step([string]$message) {
  Write-Host "[install] $message"
}

function Stop-WithCode([int]$code, [string]$message) {
  Write-Host "[install] 错误：$message" -ForegroundColor Red
  exit $code
}

function Get-Sha256([string]$path) {
  return (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Resolve-FullPath([string]$path) {
  if (-not $path) { return '' }
  $full = [System.IO.Path]::GetFullPath($path)
  return $full.TrimEnd([System.IO.Path]::DirectorySeparatorChar)
}

function Test-Payload([string]$source) {
  foreach ($name in @('live2d-ai-launcher.exe', 'live2d-ai-desktop.exe', 'pack-manifest.json')) {
    if (-not (Test-Path -LiteralPath (Join-Path $source $name))) {
      Stop-WithCode 2 "payload 缺 $name：$source"
    }
  }
  $manifestPath = Join-Path $source 'pack-manifest.json'
  $manifest = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
  if (-not $manifest.version) { Stop-WithCode 2 'pack-manifest.json 缺 version' }
  $bad = @()
  foreach ($entry in $manifest.files) {
    $rel = [string]$entry.path
    if (-not $rel -or $rel.Contains('..')) { Stop-WithCode 2 "manifest 路径非法：$rel" }
    $file = Join-Path $source ($rel -replace '/', '\')
    if (-not (Test-Path -LiteralPath $file)) { $bad += "缺文件 $rel"; continue }
    $info = Get-Item -LiteralPath $file
    if ($entry.bytes -and $info.Length -ne [int64]$entry.bytes) { $bad += "大小不符 $rel"; continue }
    if ($entry.sha256 -and (Get-Sha256 $file) -ne ([string]$entry.sha256).ToLowerInvariant()) {
      $bad += "哈希不符 $rel"
    }
  }
  if ($bad.Count -gt 0) {
    Stop-WithCode 2 ("payload 校验失败：" + (($bad | Select-Object -First 5) -join '；'))
  }
  return $manifest
}

function Get-InstallProcesses([string]$installDir) {
  $prefix = $installDir + '\'
  $result = @()
  try {
    $procs = Get-CimInstance Win32_Process -ErrorAction Stop |
      Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith($prefix, [System.StringComparison]::OrdinalIgnoreCase) }
    foreach ($p in $procs) {
      $result += [pscustomobject]@{ Id = [int]$p.ProcessId; Name = [string]$p.Name; Path = [string]$p.ExecutablePath }
    }
  } catch {
    $result = @()
    try {
      $result = @(Get-Process -ErrorAction Stop | Where-Object {
        try { $_.Path -and $_.Path.StartsWith($prefix, [System.StringComparison]::OrdinalIgnoreCase) } catch { $false }
      } | ForEach-Object { [pscustomobject]@{ Id = $_.Id; Name = $_.ProcessName; Path = $_.Path } })
    } catch {
      $result = @()
    }
  }
  return $result
}

function Acquire-Lock([string]$lockPath, [string]$owner) {
  $parent = Split-Path -Parent $lockPath
  if (-not (Test-Path -LiteralPath $parent)) {
    New-Item -ItemType Directory -Path $parent -Force | Out-Null
  }
  for ($attempt = 0; $attempt -lt 2; $attempt++) {
    try {
      $stream = [System.IO.File]::Open($lockPath, [System.IO.FileMode]::OpenOrCreate,
        [System.IO.FileAccess]::ReadWrite, [System.IO.FileShare]::None)
      $bytes = [System.Text.Encoding]::UTF8.GetBytes("$owner " + (Get-Date).ToUniversalTime().ToString('o'))
      $stream.SetLength(0)
      $stream.Write($bytes, 0, $bytes.Length)
      $stream.Flush()
      return $stream
    } catch {
      if ($attempt -eq 0 -and (Test-Path -LiteralPath $lockPath)) {
        try {
          $age = (Get-Date) - (Get-Item -LiteralPath $lockPath).LastWriteTime
          if ($age.TotalMinutes -gt 30) {
            Write-Host '[install] 发现过期安装锁（>30 分钟），按 stale 处理并重试一次'
            Remove-Item -LiteralPath $lockPath -Force -ErrorAction SilentlyContinue
            continue
          }
        } catch { }
      }
      Stop-WithCode 2 "另一个安装/卸载正在进行（锁：$lockPath）。请等它结束后重试。"
    }
  }
  Stop-WithCode 2 "无法获取安装锁：$lockPath"
}

function Move-Directory([string]$from, [string]$to) {
  if ([System.IO.Directory]::Exists($from)) {
    [System.IO.Directory]::Move($from, $to)
  }
}

function Copy-PreservedData([string]$fromInstall, [string]$toStage) {
  if (-not (Test-Path -LiteralPath $fromInstall)) { return }
  $files = @('live2d-ai.toml', '.env', 'mods.json', 'model_registry.json')
  foreach ($name in $files) {
    $src = Join-Path $fromInstall $name
    if (Test-Path -LiteralPath $src) {
      Copy-Item -LiteralPath $src -Destination (Join-Path $toStage $name) -Force
    }
  }
  $dirs = @('assets\models', 'mods-packages', 'logs', 'home')
  foreach ($rel in $dirs) {
    $src = Join-Path $fromInstall $rel
    if (Test-Path -LiteralPath $src) {
      $dst = Join-Path $toStage $rel
      if (-not (Test-Path -LiteralPath $dst)) { New-Item -ItemType Directory -Path $dst -Force | Out-Null }
      # 合并而不是整目录复制：目标目录已存在时 Copy-Item dir dst 会复制成 dstdir。
      Get-ChildItem -LiteralPath $src -Force | ForEach-Object {
        Copy-Item -LiteralPath $_.FullName -Destination $dst -Recurse -Force
      }
    }
  }
}

function Create-Shortcut([string]$target, [string]$workingDir, [string]$desktop) {
  $lnk = Join-Path $desktop 'Live2D-Ai.lnk'
  $shell = New-Object -ComObject WScript.Shell
  $shortcut = $shell.CreateShortcut($lnk)
  $shortcut.TargetPath = $target
  $shortcut.WorkingDirectory = $workingDir
  $shortcut.Description = 'Live2D-Ai'
  $shortcut.Save()
  if (-not (Test-Path -LiteralPath $lnk)) { throw "快捷方式未生成：$lnk" }
  return $lnk
}

try {
  $source = Resolve-FullPath $SourceDir
  if (-not (Test-Path -LiteralPath $source)) { Stop-WithCode 2 "SourceDir 不存在：$source" }
  $install = Resolve-FullPath $InstallDir
  if (-not $install) { $install = Join-Path $env:LOCALAPPDATA 'Live2D-Ai' }
  $parent = Split-Path -Parent $install
  if (-not $parent) { Stop-WithCode 2 "InstallDir 非法：$install" }
  if (-not $DesktopDir) {
    $DesktopDir = [Environment]::GetFolderPath('Desktop')
  }
  $desktop = Resolve-FullPath $DesktopDir

  Write-Step "校验 payload：$source"
  $manifest = Test-Payload $source
  $version = [string]$manifest.version
  Write-Step "payload 校验通过：$([string]$manifest.product) $version ($($manifest.files.Count) 个文件)"

  $running = @(Get-InstallProcesses $install)
  if ($running.Count -gt 0) {
    $list = ($running | ForEach-Object { "$($_.Name)(PID $($_.Id))" }) -join '、'
    if (-not $ForceStop) {
      Stop-WithCode 3 "安装目录下仍有进程在运行：$list。请先关闭启动器/会话窗口；或重新运行并加 -ForceStop。"
    }
    Write-Step "结束运行中的进程：$list"
    foreach ($p in $running) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
    $deadline = (Get-Date).AddSeconds(8)
    do {
      Start-Sleep -Milliseconds 200
      $still = @(Get-InstallProcesses $install)
    } until ($still.Count -eq 0 -or (Get-Date) -gt $deadline)
    if ($still.Count -gt 0) { Stop-WithCode 3 "进程未能结束：$(($still | ForEach-Object { $_.Id }) -join ',')。请手动关闭后重试。" }
  }

  $lockPath = "$install.install.lock"
  $LockStream = Acquire-Lock $lockPath ("install " + $PID)

  if ($DryRun) {
    Write-Step "[DryRun] 计划："
    Write-Host "  源        : $source"
    Write-Host "  安装目录  : $install"
    Write-Host "  版本      : $version"
    Write-Host "  快捷方式  : $(if ($NoShortcut) { '不创建' } else { Join-Path $desktop 'Live2D-Ai.lnk' })"
    Write-Host "  备份      : $(if (Test-Path -LiteralPath $install) { '会保留为 ' + $install + '.backup-<ts>' } else { '（全新安装，无旧目录）' })"
    exit 0
  }

  if (-not (Test-Path -LiteralPath $parent)) { New-Item -ItemType Directory -Path $parent -Force | Out-Null }
  $StageRoot = Join-Path $parent ('.live2d-ai-stage-' + [guid]::NewGuid().ToString('N').Substring(0, 10))
  New-Item -ItemType Directory -Path $StageRoot -Force | Out-Null
  Write-Step "暂存：$StageRoot"
  Get-ChildItem -LiteralPath $source -Force | Where-Object {
    $_.Name -notin @('install.ps1', 'install-and-launch.cmd', 'uninstall.ps1')
  } | ForEach-Object {
    Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $StageRoot $_.Name) -Recurse -Force
  }

  # 暂存后再按 manifest 校验一次（防复制损坏）。
  Write-Step '复验暂存文件'
  $stageBad = @()
  foreach ($entry in $manifest.files) {
    $rel = ([string]$entry.path) -replace '/', '\'
    $file = Join-Path $StageRoot $rel
    if (-not (Test-Path -LiteralPath $file)) { $stageBad += "缺 $rel"; continue }
    if ($entry.sha256 -and (Get-Sha256 $file) -ne ([string]$entry.sha256).ToLowerInvariant()) { $stageBad += "哈希不符 $rel" }
  }
  if ($stageBad.Count -gt 0) { Stop-WithCode 2 ("暂存校验失败：" + (($stageBad | Select-Object -First 5) -join '；')) }

  if (Test-Path -LiteralPath $install) {
    Write-Step '迁移用户数据（升级不覆盖 .env/配置/模型/功能包/日志）'
    Copy-PreservedData $install $StageRoot
  }

  $installInfo = [ordered]@{
    product      = [string]$manifest.product
    version      = $version
    variant      = [string]$manifest.variant
    installed_at = (Get-Date).ToUniversalTime().ToString('o')
    manifest     = 'pack-manifest.json'
  }
  $installInfo | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $StageRoot '.install-info.json') -Encoding UTF8

  try {
    if (Test-Path -LiteralPath $install) {
      $BackupPath = $install + '.backup-' + (Get-Date).ToString('yyyyMMdd-HHmmss')
      Write-Step "备份旧目录：$BackupPath"
      Move-Directory $install $BackupPath
    }
    Write-Step "提交新目录：$install"
    Move-Directory $StageRoot $install
    $StageRoot = ''
  } catch {
    $message = $_.Exception.Message
    Write-Host "[install] 事务失败，开始回滚：$message" -ForegroundColor Red
    try {
      if ((Test-Path -LiteralPath $BackupPath) -and -not (Test-Path -LiteralPath $install)) {
        Move-Directory $BackupPath $install
      }
    } catch {
      Write-Host "[install] 回滚失败：$($_.Exception.Message)（旧目录在 $BackupPath）" -ForegroundColor Red
      exit 6
    }
    Stop-WithCode 5 "安装失败，已回滚旧目录。原因：$message"
  }

  $shortcutError = ''
  if (-not $NoShortcut) {
    try {
      if (-not (Test-Path -LiteralPath $desktop)) { New-Item -ItemType Directory -Path $desktop -Force | Out-Null }
      $lnk = Create-Shortcut (Join-Path $install 'live2d-ai-launcher.exe') $install $desktop
      Write-Step "快捷方式：$lnk"
    } catch {
      $shortcutError = $_.Exception.Message
    }
  }

  if (-not $NoLaunch) {
    try {
      Start-Process -FilePath (Join-Path $install 'live2d-ai-launcher.exe') -WorkingDirectory $install | Out-Null
      Write-Step '已启动启动器'
    } catch {
      Write-Step "启动失败（安装已完成）：$($_.Exception.Message)"
    }
  }

  Write-Step "安装完成：$install（$version）"
  if ($BackupPath) { Write-Step "旧版本备份：$BackupPath（确认新版本正常后可自行删除）" }
  if ($shortcutError) {
    Write-Host "[install] 已安装，但创建桌面快捷方式失败：$shortcutError" -ForegroundColor Yellow
    Write-Host "[install] 可手动把 $install\live2d-ai-launcher.exe 发到桌面快捷方式。" -ForegroundColor Yellow
    exit 4
  }
  exit 0
} catch {
  $message = $_.Exception.Message
  Write-Host "[install] 未预期失败：$message" -ForegroundColor Red
  exit 6
} finally {
  if ($LockStream) {
    try { $LockStream.Dispose() } catch { }
    Remove-Item -LiteralPath "$install.install.lock" -Force -ErrorAction SilentlyContinue
  }
  if ($StageRoot -and (Test-Path -LiteralPath $StageRoot)) {
    Remove-Item -LiteralPath $StageRoot -Recurse -Force -ErrorAction SilentlyContinue
  }
}
