# Shared by the Windows Setup bootstrap and the installed uninstaller.
$Live2DProduct = 'Live2D-Ai'
$Live2DProgramFiles = @('live2d-ai-desktop.exe', 'live2d-ai-launcher.exe', 'flutter_windows.dll', 'data/app.so')
$Live2DMaintenanceFiles = @('install-common.ps1', 'uninstall.ps1', 'uninstall.cmd')
$Live2DVersionPattern = '^\d+\.\d+\.\d+(-[0-9A-Za-z][0-9A-Za-z.-]*)?$'

function Get-LocalFullPath([string]$path) {
  $full = [IO.Path]::GetFullPath($path)
  if ($full -notmatch '^[A-Za-z]:\\.+') { throw "请使用本地磁盘上的非根目录：$full" }
  return $full.TrimEnd('\', '/')
}

function Assert-PlainPath([string]$full) {
  $path = $full
  while ($path) {
    $item = Get-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
    if ($item -and ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
      throw "目录或文件是链接、联接或其他重解析点：$path"
    }
    $path = [IO.Path]::GetDirectoryName($path)
  }
}

function Get-PlainTreeFiles([string]$directory) {
  foreach ($item in Get-ChildItem -LiteralPath $directory -Force) {
    if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
      throw "目录或文件是链接、联接或其他重解析点：$($item.FullName)"
    }
    if ($item.PSIsContainer) { Get-PlainTreeFiles $item.FullName }
    else { $item }
  }
}

function Assert-SeparateDirectories([string]$first, [string]$second) {
  $comparison = [StringComparison]::OrdinalIgnoreCase
  if (($first + '\').StartsWith($second + '\', $comparison) -or
      ($second + '\').StartsWith($first + '\', $comparison)) {
    throw '安装来源与安装目录必须分开，且不能相互包含。'
  }
}

function Read-InstallManifest([string]$install) {
  $path = Join-Path $install 'pack-manifest.json'
  $manifest = Get-Content -LiteralPath $path -Raw -Encoding UTF8 | ConvertFrom-Json
  if ($manifest.product -cne $Live2DProduct -or [string]$manifest.version -notmatch $Live2DVersionPattern) {
    throw "无法确认目录属于 $Live2DProduct：$install"
  }
  return $manifest
}

function Assert-ManagedInstall([string]$install, [switch]$AllowLegacy) {
  if (-not (Test-Path -LiteralPath $install -PathType Container)) { throw "安装目录不存在：$install" }
  Assert-PlainPath $install
  foreach ($name in $Live2DProgramFiles + 'pack-manifest.json') {
    $path = Join-Path $install $name
    Assert-PlainPath $path
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "安装目录缺少受管文件：$name" }
  }
  $manifest = Read-InstallManifest $install
  $marker = Join-Path $install '.install-info.json'
  if ($AllowLegacy -and -not (Test-Path -LiteralPath $marker)) { return }
  Assert-PlainPath $marker
  $info = Get-Content -LiteralPath $marker -Raw -Encoding UTF8 | ConvertFrom-Json
  if ($info.product -cne $Live2DProduct -or $info.version -cne $manifest.version -or
      $info.manifest -cne 'pack-manifest.json' -or
      ($info.install_root -and -not [string]::Equals($info.install_root, $install, [StringComparison]::OrdinalIgnoreCase))) {
    throw "安装标识无效或与当前目录不一致：$install"
  }
}

function Open-InstallLock([string]$install) {
  $lockPath = "$install.install.lock"
  Assert-PlainPath $lockPath
  # An OS-owned exclusive handle protects both maintenance commands and closes on process exit.
  return [IO.FileStream]::new($lockPath, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite,
      [IO.FileShare]::None, 4096, [IO.FileOptions]::DeleteOnClose)
}

function Get-InstallProcesses([string]$install) {
  $prefix = $install + '\'
  try {
    Get-CimInstance Win32_Process -ErrorAction Stop |
      Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase) } |
      ForEach-Object { [pscustomobject]@{ Id = [int]$_.ProcessId; Path = [string]$_.ExecutablePath } }
  } catch {
    # If process enumeration itself fails, let the maintenance operation fail closed.
    Get-Process -ErrorAction Stop | ForEach-Object {
      try {
        if ($_.Path -and $_.Path.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)) {
          [pscustomobject]@{ Id = $_.Id; Path = $_.Path }
        }
      } catch { }
    }
  }
}

function Stop-InstallProcesses([string]$install, [switch]$ForceStop) {
  $running = @(Get-InstallProcesses $install)
  if ($running.Count -eq 0) { return }
  if (-not $ForceStop) { throw '请先在启动器里停止宿主并退出应用，然后重试。' }
  foreach ($entry in $running) {
    $process = Get-Process -Id $entry.Id -ErrorAction SilentlyContinue
    if ($process -and [string]::Equals($process.Path, $entry.Path, [StringComparison]::OrdinalIgnoreCase)) {
      Stop-Process -InputObject $process -Force -ErrorAction SilentlyContinue
    }
  }
  $deadline = (Get-Date).AddSeconds(8)
  do {
    Start-Sleep -Milliseconds 200
    $running = @(Get-InstallProcesses $install)
  } until ($running.Count -eq 0 -or (Get-Date) -gt $deadline)
  if ($running.Count -gt 0) { throw '安装目录下的进程还在运行，请手动退出后重试。' }
}

function Copy-InstallUserData([string]$from, [string]$to) {
  foreach ($name in @('live2d-ai.toml', '.env', 'mods.json', 'model_registry.json')) {
    $source = Join-Path $from $name
    Assert-PlainPath $source
    if (Test-Path -LiteralPath $source -PathType Leaf) {
      Copy-Item -LiteralPath $source -Destination (Join-Path $to $name) -Force
    }
  }
  foreach ($name in @('assets/models', 'mods', 'mods-packages', 'logs', 'home')) {
    $source = Join-Path $from $name
    Assert-PlainPath $source
    if (Test-Path -LiteralPath $source -PathType Container) {
      # Check the complete source before copying any of its entries.
      $null = Get-PlainTreeFiles $source
      $destination = Join-Path $to $name
      New-Item -ItemType Directory -Path $destination -Force | Out-Null
      foreach ($entry in Get-ChildItem -LiteralPath $source -Force) {
        Copy-Item -LiteralPath $entry.FullName -Destination $destination -Recurse -Force
      }
    }
  }
}

function Get-MaintenanceShortcutPath([string]$programsDir) {
  Join-Path $programsDir 'Uninstall Live2D-Ai.lnk'
}
