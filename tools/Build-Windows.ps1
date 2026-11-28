[CmdletBinding()]
param(
    [string]$OutputDir = "target",
    [switch]$Release,
    [string]$GStreamerRuntime,
    [string]$FFmpegRoot
)

$ErrorActionPreference = "Stop"
Push-Location (Join-Path $PSScriptRoot "..")
try {
    if (-not (Get-Command cl.exe -ErrorAction SilentlyContinue)) {
        $locator = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
        $vs = & $locator -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        if (-not $vs) { throw "Instalá las herramientas C++ x64 de Visual Studio y Windows SDK." }
        & (Join-Path $vs "Common7\Tools\Launch-VsDevShell.ps1") -Arch amd64 -HostArch amd64 -SkipAutomaticLocation
    }
    $localTarget = (New-Item -Force -ItemType Directory target).FullName
    $toolsDir = Join-Path $localTarget "media-tools"
    $env:PRIVATECHAT_MEDIA_TOOLS = Join-Path $toolsDir "Scripts"
    $env:PYTHON = Join-Path $env:PRIVATECHAT_MEDIA_TOOLS "python.exe"
    if (-not (Test-Path -LiteralPath $env:PYTHON)) {
        & python -m venv $toolsDir
        if ($LASTEXITCODE) { throw "No se pudo crear el entorno Python." }
    }
    $env:PIP_CERT = Join-Path $toolsDir "windows-roots.pem"
    & $env:PYTHON -c "import os,pathlib,ssl; pathlib.Path(os.environ['PIP_CERT']).write_text(''.join(ssl.DER_cert_to_PEM_cert(c) for c in ssl.create_default_context().get_ca_certs(binary_form=True)))"
    if ($LASTEXITCODE) { throw "No se pudo leer el almacén de certificados." }
    $env:SSL_CERT_FILE = $env:PIP_CERT
    & $env:PYTHON -m pip install --disable-pip-version-check invoke meson==1.12.0 ninja==1.13.2
    if ($LASTEXITCODE) { throw "No se pudieron instalar las herramientas de mediasoup." }
    $env:MESON = (Resolve-Path tools/meson-windows.cmd).Path
    $env:BUILD_DIR = Join-Path $localTarget "mw"
    $env:CC = "cl"
    $env:CXX = "cl"
    $env:CARGO_TARGET_DIR = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDir)

    & npm.cmd --prefix windows ci --no-audit --no-fund
    if ($LASTEXITCODE) { throw "No se pudo instalar mediasoup-client." }
    $cargoArgs = @("build", "--locked", "--workspace")
    if ($Release) { $cargoArgs += "--release" }
    & cargo @cargoArgs
    if ($LASTEXITCODE) { throw "Falló la compilación de PrivateChat." }
    $profileDir = if ($Release) { "release" } else { "debug" }
    $out = Join-Path $env:CARGO_TARGET_DIR $profileDir
    $mobile = New-Item -ItemType Directory -Force (Join-Path $out "mobile")
    Get-ChildItem "harmony/entry/src/main/resources/rawfile" -File | Copy-Item -Destination $mobile.FullName -Force
    $media = (New-Item -ItemType Directory -Force (Join-Path $out "media")).FullName
    Copy-Item windows/media/ApplicationLoopback.dll $media -Force
    if ($GStreamerRuntime) {
        if (!(Test-Path (Join-Path $GStreamerRuntime "bin/gst-launch-1.0.exe"))) { throw "Falta gst-launch en el runtime indicado." }
        & (Join-Path $PSScriptRoot "Copy-GStreamer.ps1") -Runtime $GStreamerRuntime -Destination (Join-Path $media "gst-capture")
    }
    # Keep the portable encoder already selected for this output directory.
    # An explicit -FFmpegRoot replaces it, including any companion DLLs.
    if (!$FFmpegRoot -and !(Test-Path -LiteralPath (Join-Path $media "ffmpeg.exe"))) {
        $ffmpeg = Get-Command ffmpeg.exe -ErrorAction SilentlyContinue
        if ($ffmpeg) {
            $ffFile = Get-Item -LiteralPath $ffmpeg.Source
            $real = if ($ffFile.Target) { $ffFile.Target } else { $ffFile.FullName }
            $FFmpegRoot = Split-Path (Split-Path $real)
        }
    }
    if ($FFmpegRoot) {
        Copy-Item (Join-Path $FFmpegRoot "bin/ffmpeg.exe") $media -Force
        Get-ChildItem (Join-Path $FFmpegRoot "bin") -Filter "*.dll" | Copy-Item -Destination $media -Force
        Get-ChildItem -LiteralPath $FFmpegRoot -File | Where-Object Name -Match "LICENSE|COPYING|README" | Copy-Item -Destination $media -Force
    }
    if ($FFmpegRoot) { $FFmpegRoot = (Resolve-Path $FFmpegRoot).Path }
    & (Join-Path $PSScriptRoot "Build-ScreenMedia.ps1") -Media $media -FFmpegRoot $FFmpegRoot
} finally {
    Pop-Location
}
