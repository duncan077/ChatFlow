[CmdletBinding()]
param([Parameter(Mandatory)][string]$Media, [string]$FFmpegRoot)
$ErrorActionPreference = "Stop"
$src = (Resolve-Path "$PSScriptRoot/../windows/media").Path
$cache = (New-Item -ItemType Directory -Force "$PSScriptRoot/../target/preview-sdk").FullName
$headers = "$cache/webview/build/native/include"
if (!(Test-Path "$headers/WebView2Experimental.h")) {
    $version = "1.0.4312-prerelease"
    $uri = "https://api.nuget.org/v3-flatcontainer/microsoft.web.webview2/$version/microsoft.web.webview2.$version.nupkg"
    Invoke-WebRequest $uri -OutFile "$cache/sdk.zip"
    if ((Get-FileHash "$cache/sdk.zip").Hash -ne "73B458B3FB59E34EBEDFCA3FCFE93D8BCD10DF4701786BED9740BF96A763ABFE") {
        throw "No se pudo verificar el SDK WebView2."
    }
    Expand-Archive "$cache/sdk.zip" "$cache/webview" -Force
}
$Media = (New-Item -Force -ItemType Directory $Media).FullName
if ($FFmpegRoot) { $FFmpegRoot = (Resolve-Path -LiteralPath $FFmpegRoot).Path }
$helperCache = (New-Item -Force -ItemType Directory "$cache/helpers").FullName
$compiler = Get-Item -LiteralPath (Get-Command cl.exe -CommandType Application).Source
$common = @('/nologo','/std:c++20','/EHsc','/O2','/MT')

function Build-Helper {
    param([string]$Source, [string]$Output, [string[]]$CompileOptions = @(), [string[]]$LinkOptions = @(), [string[]]$Dependencies = @())
    $name = Split-Path -Leaf $Output
    $binary = Join-Path $helperCache $name
    $stamp = "$binary.inputs"
    $inputs = @($MyInvocation.ScriptName, "$src/$Source", "$src/screen_output.h") + $Dependencies
    $signature = (@($compiler.FullName, $compiler.VersionInfo.FileVersion, $env:INCLUDE, $env:LIB, $env:CL, $env:_CL_, $env:LINK) +
        $common + $CompileOptions + $LinkOptions + @(foreach ($file in $inputs) {
            "$file $((Get-FileHash -LiteralPath $file).Hash)"
        })) -join "`n"
    if (!(Test-Path -LiteralPath $binary) -or !(Test-Path -LiteralPath $stamp) -or [IO.File]::ReadAllText($stamp) -cne $signature) {
        if (Test-Path -LiteralPath $stamp) { [IO.File]::Delete($stamp) }
        & $compiler.FullName @common @CompileOptions "$src/$Source" /link @LinkOptions "/OUT:$binary"
        if ($LASTEXITCODE) { throw "No se pudo compilar $name." }
        [IO.File]::WriteAllText($stamp, $signature)
    } else {
        Write-Host "Reutilizando $name"
    }
    if (!(Test-Path -LiteralPath $Output) -or (Get-FileHash -LiteralPath $Output).Hash -ne (Get-FileHash -LiteralPath $binary).Hash) {
        $temp = "$Output.$([guid]::NewGuid()).tmp"
        try {
            [IO.File]::Copy($binary, $temp)
            [IO.File]::Move($temp, $Output, $true)
        } finally { [IO.File]::Delete($temp) }
    }
}

# Debug, release and custom output directories share the same optimized helpers.
$lock = [Threading.Mutex]::new($false, 'Local\PrivateChat-BuildScreenMedia')
Push-Location $helperCache
try {
    try { $null = $lock.WaitOne() } catch [Threading.AbandonedMutexException] { }
    $webHeaders = (Get-ChildItem -LiteralPath $headers -File -Filter '*.h' | Sort-Object FullName).FullName
    Build-Helper 'webview_preview.cpp' "$Media/privatechat-preview.dll" @('/LD',"/I$headers") @('d3d11.lib','dxgi.lib','user32.lib') $webHeaders
    if (Test-Path "$Media/gst-capture/bin/gstreamer-1.0-0.dll") {
        Build-Helper 'gst_screen.cpp' "$Media/gst-capture/bin/privatechat-gst-screen.exe"
    }
    if ($FFmpegRoot -and (Test-Path "$FFmpegRoot/include/libavcodec/avcodec.h") -and (Test-Path "$FFmpegRoot/lib/avcodec.lib")) {
        $libs = @('avfilter.lib','avcodec.lib','avutil.lib')
        $deps = @((Get-ChildItem -LiteralPath "$FFmpegRoot/include" -Recurse -File -Filter '*.h' | Sort-Object FullName).FullName)
        $deps += $libs | ForEach-Object { Join-Path "$FFmpegRoot/lib" $_ }
        Build-Helper 'ffmpeg_screen.cpp' "$Media/privatechat-ffmpeg-screen.exe" @("/I$FFmpegRoot/include") (@("/LIBPATH:$FFmpegRoot/lib") + $libs) $deps
    }
} finally {
    Pop-Location
    $lock.ReleaseMutex()
    $lock.Dispose()
}

