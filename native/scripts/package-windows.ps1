param(
    [switch]$SkipBuild,
    [string]$OutputDir = ""
)

$ErrorActionPreference = "Stop"

$nativeDir = Split-Path $PSScriptRoot -Parent
$repoRoot = Split-Path $nativeDir -Parent
if (-not $OutputDir) {
    $OutputDir = Join-Path $repoRoot "outputs"
}

$cargoToml = Get-Content -Raw -LiteralPath (Join-Path $nativeDir "Cargo.toml")
if ($cargoToml -notmatch '(?m)^version\s*=\s*"([^"]+)"') {
    throw "Could not read package version from native/Cargo.toml"
}
$version = $Matches[1]
Write-Host "Packaging Word Hunter $version for Windows..."

if (-not $SkipBuild) {
    & cargo build --release --bin wordhunter-native --manifest-path (Join-Path $nativeDir "Cargo.toml")
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build failed with exit code $LASTEXITCODE"
    }
}

$exePath = Join-Path $nativeDir "target\release\wordhunter-native.exe"
if (-not (Test-Path -LiteralPath $exePath)) {
    throw "Release binary not found at $exePath"
}

$stageDir = Join-Path $nativeDir "target\release\pkg-stage"
if (Test-Path -LiteralPath $stageDir) {
    Remove-Item -LiteralPath $stageDir -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $stageDir | Out-Null

Copy-Item -LiteralPath $exePath -Destination (Join-Path $stageDir "wordhunter-native.exe") -Force

$ocrRuntimeSrc = Join-Path $repoRoot "src-tauri\ocr-runtime"
if (-not (Test-Path -LiteralPath $ocrRuntimeSrc)) {
    throw "Bundled OCR runtime directory not found: $ocrRuntimeSrc (run src-tauri/ocr-runtime/prepare-runtime.ps1 first)"
}
$ocrRuntimeStage = Join-Path $stageDir "ocr-runtime"
Copy-Item -LiteralPath $ocrRuntimeSrc -Destination $ocrRuntimeStage -Recurse -Force
Get-ChildItem -LiteralPath $ocrRuntimeStage -File -Filter "prepare-runtime.*" -ErrorAction SilentlyContinue |
    Remove-Item -Force
$requiredOcrFiles = @(
    "ocr-runtime/bin/wordhunter-paddleocr.exe",
    "ocr-runtime/bin/pdfium.dll",
    "ocr-runtime/models/pp-ocrv6_small_det.onnx"
)
foreach ($rel in $requiredOcrFiles) {
    $full = Join-Path $stageDir ($rel.Replace('/', '\'))
    if (-not (Test-Path -LiteralPath $full) -or (Get-Item -LiteralPath $full).Length -le 0) {
        throw "Bundled Windows OCR runtime is missing required file: $rel (run src-tauri/ocr-runtime/prepare-runtime.ps1 first)"
    }
}
Write-Host "Bundled and verified ocr-runtime from $ocrRuntimeSrc"

. (Join-Path $repoRoot "scripts\windows-runtime.ps1")
$runtimeDlls = @(Copy-RequiredWindowsRuntimeDlls -ExecutablePath $exePath -DestinationDir $stageDir)
Write-Host "Bundled runtime DLLs: $($runtimeDlls -join ', ')"

foreach ($legal in @("LICENSE", "THIRD-PARTY-NOTICES.md")) {
    $src = Join-Path $repoRoot $legal
    if (-not (Test-Path -LiteralPath $src)) {
        throw "Required legal file not found: $src"
    }
    Copy-Item -LiteralPath $src -Destination (Join-Path $stageDir $legal) -Force
}

New-Item -ItemType Directory -Force -Path $OutputDir | Out-Null
$OutputDir = (Resolve-Path -LiteralPath $OutputDir).Path

$requiredFiles = @("wordhunter-native.exe", "LICENSE", "THIRD-PARTY-NOTICES.md") + $runtimeDlls + $requiredOcrFiles
$licenseHtml = Join-Path $repoRoot "THIRD-PARTY-LICENSES.html"
if (Test-Path -LiteralPath $licenseHtml) {
    Copy-Item -LiteralPath $licenseHtml -Destination (Join-Path $stageDir "THIRD-PARTY-LICENSES.html") -Force
    $requiredFiles += "THIRD-PARTY-LICENSES.html"
}

$zipOut = Join-Path $OutputDir "Word.Hunter.portable.zip"
if (Test-Path -LiteralPath $zipOut) {
    Remove-Item -LiteralPath $zipOut -Force
}
Compress-Archive -Path (Join-Path $stageDir "*") -DestinationPath $zipOut -Force

Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::OpenRead($zipOut)
try {
    $zipEntries = @($zip.Entries | ForEach-Object { $_.FullName.Replace('\', '/').ToLowerInvariant() })
    foreach ($req in $requiredFiles) {
        if (-not ($zipEntries -contains $req.Replace('\', '/').ToLowerInvariant())) {
            throw "Portable ZIP is missing required file: $req"
        }
    }
} finally {
    $zip.Dispose()
}
$zipSize = (Get-Item -LiteralPath $zipOut).Length
Write-Host "Verified portable ZIP: $zipOut ($zipSize bytes)"

$makensis = $null
$makensisCmd = Get-Command makensis.exe -ErrorAction SilentlyContinue
if ($makensisCmd) {
    $makensis = $makensisCmd.Source
} else {
    foreach ($candidate in @(
        "C:\Program Files (x86)\NSIS\makensis.exe",
        "C:\Program Files\NSIS\makensis.exe",
        (Join-Path $env:LOCALAPPDATA "tauri\NSIS\makensis.exe")
    )) {
        if ($candidate -and (Test-Path -LiteralPath $candidate)) {
            $makensis = $candidate
            break
        }
    }
}
if (-not $makensis) {
    throw "makensis.exe not found. Install NSIS 3 (e.g., choco install nsis -y)."
}
Write-Host "Using NSIS: $makensis"

$nsiPath = Join-Path $nativeDir "packaging\windows\installer.nsi"
$setupOut = Join-Path $OutputDir "Word.Hunter.Setup.exe"
if (Test-Path -LiteralPath $setupOut) {
    Remove-Item -LiteralPath $setupOut -Force
}

& $makensis /V3 `
    "/DAPP_VERSION=$version" `
    "/DSTAGING_DIR=$stageDir" `
    "/DOUT_FILE=$setupOut" `
    "/DREPO_ROOT=$repoRoot" `
    $nsiPath
if ($LASTEXITCODE -ne 0) {
    throw "makensis failed with exit code $LASTEXITCODE"
}
if (-not (Test-Path -LiteralPath $setupOut) -or (Get-Item -LiteralPath $setupOut).Length -le 0) {
    throw "NSIS installer was not created or is empty: $setupOut"
}

$sevenZip = Get-Command 7z.exe -ErrorAction SilentlyContinue
if (-not $sevenZip) {
    $sevenZip = Get-Command 7z -ErrorAction SilentlyContinue
}
if ($sevenZip) {
    $listing = & $sevenZip.Source l -ba $setupOut 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "7z failed to inspect NSIS installer: $setupOut"
    }
    $entries = @($listing | ForEach-Object { ([string]$_).TrimEnd("`r", "`n").Replace('\', '/') })
    foreach ($req in $requiredFiles) {
        $reqNorm = $req.Replace('\', '/')
        $pattern = '(?:^|[\s/])' + [regex]::Escape($reqNorm) + '$'
        if (-not ($entries | Where-Object { $_ -imatch $pattern })) {
            throw "NSIS installer is missing required file: $req"
        }
    }
    Write-Host "Verified NSIS installer contents with 7z."
}

$setupSize = (Get-Item -LiteralPath $setupOut).Length
Write-Host "Built NSIS installer: $setupOut ($setupSize bytes)"
