/// Dense FP32 NCHW/ND inference output returned by [`MnnEngine::run_nchw`].
#[derive(Debug, Clone)]
pub struct MnnOutput {
    pub data: Vec<f32>,
    pub shape: Vec<usize>,
}

/// Returns `true` when running on `aarch64-linux-android` with ARMv8.2-A
/// dot-product (`ASIMDDP`) hardware support, `false` on all other targets.
#[cfg(all(target_os = "android", target_arch = "aarch64"))]
pub fn arm64_has_dotprod() -> bool {
    const HWCAP_ASIMDDP: libc::c_ulong = 1 << 20;
    // SAFETY: `getauxval` is a standard read-only bionic/Linux auxiliary vector query.
    let hwcap = unsafe { libc::getauxval(libc::AT_HWCAP) };
    (hwcap & HWCAP_ASIMDDP) != 0
}

#[cfg(not(all(target_os = "android", target_arch = "aarch64")))]
pub fn arm64_has_dotprod() -> bool {
    false
}

#[cfg(target_os = "android")]
mod imp {
    use std::ffi::{CStr, CString};
    use std::os::raw::{c_char, c_int};
    use std::path::Path;

    use crate::MnnOutput;

    #[repr(C)]
    struct RawMnnEngine {
        _private: [u8; 0],
    }

    extern "C" {
        fn mnn_engine_create(
            model_path: *const c_char,
            threads: c_int,
            precision_low: c_int,
            memory_low: c_int,
            err_buf: *mut c_char,
            err_cap: usize,
        ) -> *mut RawMnnEngine;

        fn mnn_engine_run_nchw(
            engine: *mut RawMnnEngine,
            input_data: *const f32,
            in_dims: *const c_int,
            in_ndims: c_int,
            out_data: *mut *mut f32,
            out_len: *mut usize,
            out_dims: *mut c_int,
            out_ndims: *mut c_int,
            err_buf: *mut c_char,
            err_cap: usize,
        ) -> c_int;

        fn mnn_engine_free_buf(buf: *mut f32);

        fn mnn_engine_destroy(engine: *mut RawMnnEngine);
    }

    fn err_buf_to_string(buf: &[c_char], fallback: &str) -> String {
        // SAFETY: C wrapper always null-terminates `buf`.
        let msg = unsafe { CStr::from_ptr(buf.as_ptr()) }
            .to_string_lossy()
            .trim()
            .to_owned();
        if msg.is_empty() {
            fallback.to_owned()
        } else {
            msg
        }
    }

    /// Single-owner MNN CPU inference engine wrapping `MNN::Interpreter` + `MNN::Session`.
    /// Wrap in a `Mutex` when shared across threads.
    pub struct MnnEngine {
        ptr: *mut RawMnnEngine,
    }

    // SAFETY: `MnnEngine` has exclusive ownership of its `Interpreter` and `Session`;
    // inference takes `&mut self`, preventing concurrent access without synchronization.
    unsafe impl Send for MnnEngine {}

    impl Drop for MnnEngine {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                // SAFETY: `self.ptr` was returned by `mnn_engine_create` and is freed once.
                unsafe { mnn_engine_destroy(self.ptr) };
                self.ptr = std::ptr::null_mut();
            }
        }
    }

    impl MnnEngine {
        pub fn from_file(
            path: &Path,
            threads: usize,
            precision_low: bool,
            memory_low: bool,
        ) -> Result<Self, String> {
            let path_str = path.to_string_lossy();
            let c_path = CString::new(path_str.as_ref())
                .map_err(|_| format!("MNN model path contains interior NUL: {}", path.display()))?;
            let threads_i32 = c_int::try_from(threads.max(1)).unwrap_or(c_int::MAX);

            let mut err_buf = [0 as c_char; 512];
            // SAFETY: pointers are valid for the duration of the FFI call.
            let ptr = unsafe {
                mnn_engine_create(
                    c_path.as_ptr(),
                    threads_i32,
                    c_int::from(precision_low),
                    c_int::from(memory_low),
                    err_buf.as_mut_ptr(),
                    err_buf.len(),
                )
            };
            if ptr.is_null() {
                return Err(err_buf_to_string(
                    &err_buf,
                    "mnn_engine_create failed without error message",
                ));
            }
            Ok(Self { ptr })
        }

        pub fn run_nchw(&mut self, input: &[f32], shape: &[usize]) -> Result<MnnOutput, String> {
            if shape.is_empty() || shape.len() > 6 {
                return Err(format!(
                    "MNN input shape must have 1..=6 dimensions, got {}",
                    shape.len()
                ));
            }

            let mut in_dims = [0 as c_int; 6];
            let mut expected_len: usize = 1;
            for (i, &dim) in shape.iter().enumerate() {
                if dim == 0 {
                    return Err(format!("MNN input dimension {i} must be > 0"));
                }
                in_dims[i] = c_int::try_from(dim)
                    .map_err(|_| format!("MNN input dimension {i} ({dim}) exceeds c_int::MAX"))?;
                expected_len = expected_len
                    .checked_mul(dim)
                    .ok_or_else(|| "MNN input shape element count overflow".to_owned())?;
            }
            if input.len() != expected_len {
                return Err(format!(
                    "MNN input length mismatch: buffer has {} floats, shape {:?} requires {}",
                    input.len(),
                    shape,
                    expected_len
                ));
            }

            let mut out_ptr: *mut f32 = std::ptr::null_mut();
            let mut out_len: usize = 0;
            let mut out_dims = [0 as c_int; 8];
            let mut out_ndims: c_int = out_dims.len() as c_int;
            let mut err_buf = [0 as c_char; 512];

            // SAFETY: `self.ptr` is live and exclusively borrowed (`&mut self`);
            // all slice pointers and output slots are valid for the call.
            let rc = unsafe {
                mnn_engine_run_nchw(
                    self.ptr,
                    input.as_ptr(),
                    in_dims.as_ptr(),
                    shape.len() as c_int,
                    &mut out_ptr,
                    &mut out_len,
                    out_dims.as_mut_ptr(),
                    &mut out_ndims,
                    err_buf.as_mut_ptr(),
                    err_buf.len(),
                )
            };
            if rc != 0 {
                if !out_ptr.is_null() {
                    // SAFETY: defensive cleanup if C ever populated `out_ptr`.
                    unsafe { mnn_engine_free_buf(out_ptr) };
                }
                return Err(err_buf_to_string(
                    &err_buf,
                    "mnn_engine_run_nchw failed without error message",
                ));
            }

            let ndims = usize::try_from(out_ndims)
                .ok()
                .filter(|&n| n <= out_dims.len())
                .ok_or_else(|| {
                    if !out_ptr.is_null() {
                        // SAFETY: `out_ptr` was allocated by `mnn_engine_run_nchw`.
                        unsafe { mnn_engine_free_buf(out_ptr) };
                    }
                    format!("MNN returned invalid output ndims: {out_ndims}")
                })?;

            let mut out_shape = Vec::with_capacity(ndims);
            for &d in &out_dims[..ndims] {
                if d < 0 {
                    if !out_ptr.is_null() {
                        // SAFETY: `out_ptr` was allocated by `mnn_engine_run_nchw`.
                        unsafe { mnn_engine_free_buf(out_ptr) };
                    }
                    return Err(format!("MNN returned negative output dimension: {d}"));
                }
                out_shape.push(d as usize);
            }

            let data = if out_len == 0 || out_ptr.is_null() {
                Vec::new()
            } else {
                // SAFETY: `out_ptr` points to `out_len` initialized `f32` elements
                // allocated with `std::malloc` and freed immediately after copy.
                let slice = unsafe { std::slice::from_raw_parts(out_ptr, out_len) };
                let copied = slice.to_vec();
                unsafe { mnn_engine_free_buf(out_ptr) };
                copied
            };

            Ok(MnnOutput {
                data,
                shape: out_shape,
            })
        }
    }
}

#[cfg(not(target_os = "android"))]
mod imp {
    use std::path::Path;

    use crate::MnnOutput;

    /// Stub MNN engine for non-Android targets so host `cargo check` succeeds.
    pub struct MnnEngine {
        _private: (),
    }

    impl MnnEngine {
        pub fn from_file(
            _path: &Path,
            _threads: usize,
            _precision_low: bool,
            _memory_low: bool,
        ) -> Result<Self, String> {
            Err("mnn-sys-lite is only supported on Android targets".to_owned())
        }

        pub fn run_nchw(&mut self, _input: &[f32], _shape: &[usize]) -> Result<MnnOutput, String> {
            Err("mnn-sys-lite is only supported on Android targets".to_owned())
        }
    }
}

pub use imp::MnnEngine;
