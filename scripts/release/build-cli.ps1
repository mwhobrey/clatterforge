<#
.SYNOPSIS
Builds and packages the standalone Clatterforge CLI archive for Windows (Issue #98).

.DESCRIPTION
Builds the Clatterforge CLI commands and `clatterforge-edge.exe` with the static C runtime
(`-C target-feature=+crt-static`), verifies none import `vcruntime140`/`msvcp140`, stages
a per-user `install-cli.ps1` helper and legal notices, and emits a `.zip` + `.sha256`
in `-OutDir`.
#>
[CmdletBinding()]
param(
    [string]$TargetRoot,
    [string]$OutDir,
    [string]$Version,
    [switch]$SkipBuild
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path

if (-not $Version) {
    $cargoToml = Get-Content -LiteralPath (Join-Path $repo 'Cargo.toml') -Raw
    if ($cargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        throw 'Could not determine version from Cargo.toml'
    }
}
if (-not $TargetRoot) { $TargetRoot = Join-Path $repo 'target\cli-release' }
if (-not [IO.Path]::IsPathRooted($TargetRoot)) {
    $TargetRoot = [IO.Path]::GetFullPath((Join-Path (Get-Location).Path $TargetRoot))
}
if (-not $OutDir) { $OutDir = Join-Path $repo "dist\cli\$Version" }
if (-not [IO.Path]::IsPathRooted($OutDir)) {
    $OutDir = [IO.Path]::GetFullPath((Join-Path (Get-Location).Path $OutDir))
}

$bins = @('clatterforge', 'clforge', 'clatter', 'clatterforge-edge')
$releaseDir = Join-Path $TargetRoot 'release'

if (-not $SkipBuild) {
    Write-Host "== standalone CLI binaries (release, static CRT)"
    $savedTargetDir = $env:CARGO_TARGET_DIR
    $savedRustFlags = $env:RUSTFLAGS
    $env:CARGO_TARGET_DIR = $TargetRoot
    $env:RUSTFLAGS = (@($env:RUSTFLAGS, '-C target-feature=+crt-static') | Where-Object { $_ }) -join ' '
    Push-Location $repo
    try {
        cargo build --release --locked -p clatterforge -p clatterforge-edge
        if ($LASTEXITCODE -ne 0) { throw 'standalone CLI build failed' }
    } finally {
        Pop-Location
        $env:CARGO_TARGET_DIR = $savedTargetDir
        $env:RUSTFLAGS = $savedRustFlags
    }
}

foreach ($bin in $bins) {
    $exePath = Join-Path $releaseDir "$bin.exe"
    if (-not (Test-Path -LiteralPath $exePath)) {
        throw "Expected binary missing: $exePath"
    }
    if ([Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($exePath)) -match '(?i)vcruntime140|msvcp140') {
        throw "$exePath imports the Visual C++ runtime DLLs; static CRT is required."
    }
}

$triple = ((rustc -vV) | Select-String '^host: ').ToString().Substring(6).Trim()
$archiveBase = "clatterforge-cli-$Version-$triple"
$stageDir = Join-Path ([IO.Path]::GetTempPath()) "clatterforge-cli-stage-$([guid]::NewGuid())"
$payloadDir = Join-Path $stageDir $archiveBase
New-Item -ItemType Directory -Force -Path $payloadDir | Out-Null

try {
    foreach ($bin in $bins) {
        Copy-Item (Join-Path $releaseDir "$bin.exe") $payloadDir -Force
    }
    foreach ($notice in 'LICENSE', 'NOTICE', 'THIRD_PARTY_NOTICES.md') {
        $src = Join-Path $repo $notice
        if (-not (Test-Path -LiteralPath $src)) {
            throw "Required notice file missing: $src (run `python scripts/collect-third-party-notices.py` if needed)"
        }
        Copy-Item $src $payloadDir -Force
    }

    $installScript = @'
<#
.SYNOPSIS
Installs the Clatterforge CLI and Spark executables into the current user's profile.
#>
[CmdletBinding()]
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Clatterforge\bin'),
    [switch]$NoPath,
    [switch]$Uninstall
)
$ErrorActionPreference = 'Stop'
$bins = @('clatterforge.exe', 'clforge.exe', 'clatter.exe', 'clatterforge-edge.exe')

if ($Uninstall) {
    foreach ($b in $bins) {
        $target = Join-Path $InstallDir $b
        if (Test-Path -LiteralPath $target) {
            Remove-Item -LiteralPath $target -Force
        }
    }
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if ($userPath) {
        $filtered = ($userPath -split ';') | Where-Object { $_ -and ($_.TrimEnd('\') -ine $InstallDir.TrimEnd('\')) }
        [Environment]::SetEnvironmentVariable('Path', ($filtered -join ';'), 'User')
    }
    Write-Host "Removed Clatterforge CLI binaries from $InstallDir"
    exit 0
}

New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
foreach ($b in $bins) {
    Copy-Item (Join-Path $PSScriptRoot $b) (Join-Path $InstallDir $b) -Force
}

if (-not $NoPath) {
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $parts = @()
    if ($userPath) { $parts = @($userPath -split ';' | Where-Object { $_ }) }
    if ($parts -notcontains $InstallDir) {
        [Environment]::SetEnvironmentVariable('Path', (($parts + $InstallDir) -join ';'), 'User')
        if ($env:Path -notlike "*$InstallDir*") {
            $env:Path = "$env:Path;$InstallDir"
        }
        Write-Host "Added $InstallDir to per-user PATH (open a new terminal if needed)."
    }
}

Write-Host "Installed clatterforge, clforge, clatter, and clatterforge-edge into $InstallDir"
Write-Host "Optional PowerShell completion + opt-in alias:  clforge completions powershell --alias forge | Out-File -Append `$PROFILE"
'@
    [IO.File]::WriteAllText((Join-Path $payloadDir 'install-cli.ps1'), $installScript, [Text.UTF8Encoding]::new($false))

    New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
    $zipPath = Join-Path $OutDir "$archiveBase.zip"
    if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force }
    Compress-Archive -Path "$payloadDir\*" -DestinationPath $zipPath -CompressionLevel Optimal
    $hash = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText("$zipPath.sha256", "$hash  $archiveBase.zip`n", [Text.UTF8Encoding]::new($false))
    Write-Host "Created $zipPath (sha256: $hash)"
} finally {
    Remove-Item -LiteralPath $stageDir -Recurse -Force -ErrorAction SilentlyContinue
}
