# Cut a signed divezero release locally. The Ed25519 private key never leaves this machine:
# CI builds + tests the installer and uploads a `windows-setup` artifact; this script signs
# that artifact and publishes the GitHub release with both assets.
#
# Usage:
#   # From a local release build:
#   pwsh scripts/release-local.ps1
#   # From a downloaded CI artifact (rename/downloaded DiveZero-Setup.exe):
#   pwsh scripts/release-local.ps1 -ExePath C:\path\to\DiveZero-Setup.exe
#
# Requires: the private key at ~/.divezero/release-key.pkcs8 (created via
# `buadive release-keygen`), and `gh` CLI authenticated for the publish step
# (without gh, the script still signs and prints manual upload instructions).
param(
    [string]$ExePath,
    [string]$KeyPath = (Join-Path $env:USERPROFILE '.divezero\release-key.pkcs8'),
    [string]$BuadiveExe,
    # Attach a BUA-Dive-Setup.exe copy too, so installs from before the rebrand
    # (which look for the old asset name) can still update. Drop after one release.
    [switch]$IncludeLegacyAsset
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

if (-not $ExePath) {
    $ExePath = Join-Path $root 'target\release\DiveZero-Setup.exe'
    if (-not (Test-Path -LiteralPath $ExePath)) { throw "No installer at $ExePath — pass -ExePath or run scripts/package.ps1 first" }
}
$ExePath = (Resolve-Path -LiteralPath $ExePath).Path
$asset = Split-Path -Leaf $ExePath
if ($asset -notmatch 'Setup\.exe$') { throw "Expected the installer asset name (*-Setup.exe), got $asset" }

if (-not (Test-Path -LiteralPath $KeyPath)) { throw "Signing key not found at $KeyPath" }

if (-not $BuadiveExe) {
    # Pick the most recently built binary — a stale target\release exe can report
    # the wrong version and produce a signature bound to the wrong tag.
    $candidates = @('target\release\buadive.exe', 'target\debug\buadive.exe') |
        ForEach-Object { Join-Path $root $_ } |
        Where-Object { Test-Path -LiteralPath $_ }
    if ($candidates) {
        $BuadiveExe = $candidates | Sort-Object { (Get-Item -LiteralPath $_).LastWriteTime } -Descending | Select-Object -First 1
    }
}
if (-not $BuadiveExe -or -not (Test-Path -LiteralPath $BuadiveExe)) {
    throw 'No buadive.exe found — build once (check.bat build -p buadive-app) or pass -BuadiveExe'
}

$version = (& $BuadiveExe --version)
if ($LASTEXITCODE -ne 0) { throw 'buadive.exe --version failed' }
$tag = ($version.Trim().Split(' ')[-1] -replace '^v', '')
if ($tag -notmatch '^\d+\.\d+\.\d+$') { throw "Could not parse version from: $version" }
$tag = "v$tag"
Write-Host "Release $tag from $ExePath"

& $BuadiveExe sign-release --key $KeyPath --tag $tag --file $ExePath | Write-Host
if ($LASTEXITCODE -ne 0) { throw 'sign-release failed' }
$sigPath = "$ExePath.sig"
if (-not (Test-Path -LiteralPath $sigPath)) { throw "Expected signature at $sigPath" }
Write-Host "Signed -> $sigPath"

$gh = Get-Command gh -ErrorAction SilentlyContinue
if (-not $gh) {
    Write-Host ''
    Write-Host 'gh CLI not found. Publish manually:'
    Write-Host "  1. GitHub repo -> Releases -> Draft a new release tagged $tag"
    Write-Host "  2. Attach BOTH files: $ExePath  and  $sigPath"
    if ($IncludeLegacyAsset) { Write-Host "     (+ a copy named BUA-Dive-Setup.exe for pre-rebrand clients)" }
    Write-Host '  3. Publish — clients with the pinned key will accept it; unsigned releases are rejected.'
    exit 0
}

$releaseAssets = @($ExePath, $sigPath)
if ($IncludeLegacyAsset) {
    # Must be exactly BUA-Dive-Setup.exe: pre-rebrand clients match the asset name exactly.
    $legacy = Join-Path $env:TEMP "BUA-Dive-Setup.exe"
    Copy-Item -LiteralPath $ExePath -Destination $legacy
    $releaseAssets += $legacy
    Write-Host "Also attaching legacy-named asset for pre-rebrand clients"
}

& gh release create $tag @releaseAssets --repo prateekbagre/divezero --title "divezero $tag" --generate-notes
if ($LASTEXITCODE -ne 0) { throw 'gh release create failed' }
Write-Host "Published $tag with installer + signature."
