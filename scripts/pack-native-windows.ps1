<#
.SYNOPSIS
  Live2D-Ai 原生 Windows 发布包编排入口（0.8 起唯一正式入口）。

.DESCRIPTION
  显式输入宿主 exe、Flutter Windows 构建目录、可选桌宠功能包目录，以及源码/工具链身份；
  组装 portable payload 后调用 scripts/native_pack.py 生成：
    - payload/pack-manifest.json（包内身份：源码/工具链/协议/运行库/逐文件 SHA-256）
    - Live2D-Ai-<version>-windows-<variant>.zip（确定性 UTF-8 便携包）
    - SHA256SUMS.txt（包外：便携 ZIP 与可选安装程序的 SHA-256）

  本脚本不构建、不下载、不发布。传 -BuildSetup 时同步生成安装程序。

.PARAMETER Version
  产品版本，如 0.8.0-rc.5；包内 manifest 与包名都用它。

.PARAMETER HostExe
  已构建的 live2d-ai-desktop.exe（无窗宿主）绝对路径。

.PARAMETER LauncherDir
  Flutter Windows release 产物目录（含 live2d-ai-launcher.exe、flutter_windows.dll、data\）。

.PARAMETER DeskPetDir
  可选：桌宠功能包目录（含 mod.toml 与 desk-pet.exe）。给出时打进 mods-packages\desk-pet。

.PARAMETER FunctionPackagesDir
  可选：已构建的功能包的父目录。每个子目录包含 mod.toml 和入口程序。需要 Python 3.11 或更新版本。

.PARAMETER FunctionPackageSources
  可选：随包 Mod 的源码提交，以 @{ '包ID' = '完整提交哈希' } 传入。

.PARAMETER VCRuntimeDir
  可选：VC++ 运行库 DLL 目录；缺省自动在 Visual Studio BuildTools Redist 里找。

.PARAMETER OutDir
  输出目录；缺省 <repo>\build\native\out。

.PARAMETER SourceHost / SourceLauncher / SourceDeskPet
  源码提交身份（进包内 manifest）。缺省尝试从各自 git 仓库读取。

.PARAMETER RustcVersion / FlutterVersion
  构建工具链版本（进包内 manifest）。缺省为 unknown（并打印警告）。

.EXAMPLE
  pwsh scripts/pack-native-windows.ps1 -Version 0.8.0-rc.5 -Variant noskin -RustcVersion 1.98.1 -FlutterVersion 3.50.1 -HostExe <host.exe> -LauncherDir <flutter Release dir>

.NOTES
  发布前先在各自环境构建两个输入（本脚本不代做）：
    1) 宿主（WSL 交叉编译，0.8 实测工具链）：
       CARGO_TARGET_DIR=<target> CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=/usr/bin/x86_64-w64-mingw32-gcc
       cargo build -p live2d-ai-desktop --release --target x86_64-pc-windows-gnu
    2) 启动器（Windows Flutter 3.50.1；入口必须是 lib/launcher_main.dart）：
       cd shell/flutter
       flutter pub get
       flutter build windows --release -t lib/launcher_main.dart
  然后把 build\windows\x64\runner\Release 作为 -LauncherDir，宿主 exe 作为 -HostExe。
  注意：Flutter 3.47/3.50 的锁文件解析不同，正式发布前需要把 CI 与发布工具链对齐（B4c）。
  安装程序（-BuildSetup）额外需要 7z.exe 与 7zSD.sfx（7-Zip extra 包里的 SFX 模块）：
    - 7z.exe 缺省从 Program Files\7-Zip 找，或用 -SevenZipPath 指定；
    - 7zSD.sfx 用 -SfxModulePath 指定（CI 从官方 7-Zip extra 包下载并校验哈希）。
  输出：便携 ZIP、setup.exe、pack-manifest.json、SHA256SUMS.txt（含 ZIP 与 setup 两条哈希）。
#>
[CmdletBinding()]
param(
  [Parameter(Mandatory = $true)][string]$Version,
  [Parameter(Mandatory = $true)][string]$HostExe,
  [Parameter(Mandatory = $true)][string]$LauncherDir,
  [string]$DeskPetDir = '',
  [string]$DeskPetVersion = '',
  [string]$VCRuntimeDir = '',
  [string]$OutDir = '',
  [string]$RepoRoot = '',
  [string]$Python = '',
  [string]$BuiltAt = '',
  [string]$SourceHost = '',
  [string]$SourceLauncher = '',
  [string]$SourceDeskPet = '',
  [string]$RustcVersion = '',
  [string]$FlutterVersion = '',
  [string]$Variant = 'noskin',
  [string]$HostTarget = 'x86_64-pc-windows-gnu',
  [string]$WorktreeDirty = '',
  [switch]$BuildSetup,
  [string]$SevenZipPath = '',
  [string]$SfxModulePath = '',
  [string]$FunctionPackagesDir = '',
  [hashtable]$FunctionPackageSources = @{}
)

$ErrorActionPreference = 'Stop'

function Write-Step([string]$message) {
  Write-Host "[pack-native] $message"
}

function Fail([string]$message) {
  Write-Error "[pack-native] 失败：$message"
  exit 1
}

function Resolve-RepoRoot {
  if ($RepoRoot) { return (Resolve-Path $RepoRoot).Path }
  return (Split-Path -Parent $PSScriptRoot)
}

function Resolve-Python {
  if ($Python) {
    $candidate = Get-Command $Python -ErrorAction SilentlyContinue
    if (-not $candidate) { Fail "找不到 Python：$Python" }
    return $candidate.Source
  }
  foreach ($name in @('python', 'python3', 'py')) {
    $candidate = Get-Command $name -ErrorAction SilentlyContinue
    if ($candidate) { return $candidate.Source }
  }
  Fail '找不到 Python（请装 Python 3.9+，或用 -Python 指定）'
}

function Resolve-GitCommit([string]$repo, [string]$fallback) {
  if ($fallback) { return $fallback }
  try {
    $value = (& git -C $repo rev-parse HEAD 2>$null)
    if ($LASTEXITCODE -eq 0 -and $value) { return $value.Trim() }
  } catch { }
  return ''
}

function Resolve-VCRuntimeDir {
  if ($VCRuntimeDir) {
    if (-not (Test-Path $VCRuntimeDir)) { Fail "VCRuntimeDir 不存在：$VCRuntimeDir" }
    return (Resolve-Path $VCRuntimeDir).Path
  }
  $roots = @()
  $pf86 = [Environment]::GetFolderPath('ProgramFilesX86')
  $pf = [Environment]::GetFolderPath('ProgramFiles')
  if ($pf86) { $roots += (Join-Path $pf86 'Microsoft Visual Studio') }
  if ($pf) { $roots += (Join-Path $pf 'Microsoft Visual Studio') }
  $found = @()
  foreach ($root in $roots) {
    if (Test-Path $root) {
      $found += Get-ChildItem -Path $root -Recurse -Directory -Filter 'Microsoft.VC14*.CRT' -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match '\\x64\\' }
    }
  }
  $best = $found | Sort-Object FullName -Descending | Select-Object -First 1
  if (-not $best) { Fail '找不到 VC++ 运行库（x64 CRT）。请用 -VCRuntimeDir 指定 Microsoft.VC14x.CRT 目录。' }
  return $best.FullName
}

function Resolve-SevenZip {
  if ($SevenZipPath) {
    if (-not (Test-Path $SevenZipPath)) { Fail "SevenZipPath 不存在：$SevenZipPath" }
    return (Resolve-Path $SevenZipPath).Path
  }
  $pf86 = [Environment]::GetFolderPath('ProgramFilesX86')
  foreach ($candidate in @(
    (Join-Path $env:ProgramFiles '7-Zip\7z.exe'),
    (Join-Path $pf86 '7-Zip\7z.exe')
  )) {
    if ($candidate -and (Test-Path $candidate)) { return (Resolve-Path $candidate).Path }
  }
  Fail '找不到 7z.exe（装 7-Zip 或用 -SevenZipPath 指定）'
}

function Resolve-SfxModule {
  if ($SfxModulePath) {
    if (-not (Test-Path $SfxModulePath)) { Fail "SfxModulePath 不存在：$SfxModulePath" }
    return (Resolve-Path $SfxModulePath).Path
  }
  foreach ($candidate in @(
    (Join-Path $repo 'packaging\windows\install\7zSD.sfx')
  )) {
    if (Test-Path $candidate) { return (Resolve-Path $candidate).Path }
  }
  Fail '找不到 7zSD.sfx（7-Zip SFX 模块）。请用 -SfxModulePath 指定；CI 从官方 7-Zip extra 包取得。'
}

function Copy-Relative([string]$source, [string]$destinationRoot, [string]$relative) {
  $target = Join-Path $destinationRoot $relative
  $parent = Split-Path -Parent $target
  if (-not (Test-Path $parent)) { New-Item -ItemType Directory -Path $parent -Force | Out-Null }
  Copy-Item -Path $source -Destination $target -Force
}

$repo = Resolve-RepoRoot
$pythonExe = Resolve-Python
$versionPattern = '^\d+\.\d+\.\d+(-[0-9A-Za-z][0-9A-Za-z.-]*)?$'
if ($Version -notmatch $versionPattern) { Fail "Version 形状不对：$Version" }
if ($Variant -notmatch '^[a-z0-9][a-z0-9-]*$') { Fail "Variant 形状不对：$Variant" }

if (-not (Test-Path $HostExe)) { Fail "宿主 exe 不存在：$HostExe" }
$HostExe = (Resolve-Path $HostExe).Path
if ([IO.Path]::GetFileName($HostExe) -ne 'live2d-ai-desktop.exe') {
  Fail "HostExe 文件名必须是 live2d-ai-desktop.exe（实际：$([IO.Path]::GetFileName($HostExe))）"
}
if (-not (Test-Path $LauncherDir)) { Fail "LauncherDir 不存在：$LauncherDir" }
$LauncherDir = (Resolve-Path $LauncherDir).Path
$launcherExe = Join-Path $LauncherDir 'live2d-ai-launcher.exe'
if (-not (Test-Path $launcherExe)) { Fail "LauncherDir 缺 live2d-ai-launcher.exe：$LauncherDir" }
$launcherDlls = @('flutter_windows.dll', 'file_selector_windows_plugin.dll')
foreach ($name in $launcherDlls) {
  if (-not (Test-Path -LiteralPath (Join-Path $LauncherDir $name) -PathType Leaf)) {
    Fail "LauncherDir 缺 ${name}：$LauncherDir"
  }
}
if (-not (Test-Path (Join-Path $LauncherDir 'data'))) {
  Fail "LauncherDir 缺 data\：$LauncherDir"
}
# -BuildSetup 需要的 7-Zip 与 SFX 模块在真正构建安装包时才检查（见下方 Setup 段）。
if ($DeskPetDir) {
  if (-not (Test-Path $DeskPetDir)) { Fail "DeskPetDir 不存在：$DeskPetDir" }
  $DeskPetDir = (Resolve-Path $DeskPetDir).Path
  if (-not (Test-Path (Join-Path $DeskPetDir 'mod.toml'))) { Fail "DeskPetDir 缺 mod.toml：$DeskPetDir" }
  if (-not (Test-Path (Join-Path $DeskPetDir 'desk-pet.exe'))) { Fail "DeskPetDir 缺 desk-pet.exe：$DeskPetDir" }
  if (-not $DeskPetVersion) { Fail '给了 DeskPetDir 就必须给 DeskPetVersion（功能包独立版本）' }
}
if ($FunctionPackagesDir) {
  if (-not (Test-Path -LiteralPath $FunctionPackagesDir -PathType Container)) {
    Fail "FunctionPackagesDir 不存在：$FunctionPackagesDir"
  }
  $FunctionPackagesDir = (Resolve-Path -LiteralPath $FunctionPackagesDir).Path
} elseif ($FunctionPackageSources.Count) {
  Fail 'FunctionPackageSources 需要同时指定 FunctionPackagesDir'
}
$vcDir = Resolve-VCRuntimeDir

$out = if ($OutDir) { $OutDir } else { Join-Path $repo 'build\native\out' }
$out = [IO.Path]::GetFullPath($out)
$payload = Join-Path $out 'payload'
foreach ($sourceDir in @($FunctionPackagesDir, $DeskPetDir) | Where-Object { $_ }) {
  if ($sourceDir -eq $payload -or $sourceDir.StartsWith($payload + '\', [StringComparison]::OrdinalIgnoreCase)) {
    Fail "功能包来源应位于打包暂存区之外：$sourceDir"
  }
}
Write-Step "payload -> $payload"
if (Test-Path -LiteralPath $payload) {
  if ((Get-Item -LiteralPath $payload -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
    Fail "暂存目录不能是重解析点：$payload"
  }
  Remove-Item -LiteralPath $payload -Recurse -Force
}
New-Item -ItemType Directory -Path $payload -Force | Out-Null

# 1) 启动器 + Flutter 运行库 + data（不复制 pdb/lib 等构建中间物）
Copy-Relative $launcherExe $payload 'live2d-ai-launcher.exe'
foreach ($name in $launcherDlls) {
  Copy-Relative (Join-Path $LauncherDir $name) $payload $name
}
$dataSrc = Join-Path $LauncherDir 'data'
$dataDst = Join-Path $payload 'data'
Copy-Item -Path $dataSrc -Destination $dataDst -Recurse -Force
Get-ChildItem -Path $dataDst -Recurse -Include '*.pdb', '*.lib', '*.exp', '*.obj', '*.ilk', '*.map' -File -ErrorAction SilentlyContinue |
  Remove-Item -Force

# 2) 宿主 exe
Copy-Relative $HostExe $payload 'live2d-ai-desktop.exe'

# 3) VC++ 运行库：按固定清单发（与 manfiest 的 runtime_components 同一份事实）
$runtimeDlls = @(
  'concrt140.dll', 'msvcp140.dll', 'msvcp140_1.dll', 'msvcp140_2.dll',
  'msvcp140_atomic_wait.dll', 'msvcp140_codecvt_ids.dll',
  'vcruntime140.dll', 'vcruntime140_1.dll', 'vcruntime140_threads.dll'
)
$copiedRuntime = 0
foreach ($name in $runtimeDlls) {
  $source = Join-Path $vcDir $name
  if (-not (Test-Path $source)) { Fail "VC 运行库缺 $name（$vcDir）" }
  Copy-Relative $source $payload $name
  $copiedRuntime += 1
}
Write-Step "VC 运行库 $copiedRuntime 个（$vcDir）"

# 4) 仓库资产：动作预设 + 模型目录说明 + 包内文档 + 出厂配置 + 许可证
foreach ($relative in @('assets/actions/presets.json', 'assets/actions/preset_labels.json')) {
  $source = Join-Path $repo $relative
  if (Test-Path $source) { Copy-Relative $source $payload $relative }
}
Copy-Relative (Join-Path $repo 'packaging/windows/assets/models/README.txt') $payload 'assets/models/README.txt'
foreach ($relative in @(
  'README.txt', 'RELEASE_NOTES.md', 'MIGRATION-0.7-to-0.8.md', 'VERSION-COMPAT.md',
  'live2d-ai.toml'
)) {
  Copy-Relative (Join-Path $repo ('packaging/windows/' + $relative)) $payload $relative
}
Copy-Relative (Join-Path $repo 'packaging/windows/diagnostics/启动 Live2D-Ai.cmd') $payload 'diagnostics/启动 Live2D-Ai.cmd'
$licenseArgs = @()
foreach ($relative in @('LICENSE', 'NOTICE')) {
  $source = Join-Path $repo $relative
  if (Test-Path $source) {
    Copy-Relative $source $payload $relative
    $licenseArgs += @('--license', $relative)
  }
}

# Maintenance tools ship in both packages and are covered by the file manifest.
foreach ($name in @('install-common.ps1', 'uninstall.ps1', 'uninstall.cmd')) {
  Copy-Relative (Join-Path $repo ('packaging/windows/install/' + $name)) $payload $name
}

# 5) 可选功能包：独立版本目录
if ($DeskPetDir) {
  $deskPetDst = Join-Path $payload 'mods-packages\desk-pet'
  New-Item -ItemType Directory -Path $deskPetDst -Force | Out-Null
  Copy-Item -Path (Join-Path $DeskPetDir '*') -Destination $deskPetDst -Recurse -Force
  Write-Step "功能包 desk-pet $DeskPetVersion -> mods-packages\desk-pet"
}

# 6) 身份：源码/工具链缺省值
$hostCommit = Resolve-GitCommit $repo $SourceHost
$launcherCommit = Resolve-GitCommit $repo $SourceLauncher
if ($DeskPetDir -and -not $SourceDeskPet) {
  $SourceDeskPet = Resolve-GitCommit (Split-Path -Parent $DeskPetDir) ''
}
if (-not $hostCommit) { Fail '缺宿主源码提交：`-SourceHost <commit>`，或确保当前目录的 Git 能解析该工作树（Windows Git 不能解析 WSL worktree，需显式传）' }
if (-not $launcherCommit) { Fail '缺启动器源码提交：`-SourceLauncher <commit>`（原因同上）' }
# 工作树是否干净进 manifest：发布物必须能区分「从提交构建」与「带未提交改动构建」。
if ($WorktreeDirty) {
  $dirtyText = $WorktreeDirty
} else {
  $dirtyText = 'unknown'
  try {
    $dirty = (& git -C $repo status --porcelain 2>$null)
    if ($LASTEXITCODE -eq 0) {
      $dirtyText = if ($dirty) { 'true' } else { 'false' }
    }
  } catch { }
}
if (-not $RustcVersion) { Write-Warning '未给 -RustcVersion，包内 manifest 记为 unknown'; $RustcVersion = 'unknown' }
if (-not $FlutterVersion) { Write-Warning '未给 -FlutterVersion，包内 manifest 记为 unknown'; $FlutterVersion = 'unknown' }
if (-not $BuiltAt) { $BuiltAt = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ') }
$zipName = "Live2D-Ai-$Version-windows-$Variant.zip"

$pyArgs = @(
  'pack',
  '--payload', $payload,
  '--out', $out,
  '--version', $Version,
  '--variant', $Variant,
  '--zip-name', $zipName,
  '--built-at', $BuiltAt,
  '--source', "host=$hostCommit",
  '--source', "launcher=$launcherCommit",
  '--source', "worktree_dirty=$dirtyText",
  '--source', "host_target=$HostTarget",
  '--source', 'launcher_entry=lib/launcher_main.dart',
  '--toolchain', "rustc=$RustcVersion",
  '--toolchain', "flutter=$FlutterVersion",
  '--protocol', '1',
  '--protocol', '2',
  '--docs', 'README.txt', 'RELEASE_NOTES.md', 'MIGRATION-0.7-to-0.8.md', 'VERSION-COMPAT.md'
) + $licenseArgs
if ($DeskPetDir) {
  $pyArgs += @(
    '--desk-pet-dir', 'mods-packages/desk-pet',
    '--desk-pet-id', 'desk-pet',
    '--desk-pet-version', $DeskPetVersion
  )
  if ($SourceDeskPet) { $pyArgs += @('--source', "desk_pet=$SourceDeskPet") }
} else {
  $pyArgs += @('--source', 'desk_pet=none')
}
if ($FunctionPackagesDir) {
  $pyArgs += @('--function-packages-dir', $FunctionPackagesDir)
  foreach ($id in ($FunctionPackageSources.Keys | Sort-Object)) {
    $pyArgs += @('--function-package-source', "$id=$($FunctionPackageSources[$id])")
  }
}

Write-Step '调用 native_pack.py（便携包）...'
& $pythonExe (Join-Path $repo 'scripts/native_pack.py') @pyArgs
if ($LASTEXITCODE -ne 0) { Fail "native_pack.py 退出码 $LASTEXITCODE" }

$setupPath = ''
if ($BuildSetup) {
  $sevenZip = Resolve-SevenZip
  $sfxModule = Resolve-SfxModule
  $setupPayload = Join-Path $out 'setup-payload'
  if (Test-Path $setupPayload) { Remove-Item -Path $setupPayload -Recurse -Force }
  Copy-Item -Path $payload -Destination $setupPayload -Recurse -Force
  foreach ($scriptName in @('install.ps1', 'install-and-launch.cmd')) {
    Copy-Relative (Join-Path $repo ('packaging/windows/install/' + $scriptName)) $setupPayload $scriptName
  }
  $payload7z = Join-Path $out 'payload.7z'
  if (Test-Path $payload7z) { Remove-Item -Path $payload7z -Force }
  Push-Location $setupPayload
  try {
    & $sevenZip a -t7z -mx=5 $payload7z '*' | Out-Null
    if ($LASTEXITCODE -ne 0) { Fail "7z 打包 setup payload 失败：$LASTEXITCODE" }
  } finally { Pop-Location }

  # 7zSD.sfx 配置：UTF-8、无 BOM；提示语与安装入口。
  $configPath = Join-Path $out 'sfx-config.txt'
  $configLines = @(
    ';!@Install@!UTF-8!',
    ('Title="Live2D-Ai ' + $Version + '"'),
    'BeginPrompt="安装 Live2D-Ai 到本机用户目录并启动？本包不含任何皮套模型，程序未签名。"',
    'RunProgram="install-and-launch.cmd"',
    ';!@InstallEnd@!'
  )
  $crlf = [string][char]13 + [string][char]10
  $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
  [System.IO.File]::WriteAllText($configPath, (($configLines -join $crlf) + $crlf), $utf8NoBom)
  $setupPath = Join-Path $out ("Live2D-Ai-$Version-windows-$Variant-setup.exe")
  if (Test-Path $setupPath) { Remove-Item -Path $setupPath -Force }
  $copyCmd = 'copy /b "' + $sfxModule + '"+"' + $configPath + '"+"' + $payload7z + '" "' + $setupPath + '"'
  & cmd.exe /c $copyCmd | Out-Null
  if (-not (Test-Path $setupPath)) { Fail 'SFX 拼接后没有生成 setup.exe' }
  Write-Step "安装程序：$setupPath"

  # 安装程序哈希只进包外校验清单，避免重复暂存功能包和重写 ZIP。
  $sumsPath = Join-Path $out 'SHA256SUMS.txt'
  $setupHash = (Get-FileHash -LiteralPath $setupPath -Algorithm SHA256).Hash.ToLowerInvariant()
  $sums = @([IO.File]::ReadAllLines($sumsPath)) + "$setupHash  $([IO.Path]::GetFileName($setupPath))"
  [IO.File]::WriteAllText($sumsPath, (($sums | Sort-Object { ($_ -split '  ', 2)[1] }) -join "`n") + "`n", $utf8NoBom)
}

Write-Step '完成。'
Write-Host "  ZIP       : $(Join-Path $out $zipName)"
if ($setupPath) { Write-Host "  SETUP     : $setupPath" }
Write-Host "  SHA256SUMS: $(Join-Path $out 'SHA256SUMS.txt')"
Write-Host "  manifest  : $(Join-Path $payload 'pack-manifest.json')"
Write-Host "  payload   : $payload"
