$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$RuntimeDir = Split-Path -Parent $PSCommandPath
$SrcTauriDir = Split-Path -Parent $RuntimeDir
$RepoRoot = Split-Path -Parent $SrcTauriDir
$BinDir = Join-Path $RuntimeDir "bin"
$ModelsDir = Join-Path $RuntimeDir "models"
$CacheDir = Join-Path $SrcTauriDir "target\ocr-runtime-cache"
$RunnerManifest = Join-Path $SrcTauriDir "ocr-runner\Cargo.toml"
$WindowsRustTarget = "x86_64-pc-windows-msvc"
$RunnerTargetDir = Join-Path $SrcTauriDir "ocr-runner\target\$WindowsRustTarget\release"
$RunnerExe = Join-Path $RunnerTargetDir "wordhunter-paddleocr.exe"
$RuntimeRunnerExe = Join-Path $BinDir "wordhunter-paddleocr.exe"
$WindowsRuntimeScript = Join-Path $RepoRoot "scripts\windows-runtime.ps1"

. $WindowsRuntimeScript

$PdfiumUrl = "https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F7920/pdfium-win-x64.tgz"
$PdfiumSha256 = "BF25149815B34B00042F48A886653D469C817529DD9CCCABB4B509B6465A9526"

# Bundled PP-OCRv6 small multilingual set (Apache-2.0, ~52 MB total):
# - Universal PP-OCRv6 small det + rec (EN, ZH, JA, PL, DE, FR, ES, IT, PT, CS, TR, ...)
# - Cyrillic PP-OCRv6 small rec (metrika-labs, covers RU, UK, BE, BG, MK, SR, KK, ...)
# - Greek PP-OCRv5 mobile rec (RapidAI/RapidOCR v3.6.0)
# - PP-LCNet_x0_25 text-line orientation classifier (optional --angle)
$V6DetUrl = "https://huggingface.co/PaddlePaddle/PP-OCRv6_small_det_onnx/resolve/main/inference.onnx"
$V6DetSha256 = "D73E0058B7A8086BBD57F3D10B8BCD4FF95363F67E06E2762B5E814FE9C9410E"
$V6RecUrl = "https://huggingface.co/PaddlePaddle/PP-OCRv6_small_rec_onnx/resolve/main/inference.onnx"
$PaddleModelsSha256 = "5435FD747C9E0EFE15A96D0B378D5BD157E9492ED8FD80EDF08F30D02FA24634"
$V6DictUrl = "https://www.modelscope.cn/models/greatv/oar-ocr/resolve/master/ppocrv6_dict.txt"
$V6DictSha256 = "B5F2BFE2BDD9448429E3E82B51C789775D9B42F2403D082B00662EB77E401C5D"
$V6RecYmlUrl = "https://huggingface.co/PaddlePaddle/PP-OCRv6_small_rec_onnx/resolve/main/inference.yml"
$V6RecYmlSha256 = "AB078671BB49F06228EADCCD34F1BB501E157F7A047095FFB943BA81512C77D1"

$CyrillicV6RecUrl = "https://huggingface.co/metrika-labs/PP-OCRv6_small_rec_cyrillic_onnx/resolve/main/inference.onnx"
$CyrillicV6RecSha256 = "2A65CB1E61BE839195045783D6D85413374232CBAA7C9713A0C163C0EBF76E53"
$CyrillicV6YmlUrl = "https://huggingface.co/metrika-labs/PP-OCRv6_small_rec_cyrillic_onnx/resolve/main/inference.yml"
$CyrillicV6YmlSha256 = "37370895CBA74F07DA393C4F099A4F8967BB478B068CF541769AB083AAE2B822"

$RapidOcrBase = "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.6.0"
$ElRecUrl = "$RapidOcrBase/onnx/PP-OCRv5/rec/el_PP-OCRv5_rec_mobile_infer.onnx"
$ElRecSha256 = "B4368BCCD557123C702B7549FEE6CD1E94B581337D1C9B65310F109131542B7F"
$ElDictUrl = "$RapidOcrBase/paddle/PP-OCRv5/rec/el_PP-OCRv5_rec_mobile_infer/ppocrv5_el_dict.txt"
$ElDictSha256 = "31DEFC62C0C3AD3674A82DA6192226A2BA98EF4FF014A7045CB88D59F9C3DE31"

$LineOriUrl = "https://www.modelscope.cn/models/greatv/oar-ocr/resolve/master/p2o_pp-lcnet_x0_25_textline_ori.onnx"
$LineOriSha256 = "44FDAEABCD95861FCDF8A31F8ECEBF885F72CE50DAC94989603A3BC60EACDE54"

function Write-Step([string]$Message) {
    Write-Host ""
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Write-Note([string]$Message) {
    Write-Host "    $Message"
}

function Ensure-Directory([string]$Path) {
    New-Item -ItemType Directory -Force -Path $Path | Out-Null
}

function Ensure-Cargo {
    if (-not (Get-Command cargo.exe -ErrorAction SilentlyContinue)) {
        throw "Cargo/Rust was not found. Install Rust from https://rustup.rs/ and open a new PowerShell window."
    }
}

function Get-Sha256Hex([string]$Path) {
    if (Get-Command Get-FileHash -ErrorAction SilentlyContinue) {
        return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToUpperInvariant()
    }

    $stream = [System.IO.File]::OpenRead($Path)
    try {
        $sha256 = [System.Security.Cryptography.SHA256]::Create()
        try {
            return ([System.BitConverter]::ToString($sha256.ComputeHash($stream)) -replace "-", "").ToUpperInvariant()
        } finally {
            $sha256.Dispose()
        }
    } finally {
        $stream.Dispose()
    }
}

function Test-Sha256([string]$Path, [string]$ExpectedHash) {
    if (-not (Test-Path -LiteralPath $Path)) {
        return $false
    }
    $actual = Get-Sha256Hex $Path
    return $actual -eq $ExpectedHash.ToUpperInvariant()
}

function Download-File([string]$Url, [string]$Destination, [string]$Sha256 = "") {
    if ([string]::IsNullOrWhiteSpace($Sha256)) {
        throw "SHA256 checksum is required for $Url"
    }
    if (Test-Sha256 $Destination $Sha256) {
        Write-Note "Using cached $(Split-Path -Leaf $Destination)"
        return
    }

    Write-Note "Downloading $Url"
    $part = "$Destination.part"
    Remove-Item -LiteralPath $part -Force -ErrorAction SilentlyContinue
    Invoke-WebRequest -Uri $Url -OutFile $part -UseBasicParsing -ErrorAction Stop

    if (-not (Test-Sha256 $part $Sha256)) {
        $actual = Get-Sha256Hex $part
        Remove-Item -LiteralPath $part -Force -ErrorAction SilentlyContinue
        throw "SHA256 mismatch for $Destination (expected $Sha256, got $actual)"
    }
    Move-Item -LiteralPath $part -Destination $Destination -Force
}

function Expand-PackageFresh([string]$PackagePath) {
    $temp = Join-Path ([System.IO.Path]::GetTempPath()) ("wordhunter-ocr-" + [Guid]::NewGuid().ToString("N"))
    Ensure-Directory $temp
    $name = (Split-Path -Leaf $PackagePath).ToLowerInvariant()
    if ($name.EndsWith(".tgz") -or $name.EndsWith(".tar.gz")) {
        if (-not (Get-Command tar.exe -ErrorAction SilentlyContinue)) {
            throw "tar.exe was not found; it is required to extract $PackagePath"
        }
        & tar.exe -xzf $PackagePath -C $temp
        if ($LASTEXITCODE -ne 0) {
            throw "tar.exe failed with exit code $LASTEXITCODE while extracting $PackagePath"
        }
    } else {
        throw "Unsupported package format: $PackagePath"
    }
    return $temp
}

function Remove-StaleLegacyModels {
    $stalePatterns = @(
        "ch_PP-OCRv5_*",
        "latin_PP-OCRv5_*",
        "latin_dict.txt",
        "eslav_PP-OCRv5_*",
        "eslav_dict.txt",
        "ch_ppocr_mobile_v2.0_cls_infer.onnx",
        "ppocrv5_dict.txt"
    )
    foreach ($pattern in $stalePatterns) {
        Get-ChildItem -LiteralPath $ModelsDir -File -Filter $pattern -ErrorAction SilentlyContinue |
            ForEach-Object {
                Write-Note "Removing stale legacy v5 file: $($_.Name)"
                Remove-Item -LiteralPath $_.FullName -Force
            }
    }
}

function Install-ModelFile([string]$Name, [string]$Url, [string]$Sha256) {
    $dest = Join-Path $ModelsDir $Name
    if (Test-Sha256 $dest $Sha256) {
        Write-Note "Verified $Name"
        return
    }
    $cached = Join-Path $CacheDir $Name
    Download-File $Url $cached $Sha256
    Copy-Item -LiteralPath $cached -Destination $dest -Force
}

function Prepare-Models {
    Write-Step "Preparing PP-OCRv6 small multilingual ONNX models"
    Remove-StaleLegacyModels

    Install-ModelFile "pp-ocrv6_small_det.onnx" $V6DetUrl $V6DetSha256
    Install-ModelFile "pp-ocrv6_small_rec.onnx" $V6RecUrl $PaddleModelsSha256

    $v6DictDest = Join-Path $ModelsDir "ppocrv6_dict.txt"
    $v6YmlDest = Join-Path $ModelsDir "pp-ocrv6_small_rec.yml"
    if (Test-Sha256 $v6DictDest $V6DictSha256) {
        Write-Note "Verified ppocrv6_dict.txt"
    } elseif (Test-Sha256 $v6YmlDest $V6RecYmlSha256) {
        Write-Note "Verified pp-ocrv6_small_rec.yml"
    } else {
        try {
            Install-ModelFile "ppocrv6_dict.txt" $V6DictUrl $V6DictSha256
        } catch {
            Write-Note "ModelScope ppocrv6_dict.txt unavailable ($($_.Exception.Message)); falling back to Hugging Face inference.yml"
            Install-ModelFile "pp-ocrv6_small_rec.yml" $V6RecYmlUrl $V6RecYmlSha256
        }
    }

    Install-ModelFile "cyrillic_pp-ocrv6_small_rec.onnx" $CyrillicV6RecUrl $CyrillicV6RecSha256
    Install-ModelFile "cyrillic_pp-ocrv6_small_rec.yml" $CyrillicV6YmlUrl $CyrillicV6YmlSha256
    Install-ModelFile "el_PP-OCRv5_rec_mobile_infer.onnx" $ElRecUrl $ElRecSha256
    Install-ModelFile "el_dict.txt" $ElDictUrl $ElDictSha256
    Install-ModelFile "p2o_pp-lcnet_x0_25_textline_ori.onnx" $LineOriUrl $LineOriSha256
}

function Prepare-Pdfium {
    $pdfiumDll = Join-Path $BinDir "pdfium.dll"
    if (Test-Path -LiteralPath $pdfiumDll) {
        Write-Note "pdfium.dll is already present."
        return
    }

    Write-Step "Preparing PDF renderer (PDFium)"
    $package = Join-Path $CacheDir "pdfium-win-x64.tgz"
    Download-File $PdfiumUrl $package $PdfiumSha256
    $temp = Expand-PackageFresh $package
    try {
        $dll = Get-ChildItem -LiteralPath $temp -Recurse -File -Filter "pdfium.dll" |
            Select-Object -First 1
        if (-not $dll) {
            throw "pdfium.dll was not found in $package"
        }
        Copy-Item -LiteralPath $dll.FullName -Destination $pdfiumDll -Force
    } finally {
        Remove-Item -LiteralPath $temp -Recurse -Force -ErrorAction SilentlyContinue
    }
}

function Build-Runner {
    Write-Step "Building native oar-ocr runner"
    Ensure-Cargo
    Push-Location -LiteralPath $RepoRoot
    try {
        & cargo.exe build --locked --release --target $WindowsRustTarget --manifest-path $RunnerManifest
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }

    if (-not (Test-Path -LiteralPath $RunnerExe)) {
        throw "Runner build finished, but expected exe was not found: $RunnerExe"
    }
    Copy-Item -LiteralPath $RunnerExe -Destination $RuntimeRunnerExe -Force

    Get-ChildItem -LiteralPath $BinDir -File |
        Where-Object { $_.Name -notin @(".gitkeep", "pdfium.dll", "wordhunter-paddleocr.exe") } |
        Remove-Item -Force

    $dllSearchDirs = @($RunnerTargetDir, (Join-Path $RunnerTargetDir "deps"))
    foreach ($pattern in @("DirectML.dll", "onnxruntime*.dll")) {
        $copiedNames = @{}
        foreach ($dir in $dllSearchDirs) {
            if (-not (Test-Path -LiteralPath $dir)) { continue }
            Get-ChildItem -LiteralPath $dir -File -Filter $pattern -ErrorAction SilentlyContinue |
                ForEach-Object {
                    if (-not $copiedNames.ContainsKey($_.Name)) {
                        Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $BinDir $_.Name) -Force
                        $copiedNames[$_.Name] = $true
                    }
                }
        }
    }
    $runtimeSearchDirs = @($RunnerTargetDir, (Join-Path $RunnerTargetDir "deps"))
    if ($env:VCToolsRedistDir) {
        $runtimeSearchDirs += $env:VCToolsRedistDir
    }
    Copy-RequiredWindowsRuntimeDlls `
        -ExecutablePath $RuntimeRunnerExe `
        -DestinationDir $BinDir `
        -ExtraSearchDirs $runtimeSearchDirs | Out-Null
    $runtimeDlls = Get-ChildItem -LiteralPath $BinDir -File -Filter "*.dll" |
        Where-Object { $_.Name -ne "pdfium.dll" }
    if (-not $runtimeDlls) {
        Write-Note "No OCR runtime DLLs were copied; the runner will use statically linked or delayed-loaded ONNX Runtime components."
    } else {
        foreach ($dll in $runtimeDlls) {
            Write-Note "Bundled $($dll.Name)"
        }
    }
}

Ensure-Directory $BinDir
Ensure-Directory $ModelsDir
Ensure-Directory $CacheDir

Prepare-Models
Prepare-Pdfium
Build-Runner

Write-Host ""
Write-Host "Done: $RuntimeDir" -ForegroundColor Green
