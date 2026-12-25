use std::env;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};

const SLIMT_COMMIT: &str = "fdc0f98706b193bf17cb419f2fe08bf1d9913607";
const SLIMT_URL: &str =
    "https://github.com/DavidVentura/slimt/archive/fdc0f98706b193bf17cb419f2fe08bf1d9913607.tar.gz";
const SLIMT_SHA256: &str = "b49c8d3b9fc2294cfbc0619e04334b381a017a14cd6c4cc2b92df88452811072";

const SENTENCEPIECE_COMMIT: &str = "8cbdf13794284c30877936f91c6f31e2c1d5aef7";
const SENTENCEPIECE_URL: &str =
    "https://github.com/browsermt/sentencepiece/archive/8cbdf13794284c30877936f91c6f31e2c1d5aef7.tar.gz";
const SENTENCEPIECE_SHA256: &str =
    "9886d4590faaae5f795ed2e4991f109d84ea3d18f84e7012adc70f969bbd7bf1";

const RUY_COMMIT: &str = "c04e5e52ae6b144f74ac032652e3c538bda15c9b";
const RUY_URL: &str =
    "https://github.com/google/ruy/archive/c04e5e52ae6b144f74ac032652e3c538bda15c9b.tar.gz";
const RUY_SHA256: &str = "b28e82104e1f13c4377ee8709a4f46aef84c2337a3e6b4928badf0fa1dfa2618";

const CPUINFO_COMMIT: &str = "082deffc80ce517f81dc2f3aebe6ba671fcd09c9";
const CPUINFO_URL: &str =
    "https://github.com/pytorch/cpuinfo/archive/082deffc80ce517f81dc2f3aebe6ba671fcd09c9.tar.gz";
const CPUINFO_SHA256: &str = "4379348ec3127b37e854a0a66f85ea1d3c606e5f3a6dce235dc9c69ce663c026";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=bindings/CMakeLists.txt");
    println!("cargo:rerun-if-changed=bindings/slimt_wrapper.cpp");
    for var in [
        "SLIMT_SOURCE_DIR",
        "SENTENCEPIECE_SOURCE_DIR",
        "RUY_SOURCE_DIR",
        "CPUINFO_SOURCE_DIR",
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
    let is_x86 = target_arch == "x86_64" || target_arch == "x86";
    let android_abi = match target_arch.as_str() {
        "aarch64" => "arm64-v8a",
        "x86_64" => "x86_64",
        "arm" => "armeabi-v7a",
        "x86" => "x86",
        other => panic!("slimt-sys: unsupported Android architecture: {other}"),
    };

    let ndk_home = detect_android_ndk(&target);
    let toolchain_file = ndk_home.join("build/cmake/android.toolchain.cmake");
    assert!(
        toolchain_file.is_file(),
        "Android NDK toolchain file not found at {}",
        toolchain_file.display()
    );

    let slimt_src = acquire_slimt_tree();

    let mut cfg = cmake::Config::new("bindings");
    cfg.profile("Release");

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

    // Ensure cmake-rs's internal cc-rs probe succeeds without cargo-ndk env vars.
    let (ndk_c, ndk_cxx) = resolve_ndk_llvm_compilers(&ndk_home);
    let mut c_probe = cc::Build::new();
    c_probe.compiler(&ndk_c);
    let mut cxx_probe = cc::Build::new();
    cxx_probe.compiler(&ndk_cxx).cpp(true);
    cfg.init_c_cfg(c_probe);
    cfg.init_cxx_cfg(cxx_probe);

    cfg.define("CMAKE_POLICY_VERSION_MINIMUM", "3.5")
        .define("CMAKE_TOOLCHAIN_FILE", to_cmake_path(&toolchain_file))
        .define("ANDROID_ABI", android_abi)
        .define("ANDROID_PLATFORM", "android-24")
        .define("ANDROID_STL", "c++_shared")
        .define("CMAKE_BUILD_TYPE", "Release")
        .define("SLIMT_SOURCE_DIR", to_cmake_path(&slimt_src))
        .define("WITH_TESTS", "OFF")
        .define("BUILD_SHARED", "OFF")
        .define("BUILD_STATIC", "ON")
        .define("BUILD_PYTHON", "OFF")
        .define("BUILD_JNI", "OFF")
        .define("USE_BUILTIN_SENTENCEPIECE", "ON")
        .define("SPM_ENABLE_SHARED", "OFF")
        .define("SPM_ENABLE_TCMALLOC", "OFF");

    cfg.cxxflag("-ffp-contract=off")
        .cxxflag("-Wno-error")
        .cxxflag("-Wno-unused-command-line-argument");

    if target_arch == "aarch64" {
        cfg.define("USE_NEON", "ON");
    } else if target_arch == "x86_64" {
        cfg.define("SLIMT_X86_BASELINE", "x86-64-v2");
    } else if target_arch == "x86" {
        cfg.define("SLIMT_X86_BASELINE", "i686");
    }

    let dst = cfg.build();
    let build_dir = dst.join("build");

    for search_dir in [
        dst.join("lib"),
        build_dir.clone(),
        build_dir.join("slimt/slimt"),
        build_dir.join("slimt/3rd-party/sentencepiece/src"),
        build_dir.join("slimt/3rd-party/ruy/ruy"),
        build_dir.join("slimt/3rd-party/ruy/ruy/profiler"),
        build_dir.join("slimt/3rd-party/ruy/third_party/cpuinfo"),
        build_dir.join("slimt/3rd-party/ruy/third_party/cpuinfo/deps/clog"),
    ] {
        println!("cargo:rustc-link-search=native={}", search_dir.display());
    }

    println!("cargo:rustc-link-lib=static=slimt_wrapper");
    println!("cargo:rustc-link-lib=static=slimt");
    println!("cargo:rustc-link-lib=static=sentencepiece");

    for lib in [
        "ruy_ctx",
        "ruy_context",
        "ruy_context_get_ctx",
        "ruy_frontend",
        "ruy_trmul",
        "ruy_prepare_packed_matrices",
        "ruy_system_aligned_alloc",
        "ruy_allocator",
        "ruy_block_map",
        "ruy_blocking_counter",
        "ruy_cpuinfo",
        "ruy_denormal",
        "ruy_thread_pool",
        "ruy_tune",
        "ruy_wait",
        "ruy_prepacked_cache",
        "ruy_apply_multiplier",
        "ruy_profiler_instrumentation",
    ] {
        println!("cargo:rustc-link-lib=static={lib}");
    }

    if is_x86 {
        for lib in [
            "ruy_have_built_path_for_avx",
            "ruy_have_built_path_for_avx2_fma",
            "ruy_have_built_path_for_avx512",
            "ruy_kernel_avx",
            "ruy_kernel_avx2_fma",
            "ruy_kernel_avx512",
            "ruy_pack_avx",
            "ruy_pack_avx2_fma",
            "ruy_pack_avx512",
        ] {
            println!("cargo:rustc-link-lib=static={lib}");
        }
    } else {
        println!("cargo:rustc-link-lib=static=ruy_kernel_arm");
        println!("cargo:rustc-link-lib=static=ruy_pack_arm");
    }

    println!("cargo:rustc-link-lib=static=cpuinfo");
    println!("cargo:rustc-link-lib=static=clog");
    println!("cargo:rustc-link-lib=log");
    println!("cargo:rustc-link-lib=c++_shared");
}

fn to_cmake_path(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn resolve_ndk_llvm_compilers(ndk_home: &Path) -> (PathBuf, PathBuf) {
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
    let bin = ndk_home
        .join("toolchains/llvm/prebuilt")
        .join(host_tag)
        .join("bin");
    let c = bin.join(format!("clang{ext}"));
    let cxx = bin.join(format!("clang++{ext}"));
    assert!(
        c.is_file() && cxx.is_file(),
        "NDK LLVM compilers not found under {}",
        bin.display()
    );
    (c, cxx)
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

fn non_empty_env_path(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn is_complete_slimt_tree(root: &Path) -> bool {
    root.join("CMakeLists.txt").is_file()
        && root
            .join("3rd-party/sentencepiece/CMakeLists.txt")
            .is_file()
        && root.join("3rd-party/ruy/CMakeLists.txt").is_file()
        && root
            .join("3rd-party/ruy/third_party/cpuinfo/CMakeLists.txt")
            .is_file()
}

fn acquire_slimt_tree() -> PathBuf {
    let slimt_override = non_empty_env_path("SLIMT_SOURCE_DIR");
    let spm_override = non_empty_env_path("SENTENCEPIECE_SOURCE_DIR");
    let ruy_override = non_empty_env_path("RUY_SOURCE_DIR");
    let cpuinfo_override = non_empty_env_path("CPUINFO_SOURCE_DIR");

    // Fast-path for F-Droid / offline recursive checkout where SLIMT_SOURCE_DIR
    // already contains all submodules and no sub-override is requested.
    if let Some(ref dir) = slimt_override {
        if spm_override.is_none()
            && ruy_override.is_none()
            && cpuinfo_override.is_none()
            && is_complete_slimt_tree(dir)
        {
            return dir.clone();
        }
    }

    let cache = shared_cache_dir();
    fs::create_dir_all(&cache).expect("failed to create native-deps-cache directory");

    let combined_sig = format!(
        "slimt={SLIMT_SHA256}\nspm={SENTENCEPIECE_SHA256}\nruy={RUY_SHA256}\ncpuinfo={CPUINFO_SHA256}\n"
    );

    let any_override = slimt_override.is_some()
        || spm_override.is_some()
        || ruy_override.is_some()
        || cpuinfo_override.is_some();

    if !any_override {
        let short = &SLIMT_COMMIT[..8];
        let extract_dir = cache.join(format!("slimt-{short}"));
        let marker = extract_dir.join(".extracted.sha256");
        if is_complete_slimt_tree(&extract_dir)
            && fs::read_to_string(&marker)
                .map(|s| s == combined_sig)
                .unwrap_or(false)
        {
            return extract_dir;
        }

        let slimt_tgz = cache.join(format!("slimt-{short}.tar.gz"));
        let spm_tgz = cache.join(format!("sentencepiece-{}.tar.gz", &SENTENCEPIECE_COMMIT[..8]));
        let ruy_tgz = cache.join(format!("ruy-{}.tar.gz", &RUY_COMMIT[..8]));
        let cpuinfo_tgz = cache.join(format!("cpuinfo-{}.tar.gz", &CPUINFO_COMMIT[..8]));

        ensure_tarball(&slimt_tgz, SLIMT_URL, SLIMT_SHA256);
        ensure_tarball(&spm_tgz, SENTENCEPIECE_URL, SENTENCEPIECE_SHA256);
        ensure_tarball(&ruy_tgz, RUY_URL, RUY_SHA256);
        ensure_tarball(&cpuinfo_tgz, CPUINFO_URL, CPUINFO_SHA256);

        let pid = std::process::id();
        let staging = cache.join(format!("slimt-{short}.staging.{pid}"));
        if staging.exists() {
            let _ = fs::remove_dir_all(&staging);
        }
        unpack_tar_gz_strip_first(&slimt_tgz, &staging);
        unpack_tar_gz_strip_first(&spm_tgz, &staging.join("3rd-party/sentencepiece"));
        unpack_tar_gz_strip_first(&ruy_tgz, &staging.join("3rd-party/ruy"));
        unpack_tar_gz_strip_first(
            &cpuinfo_tgz,
            &staging.join("3rd-party/ruy/third_party/cpuinfo"),
        );
        fs::write(staging.join(".extracted.sha256"), &combined_sig)
            .expect("failed to write extraction marker");

        if extract_dir.exists() {
            let _ = fs::remove_dir_all(&extract_dir);
        }
        if let Err(err) = fs::rename(&staging, &extract_dir) {
            if is_complete_slimt_tree(&extract_dir)
                && fs::read_to_string(&marker)
                    .map(|s| s == combined_sig)
                    .unwrap_or(false)
            {
                let _ = fs::remove_dir_all(&staging);
            } else {
                panic!(
                    "failed to finalize extracted slimt tree {} -> {}: {err}",
                    staging.display(),
                    extract_dir.display()
                );
            }
        }
        return extract_dir;
    }

    // Staged offline/mixed assembly inside OUT_DIR so user override directories
    // are never modified in place.
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let staged = out_dir.join("slimt-staged-src");
    if staged.exists() {
        let _ = fs::remove_dir_all(&staged);
    }

    if let Some(dir) = slimt_override {
        assert!(
            dir.join("CMakeLists.txt").is_file(),
            "SLIMT_SOURCE_DIR={} does not contain CMakeLists.txt",
            dir.display()
        );
        copy_dir_recursive(&dir, &staged);
    } else {
        let tgz = cache.join(format!("slimt-{}.tar.gz", &SLIMT_COMMIT[..8]));
        ensure_tarball(&tgz, SLIMT_URL, SLIMT_SHA256);
        unpack_tar_gz_strip_first(&tgz, &staged);
    }

    let spm_dest = staged.join("3rd-party/sentencepiece");
    if let Some(dir) = spm_override {
        assert!(
            dir.join("CMakeLists.txt").is_file(),
            "SENTENCEPIECE_SOURCE_DIR={} does not contain CMakeLists.txt",
            dir.display()
        );
        if spm_dest.exists() {
            let _ = fs::remove_dir_all(&spm_dest);
        }
        copy_dir_recursive(&dir, &spm_dest);
    } else if !spm_dest.join("CMakeLists.txt").is_file() {
        let tgz = cache.join(format!("sentencepiece-{}.tar.gz", &SENTENCEPIECE_COMMIT[..8]));
        ensure_tarball(&tgz, SENTENCEPIECE_URL, SENTENCEPIECE_SHA256);
        unpack_tar_gz_strip_first(&tgz, &spm_dest);
    }

    let ruy_dest = staged.join("3rd-party/ruy");
    if let Some(dir) = ruy_override {
        assert!(
            dir.join("CMakeLists.txt").is_file(),
            "RUY_SOURCE_DIR={} does not contain CMakeLists.txt",
            dir.display()
        );
        if ruy_dest.exists() {
            let _ = fs::remove_dir_all(&ruy_dest);
        }
        copy_dir_recursive(&dir, &ruy_dest);
    } else if !ruy_dest.join("CMakeLists.txt").is_file() {
        let tgz = cache.join(format!("ruy-{}.tar.gz", &RUY_COMMIT[..8]));
        ensure_tarball(&tgz, RUY_URL, RUY_SHA256);
        unpack_tar_gz_strip_first(&tgz, &ruy_dest);
    }

    let cpuinfo_dest = staged.join("3rd-party/ruy/third_party/cpuinfo");
    if let Some(dir) = cpuinfo_override {
        assert!(
            dir.join("CMakeLists.txt").is_file(),
            "CPUINFO_SOURCE_DIR={} does not contain CMakeLists.txt",
            dir.display()
        );
        if cpuinfo_dest.exists() {
            let _ = fs::remove_dir_all(&cpuinfo_dest);
        }
        copy_dir_recursive(&dir, &cpuinfo_dest);
    } else if !cpuinfo_dest.join("CMakeLists.txt").is_file() {
        let tgz = cache.join(format!("cpuinfo-{}.tar.gz", &CPUINFO_COMMIT[..8]));
        ensure_tarball(&tgz, CPUINFO_URL, CPUINFO_SHA256);
        unpack_tar_gz_strip_first(&tgz, &cpuinfo_dest);
    }

    assert!(
        is_complete_slimt_tree(&staged),
        "assembled slimt source tree at {} is incomplete",
        staged.display()
    );
    staged
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst)
        .unwrap_or_else(|e| panic!("failed to create {}: {e}", dst.display()));
    for entry in fs::read_dir(src)
        .unwrap_or_else(|e| panic!("failed to read dir {}: {e}", src.display()))
    {
        let entry = entry.expect("failed to inspect directory entry");
        let ty = entry.file_type().expect("failed to read file type");
        if ty.is_symlink() {
            continue;
        }
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            if entry.file_name() == ".git" {
                continue;
            }
            copy_dir_recursive(&from, &to);
        } else if ty.is_file() {
            fs::copy(&from, &to).unwrap_or_else(|e| {
                panic!("failed to copy {} -> {}: {e}", from.display(), to.display())
            });
        }
    }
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

fn unpack_tar_gz_strip_first(tarball: &Path, dest: &Path) {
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
        if comps.next().is_none() {
            continue;
        }
        let mut rel = PathBuf::new();
        for c in comps {
            match c {
                Component::Normal(s) => rel.push(s),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    panic!(
                        "unsafe path in archive {}: {}",
                        tarball.display(),
                        path.display()
                    );
                }
            }
        }
        if rel.as_os_str().is_empty() {
            continue;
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
