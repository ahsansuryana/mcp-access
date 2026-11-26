# Builds the release exe and wraps it in an installer: dist\mcp-access-setup-<version>.exe
# Needs Inno Setup 6:  winget install JRSoftware.InnoSetup
$ErrorActionPreference = "Stop"
Set-Location (Split-Path $PSScriptRoot -Parent)

$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' |
            Select-Object -First 1).Matches[0].Groups[1].Value

cargo build --release -p mcp-access
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

$iscc = @(
  "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
  "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
  "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) { throw "Inno Setup 6 not found. Install it: winget install JRSoftware.InnoSetup" }

& $iscc "/DAppVersion=$version" installer\mcp-access.iss
if ($LASTEXITCODE -ne 0) { throw "ISCC failed" }
Write-Host "`nDone: dist\mcp-access-setup-$version.exe"
