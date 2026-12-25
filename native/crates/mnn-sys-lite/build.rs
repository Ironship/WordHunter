use std::env;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};

const MNN_VERSION: &str = "3.6.2";
const MNN_URL: &str = "https://github.com/alibaba/MNN/archive/refs/tags/3.6.2.tar.gz";
const MNN_SHA256: &str = "3470ee82104c3c2b570ef581030e29956bb38f972c5f6cef51805ba8f41a40e5";
const MNN_SKIP_TOP_DIRS: &[&str] = &[
    "apps",
    "backupcode",
    "doc",
    "docs",
    ".github",
    "project",
    "pymnn",
    "skills",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=cpp/mnn_wrapper.h");
    println!("cargo:rerun-if-changed=cpp/mnn_wrapper.cpp");
    for var in [
        "MNN_SOURCE_DIR",
        "ANDROID_NDK_HOME",
        "NDK_HOME",
        "ANDROID_NDK_ROOT",
        "ANDROID_SDK_ROOT",
        "ANDROID_HOME",
        "CMAKE_GENERATOR",
        "CMAKE_MAKE_PROGRAM",
        "CMAKE_BUILD_PARALLEL_LEVEL",
        "CARGO_TARGET_DIR",
    ] {
        println!("cargo:rerun-if-env-changed={var}");
    }

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "android" {
        return;
    }

    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let target = env::var("TARGET").unwrap_or_default();
    let (android_abi, clang_triple) = match target_arch.as_str() {
        "aarch64" => ("arm64-v8a", "aarch64-linux-android"),
        "x86_64" => ("x86_64", "x86_64-linux-android"),
        "arm" => ("armeabi-v7a", "armv7a-linux-androideabi"),
        "x86" => ("x86", "i686-linux-android"),
        other => panic!("mnn-sys-lite: unsupported Android architecture: {other}"),
    };

    let ndk_home = detect_android_ndk(&target);
    let toolchain_file = ndk_home.join("build/cmake/android.toolchain.cmake");
    assert!(
        toolchain_file.is_file(),
        "Android NDK toolchain file not found at {}",
        toolchain_file.display()
    );

    let mnn_src = acquire_mnn_source();

    let mut cfg = cmake::Config::new(&mnn_src);
    cfg.profile("Release");
    cfg.build_target("MNN");

    if cfg!(windows) && env::var_os("CMAKE_GENERATOR").is_none() {
        let make_exe = ndk_home.join("prebuilt/windows-x86_64/bin/make.exe");
        assert!(
            make_exe.is_file(),
            "Android NDK make.exe not found at {}",
            make_exe.display()
        );
        cfg.generator("Unix Makefiles");
        cfg.define("CMAKE_MAKE_PROGRAM", to_cmake_path(&make_exe));
    }

    let jobs = env::var("CMAKE_BUILD_PARALLEL_LEVEL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|n| n.get().to_string())
                .unwrap_or_else(|_| "4".to_string())
        });
    cfg.env("CMAKE_BUILD_PARALLEL_LEVEL", &jobs);

    // Ensure cmake-rs's internal cc-rs probe can find an NDK compiler even when
    // cargo-ndk has not exported CC_<target> / CXX_<target> into the env.
    let (ndk_c, ndk_cxx, ndk_ar, ndk_sysroot) = resolve_ndk_llvm_tools(&ndk_home);
    let mut c_probe = cc::Build::new();
    c_probe.compiler(&ndk_c);
    let mut cxx_probe = cc::Build::new();
    cxx_probe.compiler(&ndk_cxx).cpp(true);
    cfg.init_c_cfg(c_probe);
    cfg.init_cxx_cfg(cxx_probe);

    cfg.cflag("-g0")
        .cflag("-ffunction-sections")
        .cflag("-fdata-sections")
        .cxxflag("-g0")
        .cxxflag("-ffunction-sections")
        .cxxflag("-fdata-sections")
        .define("CMAKE_POLICY_VERSION_MINIMUM", "3.5")
        .define("CMAKE_TOOLCHAIN_FILE", to_cmake_path(&toolchain_file))
        .define("ANDROID_ABI", android_abi)
        .define("ANDROID_PLATFORM", "android-24")
        .define("ANDROID_STL", "c++_shared")
        .define("CMAKE_BUILD_TYPE", "Release")
        .define("MNN_BUILD_SHARED_LIBS", "OFF")
        .define("MNN_SEP_BUILD", "OFF")
        .define("MNN_PORTABLE_BUILD", "ON")
        .define("MNN_BUILD_FOR_ANDROID_COMMAND", "ON")
        .define("MNN_USE_THREAD_POOL", "ON")
        .define("MNN_OPENMP", "OFF")
        .define("MNN_BUILD_TOOLS", "OFF")
        .define("MNN_BUILD_DEMO", "OFF")
        .define("MNN_BUILD_TEST", "OFF")
        .define("MNN_BUILD_BENCHMARK", "OFF")
        .define("MNN_BUILD_QUANTOOLS", "OFF")
        .define("MNN_BUILD_CONVERTER", "OFF")
        .define("MNN_BUILD_PROTOBUFFER", "OFF")
        .define("MNN_KLEIDIAI", "OFF")
        .define("MNN_OPENCL", "OFF")
        .define("MNN_VULKAN", "OFF")
        .define("MNN_OPENGL", "OFF");

    match target_arch.as_str() {
        "aarch64" => {
            cfg.define("MNN_ARM82", "ON")
                .define("MNN_LOW_MEMORY", "ON")
                .define("MNN_CPU_WEIGHT_DEQUANT_GEMM", "ON")
                .define("MNN_USE_SSE", "OFF");
        }
        "x86_64" => {
            cfg.define("MNN_ARM82", "OFF")
                .define("MNN_USE_SSE", "OFF")
                .define("MNN_AVX2", "OFF")
                .define("MNN_AVX512", "OFF");
        }
        _ => {
            cfg.define("MNN_ARM82", "OFF").define("MNN_USE_SSE", "OFF");
        }
    }

    let dst = cfg.build();
    let mnn_lib_dir = find_static_lib_dir(&dst, "libMNN.a").unwrap_or_else(|| {
        panic!(
            "libMNN.a was not found under {} after CMake build",
            dst.display()
        )
    });

    // Compile the thin C++ wrapper against MNN's public headers with -std=c++17.
    let target_underscored = target.replace('-', "_");
    let mut wrapper = cc::Build::new();
    wrapper
        .cpp(true)
        .file("cpp/mnn_wrapper.cpp")
        .include("cpp")
        .include(mnn_src.join("include"))
        .flag("-std=c++17")
        .flag("-fPIC")
        .flag("-g0")
        .flag("-ffunction-sections")
        .flag("-fdata-sections")
        .opt_level(3)
        .cpp_link_stdlib(None);

    let has_env_cxx = env::var_os(format!("CXX_{target_underscored}")).is_some()
        || env::var_os(format!("CXX_{target}")).is_some();
    if !has_env_cxx {
        wrapper
            .compiler(&ndk_cxx)
            .flag(format!("--target={clang_triple}24"))
            .flag(format!("--sysroot={}", ndk_sysroot.display()));
    }
    let has_env_ar = env::var_os(format!("AR_{target_underscored}")).is_some()
        || env::var_os(format!("AR_{target}")).is_some();
    if !has_env_ar {
        wrapper.archiver(&ndk_ar);
    }

    wrapper.compile("mnn_wrapper");

    println!("cargo:rustc-link-search=native={}", mnn_lib_dir.display());
    println!("cargo:rustc-link-lib=static=mnn_wrapper");
    println!("cargo:rustc-link-lib=static=MNN");
    println!("cargo:rustc-link-lib=log");
    println!("cargo:rustc-link-lib=c++_shared");
}

fn find_static_lib_dir(dst: &Path, filename: &str) -> Option<PathBuf> {
    for rel in ["build", "lib", "build/Release"] {
        let dir = dst.join(rel);
        if dir.join(filename).is_file() {
            return Some(dir);
        }
    }
    None
}

fn to_cmake_path(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn resolve_ndk_llvm_tools(ndk_home: &Path) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let host_tag = if cfg!(target_os = "windows") {
        "windows-x86_64"
    } else if cfg!(target_os = "macos") {
        "darwin-x86_64"
    } else {
        "linux-x86_64"
    };
    let ext = if cfg!(target_os = "windows") {
        ".exe"
    } else {
        ""
    };
    let prebuilt = ndk_home.join("toolchains/llvm/prebuilt").join(host_tag);
    let bin = prebuilt.join("bin");
    let c = bin.join(format!("clang{ext}"));
    let cxx = bin.join(format!("clang++{ext}"));
    let ar = bin.join(format!("llvm-ar{ext}"));
    let sysroot = prebuilt.join("sysroot");
    assert!(
        cxx.is_file() && ar.is_file(),
        "NDK LLVM tools not found under {}",
        bin.display()
    );
    (c, cxx, ar, sysroot)
}

fn detect_android_ndk(target: &str) -> PathBuf {
    for key in ["ANDROID_NDK_HOME", "NDK_HOME", "ANDROID_NDK_ROOT"] {
        if let Some(val) = env::var_os(key) {
            let p = PathBuf::from(val);
            if is_valid_ndk(&p) {
                return p;
            }
        }
    }

    let target_u = target.replace('-', "_");
    for key in [
        format!("CC_{target_u}"),
        format!("CXX_{target_u}"),
        format!("CC_{target}"),
        format!("CXX_{target}"),
    ] {
        if let Some(cc_val) = env::var_os(&key) {
            let mut cur = PathBuf::from(cc_val);
            while let Some(parent) = cur.parent() {
                if is_valid_ndk(parent) {
                    return parent.to_path_buf();
                }
                cur = parent.to_path_buf();
            }
        }
    }

    let mut sdk_roots = Vec::new();
    for key in ["ANDROID_SDK_ROOT", "ANDROID_HOME"] {
        if let Some(val) = env::var_os(key) {
            sdk_roots.push(PathBuf::from(val));
        }
    }
    if cfg!(windows) {
        if let Some(local) = env::var_os("LOCALAPPDATA") {
            sdk_roots.push(PathBuf::from(local).join("Android/Sdk"));
        }
    } else if let Some(home) = env::var_os("HOME") {
        let home = PathBuf::from(home);
        sdk_roots.push(home.join("Android/Sdk"));
        sdk_roots.push(home.join("Library/Android/sdk"));
    }

    for sdk in sdk_roots {
        let ndk_parent = sdk.join("ndk");
        if let Some(best) = highest_ndk_version(&ndk_parent) {
            return best;
        }
    }

    panic!(
        "Could not locate Android NDK. Set ANDROID_NDK_HOME or NDK_HOME \
         (or install NDK under ANDROID_SDK_ROOT/ndk/)."
    );
}

fn is_valid_ndk(dir: &Path) -> bool {
    dir.join("build/cmake/android.toolchain.cmake").is_file()
}

fn highest_ndk_version(ndk_parent: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(ndk_parent).ok()?;
    let mut candidates: Vec<(Vec<u64>, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !is_valid_ndk(&path) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let nums: Vec<u64> = name
            .split(|c: char| !c.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<u64>().ok())
            .collect();
        candidates.push((nums, name, path));
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    candidates.pop().map(|(_, _, p)| p)
}

fn shared_cache_dir() -> PathBuf {
    if let Some(dir) = env::var_os("CARGO_TARGET_DIR") {
        let p = PathBuf::from(dir);
        if !p.as_os_str().is_empty() {
            return p.join("native-deps-cache");
        }
    }
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    if let Some(target_dir) = out_dir
        .ancestors()
        .find(|a| a.file_name().and_then(|n| n.to_str()) == Some("target"))
    {
        return target_dir.join("native-deps-cache");
    }
    if let Some(tagged) = out_dir
        .ancestors()
        .filter(|a| a.join("CACHEDIR.TAG").is_file())
        .last()
    {
        return tagged.join("native-deps-cache");
    }
    out_dir.join("native-deps-cache")
}

fn acquire_mnn_source() -> PathBuf {
    if let Some(override_dir) = env::var_os("MNN_SOURCE_DIR") {
        let dir = PathBuf::from(override_dir);
        if !dir.as_os_str().is_empty() {
            assert!(
                dir.join("CMakeLists.txt").is_file(),
                "MNN_SOURCE_DIR={} does not contain CMakeLists.txt",
                dir.display()
            );
            return dir;
        }
    }

    let cache = shared_cache_dir();
    fs::create_dir_all(&cache).expect("failed to create native-deps-cache directory");

    let extract_dir = cache.join(format!("mnn-{MNN_VERSION}"));
    let marker = extract_dir.join(".extracted.sha256");
    if extract_dir.join("CMakeLists.txt").is_file()
        && fs::read_to_string(&marker)
            .map(|s| s.trim() == MNN_SHA256)
            .unwrap_or(false)
    {
        return extract_dir;
    }

    let tarball = cache.join(format!("mnn-{MNN_VERSION}.tar.gz"));
    ensure_tarball(&tarball, MNN_URL, MNN_SHA256);

    let pid = std::process::id();
    let staging = cache.join(format!("mnn-{MNN_VERSION}.staging.{pid}"));
    if staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }
    unpack_tar_gz_strip_first(&tarball, &staging, MNN_SKIP_TOP_DIRS);
    fs::write(&marker_in(&staging), MNN_SHA256).expect("failed to write extraction marker");

    if extract_dir.exists() {
        let _ = fs::remove_dir_all(&extract_dir);
    }
    if let Err(err) = fs::rename(&staging, &extract_dir) {
        if extract_dir.join("CMakeLists.txt").is_file()
            && fs::read_to_string(&marker)
                .map(|s| s.trim() == MNN_SHA256)
                .unwrap_or(false)
        {
            let _ = fs::remove_dir_all(&staging);
        } else {
            panic!(
                "failed to finalize extracted MNN source {} -> {}: {err}",
                staging.display(),
                extract_dir.display()
            );
        }
    }

    extract_dir
}

fn marker_in(dir: &Path) -> PathBuf {
    dir.join(".extracted.sha256")
}

fn ensure_tarball(dest: &Path, url: &str, expected_sha256: &str) {
    if dest.is_file() {
        if let Ok(actual) = file_sha256(dest) {
            if actual == expected_sha256 {
                return;
            }
        }
        let _ = fs::remove_file(dest);
    }

    let pid = std::process::id();
    let tmp = dest.with_extension(format!("tar.gz.part.{pid}"));
    let resp = ureq::get(url)
        .call()
        .unwrap_or_else(|e| panic!("failed to download {url}: {e}"));
    let mut reader = resp.into_reader();
    let mut out = File::create(&tmp)
        .unwrap_or_else(|e| panic!("failed to create {}: {e}", tmp.display()));
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader
            .read(&mut buf)
            .unwrap_or_else(|e| panic!("error reading response from {url}: {e}"));
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])
            .unwrap_or_else(|e| panic!("error writing {}: {e}", tmp.display()));
    }
    out.flush().expect("failed to flush downloaded tarball");
    drop(out);

    let actual = hex_lower(&hasher.finalize());
    if actual != expected_sha256 {
        let _ = fs::remove_file(&tmp);
        panic!(
            "SHA-256 mismatch for {url}\n  expected: {expected_sha256}\n  actual:   {actual}"
        );
    }

    if let Err(err) = fs::rename(&tmp, dest) {
        if dest.is_file() && file_sha256(dest).ok().as_deref() == Some(expected_sha256) {
            let _ = fs::remove_file(&tmp);
        } else {
            panic!(
                "failed to move verified tarball {} -> {}: {err}",
                tmp.display(),
                dest.display()
            );
        }
    }
}

fn file_sha256(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn unpack_tar_gz_strip_first(tarball: &Path, dest: &Path, skip_top_dirs: &[&str]) {
    fs::create_dir_all(dest)
        .unwrap_or_else(|e| panic!("failed to create {}: {e}", dest.display()));
    let file = File::open(tarball)
        .unwrap_or_else(|e| panic!("failed to open {}: {e}", tarball.display()));
    let gz = GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);

    for entry_res in archive.entries().expect("failed to iterate tar entries") {
        let mut entry = entry_res.expect("corrupt tar entry");
        let entry_type = entry.header().entry_type();
        if entry_type.is_pax_global_extensions()
            || entry_type.is_pax_local_extensions()
            || entry_type.is_symlink()
            || entry_type.is_hard_link()
        {
            continue;
        }

        let path = entry.path().expect("invalid path in tar entry");
        let mut comps = path.components();
        // Strip the single GitHub top-level archive folder (e.g. MNN-3.6.2/).
        if comps.next().is_none() {
            continue;
        }
        let mut rel = PathBuf::new();
        let mut first_segment: Option<String> = None;
        for c in comps {
            match c {
                Component::Normal(s) => {
                    if first_segment.is_none() {
                        first_segment = Some(s.to_string_lossy().into_owned());
                    }
                    rel.push(s);
                }
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    panic!("unsafe path in archive {}: {}", tarball.display(), path.display());
                }
            }
        }
        if rel.as_os_str().is_empty() {
            continue;
        }
        if let Some(ref top) = first_segment {
            if skip_top_dirs.iter().any(|skip| skip == top) {
                continue;
            }
        }

        let out_path = dest.join(&rel);
        if entry_type.is_dir() {
            fs::create_dir_all(&out_path)
                .unwrap_or_else(|e| panic!("failed to create dir {}: {e}", out_path.display()));
        } else if entry_type.is_file() {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).unwrap_or_else(|e| {
                    panic!("failed to create parent {}: {e}", parent.display())
                });
            }
            let mut out_file = File::create(&out_path)
                .unwrap_or_else(|e| panic!("failed to create file {}: {e}", out_path.display()));
            io::copy(&mut entry, &mut out_file)
                .unwrap_or_else(|e| panic!("failed to unpack {}: {e}", out_path.display()));
        }
    }
}
