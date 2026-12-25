use std::path::PathBuf;

/// Paths to a Bergamot/Marian translation model package.
///
/// For shared-vocabulary models, set `src_vocab` and `trg_vocab` to the same
/// `.spm` path. For split-vocabulary CJK models (`en-zh`, `en-ja`, `en-ko`,
/// etc.), pass the distinct `srcvocab.*.spm` and `trgvocab.*.spm` paths.
#[derive(Debug, Clone)]
pub struct SlimtModelPaths {
    pub model: PathBuf,
    pub shortlist: PathBuf,
    pub src_vocab: PathBuf,
    pub trg_vocab: PathBuf,
}

#[cfg(target_os = "android")]
mod imp {
    use std::ffi::{CStr, CString};
    use std::os::raw::{c_char, c_int, c_void};
    use std::path::Path;

    use crate::SlimtModelPaths;

    extern "C" {
        fn slimt_last_error() -> *const c_char;
        fn slimt_service_new(workers: usize, cache_size: usize) -> *mut c_void;
        fn slimt_service_delete(service_ptr: *mut c_void);
        fn slimt_model_load(
            model_path: *const c_char,
            shortlist_path: *const c_char,
            src_vocab_path: *const c_char,
            trg_vocab_path: *const c_char,
        ) -> *mut c_void;
        fn slimt_model_delete(model_ptr: *mut c_void);
        fn slimt_service_translate_one(
            service_ptr: *mut c_void,
            model_ptr: *mut c_void,
            text: *const c_char,
            html: c_int,
        ) -> *mut c_char;
        fn slimt_string_free(s: *mut c_char);
    }

    fn last_error(fallback: &str) -> String {
        // SAFETY: `slimt_last_error` returns a valid thread-local NUL-terminated string.
        let raw = unsafe { slimt_last_error() };
        if raw.is_null() {
            return fallback.to_owned();
        }
        // SAFETY: pointer is non-null and NUL-terminated.
        let msg = unsafe { CStr::from_ptr(raw) }
            .to_string_lossy()
            .trim()
            .to_owned();
        if msg.is_empty() {
            fallback.to_owned()
        } else {
            msg
        }
    }

    fn path_to_cstring(path: &Path, label: &str) -> Result<CString, String> {
        let s = path.to_string_lossy();
        CString::new(s.as_ref())
            .map_err(|_| format!("slimt {label} path contains interior NUL: {}", path.display()))
    }

    /// Loaded Bergamot/Marian translation model backed by `slimt::Model`.
    pub struct SlimtModel {
        ptr: *mut c_void,
    }

    // SAFETY: `slimt::Model` is immutable after construction and held inside a
    // `std::shared_ptr<slimt::Model>`; upstream `slimt-sys` shares it across workers.
    unsafe impl Send for SlimtModel {}
    unsafe impl Sync for SlimtModel {}

    impl Drop for SlimtModel {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                // SAFETY: `self.ptr` was allocated by `slimt_model_load` and freed once.
                unsafe { slimt_model_delete(self.ptr) };
                self.ptr = std::ptr::null_mut();
            }
        }
    }

    impl SlimtModel {
        pub fn load(paths: &SlimtModelPaths) -> Result<Self, String> {
            let model_c = path_to_cstring(&paths.model, "model")?;
            let shortlist_c = path_to_cstring(&paths.shortlist, "shortlist")?;
            let src_vocab_c = path_to_cstring(&paths.src_vocab, "src_vocab")?;
            let trg_vocab_c = if paths.trg_vocab.as_os_str().is_empty()
                || paths.trg_vocab == paths.src_vocab
            {
                None
            } else {
                Some(path_to_cstring(&paths.trg_vocab, "trg_vocab")?)
            };

            // SAFETY: all C string pointers remain valid for the duration of the call.
            let ptr = unsafe {
                slimt_model_load(
                    model_c.as_ptr(),
                    shortlist_c.as_ptr(),
                    src_vocab_c.as_ptr(),
                    trg_vocab_c
                        .as_ref()
                        .map_or(std::ptr::null(), |c| c.as_ptr()),
                )
            };
            if ptr.is_null() {
                return Err(last_error("slimt_model_load failed"));
            }
            Ok(Self { ptr })
        }
    }

    /// Worker pool + translation cache backed by `slimt::Async`.
    pub struct SlimtService {
        ptr: *mut c_void,
    }

    // SAFETY: C++ wrapper serializes request submission via an internal `std::mutex`
    // while `slimt::Async` worker pool and cache are internally thread-safe.
    unsafe impl Send for SlimtService {}
    unsafe impl Sync for SlimtService {}

    impl Drop for SlimtService {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                // SAFETY: `self.ptr` was allocated by `slimt_service_new` and freed once.
                unsafe { slimt_service_delete(self.ptr) };
                self.ptr = std::ptr::null_mut();
            }
        }
    }

    impl SlimtService {
        pub fn new(workers: usize, cache_size: usize) -> Result<Self, String> {
            // SAFETY: pure C++ constructor returning an opaque handle or null on error.
            let ptr = unsafe { slimt_service_new(workers.max(1), cache_size) };
            if ptr.is_null() {
                return Err(last_error("slimt_service_new failed"));
            }
            Ok(Self { ptr })
        }

        pub fn translate(
            &self,
            model: &SlimtModel,
            text: &str,
            html: bool,
        ) -> Result<String, String> {
            if text.is_empty() {
                return Ok(String::new());
            }
            let c_text = CString::new(text)
                .map_err(|_| "slimt input text contains interior NUL byte".to_owned())?;
            // SAFETY: `self.ptr`, `model.ptr`, and `c_text` are valid for the call.
            let out_ptr = unsafe {
                slimt_service_translate_one(
                    self.ptr,
                    model.ptr,
                    c_text.as_ptr(),
                    c_int::from(html),
                )
            };
            if out_ptr.is_null() {
                return Err(last_error("slimt_service_translate_one failed"));
            }
            // SAFETY: `out_ptr` is a malloc'd NUL-terminated UTF-8 string freed below.
            let translated = unsafe { CStr::from_ptr(out_ptr) }
                .to_string_lossy()
                .into_owned();
            unsafe { slimt_string_free(out_ptr) };
            Ok(translated)
        }
    }
}

#[cfg(not(target_os = "android"))]
mod imp {
    use crate::SlimtModelPaths;

    /// Stub model handle for non-Android targets so host `cargo check` succeeds.
    pub struct SlimtModel {
        _private: (),
    }

    impl SlimtModel {
        pub fn load(_paths: &SlimtModelPaths) -> Result<Self, String> {
            Err("slimt-sys is only supported on Android targets".to_owned())
        }
    }

    /// Stub translation service for non-Android targets so host `cargo check` succeeds.
    pub struct SlimtService {
        _private: (),
    }

    impl SlimtService {
        pub fn new(_workers: usize, _cache_size: usize) -> Result<Self, String> {
            Err("slimt-sys is only supported on Android targets".to_owned())
        }

        pub fn translate(
            &self,
            _model: &SlimtModel,
            _text: &str,
            _html: bool,
        ) -> Result<String, String> {
            Err("slimt-sys is only supported on Android targets".to_owned())
        }
    }
}

pub use imp::{SlimtModel, SlimtService};
