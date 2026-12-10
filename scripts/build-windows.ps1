$ErrorActionPreference = "Stop"

$RootDir  = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$UiDir    = Join-Path $RootDir "ui"
$TauriDir = Join-Path $RootDir "src-tauri"

function Write-Info($msg) { Write-Host "[build-windows] $msg" -ForegroundColor Cyan }
function Write-Ok($msg)   { Write-Host "[ok]            $msg" -ForegroundColor Green }

$useBun = [bool](Get-Command bun -ErrorAction SilentlyContinue)
$useNpx = [bool](Get-Command npx -ErrorAction SilentlyContinue)
if (-not $useBun -and -not $useNpx) {
    Write-Host "[error] Neither bun nor npm/npx was found. Run scripts\setup.ps1 first." -ForegroundColor Red
    exit 1
}

Write-Info "Building frontend (ui/dist)..."
Push-Location $UiDir
try {
    if ($useBun) {
        bun install
        bun run build
    } else {
        npm install
        npm run build
    }
} finally {
    Pop-Location
}

Write-Info "Bundling Windows installers (.exe NSIS / .msi) via @tauri-apps/cli..."
Push-Location $RootDir
try {
    if ($useBun) {
        bunx @tauri-apps/cli@2 build --bundles nsis,msi
    } else {
        npx --yes @tauri-apps/cli@2 build --bundles nsis,msi
    }
} finally {
    Pop-Location
}

$bundleDir = Join-Path $TauriDir "target\release\bundle"
Write-Ok "Windows installers created under: $bundleDir"
if (Test-Path $bundleDir) {
    Get-ChildItem -Path $bundleDir -Recurse -Include *.exe,*.msi | ForEach-Object { Write-Host "  $($_.FullName)" }

    # SHA-256 sidecars the in-app updater verifies ("<hex>  <name>", LF, no BOM).
    # GitHub turns spaces in asset names into dots, so record that name.
    # Signed with Ed25519 when COLAB_DASHBOARD_UPDATE_SIGNING_KEY points at a PEM
    # key and openssl is on PATH (see scripts/release-checksums.sh).
    Write-Info "Writing update checksum sidecars..."
    $signingKey = $env:COLAB_DASHBOARD_UPDATE_SIGNING_KEY
    $haveOpenssl = [bool](Get-Command openssl -ErrorAction SilentlyContinue)
    if ($signingKey -and -not $haveOpenssl) {
        Write-Host "[error] COLAB_DASHBOARD_UPDATE_SIGNING_KEY is set but openssl was not found." -ForegroundColor Red
        exit 1
    }
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    Get-ChildItem -Path $bundleDir -Recurse -Include *.exe,*.msi | ForEach-Object {
        $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $_.FullName).Hash.ToLowerInvariant()
        $name = $_.Name.Replace(' ', '.')
        $sidecar = "$($_.FullName).sha256"
        [System.IO.File]::WriteAllText($sidecar, "$hash  $name`n", $utf8NoBom)
        Write-Host "  $sidecar"
        if ($signingKey) {
            & openssl pkeyutl -sign -rawin -inkey $signingKey -in $sidecar -out "$sidecar.sig"
            if ($LASTEXITCODE -ne 0) { Write-Host "[error] signing $sidecar failed" -ForegroundColor Red; exit 1 }
            Write-Host "  $sidecar.sig"
        }
    }
}
