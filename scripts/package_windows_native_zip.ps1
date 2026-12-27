$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$version = "0.1.0-alpha.2"
$packageDir = Join-Path $repoRoot "target\package\windows-native"
$zipName = "Supernova-$version-windows-x86_64-native.zip"
$zipPath = Join-Path $packageDir $zipName

Push-Location $repoRoot
try {
    & cargo build --release -p supernova-shell
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
    & cargo build --release -p supernova-windows-ocr-helper
    if ($LASTEXITCODE -ne 0) { throw "OCR helper build failed with exit code $LASTEXITCODE" }

    if (Test-Path $packageDir) { Remove-Item -Recurse -Force $packageDir }
    New-Item -ItemType Directory -Path $packageDir -Force | Out-Null
    $exe = Join-Path $packageDir "supernova-shell.exe"
    Copy-Item "target\release\supernova-shell.exe" $exe
    $ocr = Join-Path $packageDir "supernova-vision-ocr.exe"
    Copy-Item "target\release\supernova-vision-ocr.exe" $ocr
    Compress-Archive -Path $exe,$ocr -DestinationPath $zipPath -CompressionLevel Optimal

    $hash = (Get-FileHash -Path $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $zipName" | Set-Content -Path (Join-Path $packageDir "SHA256SUMS.txt") -Encoding ascii
    Write-Host "Windows native ZIP: $zipPath"
    Get-Content (Join-Path $packageDir "SHA256SUMS.txt")

    if ($env:SUPERNOVA_RELEASE_PRIVATE_KEY) {
        $channel = if ($env:SUPERNOVA_RELEASE_CHANNEL) { $env:SUPERNOVA_RELEASE_CHANNEL } else { "internal" }
        $manifest = "$zipPath.manifest.json"
        & node "$repoRoot\scripts\release_update.mjs" sign `
            --artifact $zipPath `
            --private-key $env:SUPERNOVA_RELEASE_PRIVATE_KEY `
            --version $version `
            --channel $channel `
            --target windows-x86_64 `
            --out $manifest | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "release signing failed with exit code $LASTEXITCODE" }
        Write-Host "Release manifest: $manifest"
    } else {
        Write-Host "Release signing skipped: set SUPERNOVA_RELEASE_PRIVATE_KEY to sign update manifests"
    }
} finally {
    Pop-Location
}
