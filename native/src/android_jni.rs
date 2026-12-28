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
static ACTIVITY: std::sync::RwLock<usize> = std::sync::RwLock::new(0);
static REPAINT_CTX: OnceLock<eframe::egui::Context> = OnceLock::new();
#[cfg(target_os = "android")]
static MANAGED_IMPORTS_DIR: OnceLock<std::path::PathBuf> = OnceLock::new();
static PAUSE_UI_SNAPSHOT: OnceLock<std::sync::Mutex<Option<(std::path::PathBuf, crate::store::PersistedUiState)>>> =
    OnceLock::new();

/// Register the `egui::Context` so Android system Back/Notification callbacks
/// wake the event loop immediately when the app is idle.
pub fn register_repaint_ctx(ctx: eframe::egui::Context) {
    let _ = REPAINT_CTX.set(ctx);
}

/// Update the latest UI snapshot flushed synchronously inside `MainActivity.onPause()`.
pub fn update_pause_ui_snapshot(store: &crate::store::Store, state: &crate::store::PersistedUiState) {
    #[cfg(target_os = "android")]
    {
        let slot = PAUSE_UI_SNAPSHOT.get_or_init(|| std::sync::Mutex::new(None));
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some((store.ui_state_file_path(), state.clone()));
    }
    #[cfg(not(target_os = "android"))]
    let _ = (store, state);
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_com_wordhunter_app_MainActivity_nativeRequestRepaint(
    _env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
) {
    if let Some(ctx) = REPAINT_CTX.get() {
        ctx.request_repaint();
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_com_wordhunter_app_MainActivity_nativeFlushOnPause(
    _env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
) {
    if let Some(slot) = PAUSE_UI_SNAPSHOT.get() {
        if let Some((path, state)) = slot.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            crate::store::Store::save_ui_state_to_path(&path, &state);
        }
    }
    crate::store::flush_global_writer_bounded(std::time::Duration::from_millis(1500));
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_com_wordhunter_app_MainActivity_nativeOnTrimMemory(
    _env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jclass,
) {
    crate::offline_translator::evict_cached_models();
    crate::android_ocr::evict_cached_engines();
}

/// Seed the VM pointer and the Activity jobject (called from `android_main`
/// before the event loop consumes the app).
pub fn init(vm_ptr: usize, activity_ptr: usize) {
    let _ = JAVA_VM.set(vm_ptr);
    *ACTIVITY.write().unwrap_or_else(|e| e.into_inner()) = activity_ptr;
}

/// Clear the stored Activity pointer when `android_main` exits so background
/// threads cannot touch a destroyed Activity jobject.
pub fn shutdown() {
    *ACTIVITY.write().unwrap_or_else(|e| e.into_inner()) = 0;
}

fn activity_jobject_raw() -> Option<jni::sys::jobject> {
    let activity = *ACTIVITY.read().unwrap_or_else(|e| e.into_inner());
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
/// Android.
pub fn jlog(prio: i32, msg: String) {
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
    // Permanently attaches thread via TLS (auto-detaches on exit) instead of
    // paying AttachCurrentThread/DetachCurrentThread 300-960x/sec.
    vm.attach_current_thread(f).map_err(|e| e.to_string())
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

/// Load `com.wordhunter.app.MainActivity` through the activity's own
/// classloader (attached threads resolve `find_class` against the
/// boot classpath, which cannot see the app dex).
fn main_activity_class<'a>(
    env: &mut jni::Env<'a>,
    activity: &jni::objects::JObject,
) -> Result<jni::objects::JClass<'a>, jni::errors::Error> {
    use jni::objects::JClass;
    use jni::JValue;

    let loader = env
        .call_method(
            activity,
            jni::jni_str!("getClassLoader"),
            jni::jni_sig!("()Ljava/lang/ClassLoader;"),
            &[],
        )?
        .l()?;
    let name = env.new_string("com.wordhunter.app.MainActivity")?;
    let cls_obj = env
        .call_method(
            &loader,
            jni::jni_str!("loadClass"),
            jni::jni_sig!("(Ljava/lang/String;)Ljava/lang/Class;"),
            &[JValue::Object(&name)],
        )?
        .l()?;
    // SAFETY: loadClass just returned this class object.
    Ok(unsafe { JClass::from_raw(env, cls_obj.as_raw()) })
}

/// Request codes shared with `MainActivity` (picker results land in
/// its static `pickerResultUri` field; see android-picker source).
const PICKER_REQUEST_CODE: i32 = 0xAC71;
const PICKER_CREATE_REQUEST_CODE: i32 = 0xAC72;

static PICKER_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn picker_tag_slot() -> &'static std::sync::Mutex<Option<String>> {
    static TAG: OnceLock<std::sync::Mutex<Option<String>>> = OnceLock::new();
    TAG.get_or_init(|| std::sync::Mutex::new(None))
}

/// Safely convert a `JString` to an owned Rust `String` without panicking
/// on modified UTF-8 or JNI errors.
fn try_to_string(env: &mut jni::Env, s: &jni::objects::JString) -> Option<String> {
    s.try_to_string(env).ok()
}

/// Clear any pending JNI exception before invoking a cleanup method so
/// `close()` / `recycle()` runs cleanly.
fn close_safely(env: &mut jni::Env, obj: &jni::objects::JObject, method: &jni::strings::JNIStr) {
    let _ = env.exception_clear();
    let _ = env.call_method(obj, method, jni::jni_sig!("()V"), &[]);
    let _ = env.exception_clear();
}

fn read_picker_field(
    env: &mut jni::Env,
    activity: &jni::objects::JObject,
) -> Result<Option<String>, jni::errors::Error> {
    use jni::objects::JString;

    let cls = main_activity_class(env, activity)?;
    let obj = env
        .get_static_field(
            &cls,
            jni::jni_str!("pickerResultUri"),
            jni::jni_sig!("Ljava/lang/String;"),
        )?
        .l()?;
    if obj.is_null() {
        Ok(None)
    } else {
        // SAFETY: static field type is String (checked by signature).
        let s: JString = unsafe { JString::from_raw(env, obj.as_raw()) };
        Ok(try_to_string(env, &s))
    }
}

fn clear_picker_field(
    env: &mut jni::Env,
    activity: &jni::objects::JObject,
) -> Result<(), jni::errors::Error> {
    use jni::objects::JObject;
    use jni::JValue;

    let cls = main_activity_class(env, activity)?;
    let null_obj = JObject::default();
    env.set_static_field(
        &cls,
        jni::jni_str!("pickerResultUri"),
        jni::jni_sig!("Ljava/lang/String;"),
        JValue::Object(&null_obj),
    )
}

/// Launch the system document picker (`ACTION_OPEN_DOCUMENT`) for
/// one file of `mime` type, tagged so only the caller consumes it.
pub fn open_document_picker_for(tag: &str, mime: &str) -> bool {
    let result = with_env(|env| -> Result<(), Box<dyn std::error::Error>> {
        use jni::objects::JObject;
        use jni::JValue;

        let activity_raw = activity_jobject_raw()
            .ok_or::<Box<dyn std::error::Error>>("no activity jobject".into())?;
        let activity = unsafe { JObject::from_raw(env, activity_raw) };
        clear_picker_field(env, &activity)?;
        let intent_class = env.find_class(jni::jni_str!("android/content/Intent"))?;
        let action = env.new_string("android.intent.action.OPEN_DOCUMENT")?;
        let intent: JObject = env.new_object(
            &intent_class,
            jni::jni_sig!("(Ljava/lang/String;)V"),
            &[JValue::Object(&action)],
        )?;
        let category = env.new_string("android.intent.category.OPENABLE")?;
        let _ = env
            .call_method(
                &intent,
                jni::jni_str!("addCategory"),
                jni::jni_sig!("(Ljava/lang/String;)Landroid/content/Intent;"),
                &[JValue::Object(&category)],
            )?
            .l()?;
        let mime_str = env.new_string(mime)?;
        let _ = env
            .call_method(
                &intent,
                jni::jni_str!("setType"),
                jni::jni_sig!("(Ljava/lang/String;)Landroid/content/Intent;"),
                &[JValue::Object(&mime_str)],
            )?
            .l()?;
        env.call_method(
            &activity,
            jni::jni_str!("startActivityForResult"),
            jni::jni_sig!("(Landroid/content/Intent;I)V"),
            &[JValue::Object(&intent), JValue::Int(PICKER_REQUEST_CODE)],
        )?
        .v()?;
        Ok(())
    });
    match &result {
        Ok(()) => {
            *picker_tag_slot().lock().unwrap_or_else(|e| e.into_inner()) = Some(tag.to_string());
            PICKER_PENDING.store(true, std::sync::atomic::Ordering::SeqCst);
            jlog(4, format!("open_document_picker_for tag={tag} mime={mime}"));
            true
        }
        Err(e) => {
            jlog(6, format!("open_document_picker_for tag={tag} failed: {e}"));
            false
        }
    }
}

/// Launch the system save-document picker (`ACTION_CREATE_DOCUMENT`)
/// tagged so only the caller consumes the destination URI.
pub fn create_document_picker_for(tag: &str, default_filename: &str, mime: &str) -> bool {
    let result = with_env(|env| -> Result<(), Box<dyn std::error::Error>> {
        use jni::objects::JObject;
        use jni::JValue;

        let activity_raw = activity_jobject_raw()
            .ok_or::<Box<dyn std::error::Error>>("no activity jobject".into())?;
        let activity = unsafe { JObject::from_raw(env, activity_raw) };
        clear_picker_field(env, &activity)?;
        let intent_class = env.find_class(jni::jni_str!("android/content/Intent"))?;
        let action = env.new_string("android.intent.action.CREATE_DOCUMENT")?;
        let intent: JObject = env.new_object(
            &intent_class,
            jni::jni_sig!("(Ljava/lang/String;)V"),
            &[JValue::Object(&action)],
        )?;
        let category = env.new_string("android.intent.category.OPENABLE")?;
        let _ = env
            .call_method(
                &intent,
                jni::jni_str!("addCategory"),
                jni::jni_sig!("(Ljava/lang/String;)Landroid/content/Intent;"),
                &[JValue::Object(&category)],
            )?
            .l()?;
        let mime_str = env.new_string(mime)?;
        let _ = env
            .call_method(
                &intent,
                jni::jni_str!("setType"),
                jni::jni_sig!("(Ljava/lang/String;)Landroid/content/Intent;"),
                &[JValue::Object(&mime_str)],
            )?
            .l()?;
        let extra_title = env.new_string("android.intent.extra.TITLE")?;
        let filename_str = env.new_string(default_filename)?;
        let _ = env
            .call_method(
                &intent,
                jni::jni_str!("putExtra"),
                jni::jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;"),
                &[JValue::Object(&extra_title), JValue::Object(&filename_str)],
            )?
            .l()?;
        env.call_method(
            &activity,
            jni::jni_str!("startActivityForResult"),
            jni::jni_sig!("(Landroid/content/Intent;I)V"),
            &[
                JValue::Object(&intent),
                JValue::Int(PICKER_CREATE_REQUEST_CODE),
            ],
        )?
        .v()?;
        Ok(())
    });
    match &result {
        Ok(()) => {
            *picker_tag_slot().lock().unwrap_or_else(|e| e.into_inner()) = Some(tag.to_string());
            PICKER_PENDING.store(true, std::sync::atomic::Ordering::SeqCst);
            jlog(
                4,
                format!("create_document_picker_for tag={tag} name={default_filename} mime={mime}"),
            );
            true
        }
        Err(e) => {
            jlog(
                6,
                format!("create_document_picker_for tag={tag} failed: {e}"),
            );
            false
        }
    }
}

/// Launch the system document picker (`ACTION_OPEN_DOCUMENT`) for
/// one file of `mime` type.
pub fn open_document_picker(mime: &str) -> bool {
    open_document_picker_for("default", mime)
}

/// Poll for the tagged document-picker outcome; returns `None` when
/// no picker is pending or when the pending request belongs to a
/// different tag.
pub fn poll_document_picker_for(tag: &str) -> Option<Result<String, String>> {
    if !PICKER_PENDING.load(std::sync::atomic::Ordering::SeqCst) {
        return None;
    }
    let matches_tag = picker_tag_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_deref()
        == Some(tag);
    if !matches_tag {
        return None;
    }
    let outcome = poll_document_picker();
    if outcome.is_some() {
        *picker_tag_slot().lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    outcome
}

/// Poll for the document-picker outcome: `None` while pending (or no
/// picker was launched), `Some(Err(_))` when the picker was cancelled
/// or errored, `Some(Ok(uri))` with the picked content URI. Consumes
/// the pending state.
pub fn poll_document_picker() -> Option<Result<String, String>> {
    if !PICKER_PENDING.load(std::sync::atomic::Ordering::SeqCst) {
        return None;
    }
    let polled = with_env(
        |env| -> Result<Option<String>, Box<dyn std::error::Error>> {
            use jni::objects::JObject;

            let activity_raw = activity_jobject_raw()
                .ok_or::<Box<dyn std::error::Error>>("no activity jobject".into())?;
            let activity = unsafe { JObject::from_raw(env, activity_raw) };
            let value = read_picker_field(env, &activity)?;
            if value.is_some() {
                clear_picker_field(env, &activity)?;
            }
            Ok(value)
        },
    );
    match polled {
        Ok(Some(uri)) => {
            PICKER_PENDING.store(false, std::sync::atomic::Ordering::SeqCst);
            *picker_tag_slot().lock().unwrap_or_else(|e| e.into_inner()) = None;
            if uri.is_empty() {
                Some(Err("picker cancelled".to_string()))
            } else {
                Some(Ok(uri))
            }
        }
        Ok(None) => None,
        Err(e) => {
            PICKER_PENDING.store(false, std::sync::atomic::Ordering::SeqCst);
            *picker_tag_slot().lock().unwrap_or_else(|e| e.into_inner()) = None;
            jlog(6, format!("poll_document_picker failed: {e}"));
            Some(Err(e.to_string()))
        }
    }
}

/// Write `bytes` to a `CREATE_DOCUMENT`-granted content URI via
/// `ContentResolver.openOutputStream(uri, "wt")` (falling back to
/// `openOutputStream(uri)`), streaming in 64 KiB chunks.
pub fn write_bytes_to_picker_uri(uri: &str, bytes: &[u8]) -> Result<(), String> {
    let result = with_env(|env| -> Result<(), Box<dyn std::error::Error>> {
        use jni::objects::{JByteArray, JObject};
        use jni::JValue;

        let activity_raw = activity_jobject_raw()
            .ok_or::<Box<dyn std::error::Error>>("no activity jobject".into())?;
        let activity = unsafe { JObject::from_raw(env, activity_raw) };
        let resolver: JObject = env
            .call_method(
                &activity,
                jni::jni_str!("getContentResolver"),
                jni::jni_sig!("()Landroid/content/ContentResolver;"),
                &[],
            )?
            .l()?;
        let uri_class = env.find_class(jni::jni_str!("android/net/Uri"))?;
        let uri_str = env.new_string(uri)?;
        let uri_obj: JObject = env
            .call_static_method(
                &uri_class,
                jni::jni_str!("parse"),
                jni::jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"),
                &[JValue::Object(&uri_str)],
            )?
            .l()?;
        let mode_wt = env.new_string("wt")?;
        let stream: JObject = match env.call_method(
            &resolver,
            jni::jni_str!("openOutputStream"),
            jni::jni_sig!("(Landroid/net/Uri;Ljava/lang/String;)Ljava/io/OutputStream;"),
            &[JValue::Object(&uri_obj), JValue::Object(&mode_wt)],
        ) {
            Ok(v) => {
                let s = v.l()?;
                if !s.is_null() {
                    s
                } else {
                    env.call_method(
                        &resolver,
                        jni::jni_str!("openOutputStream"),
                        jni::jni_sig!("(Landroid/net/Uri;)Ljava/io/OutputStream;"),
                        &[JValue::Object(&uri_obj)],
                    )?
                    .l()?
                }
            }
            Err(_) => {
                env.exception_clear();
                env.call_method(
                    &resolver,
                    jni::jni_str!("openOutputStream"),
                    jni::jni_sig!("(Landroid/net/Uri;)Ljava/io/OutputStream;"),
                    &[JValue::Object(&uri_obj)],
                )?
                .l()?
            }
        };
        if stream.is_null() {
            return Err("openOutputStream returned null".into());
        }
        let write_res = (|| -> Result<(), Box<dyn std::error::Error>> {
            const CHUNK: usize = 64 * 1024;
            let arr: JByteArray = env.new_byte_array(CHUNK)?;
            let mut signed = vec![0i8; CHUNK];
            for chunk in bytes.chunks(CHUNK) {
                for (dst, src) in signed[..chunk.len()].iter_mut().zip(chunk.iter()) {
                    *dst = *src as i8;
                }
                arr.set_region(env, 0, &signed[..chunk.len()])?;
                env.call_method(
                    &stream,
                    jni::jni_str!("write"),
                    jni::jni_sig!("([BII)V"),
                    &[
                        JValue::Object(&arr),
                        JValue::Int(0),
                        JValue::Int(chunk.len() as i32),
                    ],
                )?
                .v()?;
            }
            env.call_method(&stream, jni::jni_str!("flush"), jni::jni_sig!("()V"), &[])?
                .v()?;
            Ok(())
        })();
        close_safely(env, &stream, jni::jni_str!("close"));
        write_res
    });
    match &result {
        Ok(()) => jlog(
            4,
            format!(
                "write_bytes_to_picker_uri ok: {uri} ({} bytes)",
                bytes.len()
            ),
        ),
        Err(e) => jlog(6, format!("write_bytes_to_picker_uri failed: {uri}: {e}")),
    }
    result.map_err(|e| e.to_string())
}

/// Speak `text` via Android platform `TextToSpeech` on `MainActivity`.
pub fn speak_tts_android(text: &str, lang: &str, rate: f32) -> Result<(), String> {
    speak_tts_android_with_voice(text, lang, rate, "")
}

/// Speak `text` via Android platform `TextToSpeech` with an optional voice name override.
pub fn speak_tts_android_with_voice(
    text: &str,
    lang: &str,
    rate: f32,
    voice: &str,
) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        let result = with_env(|env| -> Result<bool, Box<dyn std::error::Error>> {
            use jni::objects::JObject;
            use jni::JValue;

            let activity_raw = activity_jobject_raw()
                .ok_or::<Box<dyn std::error::Error>>("no activity jobject".into())?;
            let activity = unsafe { JObject::from_raw(env, activity_raw) };
            let text_str = env.new_string(text)?;
            let lang_str = env.new_string(lang)?;
            let voice_str = env.new_string(voice)?;
            let ok = env
                .call_method(
                    &activity,
                    jni::jni_str!("speakTtsWithVoice"),
                    jni::jni_sig!("(Ljava/lang/String;Ljava/lang/String;FLjava/lang/String;)Z"),
                    &[
                        JValue::Object(&text_str),
                        JValue::Object(&lang_str),
                        JValue::Float(rate),
                        JValue::Object(&voice_str),
                    ],
                )?
                .z()?;
            Ok(ok)
        });
        return match result {
            Ok(true) => {
                jlog(
                    4,
                    format!("speak_tts_android_with_voice ok: lang={lang} rate={rate:.2}"),
                );
                Ok(())
            }
            Ok(false) => {
                jlog(
                    5,
                    format!("speak_tts_android_with_voice returned false: lang={lang} rate={rate:.2}"),
                );
                Err("Android TTS is not ready or language is unsupported.".to_string())
            }
            Err(e) => {
                jlog(6, format!("speak_tts_android_with_voice failed: {e}"));
                Err(e.to_string())
            }
        };
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (text, lang, rate, voice);
        Err("Android TTS is unavailable on this platform.".to_string())
    }
}

/// Start a continuous sentence queue on Android `TextToSpeech` (advances in the background).
pub fn speak_tts_queue_android(
    sentences: &[String],
    start_index: usize,
    lang: &str,
    rate: f32,
    voice: &str,
) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        if sentences.is_empty() || start_index >= sentences.len() || start_index > i32::MAX as usize
        {
            return Err("Nothing to speak.".to_string());
        }
        let result = with_env(|env| -> Result<bool, Box<dyn std::error::Error>> {
            use jni::objects::{JObject, JObjectArray, JString};
            use jni::JValue;

            let activity_raw = activity_jobject_raw()
                .ok_or::<Box<dyn std::error::Error>>("no activity jobject".into())?;
            let activity = unsafe { JObject::from_raw(env, activity_raw) };
            let empty = env.new_string("")?;
            let arr = JObjectArray::<JString>::new(env, sentences.len(), &empty)?;
            for (chunk_idx, chunk) in sentences.chunks(64).enumerate() {
                let base = chunk_idx * 64;
                env.with_local_frame(80, |env| -> Result<(), jni::errors::Error> {
                    for (offset, sentence) in chunk.iter().enumerate() {
                        let s = env.new_string(sentence)?;
                        arr.set_element(env, base + offset, &s)?;
                    }
                    Ok(())
                })?;
            }
            let lang_str = env.new_string(lang)?;
            let voice_str = env.new_string(voice)?;
            let ok = env
                .call_method(
                    &activity,
                    jni::jni_str!("speakTtsQueue"),
                    jni::jni_sig!(
                        "([Ljava/lang/String;ILjava/lang/String;FLjava/lang/String;)Z"
                    ),
                    &[
                        JValue::Object(&arr),
                        JValue::Int(start_index as i32),
                        JValue::Object(&lang_str),
                        JValue::Float(rate),
                        JValue::Object(&voice_str),
                    ],
                )?
                .z()?;
            Ok(ok)
        });
        return match result {
            Ok(true) => {
                jlog(
                    4,
                    format!(
                        "speak_tts_queue_android ok: count={} start={start_index} lang={lang} rate={rate:.2}",
                        sentences.len()
                    ),
                );
                Ok(())
            }
            Ok(false) => {
                jlog(
                    5,
                    format!("speak_tts_queue_android returned false: lang={lang} rate={rate:.2}"),
                );
                Err("Android TTS is not ready or language is unsupported.".to_string())
            }
            Err(e) => {
                jlog(6, format!("speak_tts_queue_android failed: {e}"));
                Err(e.to_string())
            }
        };
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (sentences, start_index, lang, rate, voice);
        Err("Android TTS is unavailable on this platform.".to_string())
    }
}

/// Current Android background TTS queue state `(index, generation)` (`-1` when inactive).
pub fn get_tts_queue_state_android() -> (i32, i32) {
    #[cfg(target_os = "android")]
    {
        return with_env(|env| -> Result<(i32, i32), jni::errors::Error> {
            use jni::objects::{JIntArray, JObject};
            let Some(activity_raw) = activity_jobject_raw() else {
                return Ok((-1, 0));
            };
            let activity = unsafe { JObject::from_raw(env, activity_raw) };
            let obj = env
                .call_method(
                    &activity,
                    jni::jni_str!("getTtsQueueState"),
                    jni::jni_sig!("()[I"),
                    &[],
                )?
                .l()?;
            if obj.is_null() {
                return Ok((-1, 0));
            }
            let arr: JIntArray = unsafe { JIntArray::from_raw(env, obj.as_raw()) };
            let mut buf = [-1i32, 0i32];
            let len = (arr.len(env)? as usize).min(2);
            arr.get_region(env, 0, &mut buf[..len])?;
            Ok((buf[0], buf[1]))
        })
        .unwrap_or((-1, 0));
    }
    #[cfg(not(target_os = "android"))]
    (-1, 0)
}

/// Query installed Android TTS voices matching `lang` as `(name, locale_tag, is_network)`.
pub fn list_tts_voices_android(lang: &str) -> Vec<(String, String, bool)> {
    #[cfg(target_os = "android")]
    {
        let raw = with_env(|env| -> Result<Option<String>, jni::errors::Error> {
            use jni::objects::{JObject, JString};
            use jni::JValue;
            let Some(activity_raw) = activity_jobject_raw() else {
                return Ok(None);
            };
            let activity = unsafe { JObject::from_raw(env, activity_raw) };
            let lang_str = env.new_string(lang)?;
            let obj = env
                .call_method(
                    &activity,
                    jni::jni_str!("getTtsVoices"),
                    jni::jni_sig!("(Ljava/lang/String;)Ljava/lang/String;"),
                    &[JValue::Object(&lang_str)],
                )?
                .l()?;
            if obj.is_null() {
                return Ok(None);
            }
            let s: JString = unsafe { JString::from_raw(env, obj.as_raw()) };
            Ok(try_to_string(env, &s).filter(|v| !v.is_empty()))
        })
        .ok()
        .flatten();
        let Some(raw) = raw else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for line in raw.lines() {
            let mut parts = line.split('\t');
            let Some(name) = parts.next().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let locale = parts.next().unwrap_or("").trim().to_string();
            let is_network = parts.next().map(str::trim) == Some("1");
            out.push((name.to_string(), locale, is_network));
        }
        return out;
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = lang;
        Vec::new()
    }
}

/// Stop any ongoing Android `TextToSpeech` utterance.
pub fn stop_tts_android() {
    let _ = with_env(|env| -> Result<(), jni::errors::Error> {
        use jni::objects::JObject;

        if let Some(activity_raw) = activity_jobject_raw() {
            let activity = unsafe { JObject::from_raw(env, activity_raw) };
            env.call_method(
                &activity,
                jni::jni_str!("stopTts"),
                jni::jni_sig!("()V"),
                &[],
            )?
            .v()?;
        }
        Ok(())
    });
}

/// True while Android `TextToSpeech` is actively speaking.
pub fn is_tts_speaking_android() -> bool {
    with_env(|env| -> Result<bool, jni::errors::Error> {
        use jni::objects::JObject;

        let Some(activity_raw) = activity_jobject_raw() else {
            return Ok(false);
        };
        let activity = unsafe { JObject::from_raw(env, activity_raw) };
        env.call_method(
            &activity,
            jni::jni_str!("isTtsSpeaking"),
            jni::jni_sig!("()Z"),
            &[],
        )?
        .z()
    })
    .unwrap_or(false)
}

fn sanitize_import_filename(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('.').to_string();
    if cleaned.is_empty() {
        "imported-file".to_string()
    } else {
        cleaned
    }
}

fn extension_for_mime(mime: &str) -> &'static str {
    match mime {
        "application/pdf" => "pdf",
        "application/epub+zip" => "epub",
        "application/zip" => "zip",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "text/plain" => "txt",
        "text/tab-separated-values" => "tsv",
        "application/x-yaml" | "text/yaml" => "yaml",
        "text/x-subrip" => "srt",
        "text/vtt" => "vtt",
        _ => "bin",
    }
}

/// Return the app's managed Android `<files>/imports` directory, cached once resolved.
/// Returns `None` off Android or if the Activity is not yet available.
pub fn managed_imports_dir() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "android")]
    {
        if let Some(dir) = MANAGED_IMPORTS_DIR.get() {
            return Some(dir.clone());
        }
        let fetched = with_env(|env| -> Result<Option<std::path::PathBuf>, jni::errors::Error> {
            use jni::objects::{JObject, JString};

            let Some(activity_raw) = activity_jobject_raw() else {
                return Ok(None);
            };
            let activity = unsafe { JObject::from_raw(env, activity_raw) };
            let files_obj: JObject = env
                .call_method(
                    &activity,
                    jni::jni_str!("getFilesDir"),
                    jni::jni_sig!("()Ljava/io/File;"),
                    &[],
                )?
                .l()?;
            if files_obj.is_null() {
                return Ok(None);
            }
            let files_path_obj: JObject = env
                .call_method(
                    &files_obj,
                    jni::jni_str!("getAbsolutePath"),
                    jni::jni_sig!("()Ljava/lang/String;"),
                    &[],
                )?
                .l()?;
            if files_path_obj.is_null() {
                return Ok(None);
            }
            // SAFETY: getAbsolutePath returns a String.
            let files_path: JString = unsafe { JString::from_raw(env, files_path_obj.as_raw()) };
            Ok(try_to_string(env, &files_path)
                .filter(|s| !s.is_empty())
                .map(|s| std::path::PathBuf::from(s).join("imports")))
        })
        .ok()
        .flatten()?;
        let _ = MANAGED_IMPORTS_DIR.set(fetched.clone());
        return Some(fetched);
    }
    #[cfg(not(target_os = "android"))]
    None
}

/// Copy a picker-granted content URI into the app files dir
/// (`<files>/imports/<display name>`) and return the local path.
/// The copy persists across process death (unlike cacheDir), so PDF
/// books keep a valid `source_path` for page rendering.
pub fn copy_picker_uri_to_file(uri: &str) -> Result<std::path::PathBuf, String> {
    let result = with_env(
        |env| -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
            use jni::objects::{JByteArray, JObject, JString};
            use jni::JValue;
            use std::io::Write;

            let activity_raw = activity_jobject_raw()
                .ok_or::<Box<dyn std::error::Error>>("no activity jobject".into())?;
            let activity = unsafe { JObject::from_raw(env, activity_raw) };
            let resolver: JObject = env
                .call_method(
                    &activity,
                    jni::jni_str!("getContentResolver"),
                    jni::jni_sig!("()Landroid/content/ContentResolver;"),
                    &[],
                )?
                .l()?;
            let uri_class = env.find_class(jni::jni_str!("android/net/Uri"))?;
            let uri_str = env.new_string(uri)?;
            let uri_obj: JObject = env
                .call_static_method(
                    &uri_class,
                    jni::jni_str!("parse"),
                    jni::jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"),
                    &[JValue::Object(&uri_str)],
                )?
                .l()?;
            let null_obj = JObject::default();

            const MAX_IMPORT_BYTES: u64 = 2 * 1024 * 1024 * 1024;
            // Display name (for the extension + title), best effort.
            let mut display_name: Option<String> = None;
            let cursor_opt: Option<JObject> = match env.call_method(
                &resolver,
                jni::jni_str!("query"),
                jni::jni_sig!(
                    "(Landroid/net/Uri;[Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;Ljava/lang/String;)Landroid/database/Cursor;"
                ),
                &[
                    JValue::Object(&uri_obj),
                    JValue::Object(&null_obj),
                    JValue::Object(&null_obj),
                    JValue::Object(&null_obj),
                    JValue::Object(&null_obj),
                ],
            ) {
                Ok(v) => v.l().ok().filter(|c| !c.is_null()),
                Err(_) => {
                    let _ = env.exception_clear();
                    None
                }
            };
            if let Some(cursor) = cursor_opt {
                let query_res = (|| -> Result<Option<String>, jni::errors::Error> {
                    let col_name = env.new_string("_display_name")?;
                    let col_idx = env
                        .call_method(
                            &cursor,
                            jni::jni_str!("getColumnIndex"),
                            jni::jni_sig!("(Ljava/lang/String;)I"),
                            &[JValue::Object(&col_name)],
                        )?
                        .i()?;
                    let has_row = env
                        .call_method(
                            &cursor,
                            jni::jni_str!("moveToFirst"),
                            jni::jni_sig!("()Z"),
                            &[],
                        )?
                        .z()?;
                    if col_idx >= 0 && has_row {
                        let value: JObject = env
                            .call_method(
                                &cursor,
                                jni::jni_str!("getString"),
                                jni::jni_sig!("(I)Ljava/lang/String;"),
                                &[JValue::Int(col_idx)],
                            )?
                            .l()?;
                        if !value.is_null() {
                            // SAFETY: getString returns a String.
                            let s: JString = unsafe { JString::from_raw(env, value.as_raw()) };
                            return Ok(try_to_string(env, &s));
                        }
                    }
                    Ok(None)
                })();
                if let Ok(found) = query_res {
                    display_name = found;
                }
                close_safely(env, &cursor, jni::jni_str!("close"));
            }
            let mime: Option<String> = match env.call_method(
                &resolver,
                jni::jni_str!("getType"),
                jni::jni_sig!("(Landroid/net/Uri;)Ljava/lang/String;"),
                &[JValue::Object(&uri_obj)],
            ) {
                Ok(v) => v.l().ok().filter(|o| !o.is_null()).and_then(|obj| {
                    // SAFETY: getType returns a String.
                    let s: JString = unsafe { JString::from_raw(env, obj.as_raw()) };
                    try_to_string(env, &s)
                }),
                Err(_) => {
                    let _ = env.exception_clear();
                    None
                }
            };

            let filename = match &display_name {
                Some(name) if name.contains('.') => sanitize_import_filename(name),
                _ => {
                    let ext = mime.as_deref().map(extension_for_mime).unwrap_or("bin");
                    format!("imported-file.{ext}")
                }
            };

            // App files dir via Activity.getFilesDir().getAbsolutePath().
            let files_obj: JObject = env
                .call_method(
                    &activity,
                    jni::jni_str!("getFilesDir"),
                    jni::jni_sig!("()Ljava/io/File;"),
                    &[],
                )?
                .l()?;
            let files_path_obj: JObject = env
                .call_method(
                    &files_obj,
                    jni::jni_str!("getAbsolutePath"),
                    jni::jni_sig!("()Ljava/lang/String;"),
                    &[],
                )?
                .l()?;
            // SAFETY: getAbsolutePath returns a String.
            let files_path: JString = unsafe { JString::from_raw(env, files_path_obj.as_raw()) };
            let files_path_str = try_to_string(env, &files_path)
                .ok_or::<Box<dyn std::error::Error>>("Could not read app files dir".into())?;
            let imports_dir = std::path::PathBuf::from(files_path_str).join("imports");
            #[cfg(target_os = "android")]
            let _ = MANAGED_IMPORTS_DIR.set(imports_dir.clone());
            std::fs::create_dir_all(&imports_dir)?;
            prune_stale_imports(&imports_dir);

            let stem = filename
                .rsplit_once('.')
                .map(|(s, _)| s.to_string())
                .unwrap_or_else(|| filename.clone());
            let ext = filename
                .rsplit_once('.')
                .map(|(_, e)| e.to_string())
                .unwrap_or_else(|| "bin".to_string());
            let mut dest = imports_dir.join(&filename);
            let mut counter = 2u32;
            while dest.exists() {
                dest = imports_dir.join(format!("{stem} ({counter}).{ext}"));
                counter += 1;
            }

            let stream: JObject = env
                .call_method(
                    &resolver,
                    jni::jni_str!("openInputStream"),
                    jni::jni_sig!("(Landroid/net/Uri;)Ljava/io/InputStream;"),
                    &[JValue::Object(&uri_obj)],
                )?
                .l()?;
            if stream.is_null() {
                return Err("openInputStream returned null".into());
            }
            let copy_res = (|| -> Result<u64, Box<dyn std::error::Error>> {
                const CHUNK: usize = 64 * 1024;
                let buf: JByteArray = env.new_byte_array(CHUNK)?;
                let mut chunk = vec![0i8; CHUNK];
                let mut bytes = vec![0u8; CHUNK];
                let mut file = std::fs::File::create(&dest)?;
                let mut total: u64 = 0;
                loop {
                    let read = env
                        .call_method(
                            &stream,
                            jni::jni_str!("read"),
                            jni::jni_sig!("([B)I"),
                            &[JValue::Object(&buf)],
                        )?
                        .i()?;
                    if read < 0 {
                        break;
                    }
                    if read > 0 {
                        let n = (read as usize).min(CHUNK);
                        total = total.saturating_add(n as u64);
                        if total > MAX_IMPORT_BYTES {
                            return Err("Imported file exceeds 2 GiB limit.".into());
                        }
                        buf.get_region(env, 0, &mut chunk[..n])?;
                        for (dst, src) in bytes[..n].iter_mut().zip(chunk[..n].iter()) {
                            *dst = *src as u8;
                        }
                        file.write_all(&bytes[..n])?;
                    }
                }
                file.flush()?;
                Ok(total)
            })();
            close_safely(env, &stream, jni::jni_str!("close"));
            let total = match copy_res {
                Ok(total) => total,
                Err(e) => {
                    let _ = std::fs::remove_file(&dest);
                    return Err(e);
                }
            };
            jlog(
                4,
                format!(
                    "copy_picker_uri_to_file: {uri} -> {} ({total} bytes)",
                    dest.display()
                ),
            );
            Ok(dest)
        },
    );
    result.map_err(|e| e.to_string())
}

/// Maximum rendered bitmap pixels (production
/// `ANDROID_PDF_MAX_BITMAP_PIXELS`).
const MAX_BITMAP_PIXELS: i64 = 8_000_000;

/// Return total page count of a local PDF via `MainActivity.getPdfPageCount`.
pub fn get_pdf_page_count_android(path: &str) -> Result<u32, String> {
    #[cfg(target_os = "android")]
    {
        let count = with_env(|env| -> Result<i32, Box<dyn std::error::Error>> {
            use jni::objects::JObject;
            use jni::JValue;
            let activity_raw = activity_jobject_raw()
                .ok_or::<Box<dyn std::error::Error>>("no activity jobject".into())?;
            let activity = unsafe { JObject::from_raw(env, activity_raw) };
            let path_str = env.new_string(path)?;
            let n = env
                .call_method(
                    &activity,
                    jni::jni_str!("getPdfPageCount"),
                    jni::jni_sig!("(Ljava/lang/String;)I"),
                    &[JValue::Object(&path_str)],
                )?
                .i()?;
            Ok(n)
        })
        .map_err(|e| e.to_string())?;
        if count <= 0 {
            Err("Could not open PDF to count pages.".to_string())
        } else {
            Ok(count as u32)
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = path;
        Err("Android PdfRenderer is only available on Android.".to_string())
    }
}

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

        if let Some(activity_raw) = activity_jobject_raw() {
            let activity = unsafe { JObject::from_raw(env, activity_raw) };
            let path_str = env.new_string(path)?;
            match env.call_method(
                &activity,
                jni::jni_str!("renderPdfPageCached"),
                jni::jni_sig!("(Ljava/lang/String;II)[B"),
                &[
                    JValue::Object(&path_str),
                    JValue::Int(page as i32 - 1),
                    JValue::Int(dpi as i32),
                ],
            ) {
                Ok(val) => {
                    if let Ok(obj) = val.l() {
                        if !obj.is_null() {
                            // SAFETY: renderPdfPageCached returns byte[].
                            let bytes: JByteArray = unsafe { JByteArray::from_raw(env, obj.as_raw()) };
                            let len = bytes.len(env)?;
                            if len > 0 {
                                let mut buf = vec![0i8; len as usize];
                                bytes.get_region(env, 0, &mut buf)?;
                                return Ok(buf.into_iter().map(|b| b as u8).collect());
                            }
                        }
                    }
                    // Method exists and returned null (corrupt/out-of-range page): do NOT double-render.
                    return Err("PDF page could not be rendered.".into());
                }
                Err(_) => {
                    let _ = env.exception_clear();
                }
            }
        }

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

        // PdfRenderer(fd); ensure fd is closed if PdfRenderer construction fails.
        let renderer_class = env.find_class(jni::jni_str!("android/graphics/pdf/PdfRenderer"))?;
        let renderer: JObject = match env.new_object(
            &renderer_class,
            jni::jni_sig!("(Landroid/os/ParcelFileDescriptor;)V"),
            &[JValue::Object(&fd)],
        ) {
            Ok(r) => r,
            Err(e) => {
                close_safely(env, &fd, jni::jni_str!("close"));
                return Err(e.into());
            }
        };
        let page_count = match env.call_method(
            &renderer,
            jni::jni_str!("getPageCount"),
            jni::jni_sig!("()I"),
            &[],
        ) {
            Ok(v) => v.i()?,
            Err(e) => {
                close_safely(env, &renderer, jni::jni_str!("close"));
                close_safely(env, &fd, jni::jni_str!("close"));
                return Err(e.into());
            }
        };
        let page_index = page as i32 - 1;
        if page_index < 0 || page_index >= page_count {
            close_safely(env, &renderer, jni::jni_str!("close"));
            close_safely(env, &fd, jni::jni_str!("close"));
            return Err("PDF page index is out of range.".into());
        }
        let page_obj: JObject = match env.call_method(
            &renderer,
            jni::jni_str!("openPage"),
            jni::jni_sig!("(I)Landroid/graphics/pdf/PdfRenderer$Page;"),
            &[JValue::Int(page_index)],
        ) {
            Ok(v) => v.l()?,
            Err(e) => {
                close_safely(env, &renderer, jni::jni_str!("close"));
                close_safely(env, &fd, jni::jni_str!("close"));
                return Err(e.into());
            }
        };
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
            // Uniform scaling keeping aspect ratio within 2400px max side and MAX_BITMAP_PIXELS.
            let mut scale = (dpi.clamp(36, 300) as f64) / 72.0;
            let raw_w = (src_w as f64) * scale;
            let raw_h = (src_h as f64) * scale;
            let max_side = raw_w.max(raw_h);
            if max_side > 2400.0 {
                scale *= 2400.0 / max_side;
            }
            let pixels = (src_w as f64 * scale) * (src_h as f64 * scale);
            if pixels > MAX_BITMAP_PIXELS as f64 {
                scale *= (MAX_BITMAP_PIXELS as f64 / pixels).sqrt();
            }
            let target_w_i64 = ((src_w as f64 * scale).round() as i64).max(1);
            let target_h_i64 = ((src_h as f64 * scale).round() as i64).max(1);
            if target_w_i64 > i32::MAX as i64
                || target_h_i64 > i32::MAX as i64
                || target_w_i64.saturating_mul(target_h_i64) > MAX_BITMAP_PIXELS
            {
                return Err("PDF page dimensions are too large to render safely.".into());
            }
            let target_w = target_w_i64 as i32;
            let target_h = target_h_i64 as i32;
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
            let bmp_res = (|| -> Result<Vec<u8>, Box<dyn std::error::Error>> {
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
                Ok(buf.into_iter().map(|b| b as u8).collect())
            })();
            close_safely(env, &bitmap, jni::jni_str!("recycle"));
            bmp_res
        })();
        close_safely(env, &page_obj, jni::jni_str!("close"));
        close_safely(env, &renderer, jni::jni_str!("close"));
        close_safely(env, &fd, jni::jni_str!("close"));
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

/// Remove stale temporary non-PDF files inside `<files>/imports/` older than 24 hours.
fn prune_stale_imports(imports_dir: &std::path::Path) {
    let max_age = std::time::Duration::from_secs(24 * 60 * 60);
    let now = std::time::SystemTime::now();
    let Ok(entries) = std::fs::read_dir(imports_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !matches!(
            ext.to_ascii_lowercase().as_str(),
            "zip" | "txt" | "epub" | "yaml" | "yml" | "tsv" | "srt" | "vtt" | "lua"
        ) {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            if let Ok(modified) = meta.modified() {
                if now.duration_since(modified).is_ok_and(|age| age > max_age) {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
}

/// Copy a picker-granted content URI to app storage on a background thread.
pub fn copy_picker_uri_to_file_async(
    uri: String,
) -> std::sync::mpsc::Receiver<Result<std::path::PathBuf, String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(copy_picker_uri_to_file(&uri));
    });
    rx
}

/// Stream a local file from disk directly into a `CREATE_DOCUMENT` URI in 64 KiB chunks.
pub fn write_file_to_picker_uri_streaming(
    uri: &str,
    src_path: &std::path::Path,
) -> Result<(), String> {
    use std::io::Read;
    let mut file = std::fs::File::open(src_path).map_err(|e| e.to_string())?;
    with_env(|env| -> Result<(), Box<dyn std::error::Error>> {
        use jni::objects::{JByteArray, JObject};
        use jni::JValue;

        let activity_raw = activity_jobject_raw()
            .ok_or::<Box<dyn std::error::Error>>("no activity jobject".into())?;
        let activity = unsafe { JObject::from_raw(env, activity_raw) };
        let resolver: JObject = env
            .call_method(
                &activity,
                jni::jni_str!("getContentResolver"),
                jni::jni_sig!("()Landroid/content/ContentResolver;"),
                &[],
            )?
            .l()?;
        let uri_class = env.find_class(jni::jni_str!("android/net/Uri"))?;
        let uri_str = env.new_string(uri)?;
        let uri_obj: JObject = env
            .call_static_method(
                &uri_class,
                jni::jni_str!("parse"),
                jni::jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"),
                &[JValue::Object(&uri_str)],
            )?
            .l()?;
        let mode_wt = env.new_string("wt")?;
        let stream: JObject = match env.call_method(
            &resolver,
            jni::jni_str!("openOutputStream"),
            jni::jni_sig!("(Landroid/net/Uri;Ljava/lang/String;)Ljava/io/OutputStream;"),
            &[JValue::Object(&uri_obj), JValue::Object(&mode_wt)],
        ) {
            Ok(v) => {
                let s = v.l()?;
                if !s.is_null() {
                    s
                } else {
                    env.call_method(
                        &resolver,
                        jni::jni_str!("openOutputStream"),
                        jni::jni_sig!("(Landroid/net/Uri;)Ljava/io/OutputStream;"),
                        &[JValue::Object(&uri_obj)],
                    )?
                    .l()?
                }
            }
            Err(_) => {
                env.exception_clear();
                env.call_method(
                    &resolver,
                    jni::jni_str!("openOutputStream"),
                    jni::jni_sig!("(Landroid/net/Uri;)Ljava/io/OutputStream;"),
                    &[JValue::Object(&uri_obj)],
                )?
                .l()?
            }
        };
        if stream.is_null() {
            return Err("openOutputStream returned null".into());
        }
        let write_res = (|| -> Result<(), Box<dyn std::error::Error>> {
            const CHUNK: usize = 64 * 1024;
            let arr: JByteArray = env.new_byte_array(CHUNK)?;
            let mut raw = vec![0u8; CHUNK];
            let mut signed = vec![0i8; CHUNK];
            loop {
                let n = file.read(&mut raw)?;
                if n == 0 {
                    break;
                }
                for (dst, src) in signed[..n].iter_mut().zip(raw[..n].iter()) {
                    *dst = *src as i8;
                }
                arr.set_region(env, 0, &signed[..n])?;
                env.call_method(
                    &stream,
                    jni::jni_str!("write"),
                    jni::jni_sig!("([BII)V"),
                    &[JValue::Object(&arr), JValue::Int(0), JValue::Int(n as i32)],
                )?
                .v()?;
            }
            env.call_method(&stream, jni::jni_str!("flush"), jni::jni_sig!("()V"), &[])?
                .v()?;
            Ok(())
        })();
        close_safely(env, &stream, jni::jni_str!("close"));
        write_res
    })
    .map_err(|e| e.to_string())
}

/// Safe-area insets `[top, bottom, left, right, imeBottom]` in physical pixels.
pub fn get_insets_px() -> [i32; 5] {
    #[cfg(target_os = "android")]
    {
        return with_env(|env| -> Result<[i32; 5], jni::errors::Error> {
            use jni::objects::{JIntArray, JObject};
            let Some(activity_raw) = activity_jobject_raw() else {
                return Ok([0; 5]);
            };
            let activity = unsafe { JObject::from_raw(env, activity_raw) };
            let obj = env
                .call_method(
                    &activity,
                    jni::jni_str!("getInsets"),
                    jni::jni_sig!("()[I"),
                    &[],
                )?
                .l()?;
            if obj.is_null() {
                return Ok([0; 5]);
            }
            let arr: JIntArray = unsafe { JIntArray::from_raw(env, obj.as_raw()) };
            let mut buf = [0i32; 5];
            let len = (arr.len(env)? as usize).min(5);
            arr.get_region(env, 0, &mut buf[..len])?;
            Ok(buf)
        })
        .unwrap_or([0; 5]);
    }
    #[cfg(not(target_os = "android"))]
    [0; 5]
}

pub fn consume_back_requested() -> bool {
    #[cfg(target_os = "android")]
    {
        return with_env(|env| -> Result<bool, jni::errors::Error> {
            use jni::objects::JObject;
            let Some(activity_raw) = activity_jobject_raw() else {
                return Ok(false);
            };
            let activity = unsafe { JObject::from_raw(env, activity_raw) };
            env.call_method(
                &activity,
                jni::jni_str!("consumeBackRequested"),
                jni::jni_sig!("()Z"),
                &[],
            )?
            .z()
        })
        .unwrap_or(false);
    }
    #[cfg(not(target_os = "android"))]
    false
}

pub fn move_app_to_back() {
    #[cfg(target_os = "android")]
    {
        let _ = with_env(|env| -> Result<(), jni::errors::Error> {
            use jni::objects::JObject;
            if let Some(activity_raw) = activity_jobject_raw() {
                let activity = unsafe { JObject::from_raw(env, activity_raw) };
                env.call_method(
                    &activity,
                    jni::jni_str!("moveAppToBack"),
                    jni::jni_sig!("()V"),
                    &[],
                )?
                .v()?;
            }
            Ok(())
        });
    }
}

pub fn consume_pause_flush() -> bool {
    #[cfg(target_os = "android")]
    {
        return with_env(|env| -> Result<bool, jni::errors::Error> {
            use jni::objects::JObject;
            let Some(activity_raw) = activity_jobject_raw() else {
                return Ok(false);
            };
            let activity = unsafe { JObject::from_raw(env, activity_raw) };
            env.call_method(
                &activity,
                jni::jni_str!("consumePauseFlush"),
                jni::jni_sig!("()Z"),
                &[],
            )?
            .z()
        })
        .unwrap_or(false);
    }
    #[cfg(not(target_os = "android"))]
    false
}

/// Current Android TTS `onRangeStart` UTF-16 `[start, end]` span, if active.
pub fn get_tts_range() -> Option<(usize, usize)> {
    #[cfg(target_os = "android")]
    {
        return with_env(|env| -> Result<Option<(usize, usize)>, jni::errors::Error> {
            use jni::objects::{JIntArray, JObject};
            let Some(activity_raw) = activity_jobject_raw() else {
                return Ok(None);
            };
            let activity = unsafe { JObject::from_raw(env, activity_raw) };
            let obj = env
                .call_method(
                    &activity,
                    jni::jni_str!("getTtsRange"),
                    jni::jni_sig!("()[I"),
                    &[],
                )?
                .l()?;
            if obj.is_null() {
                return Ok(None);
            }
            let arr: JIntArray = unsafe { JIntArray::from_raw(env, obj.as_raw()) };
            let mut buf = [-1i32; 2];
            arr.get_region(env, 0, &mut buf)?;
            if buf[0] >= 0 && buf[1] > buf[0] {
                Ok(Some((buf[0] as usize, buf[1] as usize)))
            } else {
                Ok(None)
            }
        })
        .unwrap_or(None);
    }
    #[cfg(not(target_os = "android"))]
    None
}

pub fn set_keep_screen_on(on: bool) {
    #[cfg(target_os = "android")]
    {
        let _ = with_env(|env| -> Result<(), jni::errors::Error> {
            use jni::objects::JObject;
            use jni::JValue;
            if let Some(activity_raw) = activity_jobject_raw() {
                let activity = unsafe { JObject::from_raw(env, activity_raw) };
                env.call_method(
                    &activity,
                    jni::jni_str!("setKeepScreenOn"),
                    jni::jni_sig!("(Z)V"),
                    &[JValue::Bool(on)],
                )?
                .v()?;
            }
            Ok(())
        });
    }
    #[cfg(not(target_os = "android"))]
    let _ = on;
}

pub fn show_tts_notification(title: &str) {
    #[cfg(target_os = "android")]
    {
        let _ = with_env(|env| -> Result<(), jni::errors::Error> {
            use jni::objects::JObject;
            use jni::JValue;
            if let Some(activity_raw) = activity_jobject_raw() {
                let activity = unsafe { JObject::from_raw(env, activity_raw) };
                let s = env.new_string(title)?;
                env.call_method(
                    &activity,
                    jni::jni_str!("showTtsNotification"),
                    jni::jni_sig!("(Ljava/lang/String;)V"),
                    &[JValue::Object(&s)],
                )?
                .v()?;
            }
            Ok(())
        });
    }
    #[cfg(not(target_os = "android"))]
    let _ = title;
}

pub fn dismiss_tts_notification() {
    #[cfg(target_os = "android")]
    {
        let _ = with_env(|env| -> Result<(), jni::errors::Error> {
            use jni::objects::JObject;
            if let Some(activity_raw) = activity_jobject_raw() {
                let activity = unsafe { JObject::from_raw(env, activity_raw) };
                env.call_method(
                    &activity,
                    jni::jni_str!("dismissTtsNotification"),
                    jni::jni_sig!("()V"),
                    &[],
                )?
                .v()?;
            }
            Ok(())
        });
    }
}

pub fn consume_tts_stop_requested() -> bool {
    #[cfg(target_os = "android")]
    {
        return with_env(|env| -> Result<bool, jni::errors::Error> {
            use jni::objects::JObject;
            let Some(activity_raw) = activity_jobject_raw() else {
                return Ok(false);
            };
            let activity = unsafe { JObject::from_raw(env, activity_raw) };
            env.call_method(
                &activity,
                jni::jni_str!("consumeTtsStopRequested"),
                jni::jni_sig!("()Z"),
                &[],
            )?
            .z()
        })
        .unwrap_or(false);
    }
    #[cfg(not(target_os = "android"))]
    false
}

pub fn play_tone_motif(tones: &[(f32, u32)], volume: f32) {
    #[cfg(target_os = "android")]
    {
        if tones.is_empty() || volume <= 0.001 {
            return;
        }
        let _ = with_env(|env| -> Result<(), jni::errors::Error> {
            use jni::objects::{JFloatArray, JIntArray, JObject};
            use jni::JValue;
            if let Some(activity_raw) = activity_jobject_raw() {
                let activity = unsafe { JObject::from_raw(env, activity_raw) };
                let freqs: Vec<f32> = tones.iter().map(|(f, _)| *f).collect();
                let durs: Vec<i32> = tones.iter().map(|(_, d)| *d as i32).collect();
                let f_arr: JFloatArray = env.new_float_array(freqs.len())?;
                f_arr.set_region(env, 0, &freqs)?;
                let d_arr: JIntArray = env.new_int_array(durs.len())?;
                d_arr.set_region(env, 0, &durs)?;
                env.call_method(
                    &activity,
                    jni::jni_str!("playToneMotif"),
                    jni::jni_sig!("([F[IF)V"),
                    &[
                        JValue::Object(&f_arr),
                        JValue::Object(&d_arr),
                        JValue::Float(volume.clamp(0.0, 1.0)),
                    ],
                )?
                .v()?;
            }
            Ok(())
        });
    }
    #[cfg(not(target_os = "android"))]
    let _ = (tones, volume);
}

#[cfg(target_os = "android")]
fn call_activity_string_method(method: &jni::strings::JNIStr) -> Option<String> {
    with_env(|env| -> Result<Option<String>, jni::errors::Error> {
        use jni::objects::{JObject, JString};
        let Some(activity_raw) = activity_jobject_raw() else {
            return Ok(None);
        };
        let activity = unsafe { JObject::from_raw(env, activity_raw) };
        let obj = env
            .call_method(&activity, method, jni::jni_sig!("()Ljava/lang/String;"), &[])?
            .l()?;
        if obj.is_null() {
            return Ok(None);
        }
        let s: JString = unsafe { JString::from_raw(env, obj.as_raw()) };
        Ok(try_to_string(env, &s).filter(|v| !v.is_empty()))
    })
    .ok()
    .flatten()
}

#[cfg(target_os = "android")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AndroidImeKey {
    Backspace,
    Delete,
    Enter,
    Tab,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    SelectAll,
    Copy,
    Cut,
}

#[cfg(target_os = "android")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AndroidImeOp {
    Preedit(String),
    Commit(String),
    DeleteSurrounding { before: usize, after: usize },
    Key(AndroidImeKey),
    Paste(String),
}

#[cfg(target_os = "android")]
fn unescape_ime_payload(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Sync Android's hidden `ImeBridgeView` focus and soft-keyboard visibility.
/// `purpose`: `0` = standard text, `1` = password (no suggestions).
#[cfg(target_os = "android")]
pub fn set_ime_focus(field_id: u64, active: bool, purpose: i32, restart: bool) {
    let _ = with_env(|env| -> Result<(), jni::errors::Error> {
        use jni::objects::JObject;
        use jni::JValue;
        let Some(activity_raw) = activity_jobject_raw() else {
            return Ok(());
        };
        let activity = unsafe { JObject::from_raw(env, activity_raw) };
        env.call_method(
            &activity,
            jni::jni_str!("setImeFocus"),
            jni::jni_sig!("(JZIZ)V"),
            &[
                JValue::Long(field_id as i64),
                JValue::Bool(active),
                JValue::Int(purpose),
                JValue::Bool(restart),
            ],
        )?
        .v()?;
        Ok(())
    });
}

/// Drain queued IME operations from `MainActivity.ImeBridgeInputConnection`
/// (preedit, commit, surrounding deletion, editing keys, clipboard paste).
#[cfg(target_os = "android")]
pub fn drain_pending_ime_events() -> Vec<AndroidImeOp> {
    let Some(raw) = call_activity_string_method(jni::jni_str!("drainPendingImeOps")) else {
        return Vec::new();
    };
    let mut ops = Vec::new();
    for line in raw.split('\n') {
        if line.is_empty() {
            continue;
        }
        let Some((tag, rest)) = line.split_once('\t') else {
            continue;
        };
        match tag {
            "P" => ops.push(AndroidImeOp::Preedit(unescape_ime_payload(rest))),
            "C" => ops.push(AndroidImeOp::Commit(unescape_ime_payload(rest))),
            "V" => ops.push(AndroidImeOp::Paste(unescape_ime_payload(rest))),
            "D" => {
                if let Some((b_s, a_s)) = rest.split_once('\t') {
                    let before = b_s.parse::<usize>().unwrap_or(0);
                    let after = a_s.parse::<usize>().unwrap_or(0);
                    if before > 0 || after > 0 {
                        ops.push(AndroidImeOp::DeleteSurrounding { before, after });
                    }
                }
            }
            "K" => {
                let key = match rest {
                    "BACKSPACE" => Some(AndroidImeKey::Backspace),
                    "DELETE" => Some(AndroidImeKey::Delete),
                    "ENTER" => Some(AndroidImeKey::Enter),
                    "TAB" => Some(AndroidImeKey::Tab),
                    "LEFT" => Some(AndroidImeKey::Left),
                    "RIGHT" => Some(AndroidImeKey::Right),
                    "UP" => Some(AndroidImeKey::Up),
                    "DOWN" => Some(AndroidImeKey::Down),
                    "HOME" => Some(AndroidImeKey::Home),
                    "END" => Some(AndroidImeKey::End),
                    "SELECT_ALL" => Some(AndroidImeKey::SelectAll),
                    "COPY" => Some(AndroidImeKey::Copy),
                    "CUT" => Some(AndroidImeKey::Cut),
                    _ => None,
                };
                if let Some(k) = key {
                    ops.push(AndroidImeOp::Key(k));
                }
            }
            _ => {}
        }
    }
    ops
}

/// Consume plain text or URL received via Android `ACTION_SEND` share intent.
pub fn consume_shared_text() -> Option<String> {
    #[cfg(target_os = "android")]
    {
        return call_activity_string_method(jni::jni_str!("consumeSharedText"));
    }
    #[cfg(not(target_os = "android"))]
    None
}

/// Read plain text from Android's system `ClipboardManager`.
/// Only call in response to an explicit user Paste action (avoids Android 12+ access toasts).
pub fn get_clipboard_text() -> Option<String> {
    #[cfg(target_os = "android")]
    {
        return call_activity_string_method(jni::jni_str!("getClipboardText"));
    }
    #[cfg(not(target_os = "android"))]
    None
}

/// Write plain text to Android's system `ClipboardManager`.
pub fn set_clipboard_text(text: &str) -> bool {
    #[cfg(target_os = "android")]
    {
        return with_env(|env| -> Result<bool, jni::errors::Error> {
            use jni::objects::JObject;
            use jni::JValue;
            let Some(activity_raw) = activity_jobject_raw() else {
                return Ok(false);
            };
            let activity = unsafe { JObject::from_raw(env, activity_raw) };
            let s = env.new_string(text)?;
            env.call_method(
                &activity,
                jni::jni_str!("setClipboardText"),
                jni::jni_sig!("(Ljava/lang/String;)Z"),
                &[JValue::Object(&s)],
            )?
            .z()
        })
        .unwrap_or(false);
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = text;
        false
    }
}
