<#
.SYNOPSIS
    Publica una versión de PrivateChat (Rust): instalador Windows firmado,
    página de ChatFlow en DuncanWeb y servidor Linux ARM64.

.EXAMPLE
    ./tools/Publish-Release.ps1 -Version 0.1.8 -Activate

    Compila Windows + instalador NSIS, actualiza F:\Trabajo\DuncanWeb, sube el
    instalador, latest.json y el sitio web a www.duncan.com.ar, y despliega y
    activa el servidor Linux ARM64.

.EXAMPLE
    ./tools/Publish-Release.ps1 -ServerOnly -Activate

    Despliega el servidor Linux ARM64 + UI móvil y actualiza/sube chatflow.html
    e index.html en DuncanWeb.

.EXAMPLE
    ./tools/Publish-Release.ps1 -WebOnly -Version 0.1.8 -DryRun

    Previsualiza los cambios en F:\Trabajo\DuncanWeb sin modificar archivos ni
    ejecutar comandos remotos.
#>
[CmdletBinding()]
param(
    [version]$Version,
    [switch]$ServerOnly,
    [switch]$WindowsOnly,
    [switch]$WebOnly,
    [switch]$PrepareOnly,
    [switch]$Activate,
    [switch]$SkipBuild,
    [switch]$SkipWebUpdate,
    [switch]$SkipWebUpload,
    [switch]$DryRun,
    [string]$FFmpegRoot,
    [string]$GStreamerRuntime,
    [uri]$Feed = 'https://www.duncan.com.ar/privatechat/windows/latest.json',
    [string]$WebDir = 'F:\Trabajo\DuncanWeb',
    [string]$WebAppUrl = 'https://chat.duncan.com.ar/app/',
    [string]$ServerHost = 'ubuntu@147.15.112.147',
    [ValidatePattern('^[a-z_][a-z0-9_-]*$')]
    [string]$ServiceUser = 'duncan-chat',
    [ValidatePattern('^[a-z_][a-z0-9_-]*$')]
    [string]$WebUser = 'duncan',
    [string]$WebRoot = '/home/duncan/htdocs/www.duncan.com.ar',
    [string]$HostKey = 'ssh-ed25519 255 SHA256:MGcCECWgU85rapEKuDWatOoMCaX9jat92uOUUBmdXIM'
)

$ErrorActionPreference = 'Stop'

if ($PrepareOnly -and $Activate) { throw 'Elegí -PrepareOnly o -Activate, no ambos.' }
$modeCount = ([int]$ServerOnly.IsPresent) + ([int]$WindowsOnly.IsPresent) + ([int]$WebOnly.IsPresent)
if ($modeCount -gt 1) { throw 'Elegí como máximo un modo: -ServerOnly, -WindowsOnly o -WebOnly.' }

$root = (Resolve-Path "$PSScriptRoot/..").Path
$tauriConfPath = Join-Path $root 'windows/tauri.conf.json'
if (!$Version) {
    $Version = [version](Get-Content -LiteralPath $tauriConfPath -Raw | ConvertFrom-Json).version
}
if ($Version.Build -lt 0 -or $Version.Revision -ge 0) {
    throw "La versión debe tener tres componentes (X.Y.Z), recibido: '$Version'."
}

$doWindows = !$ServerOnly -and !$WebOnly
$doServer  = !$WindowsOnly -and !$WebOnly
$doUploadWeb = !$PrepareOnly -and !$SkipWebUpload

Write-Host "`nPrivateChat release $Version" -ForegroundColor White
Write-Host "  windows : $doWindows" -ForegroundColor Gray
Write-Host "  server  : $doServer (activate=$Activate)" -ForegroundColor Gray
Write-Host "  web     : $WebDir (update=$(!$SkipWebUpdate), upload=$doUploadWeb)" -ForegroundColor Gray
if ($DryRun) { Write-Host '  DRY RUN : no se escriben archivos ni se ejecutan comandos remotos' -ForegroundColor Yellow }

$bundleDir = $null
if ($doWindows) {
    if ($SkipBuild) {
        $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }
        $bundleDir = Join-Path $target 'release/bundle/nsis'
        Write-Host "==> Omitiendo compilación Windows (-SkipBuild); usando $bundleDir" -ForegroundColor Yellow
    } elseif ($DryRun) {
        Write-Host "==> [dry-run] Compilaría Windows release e instalador NSIS v$Version" -ForegroundColor Yellow
    } else {
        Write-Host "`n==> Compilando componentes Windows (Release)" -ForegroundColor Cyan
        $buildArgs = @{ Release = $true }
        if ($FFmpegRoot) { $buildArgs['FFmpegRoot'] = $FFmpegRoot }
        if ($GStreamerRuntime) { $buildArgs['GStreamerRuntime'] = $GStreamerRuntime }
        & (Join-Path $PSScriptRoot 'Build-Windows.ps1') @buildArgs

        Write-Host "`n==> Generando instalador firmado Windows v$Version" -ForegroundColor Cyan
        $bundleOutput = & (Join-Path $PSScriptRoot 'Build-WindowsInstaller.ps1') `
            -Version $Version -Feed $Feed -SkipWebUpdate
        $bundleDir = ($bundleOutput | Select-Object -Last 1).ToString().Trim()
    }
}

# Update DuncanWeb (and upload installer + latest.json + HTML BEFORE activating server).
if (!$SkipWebUpdate) {
    $webArgs = @{
        Version    = $Version.ToString()
        Feed       = $Feed
        WebDir     = $WebDir
        WebAppUrl  = $WebAppUrl
        ServerHost = $ServerHost
        WebUser    = $WebUser
        WebRoot    = $WebRoot
        HostKey    = $HostKey
    }
    if ($bundleDir) { $webArgs['InstallerDir'] = $bundleDir }
    if ($doUploadWeb) { $webArgs['Upload'] = $true }
    if ($DryRun) { $webArgs['DryRun'] = $true }
    & (Join-Path $PSScriptRoot 'Update-DuncanWeb.ps1') @webArgs
}

if ($doServer) {
    if ($DryRun) {
        Write-Host "==> [dry-run] Ejecutaría Publish-LinuxServer.ps1 (PrepareOnly=$PrepareOnly, Activate=$Activate)" -ForegroundColor Yellow
    } else {
        Write-Host "`n==> Publicando servidor Linux ARM64" -ForegroundColor Cyan
        $srvArgs = @{
            ServerHost    = $ServerHost
            ServiceUser   = $ServiceUser
            HostKey       = $HostKey
            SkipWebUpdate = $true
        }
        if ($PrepareOnly) { $srvArgs['PrepareOnly'] = $true }
        if ($Activate) { $srvArgs['Activate'] = $true }
        & (Join-Path $PSScriptRoot 'Publish-LinuxServer.ps1') @srvArgs
    }
}

Write-Host "`nPublicación de PrivateChat v$Version finalizada." -ForegroundColor Green
