[CmdletBinding()]
param(
    [switch]$PrepareOnly,
    [switch]$Activate,
    [string]$Archive,
    [string]$ServerHost = 'ubuntu@147.15.112.147',
    [ValidatePattern('^[a-z_][a-z0-9_-]*$')]
    [string]$ServiceUser = 'duncan-chat',
    [string]$HostKey = 'ssh-ed25519 255 SHA256:MGcCECWgU85rapEKuDWatOoMCaX9jat92uOUUBmdXIM',
    [string]$WebDir = 'F:\Trabajo\DuncanWeb',
    [string]$WebVersion,
    [uri]$Feed = 'https://www.duncan.com.ar/privatechat/windows/latest.json',
    [string]$WebAppUrl = 'https://chat.duncan.com.ar/app/',
    [ValidatePattern('^[a-z_][a-z0-9_-]*$')]
    [string]$WebUser = 'duncan',
    [string]$WebRoot = '/home/duncan/htdocs/www.duncan.com.ar',
    [switch]$SkipWebUpdate,
    [switch]$UploadWeb,
    [switch]$SkipWebUpload
)
$ErrorActionPreference = 'Stop'
if ($PrepareOnly -and $Activate) { throw 'Elegí preparar o activar.' }
if ($ServerHost -notmatch '^[a-zA-Z0-9_][a-zA-Z0-9._-]*@[a-zA-Z0-9][a-zA-Z0-9.-]*$') { throw 'Destino SSH inválido.' }
if ($Archive) { $Archive = (Resolve-Path -LiteralPath $Archive).Path }
$root = (Resolve-Path "$PSScriptRoot/..").Path
Push-Location $root
try {
    if (!$Archive) {
        & npm.cmd --prefix windows ci --no-audit --no-fund
        if ($LASTEXITCODE) { throw 'Falló la instalación de dependencias de la interfaz.' }
        & npm.cmd --prefix windows run build
        if ($LASTEXITCODE) { throw 'Falló la compilación de la interfaz móvil.' }
        $out = (New-Item -ItemType Directory -Force target/linux-arm64-source).FullName
        $temp = Join-Path $out ("source-" + [guid]::NewGuid() + ".tmp")
        try {
            # Keep the workspace manifest and its Windows member resolvable for --locked.
            # Only the server package is compiled on Linux.
            $files = @('LICENSE','Cargo.toml','Cargo.lock','protocol/Cargo.toml','protocol/src',
                'server/Cargo.toml','server/build.rs','server/src','server/migrations','windows/Cargo.toml',
                'windows/src/main.rs','vendor/webrtc-ice','tools/deploy-linux.sh')
            $mobile = 'harmony/entry/src/main/resources/rawfile/'
            $mobileFiles = Get-ChildItem -LiteralPath $mobile -File | Sort-Object Name | Select-Object -ExpandProperty Name
            foreach ($required in @('index.html','style.css','app.js','roles.js','mobile.js','rnnoise.wasm')) {
                if ($mobileFiles -notcontains $required) {
                    throw "Falta el recurso móvil requerido '$required' en $mobile."
                }
            }
            $files += $mobileFiles | ForEach-Object { $mobile + $_ }
            & tar -czf $temp -- @files
            if ($LASTEXITCODE) { throw 'Falló el empaquetado del servidor.' }
            $digest = (Get-FileHash -LiteralPath $temp -Algorithm SHA256).Hash.ToLowerInvariant()
            $Archive = Join-Path $out "$digest.tar.gz"
            if (!(Test-Path -LiteralPath $Archive)) { Move-Item -LiteralPath $temp -Destination $Archive }
            [IO.File]::WriteAllText("$Archive.sha256", "$digest  $digest.tar.gz`n")
        } finally { if (Test-Path -LiteralPath $temp) { Remove-Item -LiteralPath $temp } }
    }
    $digest = (Get-FileHash -LiteralPath $Archive -Algorithm SHA256).Hash.ToLowerInvariant()
    if ((Split-Path $Archive -Leaf) -cne "$digest.tar.gz") { throw 'El archivo no coincide con su SHA-256.' }
    Write-Output $Archive

    $updateWebScript = Join-Path $PSScriptRoot 'Update-DuncanWeb.ps1'
    $shouldSyncWeb = !$SkipWebUpdate -and (Test-Path -LiteralPath $updateWebScript) -and ![string]::IsNullOrWhiteSpace($WebDir)
    if ($shouldSyncWeb -and !(Test-Path -LiteralPath $WebDir)) {
        Write-Warning "No se encontró '$WebDir'; se omite la actualización de DuncanWeb (usá -WebDir o -SkipWebUpdate)."
        $shouldSyncWeb = $false
    }

    if ($PrepareOnly) {
        if ($shouldSyncWeb) {
            $webArgs = @{ Feed = $Feed; WebDir = $WebDir; WebAppUrl = $WebAppUrl }
            if ($WebVersion) { $webArgs['Version'] = $WebVersion }
            & $updateWebScript @webArgs
        }
        return
    }
    $auth = @('-batch','-agent','-hostkey',$HostKey)
    $incoming = '.privatechat/uploads'
    $upload = "$digest.$([guid]::NewGuid()).upload"
    & plink @auth $ServerHost "umask 077 && mkdir -p $incoming"
    if ($LASTEXITCODE) { throw 'No se pudo abrir el destino por SSH.' }
    & pscp @auth $Archive "${ServerHost}:$incoming/$upload"
    if ($LASTEXITCODE) { throw 'La transferencia SSH quedó incompleta.' }
    $mode = if ($Activate) { 'activate' } else { 'stage' }
    $command = @'
set -eu
umask 077
cd "$HOME/.privatechat/uploads"
trap 'rm -f -- UPLOAD' EXIT
printf '%s  %s\n' DIGEST UPLOAD | sha256sum -c --status
uid=$(id -u SERVICEUSER)
as_site() {
    if [ "$(id -u)" = "$uid" ]; then
        env XDG_RUNTIME_DIR="/run/user/$uid" "$@"
    else
        sudo -n -Hu SERVICEUSER env XDG_RUNTIME_DIR="/run/user/$uid" "$@"
    fi
}
as_site sh -ec 'umask 077; mkdir -p "$HOME/apps/privatechat/incoming"; cd "$HOME/apps/privatechat/incoming"; cat > UPLOAD; printf "%s  %s\n" DIGEST UPLOAD | sha256sum -c --status; mv -- UPLOAD DIGEST.tar.gz' < UPLOAD
as_site bash -se <<'PRIVATECHAT_DEPLOY'
umask 077
cd "$HOME/apps/privatechat/incoming"
script=$(mktemp)
trap 'rm -f -- "$script"' EXIT
tar -xzOf DIGEST.tar.gz tools/deploy-linux.sh > "$script"
bash "$script" MODE DIGEST "$PWD/DIGEST.tar.gz"
PRIVATECHAT_DEPLOY
'@
    $command = $command.Replace('UPLOAD',$upload).Replace('DIGEST',$digest).Replace('MODE',$mode).Replace('SERVICEUSER',$ServiceUser).Replace("`r","")
    $commandFile = [IO.Path]::GetTempFileName()
    try {
        [IO.File]::WriteAllText($commandFile, $command, [Text.UTF8Encoding]::new($false))
        & plink @auth -m $commandFile $ServerHost
        if ($LASTEXITCODE) { throw 'Falló el despliegue remoto. Revisá la salida y el registro de compilación.' }
    } finally { Remove-Item -LiteralPath $commandFile }

    if ($shouldSyncWeb) {
        $doUploadWeb = ($UploadWeb -or $Activate) -and !$SkipWebUpload
        $webArgs = @{
            Feed       = $Feed
            WebDir     = $WebDir
            WebAppUrl  = $WebAppUrl
            ServerHost = $ServerHost
            WebUser    = $WebUser
            WebRoot    = $WebRoot
            HostKey    = $HostKey
        }
        if ($WebVersion) { $webArgs['Version'] = $WebVersion }
        if ($doUploadWeb) { $webArgs['Upload'] = $true }
        & $updateWebScript @webArgs
    }
} finally { Pop-Location }
