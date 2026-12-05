<#
.SYNOPSIS
  安装事务冒烟测试（本地开发工具，不是 CI 门禁）。

.DESCRIPTION
  用真实打包产出的 payload 做一次端到端事务测试：
  1) 全新安装到临时目录，校验程序文件哈希与 manifest 一致；
  2) 升级安装：旧目录换成新版本，用户数据（.env/配置/模型/日志）保留，旧版本进备份目录；
  3) 坏 payload：拒绝安装，目标目录不被改动；
  4) 文件被占用模拟事务失败：回滚且旧目录完整；
  5) 卸载 -KeepData：程序目录删除、用户数据另存。

  用法（需要先跑过 pack-native-windows.ps1）：
    pwsh scripts/test-install-transaction.ps1 -PayloadDir build\native\out\payload
#>
[CmdletBinding()]
param(
  [Parameter(Mandatory = $true)][string]$PayloadDir
)

$ErrorActionPreference = 'Stop'
$script:Failures = 0
$script:Checks = 0

function Check([bool]$condition, [string]$name) {
  $script:Checks++
  if ($condition) {
    Write-Host "  PASS  $name" -ForegroundColor Green
  } else {
    $script:Failures++
    Write-Host "  FAIL  $name" -ForegroundColor Red
  }
}

function New-Fixture([string]$root) {
  $install = Join-Path $root 'Live2D-Ai'
  New-Item -ItemType Directory -Path $install -Force | Out-Null
  Copy-Item -Path (Join-Path $PayloadDir '*') -Destination $install -Recurse -Force
  Set-Content -LiteralPath (Join-Path $install '.env') -Value 'DEEPSEEK_API_KEY=test-sentinel' -Encoding UTF8
  Set-Content -LiteralPath (Join-Path $install 'live2d-ai.toml') -Value '# user-config-sentinel' -Encoding UTF8
  New-Item -ItemType Directory -Path (Join-Path $install 'assets\models\usermodel') -Force | Out-Null
  Set-Content -LiteralPath (Join-Path $install 'assets\models\usermodel\x.model3.json') -Value '{"user":true}' -Encoding UTF8
  New-Item -ItemType Directory -Path (Join-Path $install 'logs') -Force | Out-Null
  Set-Content -LiteralPath (Join-Path $install 'logs\old.log') -Value 'old-log-sentinel' -Encoding UTF8
  Set-Content -LiteralPath (Join-Path $install 'live2d-ai-desktop.exe') -Value 'OLD-HOST-BYTES' -Encoding UTF8
  return $install
}

$repo = Split-Path -Parent $PSScriptRoot
if (-not (Test-Path -LiteralPath $PayloadDir)) {
  throw "PayloadDir 不存在：$PayloadDir。请先跑 scripts/pack-native-windows.ps1 生成 payload。"
}
$payload = (Resolve-Path -LiteralPath $PayloadDir).Path
$installer = Join-Path $repo 'packaging\windows\install\install.ps1'
$uninstaller = Join-Path $repo 'packaging\windows\install\uninstall.ps1'
if (-not (Test-Path -LiteralPath $installer)) { throw "缺安装脚本：$installer" }

$sandbox = Join-Path $env:TEMP ('live2d-ai-install-smoke-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Path $sandbox -Force | Out-Null
Write-Host "sandbox: $sandbox"

try {
  $install = New-Fixture $sandbox
  $desktop = Join-Path $sandbox 'desktop'
  New-Item -ItemType Directory -Path $desktop -Force | Out-Null

  Write-Host '[1] 升级安装（用户数据必须保留）'
  & $installer -SourceDir $payload -InstallDir $install -DesktopDir $desktop -NoLaunch
  Check ($LASTEXITCODE -eq 0) 'installer exit 0'
  $manifest = Get-Content -LiteralPath (Join-Path $payload 'pack-manifest.json') -Raw -Encoding UTF8 | ConvertFrom-Json
  $entry = $manifest.files | Where-Object { $_.path -eq 'live2d-ai-desktop.exe' }
  $actual = (Get-FileHash -LiteralPath (Join-Path $install 'live2d-ai-desktop.exe') -Algorithm SHA256).Hash.ToLowerInvariant()
  Check ($actual -eq ([string]$entry.sha256).ToLowerInvariant()) '新宿主文件与 manifest 哈希一致'
  Check ((Get-Content -LiteralPath (Join-Path $install '.env') -Raw) -match 'test-sentinel') '.env 保留'
  Check ((Get-Content -LiteralPath (Join-Path $install 'live2d-ai.toml') -Raw) -match 'user-config-sentinel') '配置保留'
  Check (Test-Path -LiteralPath (Join-Path $install 'assets\models\usermodel\x.model3.json')) '用户模型保留'
  Check (Test-Path -LiteralPath (Join-Path $install 'logs\old.log')) '日志保留'
  $info = Get-Content -LiteralPath (Join-Path $install '.install-info.json') -Raw -Encoding UTF8 | ConvertFrom-Json
  Check ($info.version -eq [string]$manifest.version) '.install-info 版本正确'
  $backup = Get-ChildItem -Path $sandbox -Directory -Filter 'Live2D-Ai.backup-*' | Select-Object -First 1
  Check ($null -ne $backup) '旧版本备份目录存在'
  if ($backup) {
    Check ((Get-Content -LiteralPath (Join-Path $backup.FullName 'live2d-ai-desktop.exe') -Raw) -match 'OLD-HOST-BYTES') '备份里是旧程序'
  }
  Check (Test-Path -LiteralPath (Join-Path $desktop 'Live2D-Ai.lnk')) '桌面快捷方式已创建'

  Write-Host '[2] 坏 payload：必须拒绝且不改动已安装版本'
  $badPayload = Join-Path $sandbox 'bad-payload'
  New-Item -ItemType Directory -Path $badPayload -Force | Out-Null
  Copy-Item -Path (Join-Path $payload '*') -Destination $badPayload -Recurse -Force
  Set-Content -LiteralPath (Join-Path $badPayload 'live2d-ai-desktop.exe') -Value 'CORRUPTED' -Encoding UTF8
  & $installer -SourceDir $badPayload -InstallDir $install -DesktopDir $desktop -NoLaunch
  Check ($LASTEXITCODE -eq 2) '坏 payload exit 2'
  Check ((Get-FileHash -LiteralPath (Join-Path $install 'live2d-ai-desktop.exe') -Algorithm SHA256).Hash.ToLowerInvariant() -eq $actual) '坏 payload 未改动已安装程序'

  Write-Host '[3] 文件占用模拟事务失败：必须回滚'
  $locked = Join-Path $install 'data\app.so'
  $handle = [System.IO.File]::Open($locked, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, [System.IO.FileShare]::None)
  try {
    & $installer -SourceDir $payload -InstallDir $install -DesktopDir $desktop -NoLaunch
    $code = $LASTEXITCODE
  } finally {
    $handle.Dispose()
  }
  Check ($code -eq 5) '被占用时 exit 5（事务失败）'
  Check (Test-Path -LiteralPath (Join-Path $install 'live2d-ai-launcher.exe')) '回滚后安装目录仍在'
  Check ((Get-Content -LiteralPath (Join-Path $install '.env') -Raw) -match 'test-sentinel') '回滚后 .env 仍在'

  Write-Host '[4] 运行中的进程：默认拒绝，-ForceStop 才继续'
  Copy-Item -LiteralPath 'C:\Windows\System32\ping.exe' -Destination (Join-Path $install 'ping-sim.exe') -Force
  $sim = Start-Process -FilePath (Join-Path $install 'ping-sim.exe') -ArgumentList '-n', '60', '127.0.0.1' -PassThru
  Start-Sleep -Milliseconds 300
  & $installer -SourceDir $payload -InstallDir $install -DesktopDir $desktop -NoLaunch
  Check ($LASTEXITCODE -eq 3) '有进程时 exit 3（拒绝静默覆盖）'
  & $installer -SourceDir $payload -InstallDir $install -DesktopDir $desktop -NoLaunch -ForceStop
  Check ($LASTEXITCODE -eq 0) '-ForceStop 后安装成功'
  $still = Get-Process -Id $sim.Id -ErrorAction SilentlyContinue
  Check ($null -eq $still) '运行中进程已被结束'

  Write-Host '[5] 快捷方式失败：安装保留但 exit 4'
  $desktopFile = Join-Path $sandbox 'desktop-as-file'
  Set-Content -LiteralPath $desktopFile -Value 'not-a-dir' -Encoding UTF8
  & $installer -SourceDir $payload -InstallDir $install -DesktopDir $desktopFile -NoLaunch
  Check ($LASTEXITCODE -eq 4) '快捷方式失败 exit 4'
  $hostEntry = $manifest.files | Where-Object { $_.path -eq 'live2d-ai-desktop.exe' }
  $hostHash = (Get-FileHash -LiteralPath (Join-Path $install 'live2d-ai-desktop.exe') -Algorithm SHA256).Hash.ToLowerInvariant()
  Check ($hostHash -eq ([string]$hostEntry.sha256).ToLowerInvariant()) '快捷方式失败时程序仍已安装'

  Write-Host '[6] 卸载 -KeepData'
  & $uninstaller -InstallDir $install -DesktopDir $desktop -KeepData
  Check ($LASTEXITCODE -eq 0) 'uninstaller exit 0'
  Check (-not (Test-Path -LiteralPath $install)) '安装目录已删除'
  Check (-not (Test-Path -LiteralPath (Join-Path $desktop 'Live2D-Ai.lnk'))) '快捷方式已删除'
  $userdata = Get-ChildItem -Path $env:LOCALAPPDATA -Directory -Filter 'Live2D-Ai-userdata-*' | Sort-Object LastWriteTime -Descending | Select-Object -First 1
  Check ($null -ne $userdata -and (Test-Path -LiteralPath (Join-Path $userdata.FullName '.env'))) '用户数据已另存'
  # 测试自清理：只删本轮刚创建的那份用户数据备份（不碰其它目录）。
  if ($userdata) { Remove-Item -LiteralPath $userdata.FullName -Recurse -Force -ErrorAction SilentlyContinue }
} finally {
  if (Test-Path -LiteralPath $sandbox) { Remove-Item -LiteralPath $sandbox -Recurse -Force -ErrorAction SilentlyContinue }
}

Write-Host ""
Write-Host "checks: $script:Checks, failures: $script:Failures"
if ($script:Failures -gt 0) { exit 1 }
exit 0
