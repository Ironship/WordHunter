#![allow(dead_code)]
//! Android JNI bridge for `ACTION_VIEW` URL opening and PDF page
//! rasterization via `android.graphics.pdf.PdfRenderer`, mirroring
//! the production Kotlin `MainActivity` (`openUrl`, `beginPdfRender`
//! plus `renderPdfPage`). The module compiles on every platform
//! (the `jni` crate is pure FFI types) but is only *called* on
//! Android, where `android_main` seeds the VM/activity pointers;
//! elsewhere every entry point gracefully reports unavailable,
//! matching the old desktop-only stubs.

use std::sync::OnceLock;

static JAVA_VM: OnceLock<usize> = OnceLock::new();
static ACTIVITY: OnceLock<usize> = OnceLock::new();

/// Seed the VM pointer and the Activity jobject (called once from
/// `android_main` before the event loop consumes the app).
pub fn init(vm_ptr: usize, activity_ptr: usize) {
    let _ = JAVA_VM.set(vm_ptr);
    let _ = ACTIVITY.set(activity_ptr);
}

fn activity_jobject_raw() -> Option<jni::sys::jobject> {
    let activity = *ACTIVITY.get()?;
    if activity == 0 {
        return None;
    }
    // `AndroidApp::activity_as_ptr` IS the Activity jobject (an
    // unowned JNI global ref per android-activity docs) — not an
    // `ANativeActivity*`, so no struct-offset deref applies.
    let clazz = activity as jni::sys::jobject;
    if clazz.is_null() {
        None
    } else {
        Some(clazz)
    }
}

/// Low-volume diagnostic logging to logcat (tag `WHJNI`); no-op off
/// Android. Only URL-open / PDF-render calls log here.
fn jlog(prio: i32, msg: String) {
    #[cfg(target_os = "android")]
    {
        extern "C" {
            fn __android_log_write(
                prio: i32,
                tag: *const std::ffi::c_char,
                text: *const std::ffi::c_char,
            ) -> i32;
        }
        if let Ok(c) = std::ffi::CString::new(msg) {
            unsafe {
                __android_log_write(prio, b"WHJNI\0".as_ptr().cast(), c.as_ptr());
            }
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (prio, msg);
    }
}

fn with_env<R, E>(f: impl FnOnce(&mut jni::Env) -> Result<R, E>) -> Result<R, String>
where
    E: std::fmt::Display + From<jni::errors::Error>,
{
    let Some(&vm_ptr) = JAVA_VM.get() else {
        return Err("Android Java VM unavailable".to_string());
    };
    if vm_ptr == 0 {
        return Err("Android Java VM unavailable".to_string());
    }
    // SAFETY: the pointer comes from `AndroidApp::vm_as_ptr` and the
    // VM outlives the process; from_raw only null-checks.
    let vm = unsafe { jni::vm::JavaVM::from_raw(vm_ptr as *mut jni::sys::JavaVM) };
    vm.attach_current_thread_for_scope(f)
        .map_err(|e| e.to_string())
}

/// True when `url` parses and its scheme is in production's
/// `ANDROID_OPEN_URL_ALLOWED_SCHEMES` allowlist.
fn allowed_open_url(url: &str) -> bool {
    let Some((scheme, _)) = url.split_once(':') else {
        return false;
    };
    matches!(
        scheme.to_ascii_lowercase().as_str(),
        "https" | "http" | "market" | "mailto"
    )
}

/// Open `url` in the system browser via an `ACTION_VIEW` intent
/// (production `openUrl`). Returns false when unavailable/rejected.
pub fn open_url_android(url: &str) -> bool {
    let url = url.trim();
    if url.is_empty() || !allowed_open_url(url) {
        jlog(6, format!("open_url_android rejected: {url}"));
        return false;
    }
    let Some(activity_raw) = activity_jobject_raw() else {
        jlog(
            6,
            format!("open_url_android: no activity jobject for {url}"),
        );
        return false;
    };
    let result = with_env(|env| -> Result<(), jni::errors::Error> {
        use jni::objects::{JObject, JString};
        use jni::JValue;

        let url_str: JString = env.new_string(url)?;
        let uri_class = env.find_class(jni::jni_str!("android/net/Uri"))?;
        let uri = env
            .call_static_method(
                &uri_class,
                jni::jni_str!("parse"),
                jni::jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"),
                &[JValue::Object(&url_str)],
            )?
            .l()?;
        let intent_class = env.find_class(jni::jni_str!("android/content/Intent"))?;
        let action: JString = env.new_string("android.intent.action.VIEW")?;
        let intent: JObject = env.new_object(
            &intent_class,
            jni::jni_sig!("(Ljava/lang/String;Landroid/net/Uri;)V"),
            &[JValue::Object(&action), JValue::Object(&uri)],
        )?;
        let category: JString = env.new_string("android.intent.category.BROWSABLE")?;
        env.call_method(
            &intent,
            jni::jni_str!("addCategory"),
            jni::jni_sig!("(Ljava/lang/String;)Landroid/content/Intent;"),
            &[JValue::Object(&category)],
        )?
        .l()?;
        // SAFETY: `activity_raw` is the live NativeActivity's clazz
        // jobject, valid for the process lifetime; the call happens
        // on an attached thread with a current local frame.
        let activity = unsafe { JObject::from_raw(env, activity_raw) };
        env.call_method(
            &activity,
            jni::jni_str!("startActivity"),
            jni::jni_sig!("(Landroid/content/Intent;)V"),
            &[JValue::Object(&intent)],
        )?
        .v()?;
        Ok(())
    });
    match &result {
        Ok(()) => jlog(4, format!("open_url_android ok: {url}")),
        Err(e) => jlog(6, format!("open_url_android failed for {url}: {e}")),
    }
    result.is_ok()
}

/// Maximum rendered bitmap pixels (production
/// `ANDROID_PDF_MAX_BITMAP_PIXELS`).
const MAX_BITMAP_PIXELS: i64 = 8_000_000;

/// Render one PDF page to PNG bytes via `PdfRenderer`
/// (production `renderPdfPage`): `page` is 1-based like the desktop
/// pdftoppm path; output width follows `dpi` (points * dpi / 72).
pub fn render_pdf_page_png_android(path: &str, page: u32, dpi: u32) -> Result<Vec<u8>, String> {
    if page == 0 {
        return Err("PDF page index is out of range.".to_string());
    }
    let result = with_env(|env| -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        use jni::objects::{JByteArray, JObject};
        use jni::JValue;

        let null_obj = JObject::default();
        // File + ParcelFileDescriptor.open(file, MODE_READ_ONLY).
        let file_class = env.find_class(jni::jni_str!("java/io/File"))?;
        let path_str = env.new_string(path)?;
        let file: JObject = env.new_object(
            &file_class,
            jni::jni_sig!("(Ljava/lang/String;)V"),
            &[JValue::Object(&path_str)],
        )?;
        let pfd_class = env.find_class(jni::jni_str!("android/os/ParcelFileDescriptor"))?;
        let mode_read_only = env
            .get_static_field(
                &pfd_class,
                jni::jni_str!("MODE_READ_ONLY"),
                jni::jni_sig!("I"),
            )?
            .i()?;
        let fd: JObject = env
            .call_static_method(
                &pfd_class,
                jni::jni_str!("open"),
                jni::jni_sig!("(Ljava/io/File;I)Landroid/os/ParcelFileDescriptor;"),
                &[JValue::Object(&file), JValue::Int(mode_read_only)],
            )?
            .l()?;

        // PdfRenderer(fd); page count bounds-checks the 1-based page.
        let renderer_class = env.find_class(jni::jni_str!("android/graphics/pdf/PdfRenderer"))?;
        let renderer: JObject = env.new_object(
            &renderer_class,
            jni::jni_sig!("(Landroid/os/ParcelFileDescriptor;)V"),
            &[JValue::Object(&fd)],
        )?;
        let page_count = env
            .call_method(
                &renderer,
                jni::jni_str!("getPageCount"),
                jni::jni_sig!("()I"),
                &[],
            )?
            .i()?;
        let page_index = page as i32 - 1;
        if page_index < 0 || page_index >= page_count {
            let _ = env.call_method(&renderer, jni::jni_str!("close"), jni::jni_sig!("()V"), &[]);
            let _ = env.call_method(&fd, jni::jni_str!("close"), jni::jni_sig!("()V"), &[]);
            return Err("PDF page index is out of range.".into());
        }
        let page_obj: JObject = env
            .call_method(
                &renderer,
                jni::jni_str!("openPage"),
                jni::jni_sig!("(I)Landroid/graphics/pdf/PdfRenderer$Page;"),
                &[JValue::Int(page_index)],
            )?
            .l()?;
        let result = (|| -> Result<Vec<u8>, Box<dyn std::error::Error>> {
            let src_w = env
                .call_method(
                    &page_obj,
                    jni::jni_str!("getWidth"),
                    jni::jni_sig!("()I"),
                    &[],
                )?
                .i()?
                .max(1);
            let src_h = env
                .call_method(
                    &page_obj,
                    jni::jni_str!("getHeight"),
                    jni::jni_sig!("()I"),
                    &[],
                )?
                .i()?
                .max(1);
            let target_w = ((src_w as i64 * dpi as i64) / 72).clamp(1, 2400) as i32;
            let target_h = (((src_h as i64 * dpi as i64) + 71) / 72).max(1) as i32;
            if target_w as i64 * target_h as i64 > MAX_BITMAP_PIXELS {
                return Err("PDF page dimensions are too large to render safely.".into());
            }
            // Bitmap.createBitmap(w, h, ARGB_8888), erase white.
            // ARGB_8888 lives on the Bitmap$Config enum, not Bitmap.
            let bitmap_class = env.find_class(jni::jni_str!("android/graphics/Bitmap"))?;
            let config_class = env.find_class(jni::jni_str!("android/graphics/Bitmap$Config"))?;
            let config: JObject = env
                .get_static_field(
                    &config_class,
                    jni::jni_str!("ARGB_8888"),
                    jni::jni_sig!("Landroid/graphics/Bitmap$Config;"),
                )?
                .l()?;
            let bitmap: JObject = env
                .call_static_method(
                    &bitmap_class,
                    jni::jni_str!("createBitmap"),
                    jni::jni_sig!("(IILandroid/graphics/Bitmap$Config;)Landroid/graphics/Bitmap;"),
                    &[
                        JValue::Int(target_w),
                        JValue::Int(target_h),
                        JValue::Object(&config),
                    ],
                )?
                .l()?;
            env.call_method(
                &bitmap,
                jni::jni_str!("eraseColor"),
                jni::jni_sig!("(I)V"),
                &[JValue::Int(-1)],
            )?
            .v()?;
            // Page.render(bitmap, null, null, RENDER_MODE_FOR_DISPLAY=1).
            env.call_method(
                &page_obj,
                jni::jni_str!("render"),
                jni::jni_sig!(
                    "(Landroid/graphics/Bitmap;Landroid/graphics/Rect;Landroid/graphics/Matrix;I)V"
                ),
                &[
                    JValue::Object(&bitmap),
                    JValue::Object(&null_obj),
                    JValue::Object(&null_obj),
                    JValue::Int(1),
                ],
            )?
            .v()?;
            // Compress to PNG into a ByteArrayOutputStream.
            let png_format_class =
                env.find_class(jni::jni_str!("android/graphics/Bitmap$CompressFormat"))?;
            let png_format: JObject = env
                .get_static_field(
                    &png_format_class,
                    jni::jni_str!("PNG"),
                    jni::jni_sig!("Landroid/graphics/Bitmap$CompressFormat;"),
                )?
                .l()?;
            let baos_class = env.find_class(jni::jni_str!("java/io/ByteArrayOutputStream"))?;
            let baos: JObject = env.new_object(&baos_class, jni::jni_sig!("()V"), &[])?;
            let compressed = env
                .call_method(
                    &bitmap,
                    jni::jni_str!("compress"),
                    jni::jni_sig!(
                        "(Landroid/graphics/Bitmap$CompressFormat;ILjava/io/OutputStream;)Z"
                    ),
                    &[
                        JValue::Object(&png_format),
                        JValue::Int(100),
                        JValue::Object(&baos),
                    ],
                )?
                .z()?;
            if !compressed {
                return Err("PDF page compression failed.".into());
            }
            let bytes_obj: JObject = env
                .call_method(
                    &baos,
                    jni::jni_str!("toByteArray"),
                    jni::jni_sig!("()[B"),
                    &[],
                )?
                .l()?;
            // SAFETY: toByteArray() just returned this byte array.
            let bytes: JByteArray = unsafe { JByteArray::from_raw(env, bytes_obj.as_raw()) };
            let len = bytes.len(env)?;
            let mut buf = vec![0i8; len as usize];
            bytes.get_region(env, 0, &mut buf)?;
            let _ = env.call_method(&bitmap, jni::jni_str!("recycle"), jni::jni_sig!("()V"), &[]);
            Ok(buf.into_iter().map(|b| b as u8).collect())
        })();
        let _ = env.call_method(&page_obj, jni::jni_str!("close"), jni::jni_sig!("()V"), &[]);
        let _ = env.call_method(&renderer, jni::jni_str!("close"), jni::jni_sig!("()V"), &[]);
        let _ = env.call_method(&fd, jni::jni_str!("close"), jni::jni_sig!("()V"), &[]);
        result
    });
    match &result {
        Ok(bytes) => jlog(
            4,
            format!(
                "render_pdf_page_png ok: {path} p{page} {} bytes",
                bytes.len()
            ),
        ),
        Err(e) => jlog(
            6,
            format!("render_pdf_page_png failed: {path} p{page}: {e}"),
        ),
    }
    result
}
