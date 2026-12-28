[CmdletBinding()]
param(
    [string]$Version = "",
    [string]$Bundles = "nsis,msi",
    [switch]$SkipUiBuild
)

$ErrorActionPreference = "Stop"

function Invoke-Checked {
    param(
        [Parameter(Mandatory = $true)]
        [scriptblock]$Command,
        [Parameter(Mandatory = $true)]
        [string]$FailureMessage
    )
    & $Command
    if ($LASTEXITCODE -ne 0) {
        throw "$FailureMessage (exit code $LASTEXITCODE)"
    }
}

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$TauriConfPath = Join-Path $RepoRoot "src-tauri\tauri.conf.json"
$TauriConf = Get-Content -Raw -Encoding UTF8 $TauriConfPath | ConvertFrom-Json

if ([string]::IsNullOrWhiteSpace($Version)) {
    $Version = [string]$TauriConf.version
}
$Version = $Version.Trim()
if ($Version -notmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$') {
    throw "Invalid version format '$Version'. Expected semantic version such as 0.1.0."
}
if ($Version -ne [string]$TauriConf.version) {
    throw "Requested version '$Version' does not match src-tauri/tauri.conf.json version '$($TauriConf.version)'."
}

$RequestedBundles = @(
    $Bundles.Split(",") |
    ForEach-Object { $_.Trim().ToLowerInvariant() } |
    Where-Object { $_ -ne "" }
)
if ($RequestedBundles.Count -eq 0) {
    throw "No bundles requested. Specify one or more of: nsis, msi."
}
foreach ($b in $RequestedBundles) {
    if ($b -notin @("nsis", "msi")) {
        throw "Unsupported Windows bundle requested: '$b'. Expected nsis or msi."
    }
}

$UiDir = Join-Path $RepoRoot "ui"
$TargetReleaseDir = Join-Path $RepoRoot "target\release"
$DistRoot = Join-Path $RepoRoot "dist"
$StagingDir = Join-Path $DistRoot ("staging\SpeedIA-$Version-windows-x64-portable")
$ReleaseDir = Join-Path $DistRoot "release"

Write-Host "Packaging SpeedIA v$Version for Windows x64 (bundles: $Bundles)..."

if (-not $SkipUiBuild) {
    Push-Location $UiDir
    try {
        Invoke-Checked { npm run build } "UI build failed"
    }
    finally {
        Pop-Location
    }
}

$TauriCli = Join-Path $UiDir "node_modules\.bin\tauri.cmd"
if (-not (Test-Path $TauriCli)) {
    throw "Tauri CLI not found at $TauriCli. Run 'npm ci' inside ui/ first."
}

$SkipBuildConfigPath = $null
if ($SkipUiBuild) {
    if (-not (Test-Path (Join-Path $UiDir "dist\index.html"))) {
        throw "Missing prebuilt UI asset at ui\dist\index.html. Run 'npm run build' in ui/ first or omit -SkipUiBuild."
    }
    $SkipBuildConfigPath = Join-Path ([System.IO.Path]::GetTempPath()) ("speedia-skip-ui-" + [guid]::NewGuid().ToString("N") + ".json")
    [System.IO.File]::WriteAllText($SkipBuildConfigPath, '{"build":{"beforeBuildCommand":""}}', (New-Object System.Text.UTF8Encoding($false)))
}

Push-Location $RepoRoot
try {
    if ($null -ne $SkipBuildConfigPath) {
        Invoke-Checked { & $TauriCli build --bundles $Bundles --config $SkipBuildConfigPath } "Tauri bundle build failed"
    }
    else {
        Invoke-Checked { & $TauriCli build --bundles $Bundles } "Tauri bundle build failed"
    }
}
finally {
    Pop-Location
    if ($null -ne $SkipBuildConfigPath -and (Test-Path $SkipBuildConfigPath)) {
        Remove-Item -Force $SkipBuildConfigPath -ErrorAction SilentlyContinue
    }
}

$ExePath = Join-Path $TargetReleaseDir "speedia.exe"
if (-not (Test-Path $ExePath)) {
    throw "Expected release binary not found at $ExePath"
}

if (Test-Path $StagingDir) {
    Remove-Item -Recurse -Force $StagingDir
}
if (Test-Path $ReleaseDir) {
    Remove-Item -Recurse -Force $ReleaseDir
}
New-Item -ItemType Directory -Force -Path $StagingDir | Out-Null
New-Item -ItemType Directory -Force -Path $ReleaseDir | Out-Null

# Assemble portable directory (Section 4.1: portable.flag enables ./data/ next to speedia.exe)
Copy-Item -Path $ExePath -Destination (Join-Path $StagingDir "speedia.exe") -Force
Set-Content -Path (Join-Path $StagingDir "portable.flag") -Value "" -NoNewline -Encoding ASCII
Copy-Item -Path (Join-Path $RepoRoot "LICENSE") -Destination (Join-Path $StagingDir "LICENSE") -Force
Copy-Item -Path (Join-Path $RepoRoot "THIRD_PARTY_LICENSES.txt") -Destination (Join-Path $StagingDir "THIRD_PARTY_LICENSES.txt") -Force

$PortableReadme = @'
SpeedIA v__VERSION__ — Portable Windows x64 Edition
================================================

English:
- Keep `portable.flag` in the same folder as `speedia.exe`.
- All configuration, profiles, cache, logs, and downloaded llama.cpp engines are stored in `./data/`.
- Notice: Initial releases are not code-signed. Windows Defender SmartScreen may show an "Unknown publisher" warning; verify the archive against `SHA256SUMS.txt` on GitHub Releases before running.

Español:
- Mantén `portable.flag` en la misma carpeta que `speedia.exe`.
- Toda la configuración, perfiles, caché, logs y binarios de llama.cpp descargados se guardan en `./data/`.
- Aviso: Las primeras versiones no cuentan con firma de código comercial. Windows Defender SmartScreen puede mostrar una advertencia de "Editor desconocido"; verifica el archivo contra `SHA256SUMS.txt` en GitHub Releases antes de ejecutarlo.
'@.Replace('__VERSION__', $Version)
[System.IO.File]::WriteAllText(
    (Join-Path $StagingDir "README-PORTABLE.txt"),
    ($PortableReadme -replace "`r`n", "`n" -replace "`n", "`r`n"),
    (New-Object System.Text.UTF8Encoding($false))
)

$PortableZipPath = Join-Path $ReleaseDir ("SpeedIA-$Version-windows-x64-portable.zip")
if (Test-Path $PortableZipPath) {
    Remove-Item -Force $PortableZipPath
}
Compress-Archive -Path (Join-Path $StagingDir "*") -DestinationPath $PortableZipPath -CompressionLevel Optimal

# Build & package standalone speedia-cli archive
Push-Location $RepoRoot
try {
    Invoke-Checked { cargo build --release --locked -p speedia-cli } "speedia-cli release build failed"
}
finally {
    Pop-Location
}

$CliExePath = Join-Path $TargetReleaseDir "speedia-cli.exe"
if (-not (Test-Path $CliExePath)) {
    throw "Expected CLI release binary not found at $CliExePath"
}

$CliStagingDir = Join-Path $DistRoot ("staging\SpeedIA-$Version-windows-x64-cli")
if (Test-Path $CliStagingDir) {
    Remove-Item -Recurse -Force $CliStagingDir
}
New-Item -ItemType Directory -Force -Path $CliStagingDir | Out-Null

Copy-Item -Path $CliExePath -Destination (Join-Path $CliStagingDir "speedia-cli.exe") -Force
Copy-Item -Path (Join-Path $RepoRoot "LICENSE") -Destination (Join-Path $CliStagingDir "LICENSE") -Force
Copy-Item -Path (Join-Path $RepoRoot "THIRD_PARTY_LICENSES.txt") -Destination (Join-Path $CliStagingDir "THIRD_PARTY_LICENSES.txt") -Force

$CliReadme = @'
SpeedIA CLI v__VERSION__ — Standalone Windows x64 Binary
=======================================================

English:
- Run `.\speedia-cli.exe info` or `.\speedia-cli.exe --help` to inspect hardware, plan models, run benchmarks, or export `speedia-hw-profile` v1 JSON (`.\speedia-cli.exe hw-profile`).
- Verify downloaded files against `SHA256SUMS.txt` on GitHub Releases before running.

Español:
- Ejecuta `.\speedia-cli.exe info` o `.\speedia-cli.exe --help` para detectar hardware, planificar modelos, ejecutar benchmarks o exportar el perfil `speedia-hw-profile` v1 (`.\speedia-cli.exe hw-profile`).
- Verifica los archivos descargados contra `SHA256SUMS.txt` en GitHub Releases antes de ejecutarlos.
'@.Replace('__VERSION__', $Version)
[System.IO.File]::WriteAllText(
    (Join-Path $CliStagingDir "README-CLI.txt"),
    ($CliReadme -replace "`r`n", "`n" -replace "`n", "`r`n"),
    (New-Object System.Text.UTF8Encoding($false))
)

$CliZipPath = Join-Path $ReleaseDir ("SpeedIA-$Version-windows-x64-cli.zip")
if (Test-Path $CliZipPath) {
    Remove-Item -Force $CliZipPath
}
Compress-Archive -Path (Join-Path $CliStagingDir "*") -DestinationPath $CliZipPath -CompressionLevel Optimal

$BundleRoot = Join-Path $TargetReleaseDir "bundle"
if ($RequestedBundles -contains "nsis") {
    $NsisDir = Join-Path $BundleRoot "nsis"
    $NsisMatches = @()
    if (Test-Path $NsisDir) {
        $NsisMatches = @(Get-ChildItem -Path $NsisDir -Filter "*$Version*.exe" -File)
    }
    if ($NsisMatches.Count -ne 1) {
        throw "Expected NSIS installer for version $Version in $NsisDir (found $($NsisMatches.Count))."
    }
    Copy-Item -Path $NsisMatches[0].FullName -Destination (Join-Path $ReleaseDir ("SpeedIA-$Version-windows-x64-setup.exe")) -Force
}

if ($RequestedBundles -contains "msi") {
    $MsiDir = Join-Path $BundleRoot "msi"
    $MsiMatches = @()
    if (Test-Path $MsiDir) {
        $MsiMatches = @(Get-ChildItem -Path $MsiDir -Filter "*$Version*.msi" -File)
    }
    if ($MsiMatches.Count -ne 1) {
        throw "Expected MSI installer for version $Version in $MsiDir (found $($MsiMatches.Count))."
    }
    Copy-Item -Path $MsiMatches[0].FullName -Destination (Join-Path $ReleaseDir ("SpeedIA-$Version-windows-x64.msi")) -Force
}

# Generate SHA256SUMS.txt (lowercase hex + two spaces + filename, LF line endings, UTF-8 without BOM)
$Artifacts = Get-ChildItem -Path $ReleaseDir -File | Where-Object { $_.Name -ne "SHA256SUMS.txt" } | Sort-Object Name
if ($Artifacts.Count -eq 0) {
    throw "No release artifacts were generated in $ReleaseDir"
}

$ChecksumLines = foreach ($Artifact in $Artifacts) {
    $Hash = (Get-FileHash -Path $Artifact.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    "$Hash  $($Artifact.Name)"
}
$ChecksumPath = Join-Path $ReleaseDir "SHA256SUMS.txt"
[System.IO.File]::WriteAllText(
    $ChecksumPath,
    (($ChecksumLines -join "`n") + "`n"),
    (New-Object System.Text.UTF8Encoding($false))
)

Write-Host "Release artifacts ready in ${ReleaseDir}:"
Get-ChildItem -Path $ReleaseDir -File | Sort-Object Name | ForEach-Object {
    Write-Host ("  - {0} ({1} bytes)" -f $_.Name, $_.Length)
}
Write-Host ""
Get-Content $ChecksumPath
