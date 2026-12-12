param([switch]$SkipTests, [ValidatePattern('^[A-Z][0-9][A-Z][0-9]$')][string]$BuildCode = 'A1A4')
# Builds the app (crates/, Rust) into dist\: OneTaskBarNative.exe, its guard OneTaskBarGuard.exe, the administrator
# helper OneTaskBarHelper.exe (copied to Program Files only when that support is switched on), the identity manifest
# and logos the notification link uses, the packaging scripts and the notices. Without -SkipTests: clippy and the
# workspace tests first. The setup program and the portable zip come from packaging\Build-Package.ps1.
$ErrorActionPreference = 'Stop'
# cargo reports progress on stderr, which Windows PowerShell 5.1 turns into errors under 'Stop': only the exit code counts.
function Invoke-Cargo {
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try { & cargo @args 2>&1 | ForEach-Object { [string]$_ } | Out-Host } finally { $ErrorActionPreference = $previous }
    if ($LASTEXITCODE -ne 0) { throw ('cargo ' + $args[0] + ' failed') }
}
$root = $PSScriptRoot
$out = Join-Path $root 'dist'
$manifest = Join-Path $root 'Cargo.toml'
if (-not $SkipTests) {
    Invoke-Cargo clippy --workspace --all-targets --locked --manifest-path $manifest -- -D warnings
    Invoke-Cargo test --workspace --locked --manifest-path $manifest
}
$env:OTB_BUILD_CODE = $BuildCode
Invoke-Cargo build --release --locked -p otb-app -p otb-guard-bin -p otb-helper --manifest-path $manifest
New-Item -ItemType Directory -Path (Join-Path $out 'assets') -Force | Out-Null
foreach ($name in 'OneTaskBarNative.exe', 'OneTaskBarGuard.exe', 'OneTaskBarHelper.exe') {
    Copy-Item -LiteralPath (Join-Path $root "target\release\$name") -Destination (Join-Path $out $name) -Force
}
$files = [ordered]@{
    'Package.appxmanifest' = 'Package.appxmanifest'
    'LICENSE' = 'LICENSE'
    'THIRD_PARTY_NOTICES.txt' = 'THIRD_PARTY_NOTICES.txt'
    'README.md' = 'packaging\README.md'
    'Install.ps1' = 'packaging\Install.ps1'
    'Uninstall.ps1' = 'packaging\Uninstall.ps1'
    'Uninstall.cmd' = 'packaging\Uninstall.cmd'
    'Remove-Classic.ps1' = 'packaging\Remove-Classic.ps1'
    'assets\OneTaskBar.ico' = 'assets\OneTaskBar.ico'
    'assets\StoreLogo.png' = 'assets\StoreLogo.png'
    'assets\Square150x150Logo.png' = 'assets\Square150x150Logo.png'
    'assets\Square44x44Logo.png' = 'assets\Square44x44Logo.png'
}
foreach ($name in $files.Keys) {
    Copy-Item -LiteralPath (Join-Path $root $files[$name]) -Destination (Join-Path $out $name) -Force
}
Write-Output (Join-Path $out 'OneTaskBarNative.exe')
