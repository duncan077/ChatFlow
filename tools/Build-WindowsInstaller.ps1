[CmdletBinding()]
param(
    [Parameter(Mandatory)][version]$Version,
    [uri]$Feed = "https://www.duncan.com.ar/privatechat/windows/latest.json",
    [string]$PublicKeyFile = "$PSScriptRoot/../windows/production-update.pub",
    [string]$MediaDir = "$PSScriptRoot/../target/release/media",
    [string]$WebDir = "F:\Trabajo\DuncanWeb",
    [string]$WebAppUrl = "https://chat.duncan.com.ar/app/",
    [switch]$SkipWebUpdate,
    [switch]$UploadWeb,
    [string]$ServerHost = "ubuntu@147.15.112.147",
    [ValidatePattern('^[a-z_][a-z0-9_-]*$')]
    [string]$WebUser = "duncan",
    [string]$WebRoot = "/home/duncan/htdocs/www.duncan.com.ar",
    [string]$HostKey = "ssh-ed25519 255 SHA256:MGcCECWgU85rapEKuDWatOoMCaX9jat92uOUUBmdXIM"
)
$ErrorActionPreference = "Stop"
if (!$Feed.IsAbsoluteUri -or $Feed.Scheme -ne "https" -or !$Feed.AbsolutePath.EndsWith("/latest.json")) {
    throw "Indicá la dirección HTTPS donde se publicará latest.json."
}
if ($Version.Build -lt 0 -or $Version.Revision -ge 0) { throw "La versión debe tener tres componentes." }
$publicKey = (Get-Content -LiteralPath $PublicKeyFile -Raw).Trim()
$media = (Get-Item -LiteralPath $MediaDir).FullName
if (!(Test-Path -LiteralPath (Join-Path $media "privatechat-preview.dll"))) { throw "Prepará los componentes de captura con Build-Windows.ps1." }

# Keep windows/tauri.conf.json aligned with the release version.
$tauriConfPath = (Resolve-Path (Join-Path $PSScriptRoot "../windows/tauri.conf.json")).Path
$tauriRaw = [IO.File]::ReadAllText($tauriConfPath, [Text.UTF8Encoding]::new($false))
$tauriUpdated = [regex]::Replace($tauriRaw, '("version"\s*:\s*")[^"]+(")', "`${1}$($Version.ToString())`${2}", 1)
if ($tauriUpdated -cne $tauriRaw) {
    [IO.File]::WriteAllText($tauriConfPath, $tauriUpdated, [Text.UTF8Encoding]::new($false))
}

$resources = @{}
$resources[$media] = "media"
$resources[(Resolve-Path "$PSScriptRoot/../LICENSE").Path] = "LICENSE"
$config = @{
    version = $Version.ToString()
    plugins = @{ updater = @{ pubkey = $publicKey; endpoints = @($Feed.AbsoluteUri); requireSignedVersion = $true } }
    bundle = @{ createUpdaterArtifacts = $true; resources = $resources }
}
$configFile = [IO.Path]::Combine([IO.Path]::GetTempPath(), [guid]::NewGuid().ToString() + ".json")
Push-Location (Join-Path $PSScriptRoot "../windows")
try {
    $localKey = !$env:TAURI_SIGNING_PRIVATE_KEY
    if ($localKey) {
        $path = Join-Path $env:LOCALAPPDATA 'PrivateChat/ReleaseSigning/windows.key.dpapi'
        $key = [Security.Cryptography.ProtectedData]::Unprotect([IO.File]::ReadAllBytes($path), $null, [Security.Cryptography.DataProtectionScope]::CurrentUser)
        try { $env:TAURI_SIGNING_PRIVATE_KEY = [Text.Encoding]::UTF8.GetString($key).Trim() }
        finally { [Array]::Clear($key,0,$key.Length) }
    }
    [IO.File]::WriteAllText($configFile, ($config | ConvertTo-Json -Depth 6))
    & npx.cmd --yes --package "@tauri-apps/cli@2.12.6" tauri build --bundles nsis --config $configFile
    if ($LASTEXITCODE) { throw "Falló la creación del instalador." }
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "../target" }
    $bundle = Get-Item -LiteralPath (Join-Path $target "release/bundle/nsis")
    $installer = Get-Item -LiteralPath (Join-Path $bundle.FullName "PrivateChat_$($Version)_x64-setup.exe")
    $signature = (Get-Content -LiteralPath ($installer.FullName + ".sig") -Raw).Trim()
    $url = [uri]::new($Feed, $installer.Name)
    $manifest = @{ version = $Version.ToString(); platforms = @{ "windows-x86_64" = @{ url = $url.AbsoluteUri; signature = $signature } } }
    [IO.File]::WriteAllText((Join-Path $bundle.FullName "latest.json"), ($manifest | ConvertTo-Json -Depth 5))

    $updateWebScript = Join-Path $PSScriptRoot "Update-DuncanWeb.ps1"
    if (!$SkipWebUpdate -and (Test-Path -LiteralPath $updateWebScript) -and ![string]::IsNullOrWhiteSpace($WebDir)) {
        if (Test-Path -LiteralPath $WebDir) {
            $webArgs = @{
                Version      = $Version.ToString()
                Feed         = $Feed
                WebDir       = $WebDir
                WebAppUrl    = $WebAppUrl
                InstallerDir = $bundle.FullName
                ServerHost   = $ServerHost
                WebUser      = $WebUser
                WebRoot      = $WebRoot
                HostKey      = $HostKey
            }
            if ($UploadWeb) { $webArgs['Upload'] = $true }
            & $updateWebScript @webArgs
        } else {
            Write-Warning "No se encontró '$WebDir'; se omite la actualización de DuncanWeb."
        }
    }

    Write-Output $bundle.FullName
} finally {
    if ($localKey) { Remove-Item Env:TAURI_SIGNING_PRIVATE_KEY -ErrorAction SilentlyContinue }
    Remove-Item -LiteralPath $configFile -ErrorAction SilentlyContinue
    Pop-Location
}
