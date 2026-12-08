<#
.SYNOPSIS
  Exercise Windows Setup and the installed uninstaller in a disposable directory.
.EXAMPLE
  pwsh scripts/test-install-transaction.ps1 -PayloadDir build/native/out/setup-payload
#>
[CmdletBinding()]
param(
  [Parameter(Mandatory = $true)][string]$PayloadDir,
  [string]$SandboxRoot = $env:TEMP
)

$ErrorActionPreference = 'Stop'
$script:Failures = 0
$script:Checks = 0
$payload = (Resolve-Path -LiteralPath $PayloadDir).Path
$installer = Join-Path $payload 'install.ps1'
$sourceArg = @()
if (-not (Test-Path -LiteralPath $installer -PathType Leaf)) {
  $installer = Join-Path (Split-Path -Parent $PSScriptRoot) 'packaging/windows/install/install.ps1'
  $sourceArg = @('-SourceDir', $payload)
}
$engine = Join-Path $env:SystemRoot 'System32/WindowsPowerShell/v1.0/powershell.exe'
$winPs = @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File')
$sandbox = Join-Path (Resolve-Path -LiteralPath $SandboxRoot).Path ('live2d-ai-install-smoke-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $sandbox | Out-Null
Write-Host "sandbox: $sandbox"
$install = Join-Path $sandbox '中文 Live2D-Ai'
$desktop = Join-Path $sandbox 'Desktop'
$programs = Join-Path $sandbox 'Programs'
$desktopLink = Join-Path $desktop 'Live2D-Ai.lnk'
$programLink = Join-Path $programs 'Live2D-Ai.lnk'
$uninstallLink = Join-Path $programs 'Uninstall Live2D-Ai.lnk'
$installArgs = @('-SourceDir', $payload, '-InstallDir', $install, '-DesktopDir', $desktop, '-StartMenuDir', $programs, '-NoLaunch')
$uninstallArgs = @('-DesktopDir', $desktop, '-StartMenuDir', $programs)
$sim = $null
$junction = ''

function Check([bool]$condition, [string]$name) {
  $script:Checks++
  if ($condition) { Write-Host "  PASS  $name" -ForegroundColor Green }
  else {
    $script:Failures++
    Write-Host "  FAIL  $name" -ForegroundColor Red
  }
}

function Get-HostHash {
  (Get-FileHash -LiteralPath (Join-Path $install 'live2d-ai-desktop.exe') -Algorithm SHA256).Hash
}

try {
  Write-Host '[1] DryRun, clean install and installed entry points'
  $missingParent = Join-Path $sandbox 'must-not-be-created'
  & $engine @winPs $installer @sourceArg -InstallDir (Join-Path $missingParent 'Live2D-Ai') -DryRun -ForceStop
  Check ($LASTEXITCODE -eq 0) 'install DryRun succeeded'
  Check (-not (Test-Path -LiteralPath $missingParent)) 'DryRun does not create parent or lock'
  & $engine @winPs $installer @installArgs
  Check ($LASTEXITCODE -eq 0) 'clean install'
  $manifest = Get-Content -LiteralPath (Join-Path $payload 'pack-manifest.json') -Raw -Encoding UTF8 | ConvertFrom-Json
  $hostEntry = $manifest.files | Where-Object path -EQ 'live2d-ai-desktop.exe'
  Check ((Get-HostHash) -eq $hostEntry.sha256) 'installed host matches manifest'
  $info = Get-Content -LiteralPath (Join-Path $install '.install-info.json') -Raw -Encoding UTF8 | ConvertFrom-Json
  Check ($info.version -eq $manifest.version -and $info.install_root -eq $install) 'installation marker binds version and local path'
  Check (Test-Path -LiteralPath $desktopLink -PathType Leaf) 'desktop shortcut exists'
  Check (Test-Path -LiteralPath $programLink -PathType Leaf) 'Start Menu launch shortcut exists'
  $programShortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($programLink)
  Check ($programShortcut.TargetPath -eq (Join-Path $install 'live2d-ai-launcher.exe') -and
         $programShortcut.WorkingDirectory -eq $install) 'Start Menu opens installed launcher in the install directory'
  Check (Test-Path -LiteralPath $uninstallLink -PathType Leaf) 'Start Menu uninstall shortcut exists'
  $shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($uninstallLink)
  Check ($shortcut.TargetPath -eq (Join-Path $install 'uninstall.cmd')) 'Start Menu opens installed uninstall.cmd'
  $uninstaller = Join-Path $install 'uninstall.ps1'
  Check (Test-Path -LiteralPath $uninstaller -PathType Leaf) 'installed CMD has matching PowerShell uninstaller'

  Write-Host '[2] Upgrade preserves user data and rolls back on a sharing violation'
  $userData = @{
    '.env' = 'DEEPSEEK_API_KEY=test-sentinel'
    'live2d-ai.toml' = '# user-config-sentinel'
    'assets/models/usermodel/x.model3.json' = '{"user":true}'
    'logs/old.log' = 'old-log-sentinel'
    'mods/installed-test/mod.toml' = '# installed-mod-sentinel'
    'mods.json' = '{"enabled":["installed-test"]}'
  }
  foreach ($name in $userData.Keys) {
    $path = Join-Path $install $name
    New-Item -ItemType Directory -Path (Split-Path -Parent $path) -Force | Out-Null
    Set-Content -LiteralPath $path -Value $userData[$name] -Encoding UTF8
  }
  Set-Content -LiteralPath (Join-Path $install 'live2d-ai-desktop.exe') -Value 'OLD-HOST-BYTES'
  & $engine @winPs $installer @installArgs
  Check ($LASTEXITCODE -eq 0) 'upgrade completed'
  Check ((Get-HostHash) -eq $hostEntry.sha256) 'upgrade installs current host'
  foreach ($name in $userData.Keys) {
    Check ((Get-Content -LiteralPath (Join-Path $install $name)) -ceq $userData[$name]) "upgrade preserved $name"
  }
  $backup = Get-ChildItem -LiteralPath $sandbox -Directory -Filter '*.backup-*' | Select-Object -First 1
  Check ($backup -and (Get-Content -LiteralPath (Join-Path $backup.FullName 'live2d-ai-desktop.exe')) -eq 'OLD-HOST-BYTES') 'upgrade kept original directory as backup'
  $handle = [IO.File]::Open((Join-Path $install 'data/app.so'), [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::None)
  try {
    & $engine @winPs $installer @installArgs
    $code = $LASTEXITCODE
  } finally { $handle.Dispose() }
  Check ($code -eq 5) 'sharing violation rejected directory swap'
  Check ((Get-HostHash) -eq $hostEntry.sha256 -and (Test-Path -LiteralPath (Join-Path $install '.env'))) 'sharing violation kept current installation and data'

  Write-Host '[3] Invalid source, unmanaged destination and reparse point'
  $bad = Join-Path $sandbox 'bad-payload'
  Copy-Item -LiteralPath $payload -Destination $bad -Recurse
  Set-Content -LiteralPath (Join-Path $bad 'unexpected.dll') -Value 'outside-manifest'
  & $engine @winPs $installer -SourceDir $bad -InstallDir $install -NoLaunch -NoShortcut
  Check ($LASTEXITCODE -eq 2) 'extra file rejected'
  Remove-Item -LiteralPath (Join-Path $bad 'unexpected.dll')
  $badManifestPath = Join-Path $bad 'pack-manifest.json'
  $badManifest = Get-Content -LiteralPath $badManifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
  $badManifest.files[0].sha256 = $null
  $badManifest | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $badManifestPath -Encoding utf8
  & $engine @winPs $installer -SourceDir $bad -InstallDir $install -NoLaunch -NoShortcut
  Check ($LASTEXITCODE -eq 2) 'missing per-file SHA-256 rejected'
  Copy-Item -LiteralPath (Join-Path $payload 'pack-manifest.json') -Destination $badManifestPath -Force
  Set-Content -LiteralPath (Join-Path $bad 'live2d-ai-desktop.exe') -Value 'CORRUPTED'
  & $engine @winPs $installer -SourceDir $bad -InstallDir $install -NoLaunch -NoShortcut
  Check ($LASTEXITCODE -eq 2) 'bad file length or hash rejected'
  Check ((Get-HostHash) -eq $hostEntry.sha256) 'bad sources leave installed files intact'

  $unmanaged = Join-Path $sandbox 'unknown'
  New-Item -ItemType Directory -Path $unmanaged | Out-Null
  $protected = Join-Path $unmanaged 'do-not-remove.txt'
  Set-Content -LiteralPath $protected -Value 'sentinel'
  & $engine @winPs $installer -SourceDir $payload -InstallDir $unmanaged -NoLaunch -NoShortcut
  Check ($LASTEXITCODE -eq 2) 'cannot install over unmanaged directory'
  & $engine @winPs $uninstaller @uninstallArgs -InstallDir $unmanaged
  Check ($LASTEXITCODE -eq 2 -and (Test-Path -LiteralPath $protected)) 'uninstaller protects unmanaged directory'
  $junction = Join-Path $install 'junction'
  New-Item -ItemType Junction -Path $junction -Target $unmanaged | Out-Null
  & $engine @winPs $uninstaller @uninstallArgs
  Check ($LASTEXITCODE -eq 2 -and (Test-Path -LiteralPath $protected)) 'uninstaller rejects linked tree and preserves target'
  [IO.Directory]::Delete($junction)
  $junction = ''

  Write-Host '[4] Shared maintenance lock and running process'
  $lockPath = "$install.install.lock"
  $handle = [IO.File]::Open($lockPath, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
  try {
    & $engine @winPs $installer @installArgs
    Check ($LASTEXITCODE -eq 2) 'locked install rejected'
    & $engine @winPs $uninstaller @uninstallArgs
    Check ($LASTEXITCODE -eq 2) 'locked uninstall rejected'
  } finally { $handle.Dispose() }
  Remove-Item -LiteralPath $lockPath
  $pingPath = Join-Path $install 'ping-sim.exe'
  Copy-Item -LiteralPath (Join-Path $env:SystemRoot 'System32/ping.exe') -Destination $pingPath
  $sim = Start-Process -FilePath $pingPath -WindowStyle Hidden -ArgumentList '-n', '50', '127.0.0.1' -PassThru
  Start-Sleep -Milliseconds 250
  & $engine @winPs $installer @installArgs -DryRun -ForceStop
  Check ($LASTEXITCODE -eq 0 -and -not $sim.HasExited) 'install DryRun does not stop process even with ForceStop'
  & $engine @winPs $uninstaller @uninstallArgs -DryRun -ForceStop
  Check ($LASTEXITCODE -eq 0 -and -not $sim.HasExited) 'uninstall DryRun does not stop process even with ForceStop'
  & $engine @winPs $installer @installArgs
  Check ($LASTEXITCODE -eq 3) 'running process prevents install without ForceStop'
  & $engine @winPs $installer @installArgs -ForceStop
  Check ($LASTEXITCODE -eq 0 -and $sim.HasExited) 'explicit ForceStop allowed upgrade'
  Check (-not (Test-Path -LiteralPath $lockPath)) 'maintenance releases lock'

  Write-Host '[5] Shortcut failure and actual installed uninstall with data retention'
  $desktopFile = Join-Path $sandbox 'Desktop-as-file'
  Set-Content -LiteralPath $desktopFile -Value 'not a directory'
  & $engine @winPs $installer -SourceDir $payload -InstallDir $install -DesktopDir $desktopFile -StartMenuDir $programs -NoLaunch
  Check ($LASTEXITCODE -eq 4 -and (Get-HostHash) -eq $hostEntry.sha256) 'shortcut failure reports committed installation'
  & $engine @winPs $uninstaller @uninstallArgs -KeepData
  Check ($LASTEXITCODE -eq 0 -and -not (Test-Path -LiteralPath $install)) 'installed uninstaller removed managed directory'
  Check (-not (Test-Path -LiteralPath $desktopLink) -and
         -not (Test-Path -LiteralPath $programLink) -and
         -not (Test-Path -LiteralPath $uninstallLink)) 'all owned shortcuts removed'
  $saved = Get-ChildItem -LiteralPath $sandbox -Directory -Filter '*-userdata-*' | Select-Object -First 1
  Check ($saved -and (Test-Path -LiteralPath (Join-Path $saved.FullName '.env'))) 'KeepData stored settings in sibling backup'
  if ($saved) {
    foreach ($name in $userData.Keys) {
      Check ((Get-Content -LiteralPath (Join-Path $saved.FullName $name)) -ceq $userData[$name]) "uninstall preserved $name"
    }
  }

  Write-Host '[6] Explicit data removal and portable protection'
  & $engine @winPs $installer @installArgs
  Check ($LASTEXITCODE -eq 0) 'clean reinstall'
  Set-Content -LiteralPath (Join-Path $install '.env') -Value 'data-removal-sentinel'
  $backupCount = @(Get-ChildItem -LiteralPath $sandbox -Directory -Filter '*-userdata-*').Count
  & $engine @winPs $uninstaller @uninstallArgs
  Check ($LASTEXITCODE -eq 0 -and -not (Test-Path -LiteralPath $install)) 'uninstall without KeepData removed only managed installation'
  Check (@(Get-ChildItem -LiteralPath $sandbox -Directory -Filter '*-userdata-*').Count -eq $backupCount) 'explicit deletion leaves earlier backup intact and makes no new copy'
  & $engine @winPs (Join-Path $bad 'uninstall.ps1') @uninstallArgs
  Check ($LASTEXITCODE -eq 2 -and (Test-Path -LiteralPath $bad)) 'portable directory without an install marker is not removed'
} finally {
  if ($sim -and -not $sim.HasExited) { Stop-Process -InputObject $sim -Force }
  if ($junction -and (Test-Path -LiteralPath $junction)) { [IO.Directory]::Delete($junction) }
  if (Test-Path -LiteralPath $sandbox) { Remove-Item -LiteralPath $sandbox -Recurse -Force -ErrorAction SilentlyContinue }
}
Write-Host "checks: $script:Checks, failures: $script:Failures"
if ($script:Failures) { exit 1 }
exit 0
