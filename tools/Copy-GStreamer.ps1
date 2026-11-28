[CmdletBinding()]
param([Parameter(Mandatory)][string]$Runtime, [Parameter(Mandatory)][string]$Destination)
$ErrorActionPreference = "Stop"
$root = (Resolve-Path -LiteralPath $Runtime).Path
$bin = Join-Path $root "bin"
$queue = [Collections.Generic.Queue[string]]::new()
$copied = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
foreach ($relative in @("bin/gst-launch-1.0.exe", "libexec/gstreamer-1.0/gst-plugin-scanner.exe",
    "lib/gstreamer-1.0/gstcoreelements.dll", "lib/gstreamer-1.0/gstd3d11.dll", "lib/gstreamer-1.0/gstvideoconvertscale.dll")) {
    $queue.Enqueue((Resolve-Path (Join-Path $root $relative)).Path)
}
foreach ($plugin in @("gstapp","gstnvcodec","gstqsv","gstamfcodec","gstmediafoundation","gstvideoparsersbad")) {
    $path = Join-Path $root "lib/gstreamer-1.0/$plugin.dll"
    if (Test-Path -LiteralPath $path) { $queue.Enqueue($path) }
}
while ($queue.Count) {
    $file = $queue.Dequeue()
    if (!$copied.Add($file)) { continue }
    $relative = [IO.Path]::GetRelativePath($root, $file)
    $output = Join-Path $Destination $relative
    New-Item -ItemType Directory -Force (Split-Path $output) | Out-Null
    Copy-Item -LiteralPath $file -Destination $output -Force
    $imports = & dumpbin /nologo /dependents $file
    if ($LASTEXITCODE) { throw "No se pudieron identificar las dependencias de $file" }
    foreach ($line in $imports) {
        if ($line -match '^\s+([A-Za-z0-9_.+-]+\.dll)\s*$') {
            $dependency = Join-Path $bin $Matches[1]
            if (Test-Path -LiteralPath $dependency) { $queue.Enqueue($dependency) }
        }
    }
}
Write-Host "GStreamer portátil: $($copied.Count) archivos para captura."
