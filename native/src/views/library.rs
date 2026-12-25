//! Library view: summary, search, text list, paste-to-add form, file import.

use crate::app::{View, WordHunterApp};
use crate::model::{now_iso, TextDoc, VocabStatus, WordEntry};
use eframe::egui;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{mpsc, Mutex, MutexGuard, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy)]
struct CachedCardStats {
    words: usize,
    unique_words: usize,
    known_count: usize,
    learning_count: usize,
    new_count: usize,
    known_pct: usize,
    learning_pct: usize,
    new_pct: usize,
}

/// UI state that must survive frames. The views cannot add fields to
/// `WordHunterApp`, so per-view state lives here (single-threaded GUI).
#[derive(Default)]
struct LibraryState {
    search: String,
    new_title: String,
    new_author: String,
    new_tags: String,
    new_level: String,
    new_category: String,
    new_content: String,
    new_cover_url: String,
    new_kind: String,
    pending_source_path: String,
    pending_ocr_pages: Vec<crate::model::PdfOcrPage>,
    pending_ocr_engine: String,
    import_type: String,
    mobile_import_open: bool,
    mobile_filters_open: bool,
    move_open: bool,
    move_id: Option<String>,
    move_target_lang: String,
    stats_cache: HashMap<(String, u64, String), CachedCardStats>,
    cached_rows_sig: Option<(String, u64, String, String, String, String, bool, String, u64)>,
    cached_rows: Vec<RowData>,
    file_import_rx: Option<mpsc::Receiver<BgFileImportOutcome>>,
    file_import_label: String,
    file_import_started: Option<std::time::Instant>,
    file_import_cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pending_ocr_confirm: Option<(std::path::PathBuf, String, String, String)>,
    youtube_url: String,
    confirming_delete: Option<String>,
    /// In-flight WoW post-import auto-translation batch (key -> translation).
    wow_translate_rx: Option<mpsc::Receiver<Vec<(String, String)>>>,
    /// In-flight YouTube caption download (worker thread running
    /// `youtube_captions_with_cues`); polled in `show()` so the UI stays
    /// responsive while yt-dlp runs.
    youtube_rx: Option<
        mpsc::Receiver<Result<(String, Vec<crate::import_formats::SubtitleCue>), String>>,
    >,
    youtube_loading: bool,
    pending_youtube_url: String,
    pending_video_cues: Vec<crate::import_formats::SubtitleCue>,
    /// In-flight YouTube track listing (`youtube_video_tracks` worker);
    /// its result opens the track picker (or downloads a lone track).
    youtube_listing_rx: Option<mpsc::Receiver<Result<crate::import_formats::YtVideoInfo, String>>>,
    youtube_listing: bool,
    youtube_listing_url: String,
    youtube_listing_lang: String,
    /// (title, author, thumbnail_url) from the listing step, applied to
    /// the created book when the download completes.
    youtube_pending_meta: Option<(String, String, String)>,
    youtube_pending_lang: String,
    youtube_pending_url: String,
    /// Track-picker dialog state (production track selection).
    youtube_picker_open: bool,
    youtube_picker_url: String,
    youtube_picker_lang: String,
    youtube_picker_info: Option<crate::import_formats::YtVideoInfo>,
    youtube_picker_selected: usize,
    /// Edit-book dialog drafts (production `edit-modal.ts`): fields
    /// are cloned from the TextDoc on open; `edit_original` is the
    /// joined snapshot used for dirty checks on close.
    edit_open: bool,
    edit_id: Option<String>,
    edit_title: String,
    edit_author: String,
    edit_tags: String,
    edit_level: String,
    edit_category: String,
    edit_cover: String,
    edit_text: String,
    edit_text_readonly: bool,
    edit_original: String,
    edit_confirm_close: bool,
    /// Manage-categories modal state.
    categories_modal_open: bool,
    new_category_draft: String,
    renaming_category: Option<String>,
    rename_category_draft: String,
    confirming_delete_category: Option<String>,
    categories_rev: u64,
    /// Header filters (production `state.filters.library*`): level
    /// ("all" | A1..C2), archive status ("active" | "archived" | "all")
    /// and sort key + reverse toggle.
    level_filter: String,
    archive_filter: String,
    sort_key: String,
    sort_reverse: bool,
    /// Completed background PDF OCR page renders `(book_id, page_idx, image_name)`.
    pdf_bg_render_rxs: Vec<mpsc::Receiver<(String, usize, String)>>,
    /// Book ID active when an `"edit-cover"` or `"edit-book-image"` SAF picker was launched.
    #[cfg(target_os = "android")]
    android_edit_picker_id: Option<String>,
    /// In-flight async Android SAF picker URI copies `(tag, target_edit_id, rx)`.
    #[cfg(target_os = "android")]
    android_copy_rx: Vec<(
        &'static str,
        Option<String>,
        mpsc::Receiver<Result<std::path::PathBuf, String>>,
    )>,
}

static STATE: OnceLock<Mutex<LibraryState>> = OnceLock::new();

/// Close the top-most open Library modal on Android Back press.
/// Returns `true` if a modal was handled, `false` if no modal was open.
#[cfg(target_os = "android")]
pub(crate) fn try_close_modal_on_back() -> bool {
    let mut st = state_lock();
    if st.youtube_picker_open {
        st.youtube_picker_open = false;
        st.youtube_picker_info = None;
        return true;
    }
    if st.categories_modal_open {
        st.categories_modal_open = false;
        st.renaming_category = None;
        st.confirming_delete_category = None;
        return true;
    }
    if st.move_open {
        st.move_open = false;
        st.move_id = None;
        return true;
    }
    if st.edit_open {
        let cur_snap = format!(
            "{}\0{}\0{}\0{}\0{}\0{}\0{}",
            st.edit_title,
            st.edit_author,
            st.edit_tags,
            st.edit_level,
            st.edit_category,
            st.edit_cover,
            st.edit_text
        );
        if cur_snap != st.edit_original && !st.edit_confirm_close {
            st.edit_confirm_close = true;
        } else {
            st.edit_open = false;
            st.edit_id = None;
            st.edit_confirm_close = false;
        }
        return true;
    }
    if st.pending_ocr_confirm.is_some() {
        st.pending_ocr_confirm = None;
        return true;
    }
    if st.mobile_import_open {
        st.mobile_import_open = false;
        return true;
    }
    false
}

fn state_lock() -> MutexGuard<'static, LibraryState> {
    STATE
        .get_or_init(|| Mutex::new(LibraryState::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn bump_categories_rev() {
    let mut st = state_lock();
    st.categories_rev = st.categories_rev.wrapping_add(1);
}

/// `app.t(key)` with a literal fallback when the key is missing.
fn tr(app: &WordHunterApp, key: &str, fallback: &str) -> String {
    let s = app.t(key);
    if s == key {
        fallback.to_string()
    } else {
        s
    }
}

#[derive(Clone)]
struct RowData {
    id: String,
    title: String,
    author: String,
    level: String,
    tags: Vec<String>,
    cover_url: String,
    kind: String,
    page_url: String,
    gutenberg_id: Option<u64>,
    is_builtin: bool,
    description: String,
    words: usize,
    unique_words: usize,
    known_pct: usize,
    learning_pct: usize,
    new_pct: usize,
    /// Occurrence counts behind the percentages (known+ignored combined,
    /// like production's card stats).
    known_count: usize,
    learning_count: usize,
    new_count: usize,
    /// Publication/creation year for the "By date" sort (0 = unknown).
    year: i64,
    archived: bool,
}

/// Remove a managed Android `<files>/imports/*.pdf` file once no remaining book references it.
pub(crate) fn cleanup_managed_android_pdf(
    source_path: &str,
    remaining_texts: &[crate::model::TextDoc],
) {
    #[cfg(target_os = "android")]
    {
        let trimmed = source_path.trim();
        if trimmed.is_empty() || !trimmed.to_ascii_lowercase().ends_with(".pdf") {
            return;
        }
        let path = Path::new(trimmed);
        let Some(imports_dir) = crate::android_jni::managed_imports_dir() else {
            return;
        };
        if path.parent() != Some(imports_dir.as_path()) {
            return;
        }
        if remaining_texts
            .iter()
            .any(|t| t.source_path.trim() == trimmed)
        {
            return;
        }
        let _ = std::fs::remove_file(path);
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (source_path, remaining_texts);
    }
}

/// Remove a managed Android temp file created during a background file import
/// when the import is cancelled, empty, or fails.
fn cleanup_managed_android_import(
    extension: &str,
    source_path: &str,
    remaining_texts: &[crate::model::TextDoc],
) {
    if extension == "pdf" {
        cleanup_managed_android_pdf(source_path, remaining_texts);
    } else {
        #[cfg(target_os = "android")]
        if matches!(extension, "png" | "jpg" | "jpeg" | "webp") && !source_path.is_empty() {
            let _ = std::fs::remove_file(source_path);
        }
    }
}

/// Decode an image with its EXIF orientation applied and re-encode it as an
/// upright PNG so saved OCR page images match `PdfOcrPage` dimensions and boxes 1:1.
fn decode_oriented_image_to_png(raw_bytes: &[u8]) -> Option<Vec<u8>> {
    use image::ImageDecoder as _;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(raw_bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut im = image::DynamicImage::from_decoder(decoder).ok()?;
    im.apply_orientation(orientation);
    let mut buf = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut buf);
    im.write_to(&mut cursor, image::ImageFormat::Png).ok()?;
    Some(buf)
}

fn encode_pdf_cover_data_url(png: &[u8]) -> Option<String> {
    if (png.len() as u64) <= crate::import_formats::EPUB_COVER_MAX_BYTES {
        return Some(format!(
            "data:image/png;base64,{}",
            crate::import_formats::base64_encode(png)
        ));
    }
    let decoded = image::load_from_memory(png).ok()?;
    let resized = if decoded.width() > 600 || decoded.height() > 600 {
        decoded.resize(600, 600, image::imageops::FilterType::Triangle)
    } else {
        decoded
    };
    let mut jpeg = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 82);
    encoder.encode_image(&resized.to_rgb8()).ok()?;
    if (jpeg.len() as u64) > crate::import_formats::EPUB_COVER_MAX_BYTES {
        return None;
    }
    Some(format!(
        "data:image/jpeg;base64,{}",
        crate::import_formats::base64_encode(&jpeg)
    ))
}

fn add_text(
    app: &mut WordHunterApp,
    title: &str,
    author: &str,
    language: &str,
    content: &str,
    kind: &str,
    level: &str,
    cover_url: &str,
    source_path: &str,
    pdf_ocr_pages: Vec<crate::model::PdfOcrPage>,
    pdf_ocr_engine: &str,
) {
    let lang = {
        let lang = language.trim();
        if lang.is_empty() {
            app.current_lang()
        } else {
            lang.to_string()
        }
    };
    let title = {
        let title = title.trim();
        if title.is_empty() {
            tr(app, "library.untitled", "Untitled")
        } else {
            title.to_string()
        }
    };
    let id = format!(
        "t-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let now = now_iso();
    let mut ocr_pages = pdf_ocr_pages;
    let mut final_cover = cover_url.to_string();
    let mut stored_source_path = source_path.to_string();
    // Persist OCR page PNGs (image imports directly into page-001.png, then clear
    // source_path; PDF page 1 eagerly for cover + remaining pages in background).
    if !source_path.trim().is_empty() {
        let lower_src = source_path.to_ascii_lowercase();
        let is_img_src = lower_src.ends_with(".png")
            || lower_src.ends_with(".jpg")
            || lower_src.ends_with(".jpeg")
            || lower_src.ends_with(".webp");
        if !ocr_pages.is_empty() && is_img_src {
            let mut img_written = false;
            if let Ok(raw_bytes) = std::fs::read(source_path) {
                let img_name = "page-001.png".to_string();
                if let Some(png_bytes) = decode_oriented_image_to_png(&raw_bytes) {
                    if app.store.write_book_image(&id, &img_name, &png_bytes).is_ok() {
                        if let Some(p0) = ocr_pages.first_mut() {
                            p0.image_name = img_name;
                        }
                        if final_cover.trim().is_empty() {
                            if let Some(cover_data) = encode_pdf_cover_data_url(&png_bytes) {
                                final_cover = cover_data;
                            }
                        }
                        stored_source_path.clear();
                        img_written = true;
                    }
                }
            }
            if !img_written {
                ocr_pages[0].image_name.clear();
            }
            #[cfg(target_os = "android")]
            let _ = std::fs::remove_file(source_path);
        } else if !ocr_pages.is_empty() && lower_src.ends_with(".pdf") {
            const ANDROID_PDF_BG_RENDER_MAX_PAGES: usize = 50;
            let canonical_page_name = |existing: &str, idx: usize| -> String {
                let t = existing.trim();
                if t.is_empty() {
                    format!("pdf-page-{:04}.png", idx + 1)
                } else {
                    t.to_string()
                }
            };
            let native_dir = app.store.path().parent().map(std::path::Path::to_path_buf);
            let img_name_0 = canonical_page_name(&ocr_pages[0].image_name, 0);
            let page1_on_disk = native_dir
                .as_deref()
                .and_then(|d| crate::store::book_image_path(d, &id, &img_name_0))
                .is_some_and(|p| p.is_file());
            let page1_ok = if page1_on_disk {
                ocr_pages[0].image_name = img_name_0;
                true
            } else if let Ok(png) =
                crate::import_formats::render_pdf_page_png(source_path, 1, 120)
            {
                if app.store.write_book_image(&id, &img_name_0, &png).is_ok() {
                    ocr_pages[0].image_name = img_name_0;
                    if final_cover.trim().is_empty() {
                        if let Some(cover_data) = encode_pdf_cover_data_url(&png) {
                            final_cover = cover_data;
                        }
                    }
                    true
                } else {
                    ocr_pages[0].image_name.clear();
                    false
                }
            } else {
                ocr_pages[0].image_name.clear();
                false
            };

            // Persist remaining PDF page PNGs off the UI thread with exact matching
            // filenames (`pdf-page-{:04}.png`), leaving `ocr_pages[1..].image_name`
            // empty on the initial `TextDoc` until each PNG is actually written on disk
            // and reported back via `pdf_bg_render_rxs`.
            let total_pages = ocr_pages.len();
            let bg_cap = if !page1_ok || total_pages <= 1 {
                1
            } else if cfg!(target_os = "android") {
                total_pages.min(ANDROID_PDF_BG_RENDER_MAX_PAGES)
            } else {
                total_pages
            };
            let mut bg_jobs: Vec<(usize, u32, String)> = Vec::new();
            for (idx, page) in ocr_pages.iter_mut().enumerate().skip(1) {
                let img_name = canonical_page_name(&page.image_name, idx);
                page.image_name.clear();
                if idx < bg_cap {
                    bg_jobs.push((idx, (idx + 1) as u32, img_name));
                }
            }
            if !bg_jobs.is_empty() {
                if let Some(bg_native_dir) = native_dir {
                    let bg_src = source_path.to_string();
                    let bg_id = id.clone();
                    let bg_records_dir = app.store.records_dir().map(std::path::Path::to_path_buf);
                    let bg_device_id = app.store.device_id();
                    let (tx, rx) = mpsc::channel::<(String, usize, String)>();
                    state_lock().pdf_bg_render_rxs.push(rx);
                    std::thread::spawn(move || {
                        let Some(images_dir) = bg_jobs
                            .first()
                            .and_then(|(_, _, name)| {
                                crate::store::book_image_path(&bg_native_dir, &bg_id, name)
                            })
                            .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
                        else {
                            return;
                        };
                        for (page_idx, page_num, img_name) in bg_jobs {
                            if !images_dir.is_dir() {
                                break;
                            }
                            let already_on_disk =
                                crate::store::book_image_path(&bg_native_dir, &bg_id, &img_name)
                                    .is_some_and(|p| p.is_file());
                            let written = if already_on_disk {
                                true
                            } else if let Ok(png) = crate::import_formats::render_pdf_page_png(
                                &bg_src,
                                page_num,
                                120,
                            ) {
                                // Re-check after rendering so deleting the book mid-render
                                // never recreates an orphaned `books/<id>/images/` directory.
                                if !images_dir.is_dir() {
                                    break;
                                }
                                crate::store::write_book_image_detached(
                                    &bg_native_dir,
                                    bg_records_dir.as_deref(),
                                    &bg_device_id,
                                    &bg_id,
                                    &img_name,
                                    &png,
                                )
                                .is_ok()
                            } else {
                                false
                            };
                            if written {
                                let _ = tx.send((bg_id.clone(), page_idx, img_name));
                            }
                        }
                    });
                }
            }
        } else if lower_src.ends_with(".pdf") && final_cover.trim().is_empty() {
            if let Ok(png) = crate::import_formats::render_pdf_page_png(source_path, 1, 120) {
                if let Some(cover_data) = encode_pdf_cover_data_url(&png) {
                    final_cover = cover_data;
                }
            }
        }
    }
    app.data.ensure_profile(&lang, &lang);
    app.data.texts.push(TextDoc {
        id: id.clone(),
        title: title.clone(),
        author: author.trim().to_string(),
        language: lang,
        level: level.trim().to_string(),
        tags: Vec::new(),
        cover_url: final_cover,
        content: content.to_string(),
        source_path: stored_source_path,
        source_url: String::new(),
        page_url: String::new(),
        blurb: String::new(),
        gutenberg_id: None,
        kind: kind.to_string(),
        created_at: now.clone(),
        updated_at: now,
        position_chars: 0,
        pdf_ocr_pages: ocr_pages,
        pdf_ocr_engine: pdf_ocr_engine.to_string(),
        source: String::new(),
        text_url: String::new(),
        experimental: false,
    });
    app.selected_text_id = Some(id);
    app.save();
    app.set_status(format!(
        "{}: {}",
        // The locale string ends with a period ("Text added to library.");
        // trim it so the ": title" suffix does not read "library.: title".
        tr(app, "toast.textAdded", "Text added to library").trim_end_matches('.'),
        title
    ));
    app.goto(View::Reader);
}

/// Import a WordHunterWoW SavedVariables (.lua) file (also reused from Export view).
pub(crate) fn import_wow_addon_file(app: &mut WordHunterApp, path: &Path) {
    import_wow_addon(app, path);
}

/// Import a WordHunterWoW SavedVariables (.lua) file: vocabulary rows merged
/// into the current (German-only, as in production) profile following
/// `mergeWordHunterWowEntry` in `wow-addon-format.ts`.
fn import_wow_addon(app: &mut WordHunterApp, path: &Path) {
    // Production checks the size before the German-profile gate.
    if let Ok(meta) = std::fs::metadata(path) {
        if meta.len() > crate::import_formats::MAX_WOW_IMPORT_BYTES as u64 {
            app.set_status(tr(
                app,
                "toast.wowImportTooLarge",
                "The WordHunterWoW file is too large.",
            ));
            return;
        }
    }
    if app.current_lang() != "de" {
        app.set_status(tr(
            app,
            "toast.wowImportGermanProfile",
            "Select the German learning profile before importing WordHunterWoW words.",
        ));
        return;
    }
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) => {
            app.set_status(format!("Could not import file: {e}"));
            return;
        }
    };
    let source = String::from_utf8_lossy(&bytes);
    let rows = match crate::import_formats::wow_addon_entries(&source) {
        Ok(rows) => rows,
        Err(e) => {
            app.set_status(e);
            return;
        }
    };
    if rows.is_empty() {
        app.set_status(
            tr(
                app,
                "toast.wowImportDone",
                "Imported or updated {count} words from WordHunterWoW.",
            )
            .replace("{count}", "0"),
        );
        return;
    }

    // Production's resolveVocabularyKey: an existing key normalizing to the
    // same canonical key wins over the canonical key itself.
    let mut alias: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    if let Some(profile) = app.data.profile() {
        for key in profile.vocab.keys() {
            let canon = crate::tokenizer::vocabulary_word_key(key, "de");
            if !canon.is_empty() {
                alias.entry(canon).or_insert_with(|| key.clone());
            }
        }
    }

    let mut changed = 0usize;
    // Post-import auto-translation candidates (production
    // `translationKeys`): changed/new entries still lacking a translation.
    let mut translate_candidates: Vec<(String, String)> = Vec::new();
    let mut translate_seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for row in &rows {
        let canonical = crate::tokenizer::vocabulary_word_key(&row.word, "de");
        if canonical.is_empty() {
            continue;
        }
        let profile = app.data.profile_mut();
        let key = if profile.vocab.contains_key(&canonical) {
            canonical.clone()
        } else {
            alias
                .get(&canonical)
                .cloned()
                .unwrap_or_else(|| canonical.clone())
        };
        let existed = profile.vocab.contains_key(&key);
        let entry = profile.vocab.entry(key.clone()).or_insert_with(|| {
            let mut fresh = WordEntry::default();
            fresh.word = row.word.clone();
            fresh
        });
        let before = format!("{entry:?}");
        // Snapshots before this row's merge (production's local*Time values).
        // The native entry has no statusUpdatedAt, so updated_at is the
        // local status clock (production's fallback when it is unset).
        let local_updated_at = entry.updated_at.clone();
        let local_updated_ms = if existed {
            wow_iso_ms(&entry.updated_at)
        } else {
            0
        };
        let local_status_ms = if existed && !entry.status_updated_at.is_empty() {
            wow_iso_ms(&entry.status_updated_at)
        } else {
            local_updated_ms
        };

        let imported_status_ms = row.status_changed_at.saturating_mul(1000);
        if imported_status_ms >= local_status_ms {
            let status_iso = wow_unix_iso(row.status_changed_at);
            if entry.status == row.status {
                if imported_status_ms > local_status_ms {
                    entry.status_updated_at = status_iso.clone();
                }
                if imported_status_ms > local_updated_ms {
                    entry.updated_at = status_iso;
                }
            } else {
                let previous = entry.status;
                entry.status = row.status;
                entry.status_updated_at = status_iso.clone();
                if row.status == VocabStatus::Learning && previous != VocabStatus::Learning {
                    entry.learning_started_at = status_iso.clone();
                    // setEntryStatus -> scheduleFirstLearningReview(entry, statusIso)
                    entry.next_date = wow_next_day(&status_iso);
                }
                entry.updated_at = status_iso;
                if local_updated_ms > imported_status_ms {
                    entry.updated_at = local_updated_at.clone();
                }
            }
        }
        if !row.translation.is_empty()
            && (row.updated_at.saturating_mul(1000) >= local_updated_ms
                || entry.translation.is_empty())
        {
            entry.translation = row.translation.clone();
            entry.translation_source.clear();
            entry.translation_language.clear();
            entry.translation_auto_rejected = false;
            entry.updated_at = wow_unix_iso(row.updated_at);
        }
        if !row.note.is_empty()
            && (row.note_updated_at.saturating_mul(1000) >= local_updated_ms
                || entry.note.is_empty())
        {
            entry.note = row.note.clone();
            entry.updated_at = wow_unix_iso(row.note_updated_at);
        }
        if row.first_seen_at > 0
            && (entry.added_at.is_empty()
                || row.first_seen_at.saturating_mul(1000) < wow_iso_ms(&entry.added_at))
        {
            entry.added_at = wow_unix_iso(row.first_seen_at);
        }
        if row.last_seen_at > 0
            && row.last_seen_at.saturating_mul(1000) >= wow_iso_ms(&entry.last_seen_at)
        {
            entry.last_seen_at = wow_unix_iso(row.last_seen_at);
        }
        if row.encounter_count > 0 {
            entry.encounter_count = entry.encounter_count.max(row.encounter_count as u32);
        }

        let source_context = if !row.context.is_empty() && !row.quest_title.is_empty() {
            format!("[WoW: {}] {}", row.quest_title, row.context)
        } else {
            row.context.clone()
        };
        if let Some(sentence) = wow_sentence_for_word(&source_context, &row.word, &canonical, "de")
        {
            if entry.record_context(&sentence) {
                entry.updated_at = now_iso();
            }
        }

        let row_changed = format!("{entry:?}") != before;
        if row_changed {
            changed += 1;
        }
        // Production collects every non-ignored entry without a translation after merge.
        if (row_changed || !existed)
            && entry.status != VocabStatus::Ignored
            && entry.translation.trim().is_empty()
            && translate_seen.insert(key.clone())
        {
            let word = if entry.word.trim().is_empty() {
                row.word.clone()
            } else {
                entry.word.clone()
            };
            if !word.trim().is_empty() {
                translate_candidates.push((key.clone(), word));
            }
        }
    }
    app.save();
    app.set_status(
        tr(
            app,
            "toast.wowImportDone",
            "Imported or updated {count} words from WordHunterWoW.",
        )
        .replace("{count}", &changed.to_string()),
    );
    start_wow_auto_translate(app, translate_candidates);
}

/// Spawn the WoW post-import auto-translation batch: one background thread
/// translating each candidate (de -> prefs locale) sequentially via
/// `reader::translate_text`, mirroring `translator.rs`'s thread+mpsc
/// pattern. Gated on `auto_translate_words` (production
/// `maybeAutoTranslateWord`) and the DeepL-without-key provider gate
/// (reader parity); per-word failures are skipped silently.
fn start_wow_auto_translate(app: &WordHunterApp, candidates: Vec<(String, String)>) {
    if candidates.is_empty()
        || !app.data.prefs.auto_translate_words
        || !app.data.prefs.online_auto_allowed()
    {
        return;
    }
    if app
        .data
        .prefs
        .translation_provider
        .trim()
        .eq_ignore_ascii_case("deepl")
        && app.data.prefs.deepl_api_key.trim().is_empty()
    {
        return;
    }
    if state_lock().wow_translate_rx.is_some() {
        return;
    }
    let provider = app.data.prefs.translation_provider.clone();
    let deepl_key = app.data.prefs.deepl_api_key.clone();
    let lm_endpoint = app.data.prefs.lmstudio_endpoint.clone();
    let lm_model = app.data.prefs.lmstudio_model.clone();
    let target = app.data.prefs.locale.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut done: Vec<(String, String)> = Vec::new();
        for (key, word) in candidates {
            if let Ok(translated) = crate::views::reader::translate_text(
                &provider,
                &deepl_key,
                &lm_endpoint,
                &lm_model,
                &word,
                "de",
                &target,
            ) {
                // Production accepts only a non-empty result differing
                // from the display word.
                let translated = translated.trim().to_string();
                if !translated.is_empty() && translated != word.trim() {
                    done.push((key, translated));
                }
            }
        }
        let _ = tx.send(done);
    });
    state_lock().wow_translate_rx = Some(rx);
}

/// Poll the WoW auto-translation batch (called from `show()`); applies
/// results to entries in the de profile that are still untranslated and
/// saves once. Returns whether a batch is still pending.
fn poll_wow_auto_translate(app: &mut WordHunterApp) -> bool {
    let Some(rx) = state_lock().wow_translate_rx.take() else {
        return false;
    };
    match rx.try_recv() {
        Ok(results) => {
            let mut applied = 0usize;
            if let Some(profile) = app.data.profiles.get_mut("de") {
                for (key, translation) in results {
                    if let Some(entry) = profile.vocab.get_mut(&key) {
                        if entry.translation.trim().is_empty() && !translation.trim().is_empty() {
                            entry.translation = translation;
                            entry.updated_at = now_iso();
                            applied += 1;
                        }
                    }
                }
            }
            if applied > 0 {
                app.save();
                app.set_status(
                    tr(
                        app,
                        "toast.wowAutoTranslated",
                        "Auto-translated {count} words from the WordHunterWoW import.",
                    )
                    .replace("{count}", &applied.to_string()),
                );
            }
            false
        }
        Err(mpsc::TryRecvError::Empty) => {
            state_lock().wow_translate_rx = Some(rx);
            true
        }
        Err(mpsc::TryRecvError::Disconnected) => false,
    }
}

/// Spawn the track-listing worker for `url` (60s yt-dlp budget inside).
fn spawn_youtube_listing(app: &mut WordHunterApp, ui: &egui::Ui, url: String) {
    let captured_lang = app.current_lang();
    let captured_url = url.clone();
    let (tx, rx) = mpsc::channel();
    {
        let mut st = state_lock();
        st.youtube_listing_rx = Some(rx);
        st.youtube_listing = true;
        st.youtube_listing_url = captured_url;
        st.youtube_listing_lang = captured_lang;
    }
    std::thread::spawn(move || {
        let _ = tx.send(crate::import_formats::youtube_video_tracks(&url));
    });
    app.set_status("Fetching caption tracks…");
    ui.ctx().request_repaint_after_secs(0.15);
}

/// Spawn the caption download worker for one chosen track; `meta` is the
/// (title, author, thumbnail_url) from the listing step.
fn spawn_youtube_download(
    app: &mut WordHunterApp,
    ui: &egui::Ui,
    url: String,
    lang: String,
    track: crate::import_formats::YtTrack,
    meta: (String, String, String),
) {
    let (tx, rx) = mpsc::channel();
    {
        let mut st = state_lock();
        st.youtube_rx = Some(rx);
        st.youtube_loading = true;
        st.youtube_pending_meta = Some(meta);
        st.youtube_pending_lang = lang;
        st.youtube_pending_url = url.clone();
    }
    std::thread::spawn(move || {
        let _ = tx.send(crate::import_formats::youtube_captions_with_cues(
            &url, &track,
        ));
    });
    app.set_status("Fetching captions…");
    ui.ctx().request_repaint_after_secs(0.15);
}

/// Poll the track-listing worker; returns true while still pending. A
/// single track downloads immediately; several open the picker dialog.
fn poll_youtube_listing(app: &mut WordHunterApp, ui: &egui::Ui) -> bool {
    let Some(rx) = state_lock().youtube_listing_rx.take() else {
        return false;
    };
    match rx.try_recv() {
        Ok(Ok(info)) => {
            let (captured_url, captured_lang) = {
                let mut st = state_lock();
                st.youtube_listing = false;
                (
                    st.youtube_listing_url.clone(),
                    st.youtube_listing_lang.clone(),
                )
            };
            if info.tracks.is_empty() {
                app.set_status("No captions found for this video.");
            } else if info.tracks.len() == 1 {
                let track = info.tracks[0].clone();
                let meta = (
                    info.title.clone(),
                    info.author.clone(),
                    info.thumbnail_url.clone(),
                );
                spawn_youtube_download(app, ui, captured_url, captured_lang, track, meta);
            } else {
                let mut st = state_lock();
                st.youtube_picker_selected = info.tracks.iter().position(|t| !t.auto).unwrap_or(0);
                st.youtube_picker_info = Some(info);
                st.youtube_picker_url = captured_url;
                st.youtube_picker_lang = captured_lang;
                st.youtube_picker_open = true;
            }
            false
        }
        Ok(Err(e)) => {
            state_lock().youtube_listing = false;
            app.set_status(e);
            false
        }
        Err(mpsc::TryRecvError::Empty) => {
            state_lock().youtube_listing_rx = Some(rx);
            true
        }
        Err(mpsc::TryRecvError::Disconnected) => {
            state_lock().youtube_listing = false;
            false
        }
    }
}

/// Track-picker dialog (production track selection): radio list of the
/// video's caption tracks with Download/Cancel.
fn show_youtube_picker(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    let (open, info, selected) = {
        let st = state_lock();
        (
            st.youtube_picker_open,
            st.youtube_picker_info.clone(),
            st.youtube_picker_selected,
        )
    };
    if !open {
        return;
    }
    let Some(info) = info else { return };
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    let mut new_open = true;
    let mut picked: Option<usize> = None;
    let mut download_clicked = false;
    let mut cancel_clicked = false;
    egui::Window::new(tr(app, "import.youtubeTitle", "YouTube captions"))
        .open(&mut new_open)
        .collapsible(false)
        .resizable(false)
        .default_width(420.0)
        .show(ui.ctx(), |ui| {
            let screen = ui.ctx().content_rect();
            ui.set_width((screen.width() - 48.0).clamp(240.0, 420.0));
            egui::ScrollArea::vertical()
                .id_salt("yt-picker-scroll")
                .max_height((screen.height() - 120.0).max(180.0))
                .show(ui, |ui| {
            if !info.title.trim().is_empty() {
                ui.label(
                    egui::RichText::new(info.title.clone())
                        .strong()
                        .size(15.0)
                        .color(tokens.ink),
                );
            }
            if !info.author.trim().is_empty() {
                ui.label(
                    egui::RichText::new(info.author.clone())
                        .small()
                        .color(tokens.muted),
                );
            }
            ui.add_space(6.0);
            for (i, track) in info.tracks.iter().enumerate() {
                let label = if track.name.trim().is_empty() {
                    track.language.clone()
                } else {
                    track.name.clone()
                };
                let kind = if track.auto { "auto" } else { "manual" };
                if ui
                    .selectable_label(selected == i, format!("{label} ({kind})"))
                    .clicked()
                {
                    picked = Some(i);
                }
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(tr(app, "editBook.cancel", "Cancel")).clicked() {
                    cancel_clicked = true;
                }
                if ui
                    .button(tr(app, "import.downloadCaptions", "Download"))
                    .clicked()
                {
                    download_clicked = true;
                }
            });
                });
        });
    if let Some(i) = picked {
        state_lock().youtube_picker_selected = i;
    }
    if download_clicked {
        let (url, lang, track, meta) = {
            let mut st = state_lock();
            st.youtube_picker_open = false;
            let info = st.youtube_picker_info.take();
            let url = st.youtube_picker_url.clone();
            let lang = st.youtube_picker_lang.clone();
            match info {
                Some(info) => {
                    let idx = st
                        .youtube_picker_selected
                        .min(info.tracks.len().saturating_sub(1));
                    let track = info.tracks.get(idx).cloned();
                    let meta = (
                        info.title.clone(),
                        info.author.clone(),
                        info.thumbnail_url.clone(),
                    );
                    (Some(url), lang, track, Some(meta))
                }
                None => (None, lang, None, None),
            }
        };
        if let (Some(url), Some(track), Some(meta)) = (url, track, meta) {
            spawn_youtube_download(app, ui, url, lang, track, meta);
        }
    } else if cancel_clicked || !new_open {
        let mut st = state_lock();
        st.youtube_picker_open = false;
        st.youtube_picker_info = None;
    }
}

/// Join the edit-dialog drafts into the dirty-check snapshot
/// (production edit-modal.ts snapshot-on-open semantics).
fn edit_snapshot(
    title: &str,
    author: &str,
    tags: &str,
    level: &str,
    category: &str,
    cover: &str,
    text: &str,
) -> String {
    [title, author, tags, level, category, cover, text].join("\u{1f}")
}

/// Open the edit-book dialog for `id` (production `openEditBookModal`):
/// drafts cloned from the TextDoc; the text field is read-only for
/// OCR texts and downloaded books (gutenberg/mediawiki/book kinds),
/// matching production's custom-text-only textarea rule.
fn open_edit_book(app: &mut WordHunterApp, id: &str) {
    let Some(doc) = app.data.text(id) else {
        return;
    };
    let readonly_text = !doc.pdf_ocr_pages.is_empty()
        || matches!(doc.kind.to_ascii_lowercase().as_str(), "gutenberg" | "book");
    let tags_joined = crate::model::clean_tag_list(&doc.tags).join(", ");
    let category = app
        .ui_state
        .book_category(id)
        .unwrap_or("")
        .to_string();
    let original = edit_snapshot(
        &doc.title,
        &doc.author,
        &tags_joined,
        &doc.level,
        &category,
        &doc.cover_url,
        &doc.content,
    );
    let mut st = state_lock();
    st.edit_open = true;
    st.edit_id = Some(id.to_string());
    st.edit_title = doc.title.clone();
    st.edit_author = doc.author.clone();
    st.edit_tags = tags_joined;
    st.edit_level = doc.level.clone();
    st.edit_category = category;
    st.edit_cover = doc.cover_url.clone();
    st.edit_text = doc.content.clone();
    st.edit_text_readonly = readonly_text;
    st.edit_original = original;
    st.edit_confirm_close = false;
}

/// Edit-book dialog (production `edit-modal.ts`): title (required),
/// author, tags, level, category, cover (preview/upload/remove), and the text
/// body for editable custom texts. Save validation mirrors
/// production; closing dirty asks for Discard/Keep first.
fn show_edit_book_window(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    let (
        open,
        edit_id,
        mut title,
        mut author,
        mut tags,
        mut level,
        mut category,
        mut cover,
        mut text,
        readonly_text,
        original,
        confirm_close,
    ) = {
        let st = state_lock();
        (
            st.edit_open,
            st.edit_id.clone(),
            st.edit_title.clone(),
            st.edit_author.clone(),
            st.edit_tags.clone(),
            st.edit_level.clone(),
            st.edit_category.clone(),
            st.edit_cover.clone(),
            st.edit_text.clone(),
            st.edit_text_readonly,
            st.edit_original.clone(),
            st.edit_confirm_close,
        )
    };
    if !open {
        return;
    }
    let Some(edit_id) = edit_id else { return };
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    let mut new_open = true;
    let mut save_clicked = false;
    let mut cancel_clicked = false;
    let mut discard_clicked = false;
    let mut keep_clicked = false;
    let mut upload_clicked = false;
    let mut remove_cover_clicked = false;
    #[cfg(target_os = "android")]
    let mut insert_image_clicked = false;
    #[cfg(target_os = "android")]
    let edit_copy_busy = state_lock()
        .android_copy_rx
        .iter()
        .any(|(tag, _, _)| matches!(*tag, "edit-cover" | "edit-book-image"));
    let safe = app.modal_safe_rect(ui.ctx());
    let modal_w = (safe.width() - 32.0).clamp(240.0, 480.0);
    let modal_h = (safe.height() - 96.0).max(160.0);
    egui::Window::new(tr(app, "editBook.title", "Edit book"))
        .id(egui::Id::unique("library-edit-book-modal"))
        .open(&mut new_open)
        .collapsible(false)
        .resizable(true)
        .anchor(egui::Align2::CENTER_CENTER, app.modal_center_offset(ui.ctx()))
        .default_width(modal_w)
        .show(ui.ctx(), |ui| {
            ui.set_width((modal_w - 20.0).max(220.0));
            egui::ScrollArea::vertical()
                .id_salt("edit-book-scroll")
                .max_height(modal_h)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.label(tr(app, "editBook.titleLabel", "Title"));
                    let title_response = ui.add(
                        egui::TextEdit::singleline(&mut title)
                            .id(egui::Id::unique("edit-book-title"))
                            .desired_width(f32::INFINITY)
                            .hint_text(tr(app, "editBook.titleLabel", "Title")),
                    );
                    ui.add_space(6.0);
                    ui.label(tr(app, "editBook.authorLabel", "Author"));
                    let author_response = ui.add(
                        egui::TextEdit::singleline(&mut author)
                            .id(egui::Id::unique("edit-book-author"))
                            .desired_width(f32::INFINITY)
                            .hint_text(tr(app, "editBook.authorLabel", "Author")),
                    );
                    ui.add_space(6.0);
                    ui.label(tr(app, "editBook.tagsLabel", "Tags"));
                    let tags_response = ui.add(
                        egui::TextEdit::singleline(&mut tags)
                            .id(egui::Id::unique("edit-book-tags"))
                            .desired_width(f32::INFINITY)
                            .hint_text("tag1, tag2"),
                    );
                    #[cfg(target_os = "android")]
                    let _ = (&title_response, &author_response, &tags_response);
                    ui.add_space(6.0);
                    ui.label(tr(app, "editBook.levelLabel", "Level"));
                    let mut picked_level: Option<String> = None;
                    egui::ComboBox::from_id_salt("edit-book-level")
                        .selected_text(if level.is_empty() {
                            tr(app, "discover.levelAny", "Any")
                        } else {
                            level.clone()
                        })
                        .show_ui(ui, |ui| {
                            for option in ["", "Beginner", "A1", "A2", "B1", "B2", "C1", "C2"] {
                                let label = if option.is_empty() {
                                    tr(app, "discover.levelAny", "Any")
                                } else {
                                    option.to_string()
                                };
                                if ui.selectable_label(level == option, label).clicked() {
                                    picked_level = Some(option.to_string());
                                }
                            }
                        });
                    if let Some(picked) = picked_level {
                        level = picked;
                    }
                    let available_categories = app.ui_state.library_categories.clone();
                    if !available_categories.is_empty() {
                        ui.add_space(6.0);
                        ui.label(tr(app, "library.category", "Category"));
                        let none_lbl = tr(app, "library.categoryNone", "No category");
                        let selected_lbl = if category.is_empty()
                            || !available_categories.iter().any(|c| c == &category)
                        {
                            none_lbl.clone()
                        } else {
                            category.clone()
                        };
                        let mut picked_cat: Option<String> = None;
                        egui::ComboBox::from_id_salt("edit-book-category")
                            .selected_text(selected_lbl)
                            .width((ui.available_width() - 4.0).max(160.0))
                            .show_ui(ui, |ui| {
                                if ui.selectable_label(category.is_empty(), &none_lbl).clicked() {
                                    picked_cat = Some(String::new());
                                }
                                for cat in &available_categories {
                                    if ui.selectable_label(category == *cat, cat).clicked() {
                                        picked_cat = Some(cat.clone());
                                    }
                                }
                            });
                        if let Some(picked) = picked_cat {
                            category = picked;
                        }
                    }
                    ui.add_space(6.0);
                    ui.label(tr(app, "editBook.coverLabel", "Cover"));
                    if !cover.is_empty() {
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(120.0, 160.0), egui::Sense::hover());
                        crate::views::flashcards::paint_cover_image(ui, &cover, rect);
                        if ui
                            .button(tr(app, "editBook.deleteCover", "Remove cover"))
                            .clicked()
                        {
                            remove_cover_clicked = true;
                        }
                    } else {
                        ui.label(
                            egui::RichText::new(tr(app, "editBook.coverLabel", "Cover"))
                                .small()
                                .color(tokens.muted),
                        );
                    }
                    #[cfg(target_os = "android")]
                    let change_cover_enabled = !edit_copy_busy;
                    #[cfg(not(target_os = "android"))]
                    let change_cover_enabled = true;
                    if ui
                        .add_enabled(
                            change_cover_enabled,
                            egui::Button::new(tr(app, "editBook.changeCover", "Change cover")),
                        )
                        .clicked()
                    {
                        upload_clicked = true;
                    }
                    ui.add_space(6.0);
                    let text_label = if cfg!(target_os = "android") {
                        tr(app, "import.text", "Text")
                    } else {
                        tr(
                            app,
                            "editBook.textLabel",
                            "Text (You can paste images with Ctrl+V)",
                        )
                    };
                    ui.label(text_label);
                    let mut fmt_marker: Option<&'static str> = None;
                    if !readonly_text {
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new("B").strong().color(tokens.ink),
                                    )
                                    .fill(tokens.panel_strong),
                                )
                                .on_hover_text(tr(app, "editBook.formatBold", "Bold (**text**)"))
                                .clicked()
                            {
                                fmt_marker = Some("**");
                            }
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new("I").italics().color(tokens.ink),
                                    )
                                    .fill(tokens.panel_strong),
                                )
                                .on_hover_text(tr(app, "editBook.formatItalic", "Italic (*text*)"))
                                .clicked()
                            {
                                fmt_marker = Some("*");
                            }
                            #[cfg(target_os = "android")]
                            if ui
                                .add_enabled(
                                    !edit_copy_busy,
                                    egui::Button::new(
                                        egui::RichText::new(tr(
                                            app,
                                            "editBook.insertImage",
                                            "Insert image…",
                                        ))
                                        .color(tokens.ink),
                                    )
                                    .fill(tokens.panel_strong),
                                )
                                .clicked()
                            {
                                insert_image_clicked = true;
                            }
                        });
                    }
                    #[cfg(target_os = "android")]
                    if edit_copy_busy {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                egui::RichText::new("Copying selected image…")
                                    .small()
                                    .color(tokens.muted),
                            );
                        });
                    }
                    let text_response = if readonly_text {
                        let mut ro = text.as_str();
                        ui.add(
                            egui::TextEdit::multiline(&mut ro)
                                .id(egui::Id::unique("edit-book-text"))
                                .desired_width(f32::INFINITY)
                                .desired_rows(10),
                        )
                    } else {
                        ui.add(
                            egui::TextEdit::multiline(&mut text)
                                .id(egui::Id::unique("edit-book-text"))
                                .desired_width(f32::INFINITY)
                                .desired_rows(10),
                        )
                    };
                    if let Some(marker) = fmt_marker {
                        wrap_edit_book_selection(ui.ctx(), text_response.id, &mut text, marker);
                        text_response.request_focus();
                    }
                    crate::app::scroll_focused_into_view(ui, app.ime_scroll_needed);
                    if !readonly_text {
                        let word_count = text.split_whitespace().count();
                        let char_count = text.chars().count();
                        ui.label(
                            egui::RichText::new(format!("{word_count} · {char_count}"))
                                .small()
                                .color(tokens.muted),
                        );
                    }
                    // Clipboard image paste (desktop; production
                    // pasteImageToEditBook + document-level cover
                    // paste): into the text body at the cursor, or as
                    // cover when no text field is focused.
                    #[cfg(not(target_os = "android"))]
                    {
                        // egui-winit turns Ctrl+V into Event::Paste /
                        // Event::PasteImage (the V key event never
                        // reaches egui), so image pastes arrive here.
                        let paste_image = ui.ctx().input(|i| {
                            i.events.iter().find_map(|e| match e {
                                egui::Event::PasteImage(img) => Some(img.clone()),
                                _ => None,
                            })
                        });
                        if let Some(image) = paste_image {
                            if let Some(png) = clipboard_png_bytes(&image) {
                                if text_response.has_focus() && !readonly_text {
                                    paste_image_into_edit_text(
                                        app,
                                        ui.ctx(),
                                        &edit_id,
                                        text_response.id,
                                        &mut text,
                                        &png,
                                        "png",
                                    );
                                } else if !text_response.has_focus()
                                    && !title_response.has_focus()
                                    && !author_response.has_focus()
                                    && !tags_response.has_focus()
                                {
                                    paste_image_as_cover(app, &mut cover, &png);
                                }
                            }
                        }
                    }
                });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(tr(app, "editBook.cancel", "Cancel")).clicked() {
                    cancel_clicked = true;
                }
                if ui
                    .button(
                        egui::RichText::new(tr(app, "editBook.save", "Save"))
                            .strong()
                            .color(tokens.ink),
                    )
                    .clicked()
                {
                    save_clicked = true;
                }
            });
            if confirm_close {
                ui.add_space(6.0);
                ui.label("Discard unsaved changes?");
                ui.horizontal(|ui| {
                    if ui.button("Discard").clicked() {
                        discard_clicked = true;
                    }
                    if ui.button("Keep editing").clicked() {
                        keep_clicked = true;
                    }
                });
            }
        });
    // Cover upload (desktop rfd / Android async SAF via `poll_android_pickers`).
    if upload_clicked {
        #[cfg(not(target_os = "android"))]
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Cover image", &["jpg", "jpeg", "png", "webp", "gif"])
            .pick_file()
        {
            match std::fs::read(&path) {
                Ok(bytes)
                    if (bytes.len() as u64) <= crate::import_formats::EPUB_COVER_MAX_BYTES =>
                {
                    let path_str = path.to_string_lossy();
                    cover = format!(
                        "data:{};base64,{}",
                        crate::import_formats::mime_from_path(&path_str),
                        crate::import_formats::base64_encode(&bytes)
                    );
                }
                _ => {
                    app.set_status(tr(
                        app,
                        "toast.coverTooBig",
                        "Cover is too large (max ~1.5 MB).",
                    ));
                }
            }
        }
        #[cfg(target_os = "android")]
        if crate::android_jni::open_document_picker_for("edit-cover", "image/*") {
            state_lock().android_edit_picker_id = Some(edit_id.clone());
        } else {
            app.set_status("Could not open the file picker.");
        }
    }
    #[cfg(target_os = "android")]
    if insert_image_clicked {
        if crate::android_jni::open_document_picker_for("edit-book-image", "image/*") {
            state_lock().android_edit_picker_id = Some(edit_id.clone());
        } else {
            app.set_status("Could not open the image picker.");
        }
    }
    if remove_cover_clicked {
        cover = String::new();
    }
    let dirty = edit_snapshot(&title, &author, &tags, &level, &category, &cover, &text) != original;
    // Persist drafts back to the session state for the next frame.
    {
        let mut st = state_lock();
        st.edit_title = title.clone();
        st.edit_author = author.clone();
        st.edit_tags = tags.clone();
        st.edit_level = level.clone();
        st.edit_category = category.clone();
        st.edit_cover = cover.clone();
        st.edit_text = text.clone();
    }
    if ui.ctx().input(|i| {
        (i.modifiers.ctrl || i.modifiers.command || i.modifiers.mac_cmd)
            && !i.modifiers.alt
            && i.key_pressed(egui::Key::S)
    }) {
        save_clicked = true;
    }
    if save_clicked {
        if title.trim().is_empty() || (!readonly_text && text.trim().is_empty()) {
            app.set_status(tr(app, "toast.emptyFields", "Fill in the title and text."));
        } else {
            let was_selected = app.selected_text_id.as_deref() == Some(edit_id.as_str());
            if let Some(doc) = app.data.text_mut(&edit_id) {
                doc.title = title.trim().to_string();
                doc.author = author.trim().to_string();
                doc.tags = crate::model::parse_tag_list_str(&tags);
                doc.level = level.clone();
                doc.cover_url = cover.clone();
                if !readonly_text {
                    doc.content = text.trim().to_string();
                    let max_pos = doc.content.chars().count();
                    if doc.position_chars > max_pos {
                        doc.position_chars = max_pos;
                    }
                }
                doc.updated_at = now_iso();
            }
            let cat_opt = (!category.trim().is_empty()).then_some(category.as_str());
            if app.ui_state.book_category(&edit_id) != cat_opt {
                app.ui_state.set_book_category(&edit_id, cat_opt);
                app.store.save_ui_state(&app.ui_state);
                bump_categories_rev();
            }
            if was_selected {
                app.selected_word_key = None;
                app.reader.nav_ordinal = None;
                app.reader.review_revealed_for = None;
            }
            app.save();
            state_lock().edit_open = false;
            app.set_status(tr(app, "toast.bookUpdated", "Book updated."));
        }
    } else if discard_clicked {
        state_lock().edit_open = false;
    } else if keep_clicked {
        state_lock().edit_confirm_close = false;
    } else if cancel_clicked || !new_open {
        if dirty && !confirm_close {
            state_lock().edit_confirm_close = true;
        } else {
            state_lock().edit_open = false;
        }
    }
}

/// Encode a pasted clipboard image (`Event::PasteImage` payload)
/// to PNG bytes. Production stores the clipboard file as-is; the
/// native clipboard path only exposes decoded pixels, so we
/// re-encode as PNG (any format decodes back via the image crate).
#[cfg(not(target_os = "android"))]
fn clipboard_png_bytes(image: &egui::ColorImage) -> Option<Vec<u8>> {
    let [width, height] = image.resolution();
    let mut rgba = Vec::with_capacity(width * height * 4);
    for pixel in image.pixels() {
        rgba.extend_from_slice(&pixel.to_srgba_unmultiplied());
    }
    let rgba = image::RgbaImage::from_raw(
        u32::try_from(width).ok()?,
        u32::try_from(height).ok()?,
        rgba,
    )?;
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(rgba)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(png)
}

fn char_to_byte_index(text: &str, char_idx: usize) -> usize {
    text.char_indices()
        .nth(char_idx)
        .map(|(byte, _)| byte)
        .unwrap_or_else(|| text.len())
}

/// Mirror production `wrapEditBookSelection` (`edit-modal.ts`):
/// wrap/unwrap the current selection in `**` or `*`, or insert an
/// empty pair and place the cursor inside when nothing is selected.
fn wrap_edit_book_selection(
    ctx: &egui::Context,
    text_id: egui::Id,
    text: &mut String,
    marker: &str,
) {
    let mut state = egui::TextEdit::load_state(ctx, text_id).unwrap_or_default();
    let char_len = text.chars().count();
    let (start_char, end_char) = match state.cursor.char_range() {
        Some(range) => {
            let sorted = range.as_sorted_char_range();
            (sorted.start.0.min(char_len), sorted.end.0.min(char_len))
        }
        None => (char_len, char_len),
    };
    let marker_chars = marker.chars().count();
    let byte_start = char_to_byte_index(text, start_char);
    let byte_end = char_to_byte_index(text, end_char);
    let wrapped_before = start_char >= marker_chars
        && text[char_to_byte_index(text, start_char - marker_chars)..byte_start] == *marker;
    let wrapped_after = end_char + marker_chars <= char_len
        && text[byte_end..char_to_byte_index(text, end_char + marker_chars)] == *marker;
    let new_range = if wrapped_before && wrapped_after {
        let after_end = char_to_byte_index(text, end_char + marker_chars);
        let before_start = char_to_byte_index(text, start_char - marker_chars);
        let inner = text[byte_start..byte_end].to_string();
        text.replace_range(before_start..after_end, &inner);
        (start_char - marker_chars, end_char - marker_chars)
    } else if start_char != end_char {
        let inner = text[byte_start..byte_end].to_string();
        let replacement = format!("{marker}{inner}{marker}");
        text.replace_range(byte_start..byte_end, &replacement);
        (start_char + marker_chars, end_char + marker_chars)
    } else {
        let replacement = format!("{marker}{marker}");
        text.replace_range(byte_start..byte_end, &replacement);
        (start_char + marker_chars, start_char + marker_chars)
    };
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(new_range.0),
            egui::text::CCursor::new(new_range.1),
        )));
    egui::TextEdit::store_state(ctx, text_id, state);
}

/// Paste/insert image into the edit text body (production
/// `pasteImageToEditBook`): stores under `books/<id>/images/` (and
/// mirrors when `WORDHUNTER_NATIVE_RECORDS_DIR` is enabled) and
/// inserts `\n[IMG:<name>]\n` at the cursor, replacing the selection.
/// Oversize (>16 MB encoded) shows the import-failed toast.
fn paste_image_into_edit_text(
    app: &mut WordHunterApp,
    ctx: &egui::Context,
    edit_id: &str,
    text_id: egui::Id,
    text: &mut String,
    bytes: &[u8],
    ext: &str,
) {
    let failed = |app: &mut WordHunterApp| {
        app.set_status(tr(app, "toast.importFailed", "Import failed."));
    };
    if bytes.len() > 16 * 1024 * 1024 {
        failed(app);
        return;
    }
    static NEXT_IMG_SEQ: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(1);
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = NEXT_IMG_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let safe_ext = if ext.is_empty() { "png" } else { ext };
    let img_name = format!("img_{millis}_{seq}.{safe_ext}");
    if app
        .store
        .write_book_image(edit_id, &img_name, bytes)
        .is_err()
    {
        failed(app);
        return;
    }
    let mut state = egui::TextEdit::load_state(ctx, text_id).unwrap_or_default();
    let max_chars = text.chars().count();
    let (start_char, end_char) = match state.cursor.char_range() {
        Some(range) => {
            let sorted = range.as_sorted_char_range();
            (sorted.start.0.min(max_chars), sorted.end.0.min(max_chars))
        }
        None => (max_chars, max_chars),
    };
    let inserted = format!("\n[IMG:{img_name}]\n");
    let byte_start = char_to_byte_index(text, start_char);
    let byte_end = char_to_byte_index(text, end_char);
    text.replace_range(byte_start..byte_end, &inserted);
    let new_pos = start_char + inserted.chars().count();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(
            egui::text::CCursor::new(new_pos),
        )));
    egui::TextEdit::store_state(ctx, text_id, state);
}

/// Paste-image as the book cover (production document-level paste
/// into the open edit dialog): same 1.5 MB data-URL cap as upload.
#[cfg(not(target_os = "android"))]
fn paste_image_as_cover(app: &mut WordHunterApp, cover: &mut String, bytes: &[u8]) {
    if bytes.len() as u64 <= crate::import_formats::EPUB_COVER_MAX_BYTES {
        *cover = format!(
            "data:{};base64,{}",
            crate::import_formats::mime_from_path("cover.png"),
            crate::import_formats::base64_encode(bytes)
        );
    } else {
        app.set_status(tr(
            app,
            "toast.coverTooBig",
            "Cover is too large (max ~1.5 MB).",
        ));
    }
}

/// Poll the YouTube caption worker; returns true while still pending (the
/// caller repaints on a timer). On success the captions become a new text
/// titled from the listing step's video title (author/cover likewise),
/// falling back to the first caption line like the old synchronous path.
fn poll_youtube_captions(app: &mut WordHunterApp) -> bool {
    let Some(rx) = state_lock().youtube_rx.take() else {
        return false;
    };
    match rx.try_recv() {
        Ok(Ok((text, cues))) => {
            let (meta, captured_lang, captured_url) = {
                let mut st = state_lock();
                st.youtube_loading = false;
                (
                    st.youtube_pending_meta.take(),
                    std::mem::take(&mut st.youtube_pending_lang),
                    std::mem::take(&mut st.youtube_pending_url),
                )
            };
            if text.trim().is_empty() {
                app.set_status("Imported captions are empty.");
            } else {
                let (title, author, cover) = match &meta {
                    Some((t, a, c)) if !t.trim().is_empty() => (t.clone(), a.clone(), c.clone()),
                    _ => {
                        let first: String = text
                            .lines()
                            .next()
                            .map(|line| line.chars().take(60).collect::<String>())
                            .unwrap_or_default();
                        let title = if first.trim().is_empty() {
                            "YouTube captions".to_string()
                        } else {
                            first.trim().to_string()
                        };
                        (title, String::new(), String::new())
                    }
                };
                let _lang = if captured_lang.trim().is_empty() {
                    app.current_lang()
                } else {
                    captured_lang
                };
                let canonical_url = crate::import_formats::extract_youtube_video_id(&captured_url)
                    .map(|vid| crate::import_formats::canonical_youtube_watch_url(&vid))
                    .unwrap_or(captured_url);
                add_text_to_import_form(
                    &title,
                    &author,
                    &text,
                    &cover,
                    "youtube",
                    "",
                    Vec::new(),
                    "",
                );
                {
                    let mut st = state_lock();
                    st.pending_youtube_url = canonical_url;
                    st.pending_video_cues = cues;
                    st.youtube_url.clear();
                }
                app.set_status(format!("Loaded YouTube captions into Import form: {title}"));
            }
            false
        }
        Ok(Err(e)) => {
            state_lock().youtube_loading = false;
            app.set_status(e);
            false
        }
        Err(mpsc::TryRecvError::Empty) => {
            state_lock().youtube_rx = Some(rx);
            true
        }
        Err(mpsc::TryRecvError::Disconnected) => {
            state_lock().youtube_loading = false;
            false
        }
    }
}

/// Unix seconds -> `YYYY-MM-DDTHH:MM:SSZ` (production's `unixSecondsToIso`).
fn wow_unix_iso(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        crate::model::days_to_iso(days),
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Epoch milliseconds for a stored ISO timestamp; 0 when unparseable
/// (production's `isoTime`). Trailing timezone is ignored (native
/// timestamps are UTC `Z`).
fn wow_iso_ms(value: &str) -> i64 {
    let Some((date, time)) = value.split_once('T') else {
        return 0;
    };
    let Some(days) = crate::model::iso_to_days(date) else {
        return 0;
    };
    let mut parts = time.split(':');
    let hour: i64 = match parts.next().and_then(|p| p.parse().ok()) {
        Some(hour) => hour,
        None => return 0,
    };
    let minute: i64 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let sec_part = parts.next().unwrap_or("0");
    let (sec_digits, frac) = match sec_part.split_once('.') {
        Some((digits, frac)) => (digits, frac),
        None => (sec_part, ""),
    };
    let second: i64 = sec_digits
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap_or(0);
    let mut frac_digits: String = frac
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .take(3)
        .collect();
    while frac_digits.len() < 3 {
        frac_digits.push('0');
    }
    let frac_ms: i64 = frac_digits.parse().unwrap_or(0);
    (days * 86_400 + hour * 3600 + minute * 60 + second) * 1000 + frac_ms
}

/// The day after an ISO timestamp's date (scheduleFirstLearningReview).
fn wow_next_day(iso: &str) -> String {
    match iso.get(..10).and_then(crate::model::iso_to_days) {
        Some(days) => crate::model::days_to_iso(days + 1),
        None => crate::model::add_days_iso(1),
    }
}

/// Simplified `getSentenceForWord`: the sentence around the first
/// bounded (non-letter neighbors) case-insensitive match of `word`
/// in `text` (max 100 chars each side), validated to contain a token
/// with the word's canonical key (WoW uses German; Anki import uses
/// the current profile language); fallback is a ±100-char snippet
/// around the first substring match. No quote-depth tracking.
pub(crate) fn wow_sentence_for_word(
    text: &str,
    word: &str,
    canonical_key: &str,
    lang: &str,
) -> Option<String> {
    if text.is_empty() || word.is_empty() {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    let word_chars: Vec<char> = word.chars().collect();
    let matches_at = |start: usize| -> bool {
        start + word_chars.len() <= chars.len()
            && chars[start..start + word_chars.len()]
                .iter()
                .zip(word_chars.iter())
                .all(|(a, b)| a.to_lowercase().eq(b.to_lowercase()))
    };
    let mut index = 0;
    while index + word_chars.len() <= chars.len() {
        if matches_at(index) {
            let prev_ok = index == 0 || !chars[index - 1].is_alphabetic();
            let after = index + word_chars.len();
            let next_ok = after >= chars.len() || !chars[after].is_alphabetic();
            if prev_ok && next_ok {
                let sentence = wow_extract_around(&chars, index, word_chars.len());
                if sentence.split_whitespace().any(|token| {
                    crate::tokenizer::vocabulary_word_key(token, lang) == canonical_key
                }) {
                    let sentence = sentence.trim().to_string();
                    if !sentence.is_empty() {
                        return Some(sentence);
                    }
                }
            }
        }
        index += 1;
    }
    (0..=chars.len().saturating_sub(word_chars.len()))
        .find(|&start| matches_at(start))
        .map(|start| {
            let from = start.saturating_sub(100);
            let to = (start + word_chars.len() + 100).min(chars.len());
            chars[from..to]
                .iter()
                .collect::<String>()
                .trim()
                .to_string()
        })
        .filter(|snippet| !snippet.is_empty())
}

fn wow_extract_around(chars: &[char], index: usize, word_len: usize) -> String {
    let is_end_punct = |c: char| matches!(c, '.' | '!' | '?' | '。' | '！' | '？');
    let mut start = index;
    let mut back = 0usize;
    while start > 0 && back < 100 {
        let c = chars[start - 1];
        if is_end_punct(c) {
            break;
        }
        if (c == '\n' || c == '\r') && start > 1 && chars[start - 2] == '\n' {
            break;
        }
        start -= 1;
        back += 1;
    }
    if back >= 100 && start > 0 {
        let window = start.saturating_sub(30);
        if let Some(pos) = chars[window..start].iter().rposition(|c| *c == ' ') {
            start = window + pos + 1;
        }
    }
    let mut end = index + word_len;
    let mut forward = 0usize;
    while end < chars.len() && forward < 100 {
        let c = chars[end];
        if c == '\n' && end + 1 < chars.len() && matches!(chars[end + 1], '\n' | '\r') {
            end += 1;
            break;
        }
        if is_end_punct(c) {
            end += 1;
            break;
        }
        end += 1;
        forward += 1;
    }
    if forward >= 100 {
        if let Some(pos) = chars[end..].iter().take(30).position(|c| *c == ' ') {
            end += pos;
        }
    }
    chars[start..end].iter().collect()
}

/// Locale-grouped count (production `Intl.NumberFormat`): de/es/it use
/// '.', pl/uk/ru space, everything else ','.
fn format_count(n: usize, locale: &str) -> String {
    let sep = match locale {
        "de" | "es" | "it" => '.',
        "pl" | "uk" | "ru" => ' ',
        _ => ',',
    };
    let digits = n.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(sep);
        }
        out.push(ch);
    }
    out
}

/// One labeled ComboBox over `(value, label)` options; returns the picked
/// value (if a different row was clicked this frame).
fn filter_combo(
    ui: &mut egui::Ui,
    salt: &str,
    options: &[(String, String)],
    current: &str,
    width: Option<f32>,
) -> Option<String> {
    let current_label = options
        .iter()
        .find(|(value, _)| value == current)
        .map(|(_, label)| label.clone())
        .unwrap_or_else(|| current.to_string());
    let mut picked = None;
    let mut combo = egui::ComboBox::from_id_salt(salt).selected_text(current_label);
    if let Some(w) = width {
        combo = combo.width(w);
    }
    combo.show_ui(ui, |ui| {
        for (value, label) in options {
            if ui
                .selectable_label(current == value.as_str(), label.clone())
                .clicked()
            {
                picked = Some(value.clone());
            }
        }
    });
    picked
}

/// Header filter row (production `level-filter` / `library-archive-filter`
/// / `library-sort` + reverse toggle): wraps onto multiple lines at
/// narrow widths instead of overflowing the header card.
fn library_filter_row(
    ui: &mut egui::Ui,
    app: &WordHunterApp,
    tokens: &crate::app::ThemeTokens,
    st: &mut LibraryState,
) {
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
        let field_label = |ui: &mut egui::Ui, text: String| {
            ui.label(
                egui::RichText::new(text)
                    .font(crate::app::semibold_font(12.5, &app.data.prefs.theme))
                    .color(tokens.muted),
            );
        };
        // Wrap each label + control pair vertically so a label (e.g. "Sort")
        // can never orphan onto a previous line away from its dropdown.
        ui.vertical(|ui| {
            field_label(ui, tr(app, "library.level", "Level"));
            let level_options: Vec<(String, String)> = vec![
                ("all".to_string(), tr(app, "library.levelAll", "All")),
                ("A1".to_string(), "A1".to_string()),
                ("A2".to_string(), "A2".to_string()),
                ("B1".to_string(), "B1".to_string()),
                ("B2".to_string(), "B2".to_string()),
                ("C1".to_string(), "C1".to_string()),
                ("C2".to_string(), "C2".to_string()),
            ];
            let level_current = if st.level_filter.is_empty() {
                "all".to_string()
            } else {
                st.level_filter.clone()
            };
            if let Some(v) = filter_combo(
                ui,
                "library-level",
                &level_options,
                &level_current,
                Some(72.0),
            ) {
                st.level_filter = v;
            }
        });
        ui.vertical(|ui| {
            field_label(ui, tr(app, "library.archiveFilter", "Status"));
            let archive_options: Vec<(String, String)> = vec![
                (
                    "active".to_string(),
                    tr(app, "library.archiveActive", "Active"),
                ),
                (
                    "archived".to_string(),
                    tr(app, "library.archiveArchived", "Archive"),
                ),
                ("all".to_string(), tr(app, "library.archiveAll", "All")),
            ];
            let archive_current = if st.archive_filter.is_empty() {
                "active".to_string()
            } else {
                st.archive_filter.clone()
            };
            if let Some(v) = filter_combo(
                ui,
                "library-archive",
                &archive_options,
                &archive_current,
                Some(84.0),
            ) {
                st.archive_filter = v;
            }
        });
        ui.vertical(|ui| {
            field_label(ui, tr(app, "library.sort", "Sort"));
            let sort_options: Vec<(String, String)> = vec![
                (
                    "title".to_string(),
                    tr(app, "library.sortByTitle", "By title"),
                ),
                (
                    "author".to_string(),
                    tr(app, "library.sortByAuthor", "By author"),
                ),
                (
                    "length".to_string(),
                    tr(app, "library.sortByLength", "By length"),
                ),
                (
                    "known".to_string(),
                    tr(app, "library.sortByKnown", "Known words"),
                ),
                ("new".to_string(), tr(app, "library.sortByNew", "New words")),
                (
                    "learning".to_string(),
                    tr(app, "library.sortByLearning", "Learning words"),
                ),
                (
                    "progress".to_string(),
                    tr(app, "library.sortByProgress", "By progress"),
                ),
                ("year".to_string(), tr(app, "library.sortByYear", "By date")),
            ];
            let sort_current = if st.sort_key.is_empty() {
                "title".to_string()
            } else {
                st.sort_key.clone()
            };
            if let Some(v) = filter_combo(
                ui,
                "library-sort",
                &sort_options,
                &sort_current,
                Some(102.0),
            ) {
                st.sort_key = v;
            }
        });
        ui.vertical(|ui| {
            ui.add_space(17.0);
            let dir_icon = if st.sort_reverse {
                crate::svg_assets::UiIcon::ArrowDown
            } else {
                crate::svg_assets::UiIcon::ArrowUp
            };
            let hover = if st.sort_reverse {
                "Sort descending (click for ascending)"
            } else {
                "Sort ascending (click for descending)"
            };
            let rev_resp = ui
                .add(
                    egui::Button::new("")
                        .min_size(egui::vec2(28.0, 24.0))
                        .fill(if st.sort_reverse {
                            tokens.accent
                        } else {
                            tokens.panel_strong
                        })
                        .stroke(crate::app::glass_card_stroke(&tokens)),
                )
                .on_hover_text(hover);
            crate::svg_assets::paint_icon_at(
                ui.ctx(),
                ui.painter(),
                rev_resp.rect.center(),
                14.0,
                dir_icon,
                if st.sort_reverse {
                    tokens.accent_ink
                } else {
                    tokens.ink
                },
            );
            if rev_resp.clicked() {
                st.sort_reverse = !st.sort_reverse;
            }
        });
    });
}

/// Desktop single-row filter controls with labels stacked above each control
/// so Search, Level, Status, Sort, and the directional arrow share one baseline.
fn library_filter_row_desktop(
    ui: &mut egui::Ui,
    app: &WordHunterApp,
    tokens: &crate::app::ThemeTokens,
    st: &mut LibraryState,
    compact_widths: bool,
) {
    let field_label = |ui: &mut egui::Ui, text: String| {
        ui.label(
            egui::RichText::new(text)
                .font(crate::app::semibold_font(12.5, &app.data.prefs.theme))
                .color(tokens.muted),
        );
    };
    let search_w = if compact_widths { 116.0 } else { 142.0 };
    let level_w = if compact_widths { 64.0 } else { 76.0 };
    let status_w = if compact_widths { 76.0 } else { 88.0 };
    let sort_w = if compact_widths { 92.0 } else { 104.0 };
    ui.spacing_mut().item_spacing.x = if compact_widths { 7.0 } else { 10.0 };
    ui.vertical(|ui| {
        field_label(ui, tr(app, "library.search", "Search"));
        let search_id = ui.make_persistent_id("library-search-input");
        let search_resp = ui.add(
            egui::TextEdit::singleline(&mut st.search)
                .id(search_id)
                .hint_text(tr(app, "library.searchPlaceholder", "Kafka, Goethe, B1…"))
                .margin(egui::Margin {
                    left: 8,
                    right: 24,
                    top: 4,
                    bottom: 4,
                })
                .desired_width(search_w),
        );
        if !st.edit_open
            && !st.youtube_picker_open
            && !st.move_open
            && !st.categories_modal_open
            && !st.mobile_import_open
            && st.pending_ocr_confirm.is_none()
            && !app.sidebar_open
            && !app.quick_translator.open
            && !ui.ctx().egui_wants_keyboard_input()
            && ui.input(|i| {
                i.key_pressed(egui::Key::Slash)
                    && !i.modifiers.shift
                    && !i.modifiers.ctrl
                    && !i.modifiers.command
                    && !i.modifiers.alt
            })
        {
            search_resp.request_focus();
        }
        if search_resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            ui.ctx().memory_mut(|m| m.surrender_focus(search_resp.id));
        }
        crate::app::paint_search_slash_badge(ui, search_resp.rect, tokens);
    });
    ui.vertical(|ui| {
        field_label(ui, tr(app, "library.level", "Level"));
        let level_options: Vec<(String, String)> = vec![
            ("all".to_string(), tr(app, "library.levelAll", "All")),
            ("A1".to_string(), "A1".to_string()),
            ("A2".to_string(), "A2".to_string()),
            ("B1".to_string(), "B1".to_string()),
            ("B2".to_string(), "B2".to_string()),
            ("C1".to_string(), "C1".to_string()),
            ("C2".to_string(), "C2".to_string()),
        ];
        let level_current = if st.level_filter.is_empty() {
            "all".to_string()
        } else {
            st.level_filter.clone()
        };
        if let Some(v) = filter_combo(
            ui,
            "library-level",
            &level_options,
            &level_current,
            Some(level_w),
        ) {
            st.level_filter = v;
        }
    });
    ui.vertical(|ui| {
        field_label(ui, tr(app, "library.archiveFilter", "Status"));
        let archive_options: Vec<(String, String)> = vec![
            (
                "active".to_string(),
                tr(app, "library.archiveActive", "Active"),
            ),
            (
                "archived".to_string(),
                tr(app, "library.archiveArchived", "Archive"),
            ),
            ("all".to_string(), tr(app, "library.archiveAll", "All")),
        ];
        let archive_current = if st.archive_filter.is_empty() {
            "active".to_string()
        } else {
            st.archive_filter.clone()
        };
        if let Some(v) = filter_combo(
            ui,
            "library-archive",
            &archive_options,
            &archive_current,
            Some(status_w),
        ) {
            st.archive_filter = v;
        }
    });
    ui.vertical(|ui| {
        field_label(ui, tr(app, "library.sort", "Sort"));
        let sort_options: Vec<(String, String)> = vec![
            (
                "title".to_string(),
                tr(app, "library.sortByTitle", "By title"),
            ),
            (
                "author".to_string(),
                tr(app, "library.sortByAuthor", "By author"),
            ),
            (
                "length".to_string(),
                tr(app, "library.sortByLength", "By length"),
            ),
            (
                "known".to_string(),
                tr(app, "library.sortByKnown", "Known words"),
            ),
            ("new".to_string(), tr(app, "library.sortByNew", "New words")),
            (
                "learning".to_string(),
                tr(app, "library.sortByLearning", "Learning words"),
            ),
            (
                "progress".to_string(),
                tr(app, "library.sortByProgress", "By progress"),
            ),
            ("year".to_string(), tr(app, "library.sortByYear", "By date")),
        ];
        let sort_current = if st.sort_key.is_empty() {
            "title".to_string()
        } else {
            st.sort_key.clone()
        };
        if let Some(v) = filter_combo(
            ui,
            "library-sort",
            &sort_options,
            &sort_current,
            Some(sort_w),
        ) {
            st.sort_key = v;
        }
    });
    ui.vertical(|ui| {
        ui.add_space(17.0);
        let dir_icon = if st.sort_reverse {
            crate::svg_assets::UiIcon::ArrowDown
        } else {
            crate::svg_assets::UiIcon::ArrowUp
        };
        let hover = if st.sort_reverse {
            "Sort descending (click for ascending)"
        } else {
            "Sort ascending (click for descending)"
        };
        let rev_resp = ui
            .add(
                egui::Button::new("")
                    .min_size(egui::vec2(28.0, 24.0))
                    .fill(if st.sort_reverse {
                        tokens.accent
                    } else {
                        tokens.panel_strong
                    })
                    .stroke(crate::app::glass_card_stroke(&tokens)),
            )
            .on_hover_text(hover);
        crate::svg_assets::paint_icon_at(
            ui.ctx(),
            ui.painter(),
            rev_resp.rect.center(),
            14.0,
            dir_icon,
            if st.sort_reverse {
                tokens.accent_ink
            } else {
                tokens.ink
            },
        );
        if rev_resp.clicked() {
            st.sort_reverse = !st.sort_reverse;
        }
    });
}

/// One book-card stat (production `.card-stat`): value line(s) per the
/// `cardStatsMode` pref (percentages | counts | both) over the label.
fn stat_label(
    ui: &mut egui::Ui,
    pct: usize,
    count: usize,
    mode: &str,
    locale: &str,
    theme: &str,
    label: &str,
    color: egui::Color32,
    muted: egui::Color32,
) {
    ui.vertical(|ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        match mode {
            "counts" => {
                ui.label(
                    egui::RichText::new(format_count(count, locale))
                        .font(crate::app::heading_font(15.0, theme))
                        .color(color),
                );
            }
            "both" => {
                ui.label(
                    egui::RichText::new(format!("{pct}%"))
                        .font(crate::app::heading_font(15.0, theme))
                        .color(color),
                );
                ui.label(
                    egui::RichText::new(format_count(count, locale))
                        .size(12.0)
                        .color(muted),
                );
            }
            _ => {
                ui.label(
                    egui::RichText::new(format!("{pct}%"))
                        .font(crate::app::heading_font(15.0, theme))
                        .color(color),
                );
            }
        }
        ui.add(egui::Label::new(egui::RichText::new(label).size(11.5).color(muted)).wrap());
    });
}

/// The import form card content (right column on desktop widths, bottom
/// sheet on compact widths): heading, file-import button, paste fields,
/// YouTube URL row and the submit button. Returns the pending add-text /
/// File-import outcome: `(content, cover, author, ocr_pages, ocr_engine)`.
type FileImportResult = Result<
    (
        String,
        Option<String>,
        String,
        Vec<crate::model::PdfOcrPage>,
        String,
    ),
    String,
>;

/// Import one picked file (desktop rfd dialog or Android SAF copy)
/// by extension dispatch, exactly like production's file import.
struct BgFileImportOutcome {
    title: String,
    lang: String,
    extension: String,
    source_path: String,
    result: FileImportResult,
}

const MAX_PLAIN_TEXT_IMPORT_BYTES: u64 = 32 * 1024 * 1024;

fn read_plain_text_capped(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("Could not import file: {e}"))?;
    if meta.len() > MAX_PLAIN_TEXT_IMPORT_BYTES {
        return Err("Text file exceeds the 32 MiB import limit.".to_string());
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Could not import file: {e}"))?;
    Ok(crate::import_formats::decode_text_bytes(&bytes))
}

#[allow(clippy::too_many_arguments)]
fn add_text_to_import_form(
    title: &str,
    author: &str,
    content: &str,
    cover_url: &str,
    kind: &str,
    source_path: &str,
    ocr_pages: Vec<crate::model::PdfOcrPage>,
    ocr_engine: &str,
) {
    let mut st = state_lock();
    st.import_type = "files".to_string();
    st.new_title = title.to_string();
    st.new_author = author.to_string();
    st.new_content = content.to_string();
    st.new_cover_url = cover_url.to_string();
    st.new_kind = kind.to_string();
    st.pending_source_path = source_path.to_string();
    st.pending_ocr_pages = ocr_pages;
    st.pending_ocr_engine = ocr_engine.to_string();
    st.mobile_import_open = true;
}

fn fold_diacritics(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(|c| c.to_lowercase()) {
        let mapped = match c {
            'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' | 'ā' | 'ą' => 'a',
            'ć' | 'č' | 'ç' => 'c',
            'é' | 'è' | 'ê' | 'ë' | 'ē' | 'ę' | 'ě' => 'e',
            'í' | 'ì' | 'î' | 'ï' | 'ī' => 'i',
            'ł' => 'l',
            'ń' | 'ň' | 'ñ' => 'n',
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ø' | 'ō' => 'o',
            'ř' | 'ś' | 'š' | 'ş' => 's',
            'ú' | 'ù' | 'û' | 'ü' | 'ū' | 'ů' => 'u',
            'ý' | 'ÿ' => 'y',
            'ź' | 'ż' | 'ž' => 'z',
            'ß' => {
                out.push_str("ss");
                continue;
            }
            other => other,
        };
        out.push(mapped);
    }
    out
}

fn poll_bg_file_import(app: &mut WordHunterApp) -> bool {
    let Some(rx) = state_lock().file_import_rx.take() else {
        return false;
    };
    match rx.try_recv() {
        Ok(outcome) => {
            let cancelled = {
                let mut st = state_lock();
                st.file_import_label.clear();
                st.file_import_started = None;
                st.file_import_cancel
                    .swap(false, std::sync::atomic::Ordering::Relaxed)
            };
            let keep_ext = matches!(
                outcome.extension.as_str(),
                "pdf" | "png" | "jpg" | "jpeg" | "webp"
            );
            #[cfg(target_os = "android")]
            if !keep_ext && !outcome.source_path.is_empty() {
                let _ = std::fs::remove_file(&outcome.source_path);
            }
            if cancelled {
                cleanup_managed_android_import(
                    &outcome.extension,
                    &outcome.source_path,
                    &app.data.texts,
                );
                app.set_status(tr(app, "import.ocrCancelled", "Import cancelled."));
                return false;
            }
            match outcome.result {
                Ok((content, _cover, _author, _pages, _engine)) if content.trim().is_empty() => {
                    cleanup_managed_android_import(
                        &outcome.extension,
                        &outcome.source_path,
                        &app.data.texts,
                    );
                    app.set_status("Imported file is empty.");
                }
                Ok((content, cover, author, ocr_pages, ocr_engine)) => {
                    let keep_source_path = if keep_ext {
                        outcome.source_path.as_str()
                    } else {
                        ""
                    };
                    add_text_to_import_form(
                        &outcome.title,
                        &author,
                        &content,
                        cover.as_deref().unwrap_or(""),
                        "file",
                        keep_source_path,
                        ocr_pages,
                        &ocr_engine,
                    );
                    app.set_status(format!(
                        "Loaded '{}' into Import form — review and click Add to library.",
                        outcome.title
                    ));
                }
                Err(e) => {
                    cleanup_managed_android_import(
                        &outcome.extension,
                        &outcome.source_path,
                        &app.data.texts,
                    );
                    app.set_status(e);
                }
            }
            false
        }
        Err(mpsc::TryRecvError::Empty) => {
            state_lock().file_import_rx = Some(rx);
            true
        }
        Err(mpsc::TryRecvError::Disconnected) => {
            let mut st = state_lock();
            st.file_import_label.clear();
            st.file_import_started = None;
            app.set_status("File import stopped unexpectedly.");
            false
        }
    }
}

/// Import one picked file (desktop rfd dialog or Android SAF copy)
/// by extension dispatch, running heavy parsers (EPUB/PDF/OCR/MOBI) on a
/// background thread so the UI never freezes.
fn import_picked_file(app: &mut WordHunterApp, path: &Path) {
    let extension = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if extension == "lua" {
        // WordHunterWoW SavedVariables: vocabulary rows, not a text.
        import_wow_addon(app, path);
        #[cfg(target_os = "android")]
        let _ = std::fs::remove_file(path);
        return;
    }
    let lang = app.current_lang();
    let title = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Untitled".to_string());
    let path_owned = path.to_path_buf();
    let _source_path = path.to_string_lossy().into_owned();
    let is_ocr_file = matches!(extension.as_str(), "jpg" | "jpeg" | "png" | "webp" | "pdf");
    let is_heavy = matches!(
        extension.as_str(),
        "epub" | "pdf" | "jpg" | "jpeg" | "png" | "webp" | "mobi" | "azw" | "azw3"
    );
    if is_ocr_file && !cfg!(target_os = "android") {
        let mut st = state_lock();
        if st.file_import_rx.is_some() {
            app.set_status("Another file import is already running.");
            return;
        }
        st.pending_ocr_confirm = Some((path_owned, title, lang, extension));
        return;
    }
    if is_heavy {
        start_bg_heavy_import(app, path_owned, title, lang, extension);
        return;
    }
    let imported: FileImportResult = match extension.as_str() {
        "srt" | "vtt" | "ass" | "ssa" => crate::import_formats::subtitle_text(path)
            .map(|text| (text, None, String::new(), Vec::new(), String::new())),
        _ => read_plain_text_capped(path)
            .map(|text| (text, None, String::new(), Vec::new(), String::new())),
    };
    #[cfg(target_os = "android")]
    let _ = std::fs::remove_file(path);
    match imported {
        Ok((content, _cover, _author, _pages, _engine)) if content.trim().is_empty() => {
            app.set_status("Imported file is empty.");
        }
        Ok((content, cover, author, ocr_pages, ocr_engine)) => {
            add_text_to_import_form(
                &title,
                &author,
                &content,
                cover.as_deref().unwrap_or(""),
                "file",
                "",
                ocr_pages,
                &ocr_engine,
            );
            app.set_status(format!(
                "Loaded '{title}' into Import form — review and click Add to library."
            ));
        }
        Err(e) => {
            app.set_status(e);
        }
    }
}

fn start_bg_heavy_import(
    app: &mut WordHunterApp,
    path_owned: std::path::PathBuf,
    title: String,
    lang: String,
    extension: String,
) {
    if state_lock().file_import_rx.is_some() {
        app.set_status("Another file import is already running.");
        return;
    }
    if matches!(extension.as_str(), "pdf" | "jpg" | "jpeg" | "png" | "webp") {
        crate::app::sync_ocr_runtime_prefs(&app.data.prefs);
    }
    let source_path = path_owned.to_string_lossy().into_owned();
    let (tx, rx) = mpsc::channel();
    {
        let mut st = state_lock();
        st.file_import_cancel
            .store(false, std::sync::atomic::Ordering::Relaxed);
        st.file_import_rx = Some(rx);
        st.file_import_label = format!("Importing {title}…");
        st.file_import_started = Some(std::time::Instant::now());
    }
    app.set_status(format!("Importing {title}…"));
    let ext_bg = extension.clone();
    let lang_bg = lang.clone();
    std::thread::spawn(move || {
        let mut resolved_title = title;
        let result: FileImportResult = match ext_bg.as_str() {
            "epub" => {
                let opf_title = crate::import_formats::epub_title(&path_owned);
                if !opf_title.trim().is_empty() {
                    resolved_title = opf_title;
                }
                crate::import_formats::epub_text_and_cover(&path_owned)
                    .map(|(text, cover, author)| (text, cover, author, Vec::new(), String::new()))
            }
            "pdf" => crate::import_formats::pdf_import(&path_owned, &lang_bg)
                .map(|(text, pages, engine)| (text, None, String::new(), pages, engine)),
            "jpg" | "jpeg" | "png" | "webp" => {
                crate::import_formats::image_ocr_import(&path_owned, &lang_bg)
                    .map(|(text, pages, engine)| (text, None, String::new(), pages, engine))
            }
            "mobi" | "azw" | "azw3" => crate::import_formats::mobi_text_and_cover(&path_owned)
                .map(|(text, cover, author)| (text, cover, author, Vec::new(), String::new())),
            _ => read_plain_text_capped(&path_owned)
                .map(|text| (text, None, String::new(), Vec::new(), String::new())),
        };
        let _ = tx.send(BgFileImportOutcome {
            title: resolved_title,
            lang: lang_bg,
            extension: ext_bg,
            source_path,
            result,
        });
    });
}

fn paint_segmented_bar(
    ui: &mut egui::Ui,
    known_pct: usize,
    learning_pct: usize,
    tokens: &crate::app::ThemeTokens,
) {
    let w = ui.available_width().max(40.0);
    let bar_h = 7.0;
    let (bar_rect, _) = ui.allocate_exact_size(egui::vec2(w, bar_h), egui::Sense::hover());
    let p = ui.painter();
    let r = egui::CornerRadius::same(4);
    p.rect_filled(bar_rect, r, tokens.line.gamma_multiply(0.75));
    let known_w = (w * (known_pct.min(100) as f32 / 100.0)).round();
    if known_w > 0.0 {
        let known_rect = egui::Rect::from_min_size(bar_rect.min, egui::vec2(known_w, bar_h));
        p.rect_filled(known_rect, r, tokens.green);
    }
    let learn_w =
        (w * (learning_pct.min(100usize.saturating_sub(known_pct)) as f32 / 100.0)).round();
    if learn_w > 0.0 {
        let learn_rect = egui::Rect::from_min_size(
            egui::pos2(bar_rect.left() + known_w, bar_rect.top()),
            egui::vec2(learn_w, bar_h),
        );
        p.rect_filled(learn_rect, r, tokens.blue);
    }
}

fn show_move_book_window(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    let (open, target_id, mut target_lang) = {
        let st = state_lock();
        (
            st.move_open,
            st.move_id.clone(),
            st.move_target_lang.clone(),
        )
    };
    if !open {
        return;
    }
    let Some(book_id) = target_id else {
        state_lock().move_open = false;
        return;
    };
    let book_lang = app
        .data
        .text(&book_id)
        .map(|d| {
            if d.language.trim().is_empty() {
                app.current_lang()
            } else {
                d.language.clone()
            }
        })
        .unwrap_or_else(|| app.current_lang());
    let book_title = app
        .data
        .text(&book_id)
        .map(|d| d.title.clone())
        .unwrap_or_default();
    let choices: Vec<&str> = crate::app::LEARNING_LANGUAGES
        .iter()
        .copied()
        .filter(|code| *code != book_lang.as_str())
        .collect();
    if !choices.iter().any(|c| *c == target_lang.as_str()) {
        target_lang = choices.first().copied().unwrap_or("en").to_string();
    }
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    let mut keep_open = true;
    let mut do_move = false;
    let mut do_cancel = false;
    let move_modal_w = (ui.ctx().content_rect().width() - 40.0).clamp(260.0, 316.0);
    egui::Window::new(tr(app, "moveBook.title", "Move Book"))
        .open(&mut keep_open)
        .collapsible(false)
        .resizable(false)
        .default_width(move_modal_w + 24.0)
        .show(ui.ctx(), |ui| {
            ui.set_width(move_modal_w);
            if !book_title.is_empty() {
                ui.label(egui::RichText::new(book_title).strong().color(tokens.ink));
                ui.add_space(4.0);
            }
            ui.label(
                egui::RichText::new(tr(
                    app,
                    "moveBook.hint",
                    "Select the target language profile for this book:",
                ))
                .color(tokens.muted),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let (flag_rect, _) =
                    ui.allocate_exact_size(egui::vec2(22.0, 15.0), egui::Sense::hover());
                crate::app::paint_flag(ui.painter(), flag_rect, &target_lang);
                egui::ComboBox::from_id_salt("move-book-target-lang")
                    .selected_text(crate::app::locale_display_name(&target_lang))
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        for code in &choices {
                            ui.horizontal(|ui| {
                                let (r, _) = ui.allocate_exact_size(
                                    egui::vec2(20.0, 14.0),
                                    egui::Sense::hover(),
                                );
                                crate::app::paint_flag(ui.painter(), r, code);
                                if ui
                                    .selectable_label(
                                        target_lang == *code,
                                        crate::app::locale_display_name(code),
                                    )
                                    .clicked()
                                {
                                    target_lang = (*code).to_string();
                                }
                            });
                        }
                    });
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button(tr(app, "moveBook.cancel", "Cancel")).clicked() {
                    do_cancel = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(tr(app, "moveBook.confirm", "Move"))
                                    .strong()
                                    .color(tokens.accent_ink),
                            )
                            .fill(tokens.accent),
                        )
                        .clicked()
                    {
                        do_move = true;
                    }
                });
            });
        });
    {
        let mut st = state_lock();
        st.move_target_lang = target_lang.clone();
        if !keep_open || do_cancel {
            st.move_open = false;
            st.move_id = None;
            return;
        }
    }
    if do_move {
        app.data
            .prefs
            .last_read_text_ids
            .retain(|_, v| v != &book_id);
        if let Some(old_profile) = app.data.profiles.get_mut(&book_lang) {
            old_profile.archived_book_ids.retain(|id| id != &book_id);
        }
        app.data
            .ensure_profile(&target_lang, crate::app::locale_display_name(&target_lang));
        if let Some(doc) = app.data.text_mut(&book_id) {
            doc.language = target_lang.clone();
            doc.updated_at = now_iso();
        }
        if app.selected_text_id.as_deref() == Some(book_id.as_str()) {
            app.selected_text_id = None;
        }
        {
            let mut st = state_lock();
            st.move_open = false;
            st.move_id = None;
        }
        app.save();
        app.set_status(format!(
            "Moved book to {}.",
            crate::app::locale_display_name(&target_lang)
        ));
    }
}

fn show_manage_categories_window(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    let open = state_lock().categories_modal_open;
    if !open {
        return;
    }
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    let active_lang = app.current_lang();
    let hidden_builtin_ids: std::collections::HashSet<String> = app
        .data
        .profile()
        .map(|p| p.hidden_built_in_books.iter().cloned().collect())
        .unwrap_or_default();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for meta in crate::starter_books::for_lang(&active_lang) {
        if hidden_builtin_ids.contains(&meta.id) {
            continue;
        }
        if let Some(cat) = app.ui_state.book_category(&meta.id) {
            *counts.entry(cat.to_string()).or_insert(0) += 1;
        }
    }
    for t in &app.data.texts {
        if !t.language.trim().is_empty() && !t.language.eq_ignore_ascii_case(&active_lang) {
            continue;
        }
        if let Some(cat) = app.ui_state.book_category(&t.id) {
            *counts.entry(cat.to_string()).or_insert(0) += 1;
        }
    }

    let (mut draft, mut renaming, mut rename_draft, mut confirming_delete) = {
        let st = state_lock();
        (
            st.new_category_draft.clone(),
            st.renaming_category.clone(),
            st.rename_category_draft.clone(),
            st.confirming_delete_category.clone(),
        )
    };
    let categories_snapshot = app.ui_state.library_categories.clone();
    let mut keep_open = true;
    let mut add_submit = false;
    let mut rename_submit: Option<(String, String)> = None;
    let mut delete_now: Option<String> = None;
    let mut move_req: Option<(String, isize)> = None;

    let safe = app.modal_safe_rect(ui.ctx());
    let modal_w = (safe.width() - 32.0).clamp(240.0, 440.0);
    let max_list_h = (safe.height() - 180.0).clamp(110.0, 380.0);
    egui::Window::new(tr(app, "library.manageCategories", "Manage categories"))
        .id(egui::Id::unique("library-manage-categories-window"))
        .open(&mut keep_open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, app.modal_center_offset(ui.ctx()))
        .default_width(modal_w)
        .show(ui.ctx(), |ui| {
            ui.set_width((modal_w - 20.0).max(220.0));
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            let add_btn_label = tr(app, "library.addCategory", "Add category");
            let add_btn_w = (ui.fonts_mut(|f| {
                f.layout_no_wrap(
                    add_btn_label.clone(),
                    egui::FontId::proportional(13.5),
                    tokens.accent_ink,
                )
                .size()
                .x
            }) + 24.0)
                .clamp(92.0, 150.0);
            ui.horizontal_wrapped(|ui| {
                let input_w = (ui.available_width() - add_btn_w - 8.0).max(110.0);
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut draft)
                        .id(egui::Id::unique("library-new-category-input"))
                        .hint_text(tr(
                            app,
                            "library.newCategoryPlaceholder",
                            "New category name...",
                        ))
                        .desired_width(input_w),
                );
                let enter_pressed =
                    resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let btn_clicked = ui
                    .add_enabled(
                        !draft.trim().is_empty(),
                        egui::Button::new(
                            egui::RichText::new(&add_btn_label)
                                .strong()
                                .color(tokens.accent_ink),
                        )
                        .fill(tokens.accent)
                        .min_size(egui::vec2(add_btn_w, 30.0)),
                    )
                    .clicked();
                if (btn_clicked || enter_pressed) && !draft.trim().is_empty() {
                    add_submit = true;
                }
            });
            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);
            if categories_snapshot.is_empty() {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(tr(
                            app,
                            "library.noCategoriesYet",
                            "No custom categories yet. Create one above to organize and group your books.",
                        ))
                        .color(tokens.muted),
                    )
                    .wrap(),
                );
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("library-manage-categories-scroll")
                    .max_height(max_list_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        let cat_len = categories_snapshot.len();
                        for (idx, cat) in categories_snapshot.iter().enumerate() {
                            let count = counts.get(cat).copied().unwrap_or(0);
                            egui::Frame::new()
                                .fill(crate::app::glass_subpanel_fill(&tokens))
                                .stroke(crate::app::glass_card_stroke(&tokens))
                                .corner_radius(egui::CornerRadius::same(6))
                                .inner_margin(egui::Margin::symmetric(10, 8))
                                .show(ui, |ui| {
                                    ui.set_width((ui.available_width() - 4.0).max(200.0));
                                    if renaming.as_deref() == Some(cat.as_str()) {
                                        ui.horizontal_wrapped(|ui| {
                                            let input_w = (ui.available_width() - 126.0).max(100.0);
                                            let r_resp = ui.add(
                                                egui::TextEdit::singleline(&mut rename_draft)
                                                    .id(egui::Id::unique(("library-rename-category-input", cat.as_str())))
                                                    .desired_width(input_w),
                                            );
                                            let r_enter = r_resp.lost_focus()
                                                && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                            if (ui
                                                .add_enabled(
                                                    !rename_draft.trim().is_empty(),
                                                    egui::Button::new(
                                                        egui::RichText::new(tr(
                                                            app,
                                                            "library.saveCategory",
                                                            "Save",
                                                        ))
                                                        .color(tokens.accent_ink),
                                                    )
                                                    .fill(tokens.accent),
                                                )
                                                .clicked()
                                                || r_enter)
                                                && !rename_draft.trim().is_empty()
                                            {
                                                rename_submit =
                                                    Some((cat.clone(), rename_draft.clone()));
                                            }
                                            if ui
                                                .button(tr(app, "library.moveCancel", "Cancel"))
                                                .clicked()
                                            {
                                                renaming = None;
                                                rename_draft.clear();
                                            }
                                        });
                                    } else {
                                        let btn_sz = if cfg!(target_os = "android") || app.compact_layout {
                                            egui::vec2(32.0, 28.0)
                                        } else {
                                            egui::vec2(24.0, 22.0)
                                        };
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(
                                                egui::RichText::new(cat)
                                                    .strong()
                                                    .color(tokens.ink),
                                            );
                                            let count_lbl = tr(
                                                app,
                                                "library.categoryBooksCount",
                                                "{count} books",
                                            )
                                            .replace("{count}", &count.to_string());
                                            ui.label(
                                                egui::RichText::new(format!("({count_lbl})"))
                                                    .small()
                                                    .color(tokens.muted),
                                            );
                                        });
                                        ui.add_space(4.0);
                                        ui.horizontal_wrapped(|ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            let up_resp = ui
                                                .add_enabled(
                                                    idx > 0,
                                                    egui::Button::new("")
                                                        .min_size(btn_sz)
                                                        .fill(tokens.panel_strong),
                                                )
                                                .on_hover_text(tr(
                                                    app,
                                                    "library.moveUp",
                                                    "Move up",
                                                ));
                                            crate::svg_assets::paint_icon_at(
                                                ui.ctx(),
                                                ui.painter(),
                                                up_resp.rect.center(),
                                                12.0,
                                                crate::svg_assets::UiIcon::ChevronUp,
                                                if idx > 0 {
                                                    tokens.ink
                                                } else {
                                                    tokens.muted.gamma_multiply(0.5)
                                                },
                                            );
                                            if up_resp.clicked() {
                                                move_req = Some((cat.clone(), -1));
                                            }
                                            let down_resp = ui
                                                .add_enabled(
                                                    idx + 1 < cat_len,
                                                    egui::Button::new("")
                                                        .min_size(btn_sz)
                                                        .fill(tokens.panel_strong),
                                                )
                                                .on_hover_text(tr(
                                                    app,
                                                    "library.moveDown",
                                                    "Move down",
                                                ));
                                            crate::svg_assets::paint_icon_at(
                                                ui.ctx(),
                                                ui.painter(),
                                                down_resp.rect.center(),
                                                12.0,
                                                crate::svg_assets::UiIcon::ChevronDown,
                                                if idx + 1 < cat_len {
                                                    tokens.ink
                                                } else {
                                                    tokens.muted.gamma_multiply(0.5)
                                                },
                                            );
                                            if down_resp.clicked() {
                                                move_req = Some((cat.clone(), 1));
                                            }
                                            if confirming_delete.as_deref() == Some(cat.as_str()) {
                                                if ui
                                                    .button(
                                                        egui::RichText::new(tr(
                                                            app,
                                                            "library.deleteCategory",
                                                            "Delete",
                                                        ))
                                                        .color(tokens.red),
                                                    )
                                                    .clicked()
                                                {
                                                    delete_now = Some(cat.clone());
                                                    confirming_delete = None;
                                                }
                                                if ui
                                                    .button(tr(app, "library.moveCancel", "Cancel"))
                                                    .clicked()
                                                {
                                                    confirming_delete = None;
                                                }
                                            } else {
                                                if ui
                                                    .small_button(tr(
                                                        app,
                                                        "library.renameCategory",
                                                        "Rename",
                                                    ))
                                                    .clicked()
                                                {
                                                    renaming = Some(cat.clone());
                                                    rename_draft = cat.clone();
                                                    confirming_delete = None;
                                                    ui.ctx().memory_mut(|m| {
                                                        m.request_focus(egui::Id::unique((
                                                            "library-rename-category-input",
                                                            cat.as_str(),
                                                        )));
                                                    });
                                                }
                                                if ui
                                                    .small_button(
                                                        egui::RichText::new(tr(
                                                            app,
                                                            "library.deleteCategory",
                                                            "Delete",
                                                        ))
                                                        .color(tokens.red),
                                                    )
                                                    .clicked()
                                                {
                                                    if count > 0 {
                                                        confirming_delete = Some(cat.clone());
                                                    } else {
                                                        delete_now = Some(cat.clone());
                                                    }
                                                }
                                            }
                                        });
                                    }
                                });
                            ui.add_space(6.0);
                        }
                    });
            }
        });

    let mut changed = false;
    if add_submit {
        match app.ui_state.add_library_category(&draft) {
            Ok(name) => {
                draft.clear();
                changed = true;
                let msg = tr(app, "library.categoryAdded", "Category “{name}” added.")
                    .replace("{name}", &name);
                app.set_status(msg);
            }
            Err("duplicate") => {
                app.set_status(tr(
                    app,
                    "library.categoryDuplicate",
                    "A category with this name already exists.",
                ));
            }
            Err(_) => {}
        }
    }
    if let Some((old_name, new_raw)) = rename_submit {
        match app.ui_state.rename_library_category(&old_name, &new_raw) {
            Ok(new_name) => {
                renaming = None;
                rename_draft.clear();
                changed = true;
                let msg = tr(
                    app,
                    "library.categoryRenamed",
                    "Category renamed to “{name}”.",
                )
                .replace("{name}", &new_name);
                app.set_status(msg);
            }
            Err("duplicate") => {
                app.set_status(tr(
                    app,
                    "library.categoryDuplicate",
                    "A category with this name already exists.",
                ));
            }
            Err(_) => {}
        }
    }
    if let Some(name) = delete_now {
        if app.ui_state.delete_library_category(&name) {
            if renaming.as_deref() == Some(name.as_str()) {
                renaming = None;
                rename_draft.clear();
            }
            changed = true;
            let msg = tr(app, "library.categoryDeleted", "Category “{name}” deleted.")
                .replace("{name}", &name);
            app.set_status(msg);
        }
    }
    if let Some((name, delta)) = move_req {
        if app.ui_state.move_library_category(&name, delta) {
            changed = true;
        }
    }
    if changed {
        app.store.save_ui_state(&app.ui_state);
    }

    let mut st = state_lock();
    st.new_category_draft = draft;
    st.renaming_category = renaming;
    st.rename_category_draft = rename_draft;
    st.confirming_delete_category = confirming_delete;
    if changed {
        st.categories_rev = st.categories_rev.wrapping_add(1);
    }
    if !keep_open {
        st.categories_modal_open = false;
        st.renaming_category = None;
        st.rename_category_draft.clear();
        st.confirming_delete_category = None;
    }
}

/// YouTube requests for `show()` to apply (the file-import handler runs
/// inline here, as before).
fn show_import_card(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    show_close: bool,
) -> (
    Option<(String, String, String, String, String, String)>,
    Option<String>,
    bool,
) {
    let mut add_request: Option<(String, String, String, String, String, String)> = None;
    let mut youtube_request: Option<String> = None;
    let mut close_clicked = false;
    #[cfg_attr(target_os = "android", allow(unused_mut))]
    let mut imported_file_ok = false;

    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
    let inner_w = (ui.available_width() - 10.0).max(200.0);
    ui.set_max_width(inner_w);
    let available_categories = app.ui_state.library_categories.clone();

    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(
                egui::RichText::new(tr(app, "import.eyebrow", "Custom text").to_uppercase())
                    .size(11.0)
                    .strong()
                    .color(tokens.muted),
            );
            ui.label(
                egui::RichText::new(tr(app, "import.heading", "Import"))
                    .size(22.0)
                    .strong()
                    .font(crate::app::heading_font(22.0, &app.data.prefs.theme))
                    .color(tokens.ink),
            );
        });
        if show_close {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new("×").size(18.0).color(tokens.ink))
                            .min_size(egui::vec2(32.0, 32.0))
                            .fill(tokens.panel_strong)
                            .stroke(crate::app::glass_card_stroke(&tokens)),
                    )
                    .clicked()
                {
                    close_clicked = true;
                }
            });
        }
    });
    ui.add_space(10.0);

    let import_type = {
        let mut st = state_lock();
        if st.import_type.is_empty() {
            st.import_type = "files".to_string();
        }
        let mut current = st.import_type.clone();
        ui.label(
            egui::RichText::new(tr(app, "import.modeLabel", "Import type"))
                .small()
                .strong()
                .color(tokens.muted),
        );
        ui.add_space(2.0);
        let books_lbl = tr(app, "import.modeBooks", "Import books / texts");
        let yt_lbl = tr(app, "import.modeYoutube", "Import YouTube subtitles");
        let type_label = match current.as_str() {
            "youtube" => yt_lbl.as_str(),
            "wow" => "Import WordHunterWoW (.lua)",
            _ => books_lbl.as_str(),
        };
        egui::ComboBox::from_id_salt("library-import-type")
            .selected_text(type_label)
            .width(inner_w)
            .show_ui(ui, |ui| {
                let options: &[(&str, &str)] = &[
                    ("files", books_lbl.as_str()),
                    ("youtube", yt_lbl.as_str()),
                    ("wow", "Import WordHunterWoW (.lua)"),
                ];
                for &(val, label) in options {
                    if ui.selectable_label(current == val, label).clicked() {
                        current = val.to_string();
                    }
                }
            });
        st.import_type = current.clone();
        current
    };
    ui.add_space(8.0);

    match import_type.as_str() {
        "youtube" => {
            let mut st = state_lock();
            ui.label(
                egui::RichText::new("YouTube URL")
                    .small()
                    .color(tokens.muted),
            );
            let yt_resp = ui.add(
                egui::TextEdit::singleline(&mut st.youtube_url)
                    .id(egui::Id::unique("library-import-youtube-url"))
                    .hint_text("https://www.youtube.com/watch?v=…")
                    .desired_width(inner_w),
            );
            let yt_enter = yt_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.add_space(8.0);
            let youtube_busy = st.youtube_loading || st.youtube_listing;
            let youtube_label = if st.youtube_listing {
                "Fetching caption tracks…"
            } else if st.youtube_loading {
                "Fetching captions…"
            } else {
                "Import YouTube captions"
            };
            let btn_clicked = ui
                .add_enabled(
                    !youtube_busy,
                    egui::Button::new(
                        egui::RichText::new(youtube_label)
                            .strong()
                            .color(tokens.accent_ink),
                    )
                    .fill(tokens.accent)
                    .min_size(egui::vec2(inner_w, 38.0)),
                )
                .clicked();
            if (btn_clicked || yt_enter) && !youtube_busy && !st.youtube_url.trim().is_empty() {
                youtube_request = Some(st.youtube_url.clone());
            }
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(
                    "Paste a YouTube video URL to fetch available caption tracks into your library.",
                )
                .small()
                .color(tokens.muted),
            );
        }
        "wow" => {
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new("Import WordHunterWoW (.lua)").color(tokens.ink),
                    )
                    .fill(egui::Color32::TRANSPARENT)
                    .stroke(crate::app::glass_card_stroke(&tokens))
                    .min_size(egui::vec2(inner_w, 38.0)),
                )
                .clicked()
            {
                #[cfg(not(target_os = "android"))]
                {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("WordHunterWoW SavedVariables", &["lua"])
                        .pick_file()
                    {
                        import_picked_file(app, &path);
                        imported_file_ok = true;
                    }
                }
                #[cfg(target_os = "android")]
                {
                    if !crate::android_jni::open_document_picker_for("library-import", "*/*") {
                        app.set_status("Could not open the file picker.");
                    }
                }
            }
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(
                    "Imports vocabulary entries from WordHunterWoW SavedVariables into your German profile.",
                )
                .small()
                .color(tokens.muted),
            );
        }
        _ => {
            // --- Choose files action button (distinct verb from dropdown above) ---
            let choose_label = tr(app, "import.chooseFiles", "Choose files…");
            let choose_resp = ui.add(
                egui::Button::new("")
                    .fill(tokens.panel_strong)
                    .stroke(crate::app::glass_card_stroke(&tokens))
                    .min_size(egui::vec2(inner_w, 38.0)),
            );
            let font = egui::FontId::proportional(14.5);
            let text_w = ui
                .painter()
                .layout_no_wrap(choose_label.clone(), font.clone(), tokens.ink)
                .size()
                .x;
            let total_w = 16.0 + 8.0 + text_w;
            let start_x = choose_resp.rect.center().x - total_w * 0.5;
            crate::svg_assets::paint_icon_at(
                ui.ctx(),
                ui.painter(),
                egui::pos2(start_x + 8.0, choose_resp.rect.center().y),
                16.0,
                crate::svg_assets::UiIcon::FileText,
                tokens.ink,
            );
            ui.painter().text(
                egui::pos2(start_x + 24.0, choose_resp.rect.center().y),
                egui::Align2::LEFT_CENTER,
                choose_label,
                font,
                tokens.ink,
            );
            if choose_resp.clicked() {
                #[cfg(not(target_os = "android"))]
                {
                    if let Some(paths) = rfd::FileDialog::new()
                        .add_filter("Text", &["txt", "md", "markdown"])
                        .add_filter("EPUB", &["epub"])
                        .add_filter("PDF", &["pdf"])
                        .add_filter("Subtitles", &["srt", "vtt", "ass", "ssa"])
                        .add_filter("Images (OCR)", &["jpg", "jpeg", "png", "webp"])
                        .add_filter("Ebooks", &["mobi", "azw", "azw3"])
                        .add_filter("WordHunterWoW SavedVariables", &["lua"])
                        .pick_files()
                    {
                        for path in paths {
                            import_picked_file(app, &path);
                        }
                    }
                }
                #[cfg(target_os = "android")]
                {
                    if !crate::android_jni::open_document_picker_for("library-import", "*/*") {
                        app.set_status("Could not open the file picker.");
                    }
                }
            }
            ui.add_space(8.0);
            let import_formats_hint = if cfg!(target_os = "android") {
                app.t_or(
                    "import.androidFormatsHint",
                    "UTF-8 text (.txt, .md), subtitles (.srt, .vtt, .ass), .epub, PDFs (text-layer & scanned), and images (.jpg, .jpeg, .png, .webp) with on-device OCR are supported.",
                )
            } else {
                "UTF-8 text, subtitles, .epub, PDFs, and desktop OCR for .jpg, .jpeg, .png, and .webp are supported. MOBI/AZW works when Calibre (ebook-convert) is installed.".to_string()
            };
            ui.label(
                egui::RichText::new(import_formats_hint)
                    .small()
                    .color(tokens.muted),
            );
            ui.add_space(8.0);
            egui::Frame::new()
                .fill(tokens.panel_strong.gamma_multiply(0.85))
                .stroke(crate::app::glass_card_stroke(&tokens))
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    let ocr_inner_w = (inner_w - 20.0).max(160.0);
                    ui.set_max_width(ocr_inner_w);
                    let ocr_note = if cfg!(target_os = "android") {
                        app.t_or(
                            "import.androidOcrNote",
                            "On-device PP-OCRv5 automatically downloads a small language pack (~6–10 MB) on first scanned PDF or image import (manage packs in Settings).",
                        )
                    } else {
                        "OCR supports Chinese, English, Japanese, Latin, East Slavic and Greek scripts via tesseract/pdftoppm or the PaddleOCR runner.".to_string()
                    };
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(ocr_note)
                                .small()
                                .color(tokens.ink),
                        )
                        .wrap(),
                    );
                });
            ui.add_space(10.0);

            // --- Paste-to-add fields ---
            let mut pick_import_cover = false;
            let mut clear_import_cover = false;
            let mut st = state_lock();
            let active_lang = app.current_lang();
            let field_label = |ui: &mut egui::Ui, text: String| {
                ui.label(egui::RichText::new(text).small().color(tokens.muted));
            };
            field_label(ui, tr(app, "import.title", "Title"));
            ui.add(
                egui::TextEdit::singleline(&mut st.new_title)
                    .id(egui::Id::unique("library-import-title"))
                    .hint_text(tr(app, "import.titlePlaceholder", "e.g. Lesson 1"))
                    .desired_width(inner_w),
            );
            ui.add_space(4.0);
            field_label(ui, tr(app, "import.author", "Author (optional)"));
            ui.add(
                egui::TextEdit::singleline(&mut st.new_author)
                    .id(egui::Id::unique("library-import-author"))
                    .hint_text(tr(app, "import.authorPlaceholder", "e.g. Heinrich Böll"))
                    .desired_width(inner_w),
            );
            ui.add_space(4.0);
            field_label(ui, tr(app, "import.tags", "Tags (optional)"));
            ui.add(
                egui::TextEdit::singleline(&mut st.new_tags)
                    .id(egui::Id::unique("library-import-tags"))
                    .hint_text("e.g. Favorites, Grammar, Vocabulary")
                    .desired_width(inner_w),
            );
            ui.add_space(4.0);
            field_label(ui, tr(app, "import.level", "Level (optional)"));
            egui::ComboBox::from_id_salt("import-level-select")
                .selected_text(if st.new_level.is_empty() {
                    tr(app, "discover.levelAny", "Any")
                } else {
                    st.new_level.clone()
                })
                .width(inner_w)
                .show_ui(ui, |ui| {
                    for opt in ["", "Beginner", "A1", "A2", "B1", "B2", "C1", "C2"] {
                        let lbl = if opt.is_empty() {
                            tr(app, "discover.levelAny", "Any")
                        } else {
                            opt.to_string()
                        };
                        if ui.selectable_label(st.new_level == opt, lbl).clicked() {
                            st.new_level = opt.to_string();
                        }
                    }
                });
            if !available_categories.is_empty() {
                ui.add_space(4.0);
                field_label(ui, tr(app, "library.categoryOptional", "Category (optional)"));
                let none_lbl = tr(app, "library.categoryNone", "No category");
                let selected_cat = if st.new_category.is_empty()
                    || !available_categories.iter().any(|c| c == &st.new_category)
                {
                    none_lbl.clone()
                } else {
                    st.new_category.clone()
                };
                egui::ComboBox::from_id_salt("import-category-select")
                    .selected_text(selected_cat)
                    .width(inner_w)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(st.new_category.is_empty(), &none_lbl)
                            .clicked()
                        {
                            st.new_category.clear();
                        }
                        for cat in &available_categories {
                            if ui
                                .selectable_label(st.new_category == *cat, cat)
                                .clicked()
                            {
                                st.new_category = cat.clone();
                            }
                        }
                    });
            }
            ui.add_space(4.0);
            field_label(ui, tr(app, "import.cover", "Cover (optional)"));
            ui.horizontal(|ui| {
                if !st.new_cover_url.trim().is_empty() {
                    let (crect, _) =
                        ui.allocate_exact_size(egui::vec2(48.0, 68.0), egui::Sense::hover());
                    crate::views::flashcards::paint_cover_image(ui, &st.new_cover_url, crect);
                }
                ui.vertical(|ui| {
                    if ui
                        .small_button(tr(app, "editBook.changeCover", "Choose cover…"))
                        .clicked()
                    {
                        pick_import_cover = true;
                    }
                    if !st.new_cover_url.trim().is_empty()
                        && ui
                            .small_button(tr(app, "editBook.deleteCover", "Remove cover"))
                            .clicked()
                    {
                        clear_import_cover = true;
                    }
                });
            });
            ui.add_space(4.0);
            field_label(ui, tr(app, "import.text", "Text"));
            ui.add(
                egui::TextEdit::multiline(&mut st.new_content)
                    .id(egui::Id::unique("library-import-content"))
                    .hint_text(tr(
                        app,
                        "import.textPlaceholder",
                        "Paste text or load a file above…",
                    ))
                    .desired_rows(5)
                    .desired_width(inner_w),
            );
            ui.add_space(10.0);
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new(tr(app, "import.submit", "Add to library"))
                            .strong()
                            .color(tokens.accent_ink),
                    )
                    .fill(tokens.accent)
                    .min_size(egui::vec2(inner_w, 40.0)),
                )
                .clicked()
            {
                add_request = Some((
                    st.new_title.clone(),
                    st.new_author.clone(),
                    active_lang,
                    st.new_content.clone(),
                    st.new_level.clone(),
                    st.new_tags.clone(),
                ));
            }
            if clear_import_cover {
                st.new_cover_url.clear();
            }
            drop(st);
            if pick_import_cover {
                #[cfg(target_os = "android")]
                {
                    if !crate::android_jni::open_document_picker_for("library-cover", "image/*") {
                        app.set_status("Could not open the image picker.");
                    }
                }
                #[cfg(not(target_os = "android"))]
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Cover image", &["jpg", "jpeg", "png", "webp", "gif"])
                    .pick_file()
                {
                    if let Ok(bytes) = std::fs::read(&path) {
                        if (bytes.len() as u64) <= crate::import_formats::EPUB_COVER_MAX_BYTES {
                            let path_str = path.to_string_lossy();
                            state_lock().new_cover_url = format!(
                                "data:{};base64,{}",
                                crate::import_formats::mime_from_path(&path_str),
                                crate::import_formats::base64_encode(&bytes)
                            );
                        } else {
                            app.set_status(tr(
                                app,
                                "toast.coverTooBig",
                                "Cover is too large (max ~1.5 MB).",
                            ));
                        }
                    }
                }
            }
        }
    }

    (
        add_request,
        youtube_request,
        close_clicked || imported_file_ok,
    )
}

/// Drain background PDF OCR page render completions and record `image_name`
/// only after the PNG exists on disk and the book is still present in `app.data`.
fn poll_pdf_bg_renders(app: &mut WordHunterApp) -> bool {
    let (ready, still_pending) = {
        let mut st = state_lock();
        if st.pdf_bg_render_rxs.is_empty() {
            return false;
        }
        let mut ready = Vec::new();
        let mut remaining = Vec::new();
        for rx in st.pdf_bg_render_rxs.drain(..) {
            let mut disconnected = false;
            loop {
                match rx.try_recv() {
                    Ok(item) => ready.push(item),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
            if !disconnected {
                remaining.push(rx);
            }
        }
        st.pdf_bg_render_rxs = remaining;
        (ready, !st.pdf_bg_render_rxs.is_empty())
    };
    let native_dir = app.store.path().parent().map(std::path::Path::to_path_buf);
    let mut changed = false;
    for (book_id, page_idx, img_name) in ready {
        let on_disk = native_dir
            .as_deref()
            .and_then(|d| crate::store::book_image_path(d, &book_id, &img_name))
            .is_some_and(|p| p.is_file());
        if !on_disk {
            continue;
        }
        let still_exists = app
            .data
            .text(&book_id)
            .is_some_and(|doc| app.data.profiles.contains_key(&doc.language));
        if !still_exists {
            continue;
        }
        if let Some(doc) = app.data.text_mut(&book_id) {
            if let Some(page) = doc.pdf_ocr_pages.get_mut(page_idx) {
                if page.image_name != img_name {
                    page.image_name = img_name;
                    changed = true;
                }
            }
        }
    }
    if changed {
        app.save();
    }
    still_pending
}

/// Poll all Library Android SAF pickers and complete async URI copies off the UI thread.
#[cfg(target_os = "android")]
fn poll_android_pickers(app: &mut WordHunterApp, ctx: &egui::Context) -> bool {
    for tag in ["library-import", "library-cover", "edit-cover", "edit-book-image"] {
        match crate::android_jni::poll_document_picker_for(tag) {
            Some(Ok(uri)) => {
                let rx = crate::android_jni::copy_picker_uri_to_file_async(uri);
                let mut st = state_lock();
                let target_edit_id = if matches!(tag, "edit-cover" | "edit-book-image") {
                    st.android_edit_picker_id
                        .take()
                        .or_else(|| st.edit_id.clone())
                } else {
                    None
                };
                st.android_copy_rx.push((tag, target_edit_id, rx));
                drop(st);
                app.set_status("Copying selected file…");
                ctx.request_repaint_after_secs(0.15);
            }
            Some(Err(_)) => {
                if matches!(tag, "edit-cover" | "edit-book-image") {
                    state_lock().android_edit_picker_id = None;
                }
            }
            None => {}
        }
    }
    let (copied_done, still_copying) = {
        let mut st = state_lock();
        let mut ready = Vec::new();
        let mut remaining = Vec::new();
        for (tag, target_edit_id, rx) in st.android_copy_rx.drain(..) {
            match rx.try_recv() {
                Ok(res) => ready.push((tag, target_edit_id, res)),
                Err(mpsc::TryRecvError::Empty) => remaining.push((tag, target_edit_id, rx)),
                Err(mpsc::TryRecvError::Disconnected) => {
                    ready.push((tag, target_edit_id, Err("File copy disconnected.".to_string())));
                }
            }
        }
        st.android_copy_rx = remaining;
        let busy = !st.android_copy_rx.is_empty();
        if busy {
            ctx.request_repaint_after_secs(0.15);
        }
        (ready, busy)
    };
    for (tag, target_edit_id, res) in copied_done {
        let path = match res {
            Ok(p) => p,
            Err(e) => {
                if matches!(tag, "edit-cover" | "edit-book-image") {
                    let st = state_lock();
                    let still_same_book = st.edit_open
                        && st
                            .edit_id
                            .as_deref()
                            .is_some_and(|id| target_edit_id.as_deref() == Some(id));
                    if !still_same_book {
                        continue;
                    }
                }
                let msg = match tag {
                    "library-cover" | "edit-cover" => format!("Could not read cover image: {e}"),
                    "edit-book-image" => format!("Could not read selected image: {e}"),
                    _ => e,
                };
                app.set_status(msg);
                continue;
            }
        };
        match tag {
            "library-import" => {
                let is_wow = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("lua"));
                import_picked_file(app, &path);
                if is_wow {
                    state_lock().mobile_import_open = false;
                }
            }
            "library-cover" => {
                match crate::views::flashcards::encode_uploaded_word_image(&path) {
                    Ok(data_url) => state_lock().new_cover_url = data_url,
                    Err(e) => app.set_status(e),
                }
                let _ = std::fs::remove_file(&path);
            }
            "edit-cover" => {
                let still_same_book = {
                    let st = state_lock();
                    st.edit_open
                        && st
                            .edit_id
                            .as_deref()
                            .is_some_and(|id| target_edit_id.as_deref() == Some(id))
                };
                if still_same_book {
                    match crate::views::flashcards::encode_uploaded_word_image(&path) {
                        Ok(data_url) => {
                            let mut st = state_lock();
                            if st.edit_open
                                && st
                                    .edit_id
                                    .as_deref()
                                    .is_some_and(|id| target_edit_id.as_deref() == Some(id))
                            {
                                st.edit_cover = data_url;
                            }
                        }
                        Err(e) => app.set_status(e),
                    }
                }
                let _ = std::fs::remove_file(&path);
            }
            "edit-book-image" => {
                let target = {
                    let st = state_lock();
                    if st.edit_open
                        && !st.edit_text_readonly
                        && st
                            .edit_id
                            .as_deref()
                            .is_some_and(|id| target_edit_id.as_deref() == Some(id))
                    {
                        st.edit_id.clone().map(|id| (id, st.edit_text.clone()))
                    } else {
                        None
                    }
                };
                let Some((edit_id, mut edit_text)) = target else {
                    let _ = std::fs::remove_file(&path);
                    continue;
                };
                let within_limit = std::fs::metadata(&path)
                    .ok()
                    .is_some_and(|m| m.len() <= 16 * 1024 * 1024);
                let bytes = if within_limit {
                    std::fs::read(&path).ok()
                } else {
                    None
                };
                let _ = std::fs::remove_file(&path);
                let Some(bytes) = bytes else {
                    app.set_status(tr(app, "toast.importFailed", "Import failed."));
                    continue;
                };
                let ext = match image::guess_format(&bytes) {
                    Ok(image::ImageFormat::Png) => "png",
                    Ok(image::ImageFormat::Jpeg) => "jpg",
                    Ok(image::ImageFormat::WebP) => "webp",
                    Ok(image::ImageFormat::Gif) => "gif",
                    _ => {
                        app.set_status(tr(app, "toast.importFailed", "Import failed."));
                        continue;
                    }
                };
                paste_image_into_edit_text(
                    app,
                    ctx,
                    &edit_id,
                    egui::Id::unique("edit-book-text"),
                    &mut edit_text,
                    &bytes,
                    ext,
                );
                let mut st = state_lock();
                if st.edit_open && st.edit_id.as_deref() == Some(edit_id.as_str()) {
                    st.edit_text = edit_text;
                }
            }
            _ => {}
        }
    }
    still_copying
}

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);

    #[cfg(target_os = "android")]
    let android_copying = poll_android_pickers(app, ui.ctx());
    #[cfg(not(target_os = "android"))]
    let android_copying = false;

    // --- Poll WoW post-import auto-translation batch -------------------------
    if poll_wow_auto_translate(app) {
        ui.ctx().request_repaint_after_secs(0.15);
    }
    if poll_bg_file_import(app) {
        ui.ctx().request_repaint_after_secs(0.15);
    }
    if poll_pdf_bg_renders(app) {
        ui.ctx().request_repaint_after_secs(0.25);
    }
    #[cfg(not(target_os = "android"))]
    {
        let dropped = ui.ctx().input(|i| i.raw.dropped_files.clone());
        if !dropped.is_empty() && state_lock().file_import_rx.is_none() {
            for file in dropped {
                let path = file.path();
                if !path.as_os_str().is_empty() {
                    import_picked_file(app, path);
                }
            }
        }
    }
    let (bg_import_label, bg_started, ocr_confirm) = {
        let st = state_lock();
        (
            st.file_import_label.clone(),
            st.file_import_started,
            st.pending_ocr_confirm.clone(),
        )
    };
    if let Some((path, title, lang, ext)) = ocr_confirm {
        let mut start_now = false;
        let mut cancel_now = false;
        let ocr_modal_w = (ui.ctx().content_rect().width() - 40.0).clamp(260.0, 380.0);
        egui::Window::new(tr(app, "import.ocrWholeBookTitle", "Import PDF / Image?"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .default_width(ocr_modal_w + 20.0)
            .show(ui.ctx(), |ui| {
                ui.set_width(ocr_modal_w);
                ui.label(format!(
                    "Start importing '{title}' (.{ext})? Scanned PDFs and images run OCR in the background and may take a moment."
                ));
                ui.add_space(10.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(tr(app, "import.ocrWholeBookStart", "Start"))
                                    .color(tokens.accent_ink),
                            )
                            .fill(tokens.accent),
                        )
                        .clicked()
                    {
                        start_now = true;
                    }
                    if ui
                        .button(tr(app, "import.ocrWholeBookCancel", "Cancel"))
                        .clicked()
                    {
                        cancel_now = true;
                    }
                });
            });
        if start_now {
            state_lock().pending_ocr_confirm = None;
            start_bg_heavy_import(app, path, title, lang, ext);
        } else if cancel_now {
            state_lock().pending_ocr_confirm = None;
        }
    }
    if !bg_import_label.is_empty() {
        let elapsed_secs = bg_started.map(|t| t.elapsed().as_secs()).unwrap_or(0);
        egui::Frame::new()
            .fill(tokens.panel_strong)
            .stroke(egui::Stroke::new(1.0, tokens.accent))
            .corner_radius(egui::CornerRadius::same(6))
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        egui::RichText::new(format!("{bg_import_label} ({elapsed_secs}s)"))
                            .color(tokens.ink),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button(tr(app, "import.ocrCancel", "Cancel"))
                            .clicked()
                        {
                            let mut st = state_lock();
                            st.file_import_cancel
                                .store(true, std::sync::atomic::Ordering::Relaxed);
                            crate::import_formats::cancel_active_ocr();
                            st.file_import_label =
                                tr(app, "import.ocrCancelling", "Cancelling…");
                        }
                    });
                });
            });
        ui.add_space(6.0);
        ui.ctx().request_repaint_after_secs(0.5);
    } else if android_copying {
        egui::Frame::new()
            .fill(tokens.panel_strong)
            .stroke(egui::Stroke::new(1.0, tokens.accent))
            .corner_radius(egui::CornerRadius::same(6))
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        egui::RichText::new("Copying selected file…").color(tokens.ink),
                    );
                });
            });
        ui.add_space(6.0);
    }
    if poll_youtube_captions(app) {
        ui.ctx().request_repaint_after_secs(0.15);
    }
    if poll_youtube_listing(app, ui) {
        ui.ctx().request_repaint_after_secs(0.15);
    }
    show_youtube_picker(app, ui);
    show_edit_book_window(app, ui);
    show_move_book_window(app, ui);
    show_manage_categories_window(app, ui);

    let current_lang = app.current_lang();
    let algo = app.data.prefs.word_detection_algorithm.clone();

    // --- Text rows (built-in starter books first, then user texts) ---------
    let (query, level_filter, archive_filter, sort_key, sort_reverse, categories_rev) = {
        let st = state_lock();
        (
            st.search.trim().to_lowercase(),
            st.level_filter.clone(),
            st.archive_filter.clone(),
            st.sort_key.clone(),
            st.sort_reverse,
            st.categories_rev,
        )
    };
    let rows_sig = (
        current_lang.clone(),
        app.data_rev,
        query.clone(),
        level_filter.clone(),
        archive_filter.clone(),
        sort_key.clone(),
        sort_reverse,
        algo.clone(),
        categories_rev,
    );
    let cached_hit = {
        let st = state_lock();
        if st.cached_rows_sig.as_ref() == Some(&rows_sig) {
            Some(st.cached_rows.clone())
        } else {
            None
        }
    };
    let archived_ids: std::collections::HashSet<String> = app
        .data
        .profile()
        .map(|p| p.archived_book_ids.iter().cloned().collect())
        .unwrap_or_default();
    let hidden_builtin_ids: std::collections::HashSet<String> = app
        .data
        .profile()
        .map(|p| p.hidden_built_in_books.iter().cloned().collect())
        .unwrap_or_default();
    let untitled = tr(app, "library.untitled", "Untitled");
    let empty_msg = tr(app, "library.empty", "No texts match.");

    let rows: Vec<RowData> = if let Some(hit) = cached_hit {
        hit
    } else {
        let data_rev = app.data_rev;
        let compute_stats = |id: &str,
                             language: &str,
                             content: &str,
                             st: &mut LibraryState|
         -> CachedCardStats {
            let cache_key = (id.to_string(), data_rev, algo.clone());
            if let Some(hit) = st.stats_cache.get(&cache_key) {
                return *hit;
            }
            let profile = app.data.profiles.get(language);
            let mut unique: std::collections::HashSet<String> = std::collections::HashSet::new();
            let (mut occurrences, mut known, mut learning) = (0usize, 0usize, 0usize);
            crate::tokenizer::for_each_token(content, language, Some(algo.as_str()), |kind, token| {
                if kind != crate::tokenizer::TokenKind::Word {
                    return;
                }
                occurrences += 1;
                let key = crate::tokenizer::vocabulary_word_key(token, language);
                match profile.and_then(|p| p.vocab.get(&key)).map(|e| e.status) {
                    Some(VocabStatus::Known | VocabStatus::Ignored) => known += 1,
                    Some(VocabStatus::Learning) => learning += 1,
                    _ => {}
                }
                unique.insert(key);
            });
            let (known_pct, learning_pct, new_pct) = if occurrences == 0 {
                (0, 0, 0)
            } else {
                // Largest-remainder rounding so Known + Learning + New always sum to 100%.
                let new_c = occurrences.saturating_sub(known + learning);
                let exact = [
                    known as f64 * 100.0 / occurrences as f64,
                    learning as f64 * 100.0 / occurrences as f64,
                    new_c as f64 * 100.0 / occurrences as f64,
                ];
                let mut floors = [
                    exact[0].floor() as usize,
                    exact[1].floor() as usize,
                    exact[2].floor() as usize,
                ];
                let mut rem = 100usize.saturating_sub(floors[0] + floors[1] + floors[2]);
                let mut order = [0usize, 1, 2];
                order.sort_by(|&a, &b| {
                    (exact[b] - floors[b] as f64)
                        .partial_cmp(&(exact[a] - floors[a] as f64))
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                for &idx in &order {
                    if rem == 0 {
                        break;
                    }
                    floors[idx] += 1;
                    rem -= 1;
                }
                (floors[0], floors[1], floors[2])
            };
            let stats = CachedCardStats {
                words: occurrences,
                unique_words: unique.len(),
                known_count: known,
                learning_count: learning,
                new_count: occurrences.saturating_sub(known + learning),
                known_pct,
                learning_pct,
                new_pct,
            };
            if st.stats_cache.len() > 256 {
                st.stats_cache.clear();
            }
            st.stats_cache.insert(cache_key, stats);
            stats
        };

        let mut built: Vec<RowData> = Vec::new();
        let archive = if archive_filter.is_empty() {
            "active"
        } else {
            archive_filter.as_str()
        };
        let level_want = if level_filter.is_empty() {
            "all"
        } else {
            level_filter.as_str()
        };
        let mut st = state_lock();
        // 1. Visible built-in starter books for the active learning language.
        for meta in crate::starter_books::for_lang(&current_lang) {
            if hidden_builtin_ids.contains(&meta.id) {
                continue;
            }
            let is_archived = archived_ids.contains(&meta.id);
            if archive == "active" && is_archived {
                continue;
            }
            if archive == "archived" && !is_archived {
                continue;
            }
            if level_want != "all" && meta.level != level_want {
                continue;
            }
            let q_fold = fold_diacritics(&query);
            let cat_match = app
                .ui_state
                .book_category(&meta.id)
                .is_some_and(|c| fold_diacritics(c).contains(&q_fold));
            let matched_query = q_fold.is_empty()
                || fold_diacritics(&meta.title).contains(&q_fold)
                || fold_diacritics(&meta.author).contains(&q_fold)
                || fold_diacritics(&meta.level).contains(&q_fold)
                || fold_diacritics(&meta.blurb).contains(&q_fold)
                || cat_match;
            if !matched_query {
                continue;
            }
            let text_arc = crate::starter_books::text_for(&meta.id);
            let text_slice = text_arc.as_deref().unwrap_or("");
            let stats = compute_stats(&meta.id, &meta.lang, text_slice, &mut st);
            let cover_url = if meta.cover_path.trim().is_empty() {
                String::new()
            } else {
                format!("builtin-svg:{}", meta.cover_path)
            };
            built.push(RowData {
                id: meta.id.clone(),
                title: meta.title.clone(),
                author: meta.author.clone(),
                level: meta.level.clone(),
                tags: Vec::new(),
                cover_url,
                kind: "builtin".to_string(),
                page_url: String::new(),
                gutenberg_id: None,
                is_builtin: true,
                description: meta.blurb.clone(),
                words: stats.words,
                unique_words: stats.unique_words,
                known_pct: stats.known_pct,
                learning_pct: stats.learning_pct,
                new_pct: stats.new_pct,
                known_count: stats.known_count,
                learning_count: stats.learning_count,
                new_count: stats.new_count,
                year: 0,
                archived: is_archived,
            });
        }
        // 2. User texts belonging to the active learning language.
        for t in &app.data.texts {
            if !t.language.trim().is_empty() && !t.language.eq_ignore_ascii_case(&current_lang) {
                continue;
            }
            let is_archived = archived_ids.contains(&t.id);
            if archive == "active" && is_archived {
                continue;
            }
            if archive == "archived" && !is_archived {
                continue;
            }
            if level_want != "all" && t.level != level_want {
                continue;
            }
            let q_fold = fold_diacritics(&query);
            let cat_match = app
                .ui_state
                .book_category(&t.id)
                .is_some_and(|c| fold_diacritics(c).contains(&q_fold));
            let matched_query = q_fold.is_empty()
                || fold_diacritics(&t.title).contains(&q_fold)
                || fold_diacritics(&t.author).contains(&q_fold)
                || fold_diacritics(&t.level).contains(&q_fold)
                || t.tags.iter().any(|tag| fold_diacritics(tag).contains(&q_fold))
                || cat_match;
            if !matched_query {
                continue;
            }
            let description = if !t.blurb.trim().is_empty() {
                t.blurb.trim().to_string()
            } else {
                let has_more = t.content.chars().nth(160).is_some();
                let truncated: String = t.content.chars().take(160).collect();
                let mut desc = truncated.split_whitespace().collect::<Vec<_>>().join(" ");
                if has_more && !desc.is_empty() {
                    desc.push('…');
                }
                desc
            };
            let t_lang = if t.language.trim().is_empty() {
                current_lang.as_str()
            } else {
                t.language.as_str()
            };
            let stats = compute_stats(&t.id, t_lang, &t.content, &mut st);
            built.push(RowData {
                id: t.id.clone(),
                title: if t.title.trim().is_empty() {
                    untitled.clone()
                } else {
                    t.title.clone()
                },
                author: t.author.clone(),
                level: t.level.clone(),
                tags: t.tags.clone(),
                cover_url: t.cover_url.clone(),
                kind: t.kind.clone(),
                page_url: t.page_url.clone(),
                gutenberg_id: t.gutenberg_id,
                is_builtin: false,
                description,
                words: stats.words,
                unique_words: stats.unique_words,
                known_pct: stats.known_pct,
                learning_pct: stats.learning_pct,
                new_pct: stats.new_pct,
                known_count: stats.known_count,
                learning_count: stats.learning_count,
                new_count: stats.new_count,
                year: t
                    .created_at
                    .chars()
                    .take(4)
                    .collect::<String>()
                    .parse::<i64>()
                    .unwrap_or(0),
                archived: is_archived,
            });
        }
        built.sort_by(|a, b| {
            let ord = match sort_key.as_str() {
                "author" => a
                    .author
                    .to_lowercase()
                    .cmp(&b.author.to_lowercase())
                    .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase())),
                "length" => b.words.cmp(&a.words),
                "known" => b.known_count.cmp(&a.known_count),
                "new" => b.new_count.cmp(&a.new_count),
                "learning" => b.learning_count.cmp(&a.learning_count),
                "progress" => {
                    let lhs = a.known_count as u128 * b.words.max(1) as u128;
                    let rhs = b.known_count as u128 * a.words.max(1) as u128;
                    rhs.cmp(&lhs)
                }
                "year" => a.year.cmp(&b.year),
                _ => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
            };
            if sort_reverse {
                ord.reverse()
            } else {
                ord
            }
        });
        st.cached_rows_sig = Some(rows_sig);
        st.cached_rows = built.clone();
        built
    };

    // --- Explicit two-column layout (strictly clipped on desktop >= 1040px) ---
    let total_rect = ui.available_rect_before_wrap();
    let parent_clip = ui.clip_rect();
    let compact = total_rect.width() < 560.0;
    let dock_import = total_rect.width() >= 1040.0;
    let import_card_frame = crate::app::card_frame(&tokens, 8, egui::Margin::same(16))
        .outer_margin(egui::Margin::ZERO);
    let mut card_actions: Vec<CardAction> = Vec::new();
    let (add_request, youtube_request) = if !dock_import {
        let (mobile_open, lib_modals_open) = {
            let st = state_lock();
            (
                st.mobile_import_open,
                st.edit_open
                    || st.youtube_picker_open
                    || st.move_open
                    || st.categories_modal_open,
            )
        };
        let screen = ui.ctx().content_rect();
        let swipe_allowed = !app.sidebar_open
            && !lib_modals_open
            && !ui.ctx().egui_wants_keyboard_input();
        let modal_reqs = if mobile_open {
            let mut add_req = None;
            let mut yt_req = None;
            let mut close_modal = false;
            let drag_dx = if swipe_allowed {
                app.gestures
                    .live_horizontal_drag(screen, 1.1)
                    .map(|dx| dx.clamp(0.0, 220.0))
                    .unwrap_or(0.0)
            } else {
                0.0
            };
            let safe = app.modal_safe_rect(ui.ctx());
            let center_off = app.modal_center_offset(ui.ctx());
            let win_resp = egui::Window::new("library-import-modal")
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .movable(false)
                .anchor(
                    egui::Align2::CENTER_CENTER,
                    egui::vec2(center_off.x + drag_dx, center_off.y),
                )
                .fixed_size(egui::vec2(
                    (safe.width() - 20.0).clamp(240.0, 560.0),
                    (safe.height() - 24.0).max(200.0),
                ))
                .frame(
                    egui::Frame::new()
                        .fill(crate::app::glass_elevated_fill(&tokens, 218))
                        .stroke(crate::app::glass_card_stroke(&tokens))
                        .corner_radius(egui::CornerRadius::same(if tokens.glass { 12 } else { 10 }))
                        .shadow(if tokens.glass {
                            egui::Shadow {
                                offset: [0, 10],
                                blur: 26,
                                spread: 0,
                                color: egui::Color32::from_black_alpha(120),
                            }
                        } else {
                            egui::Shadow::NONE
                        })
                        .inner_margin(egui::Margin::same(16)),
                )
                .show(ui.ctx(), |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("library-import-mobile-scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let (a, y, c) = show_import_card(app, ui, &tokens, true);
                            add_req = a;
                            yt_req = y;
                            close_modal = c;
                            crate::app::scroll_focused_into_view(ui, app.ime_scroll_needed);
                        });
                });
            if swipe_allowed {
                let swiped_right = app.gestures.completed().is_some_and(|c| {
                    c.delta.y.abs() <= 80.0
                        && c.delta.x.abs() >= c.delta.y.abs() * 1.1
                        && (c.delta.x >= 60.0 || (c.delta.x >= 40.0 && c.velocity.x >= 320.0))
                });
                if swiped_right {
                    app.gestures.take_completed();
                    app.gestures.suppress_clicks(0.30);
                    close_modal = true;
                    ui.ctx().request_repaint();
                } else if !app.gestures.clicks_suppressed()
                    && !egui::Popup::is_any_open(ui.ctx())
                {
                    if let Some(inner) = win_resp.as_ref() {
                        let modal_rect = inner.response.rect;
                        let outside_press = ui.ctx().input(|i| {
                            i.pointer.primary_pressed()
                                && i.pointer
                                    .interact_pos()
                                    .or_else(|| i.pointer.press_origin())
                                    .is_some_and(|pos| {
                                        !modal_rect.contains(pos) && !app.is_in_ime_bar(pos)
                                    })
                        });
                        if outside_press {
                            close_modal = true;
                        }
                    }
                }
            }
            // Only close on explicit close or YouTube request; `add_req` closes
            // below once non-empty validation passes so users don't lose the modal on error.
            if close_modal || yt_req.is_some() {
                state_lock().mobile_import_open = false;
            }
            (add_req, yt_req)
        } else {
            if swipe_allowed {
                let edge_swipe_left = app.gestures.completed().is_some_and(|c| {
                    c.start_pos.x >= screen.max.x - 72.0
                        && c.delta.y.abs() <= 80.0
                        && c.delta.x.abs() >= c.delta.y.abs() * 1.1
                        && (c.delta.x <= -60.0 || (c.delta.x <= -40.0 && c.velocity.x <= -320.0))
                });
                if edge_swipe_left {
                    app.gestures.take_completed();
                    app.gestures.suppress_clicks(0.30);
                    state_lock().mobile_import_open = true;
                    ui.ctx().request_repaint();
                }
            }
            (None, None)
        };
        render_books_column(
            app,
            ui,
            &tokens,
            compact,
            false,
            &rows,
            &empty_msg,
            &query,
            &level_filter,
            &archive_filter,
            &mut card_actions,
        );
        modal_reqs
    } else {
        let gap = 14.0_f32;
        let max_import_w = (total_rect.width() * 0.34).clamp(290.0, 440.0);
        let import_w = (crate::model::clamp_library_sidebar_width(
            app.data.prefs.library_sidebar_width,
        ) as f32)
            .clamp(290.0, max_import_w);
        let books_w = (total_rect.width() - import_w - gap).max(360.0);
        let actual_import_w = (total_rect.width() - books_w - gap).max(260.0);
        let books_rect = egui::Rect::from_min_size(
            total_rect.min,
            egui::vec2(books_w, total_rect.height()),
        );
        let splitter_rect = egui::Rect::from_min_size(
            egui::pos2(books_rect.max.x, total_rect.min.y),
            egui::vec2(gap, total_rect.height()),
        );
        let import_rect = egui::Rect::from_min_size(
            egui::pos2(books_rect.max.x + gap, total_rect.min.y),
            egui::vec2(actual_import_w, total_rect.height()),
        );
        ui.allocate_rect(total_rect, egui::Sense::hover());

        // Interactive vertical splitter between Books and Import columns.
        let splitter_resp = ui
            .interact(
                splitter_rect.shrink2(egui::vec2(3.0, 12.0)),
                ui.make_persistent_id("library-import-splitter"),
                egui::Sense::drag(),
            )
            .on_hover_and_drag_cursor(egui::CursorIcon::ResizeHorizontal)
            .on_hover_text(tr(app, "library.resizeImportPanel", "Resize import panel"));
        if splitter_resp.hovered() || splitter_resp.dragged() {
            let cx = splitter_rect.center().x;
            ui.painter().line_segment(
                [
                    egui::pos2(cx, splitter_rect.min.y + 8.0),
                    egui::pos2(cx, splitter_rect.max.y - 8.0),
                ],
                egui::Stroke::new(2.0, tokens.accent.gamma_multiply(0.55)),
            );
        }
        if splitter_resp.dragged() {
            let dx = splitter_resp.drag_delta().x;
            let next_w = (import_w - dx).clamp(290.0, max_import_w).round() as i64;
            app.data.prefs.library_sidebar_width = next_w;
        }
        if splitter_resp.drag_stopped() {
            app.save();
        }

        // Left column: Books header card, Category bar, and scrollable cards.
        ui.scope_builder(egui::UiBuilder::new().max_rect(books_rect), |ui| {
            ui.set_clip_rect(books_rect.intersect(parent_clip));
            ui.set_max_width(books_rect.width());
            render_books_column(
                app,
                ui,
                &tokens,
                compact,
                true,
                &rows,
                &empty_msg,
                &query,
                &level_filter,
                &archive_filter,
                &mut card_actions,
            );
        });

        // Right column: Docked Import card (strictly clipped to its rect).
        let mut docked_reqs = (None, None);
        ui.scope_builder(egui::UiBuilder::new().max_rect(import_rect), |ui| {
            ui.set_clip_rect(import_rect.intersect(parent_clip));
            ui.set_max_width(import_rect.width());
            ui.add_space(4.0);
            let imp_resp = import_card_frame.show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("library-import-scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let (a, y, _) = show_import_card(app, ui, &tokens, false);
                        docked_reqs = (a, y);
                    });
            });
            crate::app::paint_glass_sheen(ui.painter(), imp_resp.response.rect, 10, &tokens);
        });
        docked_reqs
    };

    if let Some((title, author, language, content, level, tags_raw)) = add_request {
        if title.trim().is_empty() || content.trim().is_empty() {
            app.set_status(tr(app, "toast.emptyFields", "Fill in the title and text."));
        } else {
            let parsed_tags = crate::model::parse_tag_list_str(&tags_raw);
            let (
                cover_url,
                kind,
                source_path,
                ocr_pages,
                ocr_engine,
                chosen_category,
                pending_yt_url,
                pending_cues,
            ) = {
                let mut st = state_lock();
                (
                    std::mem::take(&mut st.new_cover_url),
                    {
                        let k = std::mem::take(&mut st.new_kind);
                        if k.is_empty() {
                            "paste".to_string()
                        } else {
                            k
                        }
                    },
                    std::mem::take(&mut st.pending_source_path),
                    std::mem::take(&mut st.pending_ocr_pages),
                    std::mem::take(&mut st.pending_ocr_engine),
                    std::mem::take(&mut st.new_category),
                    std::mem::take(&mut st.pending_youtube_url),
                    std::mem::take(&mut st.pending_video_cues),
                )
            };
            add_text(
                app,
                &title,
                &author,
                &language,
                &content,
                &kind,
                &level,
                &cover_url,
                &source_path,
                ocr_pages,
                &ocr_engine,
            );
            if let Some(id) = app.selected_text_id.clone() {
                let mut doc_dirty = false;
                if !parsed_tags.is_empty() {
                    if let Some(doc) = app.data.text_mut(&id) {
                        doc.tags = parsed_tags;
                        doc_dirty = true;
                    }
                }
                if kind == "youtube" && !pending_yt_url.trim().is_empty() {
                    if let Some(doc) = app.data.text_mut(&id) {
                        doc.source_url = pending_yt_url.clone();
                        doc.page_url = pending_yt_url;
                        doc.source = "youtube".to_string();
                        doc_dirty = true;
                    }
                }
                if doc_dirty {
                    app.save();
                }
                let mut ui_dirty = false;
                if kind == "youtube" && !pending_cues.is_empty() {
                    app.ui_state.video_cues.insert(
                        id.clone(),
                        pending_cues
                            .into_iter()
                            .map(|c| crate::store::PersistedVideoCue {
                                start_ms: c.start_ms,
                                end_ms: c.end_ms,
                            })
                            .collect(),
                    );
                    ui_dirty = true;
                }
                if !chosen_category.trim().is_empty() {
                    app.ui_state
                        .set_book_category(&id, Some(chosen_category.as_str()));
                    ui_dirty = true;
                    bump_categories_rev();
                }
                if ui_dirty {
                    app.store.save_ui_state(&app.ui_state);
                }
            }
            let mut st = state_lock();
            st.new_title.clear();
            st.new_author.clear();
            st.new_tags.clear();
            st.new_level.clear();
            st.new_content.clear();
            st.mobile_import_open = false;
        }
    }

    if let Some(url) = youtube_request {
        let url = url.trim();
        let yt_busy = {
            let st = state_lock();
            st.youtube_loading || st.youtube_listing
        };
        if url.is_empty() {
            app.set_status("Paste a YouTube URL first.");
        } else if yt_busy {
            app.set_status("Fetching captions…");
        } else {
            // Two-stage async flow (production parity): list the video's
            // caption tracks first (`poll_youtube_listing` opens the
            // picker, or downloads directly when there is only one),
            // then download the chosen track. The Android stubs error
            // immediately.
            spawn_youtube_listing(app, ui, url.to_string());
        }
    }

    for action in card_actions {
        match action {
            CardAction::Open(id) => {
                app.selected_text_id = Some(id);
                app.goto(View::Reader);
            }
            CardAction::Edit(id) => {
                open_edit_book(app, &id);
            }
            CardAction::Move(id) => {
                let mut st = state_lock();
                st.move_open = true;
                st.move_id = Some(id);
                st.move_target_lang.clear();
            }
            CardAction::DeleteConfirm(id, is_builtin) => {
                let was_selected = app.selected_text_id.as_deref() == Some(id.as_str());
                if is_builtin {
                    app.data
                        .prefs
                        .last_read_text_ids
                        .retain(|_, v| v != &id);
                    let profile = app.data.profile_mut();
                    profile.archived_book_ids.retain(|aid| aid != &id);
                    if !profile.hidden_built_in_books.iter().any(|hid| hid == &id) {
                        profile.hidden_built_in_books.push(id.clone());
                    }
                } else {
                    let removed_source_path = app
                        .data
                        .text(&id)
                        .map(|t| t.source_path.clone())
                        .unwrap_or_default();
                    app.data
                        .prefs
                        .last_read_text_ids
                        .retain(|_, v| v != &id);
                    app.store.remove_book_images(&id);
                    crate::views::reader::invalidate_book_images(&id);
                    app.data.remove_text(&id);
                    cleanup_managed_android_pdf(&removed_source_path, &app.data.texts);
                    let mut ui_dirty = app.ui_state.video_cues.remove(&id).is_some()
                        | app.ui_state.video_positions.remove(&id).is_some();
                    if app.ui_state.library_book_categories.remove(&id).is_some() {
                        ui_dirty = true;
                        bump_categories_rev();
                    }
                    if ui_dirty {
                        app.store.save_ui_state(&app.ui_state);
                    }
                }
                if was_selected {
                    app.selected_text_id = None;
                }
                {
                    let mut st = state_lock();
                    if st.confirming_delete.as_deref() == Some(id.as_str()) {
                        st.confirming_delete = None;
                    }
                }
                app.save();
                app.set_status(if is_builtin {
                    tr(
                        app,
                        "toast.bookHidden",
                        "Built-in book hidden (restore in Settings).",
                    )
                } else {
                    tr(app, "toast.userBookRemoved", "Text removed.")
                });
            }
            CardAction::Archive(id, was_archived) => {
                let now_archived = !was_archived;
                let profile = app.data.profile_mut();
                if now_archived {
                    if !profile.archived_book_ids.iter().any(|aid| aid == &id) {
                        profile.archived_book_ids.push(id);
                    }
                } else {
                    profile.archived_book_ids.retain(|aid| aid != &id);
                }
                app.save();
                app.set_status(tr(
                    app,
                    if now_archived {
                        "toast.bookArchived"
                    } else {
                        "toast.bookUnarchived"
                    },
                    if now_archived {
                        "Text moved to archive."
                    } else {
                        "Text restored from archive."
                    },
                ));
            }
            CardAction::DeleteArm(id) => {
                state_lock().confirming_delete = Some(id);
            }
            CardAction::DeleteCancel(id) => {
                let mut st = state_lock();
                if st.confirming_delete.as_deref() == Some(id.as_str()) {
                    st.confirming_delete = None;
                }
            }
            CardAction::SetCategory(id, title, cat) => {
                app.ui_state.set_book_category(&id, cat.as_deref());
                app.store.save_ui_state(&app.ui_state);
                bump_categories_rev();
                let msg = tr(
                    app,
                    "library.bookCategoryUpdated",
                    "Updated category for “{title}”.",
                )
                .replace("{title}", &title);
                app.set_status(msg);
            }
            CardAction::FilterCategory(cat) => {
                app.ui_state.library_category_filter = cat;
                app.store.save_ui_state(&app.ui_state);
            }
            CardAction::OpenManageCategories => {
                state_lock().categories_modal_open = true;
            }
        }
    }
    let any_bg_pending = {
        let st = state_lock();
        st.file_import_rx.is_some()
            || st.wow_translate_rx.is_some()
            || st.youtube_rx.is_some()
            || st.youtube_listing_rx.is_some()
    };
    if any_bg_pending {
        ui.ctx().request_repaint_after_secs(0.15);
    }
}

enum CardAction {
    Open(String),
    Edit(String),
    Move(String),
    Archive(String, bool),
    DeleteArm(String),
    DeleteConfirm(String, bool),
    DeleteCancel(String),
    SetCategory(String, String, Option<String>),
    FilterCategory(String),
    OpenManageCategories,
}

#[allow(clippy::too_many_arguments)]
fn render_books_column(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    compact: bool,
    dock_import: bool,
    rows: &[RowData],
    empty_msg: &str,
    query: &str,
    level_filter: &str,
    archive_filter: &str,
    actions: &mut Vec<CardAction>,
) {
    // --- Compute category counts across the current search/level/archive slice ---
    let mut cat_counts: HashMap<String, usize> = HashMap::new();
    let mut uncategorized_count = 0usize;
    for r in rows {
        if let Some(cat) = app.ui_state.book_category(&r.id) {
            *cat_counts.entry(cat.to_string()).or_insert(0) += 1;
        } else {
            uncategorized_count += 1;
        }
    }
    let categories_snapshot = app.ui_state.library_categories.clone();
    let mut ui_state_dirty = false;
    if !app.ui_state.library_category_filter.is_empty()
        && app.ui_state.library_category_filter != crate::store::UNCATEGORIZED_FILTER
        && !categories_snapshot
            .iter()
            .any(|c| c == &app.ui_state.library_category_filter)
    {
        app.ui_state.library_category_filter.clear();
        ui_state_dirty = true;
    }

    // --- Books header card + Category bar --------------------------------------
    // On compact (phone) layouts the header is tighter and lives inside the book
    // ScrollArea so it scrolls smoothly away instead of permanently occupying
    // ~1/3 of the viewport above the book list.
    let render_header_card = |ui: &mut egui::Ui,
                              app: &mut WordHunterApp,
                              ui_state_dirty: &mut bool| {
        let mut st = state_lock();
        let card_margin = if compact {
            egui::Margin::symmetric(10, 6)
        } else {
            egui::Margin::same(16)
        };
        let filter_resp = crate::app::card_frame(tokens, 8, card_margin).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_max_width(ui.available_width());
            let books_font = crate::app::heading_font(
                if compact { 16.0 } else { 20.0 },
                &app.data.prefs.theme,
            );
            let title_block = |ui: &mut egui::Ui| {
                if compact {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(tr(app, "library.heading", "Books"))
                                .size(16.0)
                                .strong()
                                .font(books_font.clone())
                                .color(tokens.ink),
                        )
                        .truncate(),
                    );
                } else {
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new(
                                tr(app, "library.eyebrow", "Offline catalog").to_uppercase(),
                            )
                            .size(11.0)
                            .strong()
                            .color(tokens.muted),
                        );
                        ui.label(
                            egui::RichText::new(tr(app, "library.heading", "Books"))
                                .size(20.0)
                                .strong()
                                .font(books_font.clone())
                                .color(tokens.ink),
                        );
                    });
                }
            };
            let mut inline_compact_categories_btn = false;
            if compact {
                inline_compact_categories_btn =
                    categories_snapshot.is_empty() && ui.available_width() >= 285.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    title_block(ui);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(tr(app, "library.import", "Import"))
                                        .size(12.5)
                                        .color(tokens.ink),
                                )
                                .fill(egui::Color32::TRANSPARENT)
                                .stroke(crate::app::glass_card_stroke(tokens))
                                .min_size(egui::vec2(58.0, 30.0)),
                            )
                            .clicked()
                        {
                            st.mobile_import_open = true;
                        }
                        let chevron_resp = ui
                            .add(
                                egui::Button::new("")
                                    .corner_radius(egui::CornerRadius::same(15))
                                    .min_size(egui::vec2(30.0, 30.0))
                                    .fill(egui::Color32::TRANSPARENT)
                                    .stroke(crate::app::glass_card_stroke(tokens)),
                            )
                            .on_hover_text("Filters");
                        crate::svg_assets::paint_icon_at(
                            ui.ctx(),
                            ui.painter(),
                            chevron_resp.rect.center(),
                            15.0,
                            if st.mobile_filters_open {
                                crate::svg_assets::UiIcon::ChevronUp
                            } else {
                                crate::svg_assets::UiIcon::ChevronDown
                            },
                            tokens.ink,
                        );
                        if chevron_resp.clicked() {
                            st.mobile_filters_open = !st.mobile_filters_open;
                        }
                        if inline_compact_categories_btn
                            && ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(format!(
                                            "+ {}",
                                            tr(app, "library.categories", "Categories")
                                        ))
                                        .size(11.5)
                                        .color(tokens.ink),
                                    )
                                    .fill(tokens.panel_strong)
                                    .stroke(crate::app::glass_card_stroke(tokens))
                                    .corner_radius(egui::CornerRadius::same(14))
                                    .min_size(egui::vec2(0.0, 28.0)),
                                )
                                .on_hover_text(tr(
                                    app,
                                    "library.manageCategories",
                                    "Manage categories",
                                ))
                                .clicked()
                        {
                            st.categories_modal_open = true;
                        }
                    });
                });
                if st.mobile_filters_open {
                    ui.add_space(6.0);
                    let search_resp = ui.add(
                        egui::TextEdit::singleline(&mut st.search)
                            .id(egui::Id::unique("library-search-input-compact"))
                            .hint_text(tr(
                                app,
                                "library.searchPlaceholder",
                                "Kafka, Goethe, B1…",
                            ))
                            .margin(egui::Margin {
                                left: 8,
                                right: 24,
                                top: 4,
                                bottom: 4,
                            })
                            .desired_width(ui.available_width()),
                    );
                    if !st.edit_open
                        && !st.youtube_picker_open
                        && !st.move_open
                        && !st.categories_modal_open
                        && !st.mobile_import_open
                        && st.pending_ocr_confirm.is_none()
                        && !app.sidebar_open
                        && !app.quick_translator.open
                        && !ui.ctx().egui_wants_keyboard_input()
                        && ui.input(|i| {
                            i.key_pressed(egui::Key::Slash)
                                && !i.modifiers.shift
                                && !i.modifiers.ctrl
                                && !i.modifiers.command
                                && !i.modifiers.alt
                        })
                    {
                        search_resp.request_focus();
                    }
                    if search_resp.has_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Escape))
                    {
                        ui.ctx().memory_mut(|m| m.surrender_focus(search_resp.id));
                    }
                    crate::app::paint_search_slash_badge(ui, search_resp.rect, tokens);
                    library_filter_row(ui, app, tokens, &mut st);
                }
            } else {
                let single_row_header = ui.available_width() >= 760.0;
                if !single_row_header {
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            title_block(ui);
                            if !dock_import {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new(tr(
                                                        app,
                                                        "library.import",
                                                        "Import",
                                                    ))
                                                    .color(tokens.ink),
                                                )
                                                .fill(tokens.panel_strong)
                                                .stroke(crate::app::glass_card_stroke(tokens))
                                                .min_size(egui::vec2(72.0, 32.0)),
                                            )
                                            .clicked()
                                        {
                                            st.mobile_import_open = true;
                                        }
                                    },
                                );
                            }
                        });
                        ui.add_space(6.0);
                        let search_resp = ui.add(
                            egui::TextEdit::singleline(&mut st.search)
                                .id(egui::Id::unique("library-search-input-medium"))
                                .hint_text(tr(
                                    app,
                                    "library.searchPlaceholder",
                                    "Kafka, Goethe, B1…",
                                ))
                                .margin(egui::Margin {
                                    left: 8,
                                    right: 24,
                                    top: 4,
                                    bottom: 4,
                                })
                                .desired_width(ui.available_width().min(260.0)),
                        );
                        if !st.edit_open
                            && !st.youtube_picker_open
                            && !st.move_open
                            && !st.categories_modal_open
                            && !st.mobile_import_open
                            && st.pending_ocr_confirm.is_none()
                            && !app.sidebar_open
                            && !app.quick_translator.open
                            && !ui.ctx().egui_wants_keyboard_input()
                            && ui.input(|i| {
                                i.key_pressed(egui::Key::Slash)
                                    && !i.modifiers.shift
                                    && !i.modifiers.ctrl
                                    && !i.modifiers.command
                                    && !i.modifiers.alt
                            })
                        {
                            search_resp.request_focus();
                        }
                        if search_resp.has_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Escape))
                        {
                            ui.ctx().memory_mut(|m| m.surrender_focus(search_resp.id));
                        }
                        crate::app::paint_search_slash_badge(ui, search_resp.rect, tokens);
                        library_filter_row(ui, app, tokens, &mut st);
                    });
                } else {
                    let compact_widths = ui.available_width() < 880.0;
                    ui.horizontal(|ui| {
                        title_block(ui);
                        ui.add_space(if compact_widths { 10.0 } else { 16.0 });
                        library_filter_row_desktop(ui, app, tokens, &mut st, compact_widths);
                        if !dock_import {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new(tr(
                                                    app,
                                                    "library.import",
                                                    "Import",
                                                ))
                                                .color(tokens.ink),
                                            )
                                            .fill(tokens.panel_strong)
                                            .stroke(crate::app::glass_card_stroke(tokens))
                                            .min_size(egui::vec2(66.0, 32.0)),
                                        )
                                        .clicked()
                                    {
                                        st.mobile_import_open = true;
                                    }
                                },
                            );
                        }
                    });
                }
            }

            // --- Category filter chips + group toggle + manage button ---
            if !inline_compact_categories_btn {
                if compact {
                    ui.add_space(5.0);
                } else {
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(8.0);
                }
                let chip_h = if compact { 24.0 } else { 26.0 };
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = if compact {
                        egui::vec2(5.0, 4.0)
                    } else {
                        egui::vec2(6.0, 6.0)
                    };
                    let chip_btn =
                        |ui: &mut egui::Ui, label: String, active: bool| -> egui::Response {
                            ui.add(
                                egui::Button::new(
                                    egui::RichText::new(label)
                                        .size(12.0)
                                        .strong()
                                        .color(if active {
                                            tokens.accent_ink
                                        } else {
                                            tokens.ink
                                        }),
                                )
                                .fill(if active {
                                    tokens.accent
                                } else {
                                    crate::app::glass_subpanel_fill(tokens)
                                })
                                .stroke(if active {
                                    egui::Stroke::new(1.0, tokens.accent)
                                } else {
                                    crate::app::glass_card_stroke(tokens)
                                })
                                .corner_radius(egui::CornerRadius::same(14))
                                .min_size(egui::vec2(0.0, chip_h)),
                            )
                        };
                    if !categories_snapshot.is_empty() {
                        let all_active = app.ui_state.library_category_filter.is_empty();
                        if chip_btn(
                            ui,
                            format!(
                                "{} ({})",
                                tr(app, "library.categoryAll", "All"),
                                rows.len()
                            ),
                            all_active,
                        )
                        .clicked()
                        {
                            app.ui_state.library_category_filter.clear();
                            *ui_state_dirty = true;
                        }
                        for cat in &categories_snapshot {
                            let cnt = cat_counts.get(cat).copied().unwrap_or(0);
                            let is_active = app.ui_state.library_category_filter == *cat;
                            if chip_btn(ui, format!("{cat} ({cnt})"), is_active).clicked() {
                                if is_active {
                                    app.ui_state.library_category_filter.clear();
                                } else {
                                    app.ui_state.library_category_filter = cat.clone();
                                }
                                *ui_state_dirty = true;
                            }
                        }
                        let uncat_active = app.ui_state.library_category_filter
                            == crate::store::UNCATEGORIZED_FILTER;
                        if chip_btn(
                            ui,
                            format!(
                                "{} ({uncategorized_count})",
                                tr(app, "library.categoryUncategorized", "Uncategorized")
                            ),
                            uncat_active,
                        )
                        .clicked()
                        {
                            if uncat_active {
                                app.ui_state.library_category_filter.clear();
                            } else {
                                app.ui_state.library_category_filter =
                                    crate::store::UNCATEGORIZED_FILTER.to_string();
                            }
                            *ui_state_dirty = true;
                        }
                        let grouped = app.ui_state.library_group_by_category;
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(tr(
                                        app,
                                        "library.groupByCategory",
                                        "Group by category",
                                    ))
                                    .size(12.0)
                                    .color(if grouped { tokens.accent } else { tokens.muted }),
                                )
                                .fill(if grouped {
                                    tokens.accent.gamma_multiply(0.16)
                                } else {
                                    egui::Color32::TRANSPARENT
                                })
                                .stroke(if grouped {
                                    egui::Stroke::new(1.0, tokens.accent.gamma_multiply(0.65))
                                } else {
                                    crate::app::glass_card_stroke(tokens)
                                })
                                .corner_radius(egui::CornerRadius::same(14))
                                .min_size(egui::vec2(0.0, chip_h)),
                            )
                            .clicked()
                        {
                            app.ui_state.library_group_by_category = !grouped;
                            *ui_state_dirty = true;
                        }
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(format!(
                                    "+ {}",
                                    tr(app, "library.categories", "Categories")
                                ))
                                .size(12.0)
                                .color(tokens.ink),
                            )
                            .fill(tokens.panel_strong)
                            .stroke(crate::app::glass_card_stroke(tokens))
                            .corner_radius(egui::CornerRadius::same(14))
                            .min_size(egui::vec2(0.0, chip_h)),
                        )
                        .on_hover_text(tr(app, "library.manageCategories", "Manage categories"))
                        .clicked()
                    {
                        st.categories_modal_open = true;
                    }
                });
            }
        });
        crate::app::paint_glass_sheen(ui.painter(), filter_resp.response.rect, 10, tokens);
    };

    if !compact {
        ui.add_space(4.0);
        render_header_card(ui, app, &mut ui_state_dirty);
        ui.add_space(12.0);
    }

    // --- Book cards grid (flat or grouped by user categories) -----------------
    let archive_eff = if archive_filter.is_empty() {
        "active"
    } else {
        archive_filter
    };
    let level_eff = if level_filter.is_empty() {
        "all"
    } else {
        level_filter
    };
    let has_narrowing_filter =
        !query.trim().is_empty() || level_eff != "all" || archive_eff != "active";

    egui::ScrollArea::vertical()
        .id_salt("library-books-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let scroll_inner_w = if compact {
                (ui.available_width() - 4.0).max(240.0)
            } else {
                (ui.available_width() - 14.0).max(240.0)
            };
            ui.set_max_width(scroll_inner_w);
            if compact {
                ui.allocate_ui(egui::vec2(scroll_inner_w, 0.0), |ui| {
                    ui.set_max_width(scroll_inner_w);
                    render_header_card(ui, app, &mut ui_state_dirty);
                });
                ui.add_space(8.0);
            }
            let active_cat_filter = app.ui_state.library_category_filter.clone();
            let grouping_active = app.ui_state.library_group_by_category
                && !categories_snapshot.is_empty()
                && active_cat_filter.is_empty();
            let num_columns = if compact || scroll_inner_w < 780.0 {
                1
            } else if scroll_inner_w >= 1220.0 {
                3
            } else {
                2
            };

            if grouping_active {
                let mut rendered_any_group = false;
                for cat in &categories_snapshot {
                    let group_rows: Vec<&RowData> = rows
                        .iter()
                        .filter(|r| app.ui_state.book_category(&r.id) == Some(cat.as_str()))
                        .collect();
                    if group_rows.is_empty() && has_narrowing_filter {
                        continue;
                    }
                    rendered_any_group = true;
                    let collapsed = app.ui_state.is_category_collapsed(cat);
                    if paint_category_group_header(
                        ui,
                        tokens,
                        &app.data.prefs.theme,
                        scroll_inner_w,
                        cat,
                        group_rows.len(),
                        collapsed,
                    ) {
                        app.ui_state.toggle_category_collapsed(cat);
                        ui_state_dirty = true;
                    }
                    if !collapsed {
                        ui.add_space(8.0);
                        if group_rows.is_empty() {
                            ui.label(
                                egui::RichText::new(tr(
                                    app,
                                    "library.categoryEmpty",
                                    "No books in this category yet.",
                                ))
                                .small()
                                .color(tokens.muted),
                            );
                            ui.add_space(12.0);
                        } else {
                            render_book_cards_grid(
                                ui,
                                app,
                                tokens,
                                compact,
                                scroll_inner_w,
                                num_columns,
                                &group_rows,
                                false,
                                actions,
                            );
                        }
                    }
                    ui.add_space(10.0);
                }
                let uncat_rows: Vec<&RowData> = rows
                    .iter()
                    .filter(|r| app.ui_state.book_category(&r.id).is_none())
                    .collect();
                if !uncat_rows.is_empty() {
                    rendered_any_group = true;
                    let uncat_key = crate::store::UNCATEGORIZED_FILTER;
                    let collapsed = app.ui_state.is_category_collapsed(uncat_key);
                    let uncat_title = tr(app, "library.categoryUncategorized", "Uncategorized");
                    if paint_category_group_header(
                        ui,
                        tokens,
                        &app.data.prefs.theme,
                        scroll_inner_w,
                        &uncat_title,
                        uncat_rows.len(),
                        collapsed,
                    ) {
                        app.ui_state.toggle_category_collapsed(uncat_key);
                        ui_state_dirty = true;
                    }
                    if !collapsed {
                        ui.add_space(8.0);
                        render_book_cards_grid(
                            ui,
                            app,
                            tokens,
                            compact,
                            scroll_inner_w,
                            num_columns,
                            &uncat_rows,
                            false,
                            actions,
                        );
                    }
                }
                if !rendered_any_group {
                    ui.vertical_centered(|ui| {
                        ui.add_space(32.0);
                        ui.label(egui::RichText::new(empty_msg).color(tokens.muted));
                        ui.add_space(10.0);
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(tr(app, "nav.discover", "Discover"))
                                        .color(tokens.accent_ink),
                                )
                                .fill(tokens.accent),
                            )
                            .clicked()
                        {
                            app.goto(View::Discover);
                        }
                    });
                }
            } else {
                let filtered_rows: Vec<&RowData> = rows
                    .iter()
                    .filter(|r| match active_cat_filter.as_str() {
                        "" => true,
                        crate::store::UNCATEGORIZED_FILTER => {
                            app.ui_state.book_category(&r.id).is_none()
                        }
                        cat => app.ui_state.book_category(&r.id) == Some(cat),
                    })
                    .collect();
                if filtered_rows.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(32.0);
                        ui.label(egui::RichText::new(empty_msg).color(tokens.muted));
                        ui.add_space(10.0);
                        if !active_cat_filter.is_empty() {
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(tr(
                                            app,
                                            "library.categoryAll",
                                            "All",
                                        ))
                                        .color(tokens.accent_ink),
                                    )
                                    .fill(tokens.accent),
                                )
                                .clicked()
                            {
                                app.ui_state.library_category_filter.clear();
                                ui_state_dirty = true;
                            }
                        } else if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(tr(app, "nav.discover", "Discover"))
                                        .color(tokens.accent_ink),
                                )
                                .fill(tokens.accent),
                            )
                            .clicked()
                        {
                            app.goto(View::Discover);
                        }
                    });
                } else {
                    render_book_cards_grid(
                        ui,
                        app,
                        tokens,
                        compact,
                        scroll_inner_w,
                        num_columns,
                        &filtered_rows,
                        active_cat_filter.is_empty(),
                        actions,
                    );
                }
            }
        });

    if ui_state_dirty {
        app.store.save_ui_state(&app.ui_state);
    }
}

fn paint_category_group_header(
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    theme: &str,
    width: f32,
    title: &str,
    count: usize,
    collapsed: bool,
) -> bool {
    let header_h = 36.0;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, header_h), egui::Sense::click());
    let hovered = resp.hovered();
    let fill = if hovered {
        tokens.panel_strong
    } else {
        crate::app::glass_subpanel_fill(tokens)
    };
    let stroke = if hovered {
        egui::Stroke::new(1.0, tokens.accent.gamma_multiply(0.55))
    } else {
        crate::app::glass_card_stroke(tokens)
    };
    ui.painter()
        .rect(rect, egui::CornerRadius::same(8), fill, stroke, egui::StrokeKind::Inside);
    let icon = if collapsed {
        crate::svg_assets::UiIcon::ChevronRight
    } else {
        crate::svg_assets::UiIcon::ChevronDown
    };
    crate::svg_assets::paint_icon_at(
        ui.ctx(),
        ui.painter(),
        egui::pos2(rect.min.x + 16.0, rect.center().y),
        14.0,
        icon,
        tokens.ink,
    );
    let title_font = crate::app::heading_font(14.5, theme);
    let title_galley = ui
        .painter()
        .layout_no_wrap(title.to_string(), title_font.clone(), tokens.ink);
    let title_w = title_galley.size().x;
    ui.painter().text(
        egui::pos2(rect.min.x + 30.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        title,
        title_font,
        tokens.ink,
    );
    let count_text = format!("{count}");
    let count_font = egui::FontId::proportional(11.5);
    let count_w = ui
        .painter()
        .layout_no_wrap(count_text.clone(), count_font.clone(), tokens.muted)
        .size()
        .x;
    let pill_rect = egui::Rect::from_center_size(
        egui::pos2(rect.min.x + 30.0 + title_w + 16.0 + count_w * 0.5, rect.center().y),
        egui::vec2(count_w + 12.0, 20.0),
    );
    if pill_rect.max.x < rect.max.x - 10.0 {
        ui.painter().rect(
            pill_rect,
            egui::CornerRadius::same(10),
            tokens.panel_strong,
            crate::app::glass_card_stroke(tokens),
            egui::StrokeKind::Inside,
        );
        ui.painter().text(
            pill_rect.center(),
            egui::Align2::CENTER_CENTER,
            count_text,
            count_font,
            tokens.muted,
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

#[allow(clippy::too_many_arguments)]
fn render_book_cards_grid(
    ui: &mut egui::Ui,
    app: &WordHunterApp,
    tokens: &crate::app::ThemeTokens,
    compact: bool,
    scroll_inner_w: f32,
    num_columns: usize,
    grid_rows: &[&RowData],
    show_category_badge: bool,
    actions: &mut Vec<CardAction>,
) {
    let categories_snapshot = &app.ui_state.library_categories;
    ui.allocate_ui(egui::vec2(scroll_inner_w, 0.0), |ui| {
        ui.set_max_width(scroll_inner_w);
        let col_gap = ui.spacing().item_spacing.x;
        let col_w = ((scroll_inner_w - col_gap * (num_columns.saturating_sub(1) as f32))
            / num_columns as f32)
            .max(200.0);
        ui.columns(num_columns, |columns| {
            for (col_offset, ui) in columns.iter_mut().enumerate().take(num_columns) {
                ui.set_max_width(col_w);
                for (_index, row) in grid_rows
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| i % num_columns == col_offset)
                {
                    let armed = {
                        let st = state_lock();
                        st.confirming_delete.as_deref() == Some(row.id.as_str())
                    };
                    let current_cat = app.ui_state.book_category(&row.id);
                    let card_inner_w = (col_w - 32.0).max(160.0);
                    let book_card_resp = crate::app::card_frame(tokens, 8, egui::Margin::same(16))
                        .show(ui, |ui| {
                            ui.set_width(card_inner_w);
                            ui.set_max_width(card_inner_w);
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                            let has_cover = app.data.prefs.show_covers
                                && !row.cover_url.trim().is_empty();
                            let cover_size = if compact {
                                egui::vec2(68.0, 100.0)
                            } else {
                                egui::vec2(84.0, 126.0)
                            };
                            let text_col_w = if has_cover {
                                (card_inner_w - cover_size.x - 12.0 - ui.spacing().item_spacing.x)
                                    .max(120.0)
                            } else {
                                card_inner_w
                            };
                            ui.horizontal_top(|ui| {
                                if has_cover {
                                    let (cover_rect, _) =
                                        ui.allocate_exact_size(cover_size, egui::Sense::hover());
                                    if let Some(svg_path) =
                                        row.cover_url.strip_prefix("builtin-svg:")
                                    {
                                        if let Some(svg_bytes) =
                                            crate::starter_books::cover_svg_bytes(svg_path)
                                        {
                                            crate::svg_assets::paint_svg_cover(
                                                ui.ctx(),
                                                ui.painter(),
                                                cover_rect,
                                                svg_path,
                                                &svg_bytes,
                                            );
                                        }
                                    } else {
                                        crate::views::flashcards::paint_cover_image(
                                            ui,
                                            &row.cover_url,
                                            cover_rect,
                                        );
                                    }
                                    ui.add_space(12.0);
                                }
                                ui.allocate_ui_with_layout(
                                    egui::vec2(text_col_w, 0.0),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ui.set_max_width(text_col_w);
                                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                                        let show_level = !row.level.trim().is_empty()
                                            && !row.level.trim().eq_ignore_ascii_case("custom");
                                        let has_gut = row.gutenberg_id.is_some();
                                        let show_cat =
                                            show_category_badge && current_cat.is_some();
                                        if show_level || has_gut || show_cat || !row.tags.is_empty()
                                        {
                                            ui.horizontal_wrapped(|ui| {
                                                ui.spacing_mut().item_spacing =
                                                    egui::vec2(5.0, 3.0);
                                                if show_level {
                                                    egui::Frame::new()
                                                        .fill(tokens.panel_strong)
                                                        .stroke(crate::app::glass_card_stroke(
                                                            tokens,
                                                        ))
                                                        .corner_radius(egui::CornerRadius::same(4))
                                                        .inner_margin(egui::Margin::symmetric(8, 2))
                                                        .show(ui, |ui| {
                                                            ui.label(
                                                                egui::RichText::new(
                                                                    row.level.clone(),
                                                                )
                                                                .size(11.0)
                                                                .strong()
                                                                .color(tokens.ink),
                                                            );
                                                        });
                                                }
                                                if show_cat {
                                                    if let Some(cat) = current_cat {
                                                        if ui
                                                            .add(
                                                                egui::Button::new(
                                                                    egui::RichText::new(cat)
                                                                        .size(10.5)
                                                                        .strong()
                                                                        .color(tokens.accent),
                                                                )
                                                                .fill(
                                                                    tokens
                                                                        .accent
                                                                        .gamma_multiply(0.14),
                                                                )
                                                                .stroke(egui::Stroke::new(
                                                                    1.0,
                                                                    tokens
                                                                        .accent
                                                                        .gamma_multiply(0.45),
                                                                ))
                                                                .corner_radius(
                                                                    egui::CornerRadius::same(4),
                                                                )
                                                                .min_size(egui::vec2(0.0, 20.0)),
                                                            )
                                                            .clicked()
                                                        {
                                                            actions.push(
                                                                CardAction::FilterCategory(
                                                                    cat.to_string(),
                                                                ),
                                                            );
                                                        }
                                                    }
                                                }
                                                if let Some(gid) = row.gutenberg_id {
                                                    egui::Frame::new()
                                                        .fill(tokens.accent.gamma_multiply(0.14))
                                                        .stroke(egui::Stroke::new(
                                                            1.0,
                                                            tokens.accent.gamma_multiply(0.5),
                                                        ))
                                                        .corner_radius(egui::CornerRadius::same(4))
                                                        .inner_margin(egui::Margin::symmetric(6, 2))
                                                        .show(ui, |ui| {
                                                            ui.label(
                                                                egui::RichText::new(format!(
                                                                    "Gutenberg #{gid}"
                                                                ))
                                                                .size(10.5)
                                                                .color(tokens.accent),
                                                            );
                                                        });
                                                }
                                                for tag in row.tags.iter().take(4) {
                                                    egui::Frame::new()
                                                        .fill(tokens.panel_strong)
                                                        .corner_radius(egui::CornerRadius::same(4))
                                                        .inner_margin(egui::Margin::symmetric(6, 2))
                                                        .show(ui, |ui| {
                                                            ui.label(
                                                                egui::RichText::new(tag)
                                                                    .size(10.5)
                                                                    .color(tokens.muted),
                                                            );
                                                        });
                                                }
                                            });
                                            ui.add_space(4.0);
                                        }
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(row.title.clone())
                                                    .strong()
                                                    .font(crate::app::heading_font(
                                                        16.5,
                                                        &app.data.prefs.theme,
                                                    ))
                                                    .size(16.5)
                                                    .color(tokens.ink),
                                            )
                                            .wrap(),
                                        );
                                        let sub = if !row.author.trim().is_empty() {
                                            row.author.clone()
                                        } else {
                                            row.kind.clone()
                                        };
                                        if !sub.trim().is_empty() {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(sub)
                                                        .size(13.0)
                                                        .color(tokens.muted),
                                                )
                                                .wrap(),
                                            );
                                        }
                                        if row.archived {
                                            ui.label(
                                                egui::RichText::new(tr(
                                                    app,
                                                    "library.archivedTag",
                                                    "Archive",
                                                ))
                                                .small()
                                                .color(tokens.muted)
                                                .background_color(tokens.panel_strong),
                                            );
                                        }
                                        if !row.description.is_empty() {
                                            ui.add_space(4.0);
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(row.description.clone())
                                                        .size(13.5)
                                                        .color(tokens.muted),
                                                )
                                                .wrap(),
                                            );
                                        }
                                        ui.add_space(6.0);
                                        if app.data.prefs.show_card_stats {
                                            let stats_mode =
                                                app.data.prefs.card_stats_mode.as_str();
                                            let stat_locale = app.data.prefs.locale.as_str();
                                            let stat_theme = app.data.prefs.theme.as_str();
                                            ui.columns(3, |cols| {
                                                stat_label(
                                                    &mut cols[0],
                                                    row.known_pct,
                                                    row.known_count,
                                                    stats_mode,
                                                    stat_locale,
                                                    stat_theme,
                                                    "known/ignored",
                                                    tokens.green,
                                                    tokens.muted,
                                                );
                                                stat_label(
                                                    &mut cols[1],
                                                    row.learning_pct,
                                                    row.learning_count,
                                                    stats_mode,
                                                    stat_locale,
                                                    stat_theme,
                                                    "learning",
                                                    tokens.blue,
                                                    tokens.muted,
                                                );
                                                stat_label(
                                                    &mut cols[2],
                                                    row.new_pct,
                                                    row.new_count,
                                                    stats_mode,
                                                    stat_locale,
                                                    stat_theme,
                                                    "new",
                                                    tokens.amber,
                                                    tokens.muted,
                                                );
                                            });
                                            ui.add_space(4.0);
                                            ui.separator();
                                            ui.add_space(2.0);
                                            ui.columns(2, |cols| {
                                                cols[0].vertical(|ui| {
                                                    ui.label(
                                                        egui::RichText::new(format_count(
                                                            row.words,
                                                            stat_locale,
                                                        ))
                                                        .font(crate::app::heading_font(
                                                            14.5,
                                                            stat_theme,
                                                        ))
                                                        .color(tokens.ink),
                                                    );
                                                    ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new(tr(
                                                                app,
                                                                "library.totalWordsLabel",
                                                                "word occurrences",
                                                            ))
                                                            .size(11.5)
                                                            .color(tokens.muted),
                                                        )
                                                        .wrap(),
                                                    );
                                                });
                                                cols[1].vertical(|ui| {
                                                    ui.label(
                                                        egui::RichText::new(format_count(
                                                            row.unique_words,
                                                            stat_locale,
                                                        ))
                                                        .font(crate::app::heading_font(
                                                            14.5,
                                                            stat_theme,
                                                        ))
                                                        .color(tokens.ink),
                                                    );
                                                    ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new(tr(
                                                                app,
                                                                "library.uniqueWordsLabel",
                                                                "unique words",
                                                            ))
                                                            .size(11.5)
                                                            .color(tokens.muted),
                                                        )
                                                        .wrap(),
                                                    );
                                                });
                                            });
                                            ui.add_space(4.0);
                                            paint_segmented_bar(
                                                ui,
                                                row.known_pct,
                                                row.learning_pct,
                                                tokens,
                                            );
                                        }
                                    },
                                );
                            });
                            ui.add_space(10.0);
                            // Footer: Read button + overflow menu strictly on ONE row.
                            ui.horizontal(|ui| {
                                if armed {
                                    ui.vertical(|ui| {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(format!(
                                                    "Remove '{}'?",
                                                    row.title
                                                ))
                                                .small()
                                                .strong()
                                                .color(tokens.ink),
                                            )
                                            .wrap(),
                                        );
                                        ui.horizontal(|ui| {
                                            let half = ((card_inner_w - 8.0) / 2.0).max(80.0);
                                            if ui
                                                .add(
                                                    egui::Button::new(
                                                        egui::RichText::new(tr(
                                                            app,
                                                            "library.removeConfirmButton",
                                                            "Confirm delete?",
                                                        ))
                                                        .color(tokens.red),
                                                    )
                                                    .min_size(egui::vec2(half, 36.0)),
                                                )
                                                .clicked()
                                            {
                                                actions.push(CardAction::DeleteConfirm(
                                                    row.id.clone(),
                                                    row.is_builtin,
                                                ));
                                            }
                                            if ui
                                                .add(
                                                    egui::Button::new(tr(
                                                        app,
                                                        "library.moveCancel",
                                                        "Cancel",
                                                    ))
                                                    .min_size(egui::vec2(half, 36.0)),
                                                )
                                                .clicked()
                                            {
                                                actions.push(CardAction::DeleteCancel(
                                                    row.id.clone(),
                                                ));
                                            }
                                        });
                                    });
                                } else {
                                    let menu_size = if cfg!(target_os = "android") {
                                        44.0
                                    } else {
                                        38.0
                                    };
                                    let read_width =
                                        (card_inner_w - menu_size - 10.0).max(90.0);
                                    let read_resp = ui.add(
                                        egui::Button::new("")
                                            .fill(tokens.accent)
                                            .min_size(egui::vec2(read_width, 38.0)),
                                    );
                                    let read_label = tr(app, "library.read", "Read");
                                    let rfont = egui::FontId::proportional(14.5);
                                    let rtw = ui
                                        .painter()
                                        .layout_no_wrap(
                                            read_label.clone(),
                                            rfont.clone(),
                                            tokens.accent_ink,
                                        )
                                        .size()
                                        .x;
                                    let rstart =
                                        read_resp.rect.center().x - (15.0 + 7.0 + rtw) * 0.5;
                                    crate::svg_assets::paint_icon_at(
                                        ui.ctx(),
                                        ui.painter(),
                                        egui::pos2(rstart + 7.5, read_resp.rect.center().y),
                                        15.0,
                                        crate::svg_assets::UiIcon::Play,
                                        tokens.accent_ink,
                                    );
                                    ui.painter().text(
                                        egui::pos2(rstart + 22.0, read_resp.rect.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        read_label,
                                        rfont,
                                        tokens.accent_ink,
                                    );
                                    if read_resp.clicked() {
                                        actions.push(CardAction::Open(row.id.clone()));
                                    }
                                    let menu_resp = ui
                                        .add(
                                            egui::Button::new("")
                                                .fill(tokens.panel_strong)
                                                .stroke(crate::app::glass_card_stroke(tokens))
                                                .min_size(egui::vec2(menu_size, 38.0)),
                                        )
                                        .on_hover_text("More actions");
                                    crate::svg_assets::paint_icon_at(
                                        ui.ctx(),
                                        ui.painter(),
                                        menu_resp.rect.center(),
                                        18.0,
                                        crate::svg_assets::UiIcon::MoreHorizontal,
                                        tokens.ink,
                                    );
                                    egui::Popup::menu(&menu_resp).show(|ui| {
                                        ui.set_min_width(160.0);
                                        ui.menu_button(
                                            tr(app, "library.assignCategory", "Set category"),
                                            |ui| {
                                                let none_lbl =
                                                    tr(app, "library.categoryNone", "No category");
                                                let none_txt = if current_cat.is_none() {
                                                    format!("✓ {none_lbl}")
                                                } else {
                                                    none_lbl
                                                };
                                                if ui.button(none_txt).clicked() {
                                                    actions.push(CardAction::SetCategory(
                                                        row.id.clone(),
                                                        row.title.clone(),
                                                        None,
                                                    ));
                                                    ui.close();
                                                }
                                                if !categories_snapshot.is_empty() {
                                                    ui.separator();
                                                    for cat in categories_snapshot {
                                                        let label = if current_cat
                                                            == Some(cat.as_str())
                                                        {
                                                            format!("✓ {cat}")
                                                        } else {
                                                            cat.clone()
                                                        };
                                                        if ui.button(label).clicked() {
                                                            actions.push(CardAction::SetCategory(
                                                                row.id.clone(),
                                                                row.title.clone(),
                                                                Some(cat.clone()),
                                                            ));
                                                            ui.close();
                                                        }
                                                    }
                                                }
                                                ui.separator();
                                                if ui
                                                    .button(format!(
                                                        "+ {}…",
                                                        tr(
                                                            app,
                                                            "library.manageCategories",
                                                            "Manage categories",
                                                        )
                                                    ))
                                                    .clicked()
                                                {
                                                    actions.push(CardAction::OpenManageCategories);
                                                    ui.close();
                                                }
                                            },
                                        );
                                        ui.separator();
                                        let archive_label = if row.archived {
                                            tr(app, "library.unarchiveTitle", "Unarchive")
                                        } else {
                                            tr(app, "library.archiveTitle", "Archive")
                                        };
                                        if ui.button(archive_label).clicked() {
                                            actions.push(CardAction::Archive(
                                                row.id.clone(),
                                                row.archived,
                                            ));
                                        }
                                        let gut_url = if !row.page_url.trim().is_empty() {
                                            Some(row.page_url.clone())
                                        } else {
                                            row.gutenberg_id.map(|id| {
                                                format!("https://www.gutenberg.org/ebooks/{id}")
                                            })
                                        };
                                        if let Some(url) = gut_url {
                                            let lower_url = url.to_ascii_lowercase();
                                            let link_lbl = if lower_url.contains("gutenberg.org") {
                                                "Project Gutenberg ↗"
                                            } else if lower_url.contains("wikipedia.org") {
                                                "Wikipedia ↗"
                                            } else if lower_url.contains("wikinews.org") {
                                                "Wikinews ↗"
                                            } else if lower_url.contains("youtube.com")
                                                || lower_url.contains("youtu.be")
                                            {
                                                "YouTube ↗"
                                            } else {
                                                "Open source ↗"
                                            };
                                            if ui.button(link_lbl).clicked() {
                                                crate::views::reader::open_url(&url);
                                            }
                                        }
                                        if !row.is_builtin {
                                            if ui
                                                .button(tr(app, "editBook.title", "Edit book"))
                                                .clicked()
                                            {
                                                actions.push(CardAction::Edit(row.id.clone()));
                                            }
                                            if ui
                                                .button(tr(
                                                    app,
                                                    "library.moveBook",
                                                    "Move book…",
                                                ))
                                                .clicked()
                                            {
                                                actions.push(CardAction::Move(row.id.clone()));
                                            }
                                        }
                                        if ui
                                            .button(
                                                egui::RichText::new(if row.is_builtin {
                                                    "Hide book"
                                                } else {
                                                    "Delete"
                                                })
                                                .color(tokens.red),
                                            )
                                            .clicked()
                                        {
                                            actions.push(CardAction::DeleteArm(row.id.clone()));
                                        }
                                    });
                                }
                            });
                        });
                    crate::app::paint_glass_sheen(
                        ui.painter(),
                        book_card_resp.response.rect,
                        10,
                        tokens,
                    );
                    ui.add_space(16.0);
                }
            }
        });
    });
}
