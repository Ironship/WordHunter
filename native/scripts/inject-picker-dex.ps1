<#
.SYNOPSIS
  Compile MainActivity.java to classes.dex and inject it into a
  cargo-apk-built Word Hunter APK, then zipalign + re-sign.

.DESCRIPTION
  The app's manifest activity is com.wordhunter.app.MainActivity (a
  NativeActivity subclass that records SAF picker results). cargo-apk
  cannot compile Java, so its APK alone crashes with ClassNotFound.
  This script is a REQUIRED post-build step for every APK:

    cargo apk build [--release] --manifest-path native/Cargo.toml
    .\native\scripts\inject-picker-dex.ps1            # release (uses $env:TEMP\wh-keystore.jks)
    .\native\scripts\inject-picker-dex.ps1 -Debug     # debug keystore

  Output: native\target\<profile>\apk\wordhunter-native.apk (in place,
  via a temp unsigned/aligned pair). Signing parameters mirror the
  ones used for `cargo apk build` itself.

  Prerequisites: JDK (javac) on PATH or JAVA_HOME set; Android SDK
  (build-tools with d8/zipalign/apksigner, platforms/android-35 jar).
#>
# No [CmdletBinding()]: -Debug is a common parameter name and would collide.
param(
    [switch]$Debug,
    [string]$ApkPath = ""
)

$ErrorActionPreference = "Stop"

if (-not $env:ANDROID_SDK_ROOT) {
    $env:ANDROID_SDK_ROOT = "C:\Users\Oleg\AppData\Local\Android\Sdk"
}
$nativeDir = Split-Path $PSScriptRoot -Parent
$profile = if ($Debug) { "debug" } else { "release" }
if (-not $ApkPath) {
    $ApkPath = Join-Path $nativeDir "target\$profile\apk\wordhunter-native.apk"
}
if (-not (Test-Path $ApkPath)) {
    throw "APK not found at $ApkPath — run cargo apk build first."
}

$buildTools = Get-ChildItem (Join-Path $env:ANDROID_SDK_ROOT "build-tools") -Directory |
    Where-Object { $_.Name -match '^\d+(\.\d+)*$' } |
    Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1
if (-not $buildTools) { throw "No build-tools found under $env:ANDROID_SDK_ROOT\build-tools" }
$d8 = Join-Path $buildTools.FullName "d8.bat"
$zipalign = Join-Path $buildTools.FullName "zipalign.exe"
$apksigner = Join-Path $buildTools.FullName "apksigner.bat"
$androidJar = Join-Path $env:ANDROID_SDK_ROOT "platforms\android-35\android.jar"
if (-not (Test-Path $androidJar)) {
    $androidJar = Get-ChildItem (Join-Path $env:ANDROID_SDK_ROOT "platforms\android-*\android.jar") |
        Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
}

$javac = if ($env:JAVA_HOME -and (Test-Path (Join-Path $env:JAVA_HOME "bin\javac.exe"))) {
    Join-Path $env:JAVA_HOME "bin\javac.exe"
} else {
    (Get-Command javac -ErrorAction Stop).Source
}
$aapt = Join-Path $buildTools.FullName "aapt.exe"

$work = Join-Path $nativeDir "target\$profile\picker-dex"
New-Item -ItemType Directory -Force $work | Out-Null
$classesDir = Join-Path $work "classes"
Remove-Item -Recurse -Force $classesDir -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $classesDir | Out-Null

$javaSrc = Join-Path $nativeDir "android-picker\src\com\wordhunter\app\MainActivity.java"
& $javac -source 8 -target 8 -cp $androidJar -d $classesDir $javaSrc
if ($LASTEXITCODE -ne 0) { throw "javac failed with exit code $LASTEXITCODE" }
$classFiles = Get-ChildItem $classesDir -Recurse -Filter "*.class" | Select-Object -ExpandProperty FullName
& $d8 --min-api 24 --lib $androidJar --output $work @classFiles
if ($LASTEXITCODE -ne 0) { throw "d8 failed with exit code $LASTEXITCODE" }
$dex = Join-Path $work "classes.dex"
Write-Host "Built dex: $dex"

# Patch AndroidManifest.xml to enforce android:allowBackup="false" (cargo-apk 0.10 ignores allow_backup).
$origManifest = Join-Path $nativeDir "target\$profile\apk\AndroidManifest.xml"
$manifestSrcDir = Join-Path $work "manifest-src"
New-Item -ItemType Directory -Force $manifestSrcDir | Out-Null
$patchedManifest = Join-Path $manifestSrcDir "AndroidManifest.xml"
$manifestApk = Join-Path $work "manifest-compiled.apk"
$compiledManifestBin = Join-Path $work "AndroidManifest.bin.xml"
$useCompiledManifest = ""
if (Test-Path $origManifest) {
    $xmlText = Get-Content -Raw -Path $origManifest
    if ($xmlText -notmatch 'android:allowBackup=') {
        $xmlText = $xmlText -replace '<application(\s)', '<application android:allowBackup="false"$1'
    } else {
        $xmlText = $xmlText -replace 'android:allowBackup="[^"]*"', 'android:allowBackup="false"'
    }
    if ($xmlText -notmatch 'android\.intent\.action\.SEND') {
        $shareFilter = @(
            '            <intent-filter>',
            '                <action android:name="android.intent.action.SEND" />',
            '                <category android:name="android.intent.category.DEFAULT" />',
            '                <data android:mimeType="text/plain" />',
            '            </intent-filter>',
            '        </activity>'
        ) -join "`n"
        $xmlText = ([regex]'</activity>').Replace($xmlText, $shareFilter, 1)
    }
    [System.IO.File]::WriteAllText($patchedManifest, $xmlText, (New-Object System.Text.UTF8Encoding($false)))
    $resDir = Join-Path $nativeDir "android-res"
    & $aapt package -f -F $manifestApk -M $patchedManifest -I $androidJar -S $resDir
    if ($LASTEXITCODE -ne 0) { throw "aapt manifest compile failed with exit code $LASTEXITCODE" }
    python -c "import zipfile,sys; z=zipfile.ZipFile(sys.argv[1]); open(sys.argv[2],'wb').write(z.read('AndroidManifest.xml'))" $manifestApk $compiledManifestBin
    if ($LASTEXITCODE -ne 0) { throw "extract compiled manifest failed" }
    $useCompiledManifest = $compiledManifestBin
    Write-Host "Patched binary AndroidManifest.xml with android:allowBackup=false and ACTION_SEND share intent-filter"
}

# Rewrite the APK without its signature, adding classes.dex (and patched AndroidManifest.xml).
$unsigned = Join-Path $work "unsigned.apk"
$aligned = Join-Path $work "aligned.apk"
python -c @"
import sys, zipfile
src, dex, out, manifest_bin = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4]
zin = zipfile.ZipFile(src)
zout = zipfile.ZipFile(out, 'w', zipfile.ZIP_DEFLATED)
for item in zin.infolist():
    n = item.filename
    if n == 'classes.dex':
        continue
    if manifest_bin and n == 'AndroidManifest.xml':
        continue
    if n.startswith('META-INF/') and (n.endswith('.SF') or n.endswith('.RSA') or n.endswith('.DSA') or n.endswith('.EC') or n == 'META-INF/MANIFEST.MF'):
        continue
    # Preserve original compress_type (resources.arsc MUST remain ZIP_STORED for Android 11+).
    info = zipfile.ZipInfo(n, date_time=item.date_time)
    info.compress_type = item.compress_type
    info.external_attr = item.external_attr
    zout.writestr(info, zin.read(n))
if manifest_bin:
    zout.write(manifest_bin, 'AndroidManifest.xml', compress_type=zipfile.ZIP_DEFLATED)
zout.write(dex, 'classes.dex', compress_type=zipfile.ZIP_DEFLATED)
zout.close(); zin.close()
"@ $ApkPath $dex $unsigned $useCompiledManifest
if ($LASTEXITCODE -ne 0) { throw "APK rewrite failed with exit code $LASTEXITCODE" }

& $zipalign -f -p 4 $unsigned $aligned
if ($LASTEXITCODE -ne 0) { throw "zipalign failed with exit code $LASTEXITCODE" }

if ($Debug) {
    $ks = Join-Path $env:USERPROFILE ".android\debug.keystore"
    $alias = "androiddebugkey"
    $pass = "android"
} else {
    $ks = if ($env:CARGO_APK_RELEASE_KEYSTORE) { $env:CARGO_APK_RELEASE_KEYSTORE } else { Join-Path $env:TEMP "wh-keystore.jks" }
    # The release keystore's actual alias is "wh" (created by cargo-apk);
    # CARGO_APK_RELEASE_KEYALIAS, when set, wins.
    $alias = if ($env:CARGO_APK_RELEASE_KEYALIAS) { $env:CARGO_APK_RELEASE_KEYALIAS } else { "wh" }
    $pass = if ($env:CARGO_APK_RELEASE_KEYSTORE_PASSWORD) { $env:CARGO_APK_RELEASE_KEYSTORE_PASSWORD } else { "android" }
}
if (-not (Test-Path $ks)) { throw "Keystore not found at $ks" }
& $apksigner sign --ks $ks --ks-pass "pass:$pass" --key-pass "pass:$pass" --ks-key-alias $alias --out $ApkPath $aligned
if ($LASTEXITCODE -ne 0) { throw "apksigner sign failed with exit code $LASTEXITCODE" }
& $apksigner verify $ApkPath
if ($LASTEXITCODE -ne 0) { throw "apksigner verify failed with exit code $LASTEXITCODE" }
if ($useCompiledManifest) {
    $dump = & $aapt dump xmltree $ApkPath AndroidManifest.xml | Out-String
    if ($dump -notmatch 'allowBackup\(0x01010280\)=\(type 0x12\)0x0') {
        throw "Verification failed: android:allowBackup=false missing from signed APK manifest!"
    }
    if ($dump -notmatch 'android\.intent\.action\.SEND') {
        throw "Verification failed: android.intent.action.SEND intent-filter missing from signed APK manifest!"
    }
    Write-Host "Verified android:allowBackup=false and ACTION_SEND in signed APK manifest."
}
Write-Host "Injected picker dex + signed: $ApkPath"
