<#
.SYNOPSIS
  Build the Word Hunter native egui app for Android (aarch64) as a release
  (or -Debug) cdylib: libwordhunter_native.so.

.DESCRIPTION
  Sets ANDROID_SDK_ROOT / ANDROID_NDK_HOME and the Rust linker for the
  aarch64-linux-android target to the NDK clang wrapper, then runs cargo.

  Prerequisites:
    rustup target add aarch64-linux-android
    Android SDK with NDK 27 (default location below; override with
    $env:ANDROID_SDK_ROOT before calling if yours differs).

.EXAMPLE
  .\native\scripts\build-android.ps1
  .\native\scripts\build-android.ps1 -Debug
#>
# No [CmdletBinding()]: -Debug is a common parameter name and would collide.
param(
    [switch]$Debug
)

$ErrorActionPreference = "Stop"

if (-not $env:ANDROID_SDK_ROOT) {
    $env:ANDROID_SDK_ROOT = "C:\Users\Oleg\AppData\Local\Android\Sdk"
}
$env:ANDROID_NDK_HOME = Join-Path $env:ANDROID_SDK_ROOT "ndk\27.0.12077973"

$ndkBin = Join-Path $env:ANDROID_NDK_HOME "toolchains\llvm\prebuilt\windows-x86_64\bin"
$linker = Join-Path $ndkBin "aarch64-linux-android24-clang.cmd"
if (-not (Test-Path $linker)) {
    throw "Android NDK linker not found at $linker (check ANDROID_SDK_ROOT / NDK version)."
}
$env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = $linker
# cc-rs based build scripts (e.g. ring, pulled in by ureq/rustls) need the
# target C/C++ compiler and archiver too, not just the linker.
$env:CC_aarch64_linux_android = $linker
$env:CXX_aarch64_linux_android = Join-Path $ndkBin "aarch64-linux-android24-clang++.cmd"
$env:AR_aarch64_linux_android = Join-Path $ndkBin "llvm-ar.exe"

$nativeDir = Split-Path $PSScriptRoot -Parent

# cargo-apk (if used) also reads ANDROID_SDK_ROOT / NDK; keep JAVA_HOME sane if set.
$profile = if ($Debug) { "debug" } else { "release" }
$cargoArgs = @("build", "--target", "aarch64-linux-android")
if (-not $Debug) { $cargoArgs += "--release" }

Push-Location $nativeDir
try {
    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }

    $so = Join-Path $nativeDir "target\aarch64-linux-android\$profile\libwordhunter_native.so"
    if (Test-Path $so) {
        $size = (Get-Item $so).Length
        Write-Host "Built: $so ($size bytes)"
    }
}
finally {
    Pop-Location
}
