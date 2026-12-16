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

$PaddleModelsUrl = "https://github.com/mg-chao/paddle-ocr-rs/releases/download/onnx_models/Paddle.OCR.V5.zip"
$PaddleModelsSha256 = "2FA4055B10DC4E9C1433444FE29F8D5ACCA2FCCC0A0E86B3313CAA5CC9E56B7A"
$PdfiumUrl = "https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F7920/pdfium-win-x64.tgz"
$PdfiumSha256 = "BF25149815B34B00042F48A886653D469C817529DD9CCCABB4B509B6465A9526"
# PP-OCRv5 mobile recognizers for the Latin / East-Slavic / Greek families
# (RapidAI/RapidOCR v3.6.0 on ModelScope, SHA256-pinned from paddle-ocr-rs default_models.yaml).
$RapidOcrBase = "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.6.0"
$LatinRecUrl = "$RapidOcrBase/onnx/PP-OCRv5/rec/latin_PP-OCRv5_rec_mobile_infer.onnx"
$LatinRecSha256 = "B20BD37C168A570F583AFBC8CD7925603890EFBCDC000A59E22C269D160B5F5A"
$LatinDictUrl = "$RapidOcrBase/paddle/PP-OCRv5/rec/latin_PP-OCRv5_rec_mobile_infer/ppocrv5_latin_dict.txt"
$LatinDictSha256 = "3C0A8A79B612653C25F765271714F71281E4E955962C153E272B7B8C1D2B13FF"
$EslavRecUrl = "$RapidOcrBase/onnx/PP-OCRv5/rec/eslav_PP-OCRv5_rec_mobile_infer.onnx"
$EslavRecSha256 = "08705D6721849B1347D26187F15A5E362C431963A2A62BFFF4FEAC578C489AAB"
$EslavDictUrl = "$RapidOcrBase/paddle/PP-OCRv5/rec/eslav_PP-OCRv5_rec_mobile_infer/ppocrv5_eslav_dict.txt"
$EslavDictSha256 = "3E95F1581557162870CACDBA5AF91A4C6BE2890710D395B0C3C7578E7EE5E6EB"
$ElRecUrl = "$RapidOcrBase/onnx/PP-OCRv5/rec/el_PP-OCRv5_rec_mobile_infer.onnx"
$ElRecSha256 = "B4368BCCD557123C702B7549FEE6CD1E94B581337D1C9B65310F109131542B7F"
$ElDictUrl = "$RapidOcrBase/paddle/PP-OCRv5/rec/el_PP-OCRv5_rec_mobile_infer/ppocrv5_el_dict.txt"
$ElDictSha256 = "31DEFC62C0C3AD3674A82DA6192226A2BA98EF4FF014A7045CB88D59F9C3DE31"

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
    if ($Sha256 -and (Test-Sha256 $Destination $Sha256)) {
        Write-Note "Using cached $(Split-Path -Leaf $Destination)"
        return
    }

    Write-Note "Downloading $Url"
    Invoke-WebRequest -Uri $Url -OutFile $Destination -UseBasicParsing -ErrorAction Stop

    if (-not (Test-Sha256 $Destination $Sha256)) {
        Remove-Item -LiteralPath $Destination -Force -ErrorAction SilentlyContinue
        throw "SHA256 mismatch for $Destination"
    }
}

function Expand-PackageFresh([string]$PackagePath) {
    $temp = Join-Path ([System.IO.Path]::GetTempPath()) ("wordhunter-ocr-" + [Guid]::NewGuid().ToString("N"))
    Ensure-Directory $temp
    $name = (Split-Path -Leaf $PackagePath).ToLowerInvariant()
    if ($name.EndsWith(".zip")) {
        # Windows PowerShell 5.1 on .NET Framework can reject Expand-Archive's
        # overwrite overload; bsdtar ships with Windows and extracts ZIPs too.
        if (Get-Command tar.exe -ErrorAction SilentlyContinue) {
            & tar.exe -xf $PackagePath -C $temp
            if ($LASTEXITCODE -ne 0) {
                throw "tar.exe failed with exit code $LASTEXITCODE while extracting $PackagePath"
            }
        } else {
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            [System.IO.Compression.ZipFile]::ExtractToDirectory($PackagePath, $temp)
        }
    } elseif ($name.EndsWith(".tgz") -or $name.EndsWith(".tar.gz")) {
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

function Prepare-Models {
    $detModel = Join-Path $ModelsDir "ch_PP-OCRv5_mobile_det.onnx"
    $recModel = Join-Path $ModelsDir "ch_PP-OCRv5_rec_mobile_infer.onnx"
    $clsModel = Join-Path $ModelsDir "ch_ppocr_mobile_v2.0_cls_infer.onnx"
    if ((Test-Path -LiteralPath $detModel) -and
        (Test-Path -LiteralPath $recModel) -and
        (Test-Path -LiteralPath $clsModel)) {
        Write-Note "PaddleOCR ONNX models are already present."
        return
    }

    Write-Step "Preparing PaddleOCR ONNX models"
    $zip = Join-Path $CacheDir "Paddle.OCR.V5.zip"
    Download-File $PaddleModelsUrl $zip $PaddleModelsSha256
    $temp = Expand-PackageFresh $zip
    try {
        Get-ChildItem -LiteralPath $temp -Recurse -File |
            Where-Object { $_.Extension -in @(".onnx", ".txt") } |
            ForEach-Object {
                Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $ModelsDir $_.Name) -Force
            }
    } finally {
        Remove-Item -LiteralPath $temp -Recurse -Force -ErrorAction SilentlyContinue
    }
}

function Prepare-MultilingualModels {
    $families = @(
        @{ Name = "latin"; Url = $LatinRecUrl; Sha = $LatinRecSha256; DictUrl = $LatinDictUrl; DictSha = $LatinDictSha256 },
        @{ Name = "eslav"; Url = $EslavRecUrl; Sha = $EslavRecSha256; DictUrl = $EslavDictUrl; DictSha = $EslavDictSha256 },
        @{ Name = "el"; Url = $ElRecUrl; Sha = $ElRecSha256; DictUrl = $ElDictUrl; DictSha = $ElDictSha256 }
    )
    $missing = $families | Where-Object {
        -not (Test-Path -LiteralPath (Join-Path $ModelsDir "$($_.Name)_PP-OCRv5_rec_mobile_infer.onnx")) -or
        -not (Test-Path -LiteralPath (Join-Path $ModelsDir "$($_.Name)_dict.txt"))
    }
    if (-not $missing) {
        Write-Note "Multilingual PaddleOCR recognizer models are already present."
        return
    }

    Write-Step "Preparing multilingual PaddleOCR recognizer models"
    foreach ($family in $families) {
        $recName = "$($family.Name)_PP-OCRv5_rec_mobile_infer.onnx"
        $dictName = "$($family.Name)_dict.txt"
        Download-File $family.Url (Join-Path $CacheDir $recName) $family.Sha
        Copy-Item -LiteralPath (Join-Path $CacheDir $recName) -Destination (Join-Path $ModelsDir $recName) -Force
        Download-File $family.DictUrl (Join-Path $CacheDir $dictName) $family.DictSha
        Copy-Item -LiteralPath (Join-Path $CacheDir $dictName) -Destination (Join-Path $ModelsDir $dictName) -Force
    }
}

function Prepare-Pdfium {
    $pdfiumDll = Join-Path $BinDir "pdfium.dll"
    if (Test-Path -LiteralPath $pdfiumDll) {
        Write-Note "pdfium.dll is already present."
        return
    }

    Write-Step "Preparing PDF renderer"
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
    Write-Step "Building native PaddleOCR runner"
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

    foreach ($pattern in @("DirectML.dll", "onnxruntime*.dll")) {
        Get-ChildItem -LiteralPath $RunnerTargetDir -Recurse -File -Filter $pattern |
            Sort-Object FullName -Unique |
            ForEach-Object {
                Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $BinDir $_.Name) -Force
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
Prepare-MultilingualModels
Prepare-Pdfium
Build-Runner

Write-Host ""
Write-Host "Done: $RuntimeDir" -ForegroundColor Green
