[CmdletBinding()]
param(
    [string]$Version,
    [uri]$Feed = 'https://www.duncan.com.ar/privatechat/windows/latest.json',
    [string]$WebDir = 'F:\Trabajo\DuncanWeb',
    [string]$WebAppUrl = 'https://chat.duncan.com.ar/app/',
    [string]$InstallerDir,
    [switch]$Upload,
    [string]$ServerHost = 'ubuntu@147.15.112.147',
    [ValidatePattern('^[a-z_][a-z0-9_-]*$')]
    [string]$WebUser = 'duncan',
    [string]$WebRoot = '/home/duncan/htdocs/www.duncan.com.ar',
    [string]$HostKey = 'ssh-ed25519 255 SHA256:MGcCECWgU85rapEKuDWatOoMCaX9jat92uOUUBmdXIM',
    [switch]$DryRun
)

$ErrorActionPreference = 'Stop'

$root = (Resolve-Path "$PSScriptRoot/..").Path
$tauriConfigPath = Join-Path $root 'windows/tauri.conf.json'

if ([string]::IsNullOrWhiteSpace($Version)) {
    if (!(Test-Path -LiteralPath $tauriConfigPath)) {
        throw "No se encontró $tauriConfigPath para leer la versión."
    }
    $Version = [string](Get-Content -LiteralPath $tauriConfigPath -Raw | ConvertFrom-Json).version
}
$Version = $Version.Trim()
if ($Version -notmatch '^\d+\.\d+\.\d+$') {
    throw "La versión debe tener formato X.Y.Z (recibido: '$Version')."
}
if (!$Feed.IsAbsoluteUri -or $Feed.Scheme -ne 'https' -or !$Feed.AbsolutePath.EndsWith('/latest.json')) {
    throw "Indicá una URL HTTPS válida terminada en /latest.json para -Feed."
}
if ($WebAppUrl -notmatch '^https://') {
    throw "Indicá una URL HTTPS válida para -WebAppUrl."
}
if ($ServerHost -notmatch '^[a-zA-Z0-9_][a-zA-Z0-9._-]*@[a-zA-Z0-9][a-zA-Z0-9.-]*$') {
    throw 'Destino SSH inválido.'
}
if ($WebRoot -notmatch '^/[a-zA-Z0-9._/-]+$') {
    throw "Ruta remota inválida en -WebRoot: '$WebRoot'."
}

$installerName = "PrivateChat_${Version}_x64-setup.exe"
$installerUrl = ([uri]::new($Feed, $installerName)).AbsoluteUri
$webAppHref = $WebAppUrl.TrimEnd('/') + '/'
$webAppLabel = ($webAppHref -replace '^https?://', '')

$utf8NoBom = [Text.UTF8Encoding]::new($false)

function Update-HtmlFile {
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][scriptblock]$Transform
    )
    if (!(Test-Path -LiteralPath $Path)) {
        throw "No se encontró el archivo web: $Path"
    }
    $original = [IO.File]::ReadAllText($Path, $utf8NoBom)
    $updated = & $Transform $original
    if ($updated -ceq $original) {
        Write-Host "    Sin cambios: $Path" -ForegroundColor Gray
        return $false
    }
    if ($DryRun) {
        Write-Host "    [dry-run] Actualizaría: $Path (v$Version)" -ForegroundColor Yellow
        return $true
    }
    [IO.File]::WriteAllText($Path, $updated, $utf8NoBom)
    Write-Host "    Actualizado: $Path (v$Version)" -ForegroundColor Green
    return $true
}

if (!(Test-Path -LiteralPath $WebDir)) {
    throw "No se encontró el directorio DuncanWeb en '$WebDir'."
}

$chatflowHtml = Join-Path $WebDir 'chatflow.html'
$indexHtml = Join-Path $WebDir 'index.html'

Write-Host "==> Actualizando páginas de ChatFlow en $WebDir (v$Version)" -ForegroundColor Cyan

Update-HtmlFile -Path $chatflowHtml -Transform {
    param($html)
    $out = $html
    $out = [regex]::Replace($out, '(<span\b[^>]*\bdata-cf-version\b[^>]*>)v?[0-9]+\.[0-9]+\.[0-9]+(</span>)', "`${1}v$Version`${2}")
    $out = [regex]::Replace($out, '(<h2\b[^>]*\bdata-cf-download-heading\b[^>]*>)Download v?[0-9]+\.[0-9]+\.[0-9]+\.?(</h2>)', "`${1}Download v$Version.`${2}")
    $out = [regex]::Replace($out, '(<a\b[^>]*\bdata-cf-win-dl\b[^>]*\bhref=")[^"]+(")', "`${1}$installerUrl`${2}")
    $out = [regex]::Replace($out, '(<a\b[^>]*\bdata-cf-win-dl-named\b[^>]*\bhref=")[^"]+("[^>]*>Windows\s*<small>)[^<]+(</small></a>)', "`${1}$installerUrl`${2}$installerName`${3}")
    $out = [regex]::Replace($out, '(<a\b[^>]*\bdata-cf-web-app\b[^>]*\bhref=")[^"]+(")', "`${1}$webAppHref`${2}")
    $out = [regex]::Replace($out, '(<a\b[^>]*\bdata-cf-web-app\b[^>]*>Web\s*(?:&amp;|&)\s*Mobile\s*<small>)[^<]+(</small></a>)', "`${1}$webAppLabel`${2}")
    return $out
} | Out-Null

if (Test-Path -LiteralPath $indexHtml) {
    Update-HtmlFile -Path $indexHtml -Transform {
        param($html)
        return [regex]::Replace($html, '(<span\b[^>]*\bdata-cf-version\b[^>]*>)v?[0-9]+\.[0-9]+\.[0-9]+(</span>)', "`${1}v$Version`${2}")
    } | Out-Null
}

if (!$Upload) {
    return
}

# Build list of files to publish: installer (.exe) -> latest.json -> HTML pages.
$uploads = [System.Collections.Generic.List[object]]::new()

if (![string]::IsNullOrWhiteSpace($InstallerDir)) {
    $resolvedBundle = (Resolve-Path -LiteralPath $InstallerDir).Path
    $localInstaller = Join-Path $resolvedBundle $installerName
    $localManifest = Join-Path $resolvedBundle 'latest.json'
    if (!(Test-Path -LiteralPath $localInstaller)) {
        throw "No se encontró el instalador esperado: $localInstaller"
    }
    if (!(Test-Path -LiteralPath $localManifest)) {
        throw "No se encontró latest.json en: $localManifest"
    }
    $feedRelDir = $Feed.AbsolutePath.TrimStart('/')
    $feedRelDir = ($feedRelDir -replace '/latest\.json$', '').Trim('/')
    if ($feedRelDir -notmatch '^[a-zA-Z0-9._/-]+$') {
        throw "Ruta del feed inválida: '$feedRelDir'."
    }
    $uploads.Add([pscustomobject]@{ Local = $localInstaller; RelDest = "$feedRelDir/$installerName" })
    $uploads.Add([pscustomobject]@{ Local = $localManifest;  RelDest = "$feedRelDir/latest.json" })
}

$uploads.Add([pscustomobject]@{ Local = $chatflowHtml; RelDest = 'chatflow.html' })
if (Test-Path -LiteralPath $indexHtml) {
    $uploads.Add([pscustomobject]@{ Local = $indexHtml; RelDest = 'index.html' })
}

Write-Host "==> Publicando sitio y artefactos en ${ServerHost}:$WebRoot" -ForegroundColor Cyan

if ($DryRun) {
    foreach ($item in $uploads) {
        Write-Host "    [dry-run] $($item.Local) -> ${WebRoot}/$($item.RelDest)" -ForegroundColor Yellow
    }
    return
}

$auth = @('-batch', '-agent', '-hostkey', $HostKey)
$incoming = '.privatechat/web-uploads'
$batchId = [guid]::NewGuid().ToString('N')

& plink @auth $ServerHost "umask 077 && mkdir -p $incoming/$batchId"
if ($LASTEXITCODE) { throw 'No se pudo abrir el destino web por SSH.' }

$installSteps = [System.Collections.Generic.List[string]]::new()
$idx = 0
foreach ($item in $uploads) {
    $idx++
    $digest = (Get-FileHash -LiteralPath $item.Local -Algorithm SHA256).Hash.ToLowerInvariant()
    $remoteTmp = "$incoming/$batchId/file-$idx"
    Write-Host "    Subiendo $(Split-Path -Leaf $item.Local) -> $($item.RelDest)" -ForegroundColor Gray
    & pscp @auth $item.Local "${ServerHost}:$remoteTmp"
    if ($LASTEXITCODE) { throw "Falló la transferencia SSH de $($item.Local)." }
    $destPath = "$WebRoot/$($item.RelDest)"
    $destDir = ($destPath -replace '/[^/]+$', '')
    $installSteps.Add("printf '%s  %s\n' '$digest' '$remoteTmp' | sha256sum -c --status")
    $installSteps.Add("as_web sh -ec 'mkdir -p ""$destDir"" && tmp=`$(mktemp ""$destDir/.upload.XXXXXX"") && cat > ""`$tmp"" && chmod 0644 ""`$tmp"" && mv -f ""`$tmp"" ""$destPath""' < '$remoteTmp'")
}

$remoteScript = @"
set -eu
umask 077
trap 'rm -rf -- "`$HOME/$incoming/$batchId"' EXIT
uid=`$(id -u $WebUser)
as_web() {
    if [ "`$(id -u)" = "`$uid" ]; then
        "`$@"
    else
        sudo -n -Hu $WebUser "`$@"
    fi
}
cd "`$HOME"
$($installSteps -join "`n")
echo "DuncanWeb actualizado ($Version)."
"@
$remoteScript = $remoteScript.Replace("`r", "")
$commandFile = [IO.Path]::GetTempFileName()
try {
    [IO.File]::WriteAllText($commandFile, $remoteScript, $utf8NoBom)
    & plink @auth -m $commandFile $ServerHost
    if ($LASTEXITCODE) { throw 'Falló la publicación remota de DuncanWeb.' }
} finally {
    Remove-Item -LiteralPath $commandFile -ErrorAction SilentlyContinue
}
