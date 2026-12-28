//! PDF page rendering cache, OCR overlay viewer, box editor, quick-word bar, and OCR correction modal.

use super::*;

/// 1-based PDF page containing char offset `pos_chars`: 1 + the number of
/// form-feed page separators before it (pages joined with `"\n\u{C}\n"`).
pub(super) fn page_of_position(content: &str, pos_chars: usize) -> u32 {
    1 + content
        .chars()
        .take(pos_chars)
        .filter(|&c| c == '\u{C}')
        .count() as u32
}

pub(super) fn pdf_total_pages(content: &str) -> u32 {
    1 + content.chars().filter(|&c| c == '\u{C}').count() as u32
}

pub(super) struct PdfPageImage {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

/// `(path, 1-based page, mtime nanos since epoch, file length, dpi)`
pub(super) type PdfPageKey = (String, u32, u128, u64, u32);

#[derive(Default)]
pub(super) struct PdfPageCache {
    textures: HashMap<PdfPageKey, egui::TextureHandle>,
    pending: HashMap<PdfPageKey, mpsc::Receiver<Option<PdfPageImage>>>,
    failed: HashSet<PdfPageKey>,
}

pub(super) fn pdf_page_cache() -> &'static std::sync::Mutex<PdfPageCache> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<PdfPageCache>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(PdfPageCache::default()))
}

pub(super) fn render_and_decode_pdf_page(pdf_path: &str, page: u32, dpi: u32) -> Option<PdfPageImage> {
    let png = crate::import_formats::render_pdf_page_png(pdf_path, page, dpi).ok()?;
    let rgba = image::load_from_memory(&png).ok()?.to_rgba8();
    let (width, height) = (rgba.width(), rgba.height());
    Some(PdfPageImage {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

/// Cached texture for `key`, spawning the render+decode worker on first
/// sight. `None` while loading or after a failure (failures never retry
/// this session, like the flashcards cache).
pub(super) fn pdf_page_texture(ui: &egui::Ui, key: &PdfPageKey) -> Option<egui::TextureHandle> {
    let mut cache = pdf_page_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(texture) = cache.textures.get(key) {
        return Some(texture.clone());
    }
    if cache.failed.contains(key) {
        return None;
    }
    let mut ready: Option<Option<PdfPageImage>> = None;
    if let Some(rx) = cache.pending.get(key) {
        match rx.try_recv() {
            Ok(decoded) => ready = Some(decoded),
            Err(mpsc::TryRecvError::Empty) => {
                ui.ctx().request_repaint_after_secs(0.25);
            }
            Err(mpsc::TryRecvError::Disconnected) => ready = Some(None),
        }
    }
    match ready {
        Some(Some(decoded)) => {
            let color_image = egui::ColorImage::from_rgba_unmultiplied(
                [decoded.width as usize, decoded.height as usize],
                &decoded.rgba,
            );
            let texture = ui.ctx().load_texture(
                format!("pdf-page:{}:{}:{}", key.0, key.1, key.4),
                color_image,
                egui::TextureOptions::default(),
            );
            cache.pending.remove(key);
            if cache.textures.len() >= 64 {
                if let Some(evict) = cache.textures.keys().next().cloned() {
                    cache.textures.remove(&evict);
                }
            }
            cache.textures.insert(key.clone(), texture.clone());
            Some(texture)
        }
        Some(None) => {
            cache.pending.remove(key);
            cache.failed.insert(key.clone());
            None
        }
        None => {
            if !cache.pending.contains_key(key) {
                let (tx, rx) = mpsc::channel();
                cache.pending.insert(key.clone(), rx);
                let path = key.0.clone();
                let page = key.1;
                let dpi = key.4;
                std::thread::spawn(move || {
                    let _ = tx.send(render_and_decode_pdf_page(&path, page, dpi));
                });
            }
            ui.ctx().request_repaint_after_secs(0.15);
            None
        }
    }
}

pub(super) fn pdf_page_is_pending(key: &PdfPageKey) -> bool {
    pdf_page_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .pending
        .contains_key(key)
}

/// One reconciled OCR word box scaled for painting over the page
/// image (production `.pdf-ocr-word` buttons).
#[derive(Debug, Clone)]
pub(super) struct OcrOverlayWord {
    pub(super) text: String,
    pub(super) ordinal: Option<usize>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    status: Option<VocabStatus>,
    repetition: i64,
    pub(super) selected: bool,
    playback: bool,
    bookmark_color: Option<egui::Color32>,
}

/// Reconciled word boxes for one OCR page, in page-image pixels.
#[derive(Debug, Clone)]
pub(super) struct OcrOverlayPage {
    page_width: f64,
    page_height: f64,
    /// Legacy pdf-text-layer bounds need the production y/height
    /// correction when painted (see `pdfOcrRect` in production).
    legacy_bounds: bool,
    pub(super) words: Vec<OcrOverlayWord>,
}

/// One tokenized target word with exact char and UTF-8 byte spans inside a
/// PDF page segment.
#[derive(Debug, Clone)]
pub(super) struct OcrTargetSpan {
    text: String,
    pub(super) word_only: String,
    trailing_punct: String,
    char_start: usize,
    byte_start: usize,
    byte_end: usize,
    punct_end: usize,
}

/// True only for genuine legacy baseline-origin pdf-text-layer pages.
/// Hybrid v2 PDFs (where some pages carry `text-glyph-v2` and scanned/cover
/// pages fall back to OCR with empty `bounds_version`) and pages with OCR
/// confidence `< 1.0` already store top-left image-pixel boxes and must NOT
/// be shifted upward.
pub(super) fn uses_legacy_pdf_text_layer_bounds(
    doc: &crate::model::TextDoc,
    page: &crate::model::PdfOcrPage,
) -> bool {
    if !page.bounds_version.trim().is_empty() {
        return false;
    }
    if !(doc.pdf_ocr_engine.contains("pdf-text-layer")
        || doc.pdf_ocr_engine.contains("pdfium-text-layer"))
    {
        return false;
    }
    if doc
        .pdf_ocr_pages
        .iter()
        .any(|p| p.bounds_version == "text-glyph-v2")
    {
        return false;
    }
    if page
        .words
        .iter()
        .any(|w| matches!(w.confidence, Some(c) if c.is_finite() && c < 0.9999))
    {
        return false;
    }
    true
}

pub(super) fn ocr_target_word_spans(text: &str, lang: &str, algorithm: &str) -> Vec<OcrTargetSpan> {
    let mut words: Vec<OcrTargetSpan> = Vec::new();
    let mut char_cursor = 0usize;
    let mut byte_cursor = 0usize;
    let mut pending: Option<OcrTargetSpan> = None;
    tokenizer::for_each_token(text, lang, Some(algorithm), |kind, token| {
        let (display_len, raw_byte_len) = if kind == TokenKind::Image {
            let raw = format!("[IMG:{token}]");
            (raw.chars().count(), raw.len())
        } else {
            (token.chars().count(), token.len())
        };
        let token_start = byte_cursor;
        let token_end = (byte_cursor + raw_byte_len).min(text.len());
        match kind {
            TokenKind::Word => {
                if let Some(done) = pending.take() {
                    words.push(done);
                }
                pending = Some(OcrTargetSpan {
                    text: token.to_string(),
                    word_only: token.to_string(),
                    trailing_punct: String::new(),
                    char_start: char_cursor,
                    byte_start: token_start,
                    byte_end: token_end,
                    punct_end: token_end,
                });
            }
            TokenKind::Text => {
                if let Some(mut span) = pending.take() {
                    let punctuation: String = token
                        .chars()
                        .take_while(|c| !c.is_alphanumeric() && !c.is_whitespace())
                        .collect();
                    let punct_len = punctuation.len();
                    span.text.push_str(&punctuation);
                    span.trailing_punct = punctuation;
                    span.punct_end = (token_start + punct_len).min(text.len());
                    words.push(span);
                }
            }
            TokenKind::Image => {
                if let Some(done) = pending.take() {
                    words.push(done);
                }
            }
        }
        char_cursor += display_len;
        byte_cursor = token_end;
    });
    if let Some(done) = pending.take() {
        words.push(done);
    }
    words
}

/// Target words of a page text for OCR reconciliation (production
/// `tokenizedWords` in `pdf-page-text.ts`): word token texts with any
/// trailing punctuation attached, plus each word's char start.
pub(super) fn ocr_target_words(text: &str, lang: &str, algorithm: &str) -> Vec<(String, usize)> {
    ocr_target_word_spans(text, lang, algorithm)
        .into_iter()
        .map(|s| (s.text, s.char_start))
        .collect()
}

pub(super) fn smart_join_ocr_words(left: &str, right: &str) -> String {
    let left_clean = left.trim_end_matches(|c| {
        matches!(
            c,
            '-' | '\u{2010}'
                | '\u{2011}'
                | '\u{2012}'
                | '\u{2013}'
                | '\u{00AC}'
                | '\u{00AD}'
                | '\u{0002}'
        )
    });
    let right_clean = right.trim_start_matches(|c| matches!(c, '\u{00AD}' | '\u{0002}'));
    format!("{left_clean}{right_clean}")
}

pub(super) fn bake_ocr_box(
    word: &crate::model::OcrWordBox,
    legacy_bounds: bool,
    page_w: f64,
    page_h: f64,
) -> crate::model::OcrWordBox {
    let (mut x, mut y, mut w, mut h) = (word.x, word.y, word.width, word.height);
    if legacy_bounds {
        let font_height = (h / 1.24).max(1.0);
        y -= font_height * 0.82;
        h = font_height * 1.04;
    }
    if page_w > 0.0 {
        x = x.clamp(0.0, page_w);
        w = w.clamp(1.0, (page_w - x).max(1.0));
    }
    if page_h > 0.0 {
        y = y.clamp(0.0, page_h);
        h = h.clamp(1.0, (page_h - y).max(1.0));
    }
    crate::model::OcrWordBox {
        text: word.text.clone(),
        x,
        y,
        width: w,
        height: h,
        confidence: word.confidence,
    }
}

pub(super) fn merge_ocr_word_boxes(
    a: &crate::model::OcrWordBox,
    b: &crate::model::OcrWordBox,
    merged_text: String,
) -> crate::model::OcrWordBox {
    let cy_a = a.y + a.height * 0.5;
    let cy_b = b.y + b.height * 0.5;
    let same_line =
        (cy_a - cy_b).abs() <= a.height.max(b.height) * 0.65 && b.x >= a.x - a.width * 0.25;
    let (x, y, width, height) = if same_line {
        let min_x = a.x.min(b.x);
        let min_y = a.y.min(b.y);
        let max_r = (a.x + a.width).max(b.x + b.width);
        let max_b = (a.y + a.height).max(b.y + b.height);
        (min_x, min_y, (max_r - min_x).max(1.0), (max_b - min_y).max(1.0))
    } else {
        // Cross-line hyphenated break: keep primary box rect so it doesn't span the whole page.
        (a.x, a.y, a.width.max(1.0), a.height.max(1.0))
    };
    crate::model::OcrWordBox {
        text: merged_text,
        x,
        y,
        width,
        height,
        confidence: a.confidence.or(b.confidence),
    }
}

pub(super) fn reconstruct_segment_from_boxes(boxes: &[crate::model::OcrWordBox]) -> String {
    let mut out = String::new();
    for (i, b) in boxes.iter().enumerate() {
        let word = b.text.trim();
        if word.is_empty() {
            continue;
        }
        if !out.is_empty() {
            let prev = &boxes[i - 1];
            let prev_cy = prev.y + prev.height * 0.5;
            let cur_cy = b.y + b.height * 0.5;
            let new_line = (cur_cy - prev_cy).abs() > prev.height.max(b.height) * 0.55
                || b.x + b.width * 0.25 < prev.x;
            out.push(if new_line { '\n' } else { ' ' });
        }
        out.push_str(word);
    }
    out
}

pub(super) fn ocr_apply_merge_pair(
    boxes: &mut Vec<crate::model::OcrWordBox>,
    segment: &mut String,
    first_idx: usize,
    lang: &str,
    algo: &str,
) -> Option<usize> {
    if first_idx + 1 >= boxes.len() {
        return None;
    }
    let spans = ocr_target_word_spans(segment, lang, algo);
    let aligned = spans.len() == boxes.len();
    let (left_word, right_word, right_punct) = if aligned {
        (
            spans[first_idx].word_only.clone(),
            spans[first_idx + 1].word_only.clone(),
            spans[first_idx + 1].trailing_punct.clone(),
        )
    } else {
        (
            boxes[first_idx].text.clone(),
            boxes[first_idx + 1].text.clone(),
            String::new(),
        )
    };
    let merged_word = smart_join_ocr_words(&left_word, &right_word);
    let merged_display = format!("{merged_word}{right_punct}");
    let merged_box = merge_ocr_word_boxes(&boxes[first_idx], &boxes[first_idx + 1], merged_display);
    boxes[first_idx] = merged_box;
    boxes.remove(first_idx + 1);
    if aligned {
        let s = spans[first_idx].byte_start;
        let e = spans[first_idx + 1].byte_end;
        if s <= e && e <= segment.len() && segment.is_char_boundary(s) && segment.is_char_boundary(e)
        {
            segment.replace_range(s..e, &merged_word);
        } else {
            *segment = reconstruct_segment_from_boxes(boxes);
        }
    } else {
        *segment = reconstruct_segment_from_boxes(boxes);
    }
    Some(first_idx)
}

pub(super) fn ocr_apply_delete_box(
    boxes: &mut Vec<crate::model::OcrWordBox>,
    segment: &mut String,
    idx: usize,
    lang: &str,
    algo: &str,
) -> Option<usize> {
    if idx >= boxes.len() {
        return None;
    }
    let orig_len = boxes.len();
    let spans = ocr_target_word_spans(segment, lang, algo);
    boxes.remove(idx);
    if spans.len() == orig_len {
        let mut s = spans[idx].byte_start;
        let mut e = spans[idx].punct_end;
        if s <= e && e <= segment.len() && segment.is_char_boundary(s) && segment.is_char_boundary(e)
        {
            if segment[e..].starts_with(' ') {
                e += 1;
            } else if s > 0 && segment[..s].ends_with(' ') {
                s -= 1;
            }
            segment.replace_range(s..e, "");
        } else {
            *segment = reconstruct_segment_from_boxes(boxes);
        }
    } else {
        *segment = reconstruct_segment_from_boxes(boxes);
    }
    if boxes.is_empty() {
        None
    } else {
        Some(idx.min(boxes.len() - 1))
    }
}

pub(super) fn ocr_apply_edit_word(
    boxes: &mut Vec<crate::model::OcrWordBox>,
    segment: &mut String,
    idx: usize,
    new_text: &str,
    lang: &str,
    algo: &str,
) -> Option<usize> {
    if idx >= boxes.len() {
        return None;
    }
    let trimmed = new_text.trim();
    if trimmed.is_empty() {
        return ocr_apply_delete_box(boxes, segment, idx, lang, algo);
    }
    let new_spans = ocr_target_word_spans(trimmed, lang, algo);
    if new_spans.is_empty() {
        return Some(idx);
    }
    let orig_spans = ocr_target_word_spans(segment, lang, algo);
    let aligned = orig_spans.len() == boxes.len();
    if new_spans.len() == 1 {
        let has_punct = !new_spans[0].trailing_punct.is_empty();
        let repl_text = if has_punct {
            trimmed.to_string()
        } else {
            new_spans[0].word_only.clone()
        };
        let box_text = if has_punct {
            trimmed.to_string()
        } else if aligned {
            format!("{}{}", new_spans[0].word_only, orig_spans[idx].trailing_punct)
        } else {
            new_spans[0].word_only.clone()
        };
        boxes[idx].text = box_text;
        if aligned {
            let s = orig_spans[idx].byte_start;
            let e = if has_punct {
                orig_spans[idx].punct_end
            } else {
                orig_spans[idx].byte_end
            };
            if s <= e
                && e <= segment.len()
                && segment.is_char_boundary(s)
                && segment.is_char_boundary(e)
            {
                segment.replace_range(s..e, &repl_text);
            } else {
                *segment = reconstruct_segment_from_boxes(boxes);
            }
        } else {
            *segment = reconstruct_segment_from_boxes(boxes);
        }
        return Some(idx);
    }
    // User typed 2+ words (e.g. "derLokomotivführer" -> "der Lokomotivführer").
    let orig_box = boxes[idx].clone();
    let weights: Vec<f64> = new_spans
        .iter()
        .map(|sp| sp.word_only.chars().count().max(1) as f64)
        .collect();
    let total_w: f64 = weights.iter().sum();
    let mut offset = 0.0;
    let last_i = new_spans.len() - 1;
    let mut replacements: Vec<crate::model::OcrWordBox> = Vec::with_capacity(new_spans.len());
    for (i, sp) in new_spans.iter().enumerate() {
        let bw = if i == last_i {
            (orig_box.width - offset).max(1.0)
        } else {
            (orig_box.width * (weights[i] / total_w.max(1.0))).max(1.0)
        };
        let mut txt = sp.text.clone();
        if i == last_i && sp.trailing_punct.is_empty() && aligned {
            txt.push_str(&orig_spans[idx].trailing_punct);
        }
        replacements.push(crate::model::OcrWordBox {
            text: txt,
            x: orig_box.x + offset,
            y: orig_box.y,
            width: bw,
            height: orig_box.height,
            confidence: orig_box.confidence,
        });
        offset += bw;
    }
    boxes.splice(idx..=idx, replacements);
    if aligned {
        let last_has_punct = !new_spans[last_i].trailing_punct.is_empty();
        let s = orig_spans[idx].byte_start;
        let e = if last_has_punct {
            orig_spans[idx].punct_end
        } else {
            orig_spans[idx].byte_end
        };
        if s <= e && e <= segment.len() && segment.is_char_boundary(s) && segment.is_char_boundary(e)
        {
            segment.replace_range(s..e, trimmed);
        } else {
            *segment = reconstruct_segment_from_boxes(boxes);
        }
    } else {
        *segment = reconstruct_segment_from_boxes(boxes);
    }
    Some(idx.min(boxes.len().saturating_sub(1)))
}

pub(super) fn ocr_apply_split_box(
    boxes: &mut Vec<crate::model::OcrWordBox>,
    segment: &mut String,
    idx: usize,
    lang: &str,
    algo: &str,
) -> Option<usize> {
    if idx >= boxes.len() {
        return None;
    }
    let orig_len = boxes.len();
    let orig_spans = ocr_target_word_spans(segment, lang, algo);
    let aligned = orig_spans.len() == orig_len;
    let orig_box = boxes[idx].clone();
    let (word_part, punct_part) = if aligned {
        (
            orig_spans[idx].word_only.clone(),
            orig_spans[idx].trailing_punct.clone(),
        )
    } else {
        (orig_box.text.trim().to_string(), String::new())
    };
    let (left_word, right_word) = if let Some((a, b)) = word_part.split_once(char::is_whitespace) {
        let a = a.trim();
        let b = b.trim();
        if a.is_empty() || b.is_empty() {
            return None;
        }
        (a.to_string(), b.to_string())
    } else {
        let chars: Vec<char> = word_part.chars().collect();
        if chars.len() < 2 {
            return None;
        }
        let mid = chars.len() / 2;
        (
            chars[..mid].iter().collect::<String>(),
            chars[mid..].iter().collect::<String>(),
        )
    };
    let len1 = left_word.chars().count().max(1) as f64;
    let len2 = right_word.chars().count().max(1) as f64;
    let w1 = (orig_box.width * (len1 / (len1 + len2))).max(1.0);
    let w2 = (orig_box.width - w1).max(1.0);
    let left_box = crate::model::OcrWordBox {
        text: left_word.clone(),
        x: orig_box.x,
        y: orig_box.y,
        width: w1,
        height: orig_box.height,
        confidence: orig_box.confidence,
    };
    let right_box = crate::model::OcrWordBox {
        text: format!("{right_word}{punct_part}"),
        x: orig_box.x + w1,
        y: orig_box.y,
        width: w2,
        height: orig_box.height,
        confidence: orig_box.confidence,
    };
    boxes.splice(idx..=idx, [left_box, right_box]);
    if aligned {
        let s = orig_spans[idx].byte_start;
        let e = orig_spans[idx].byte_end;
        if s <= e && e <= segment.len() && segment.is_char_boundary(s) && segment.is_char_boundary(e)
        {
            segment.replace_range(s..e, &format!("{left_word} {right_word}"));
        } else {
            *segment = reconstruct_segment_from_boxes(boxes);
        }
    } else {
        *segment = reconstruct_segment_from_boxes(boxes);
    }
    Some(idx)
}

pub(super) fn ocr_apply_add_box(
    boxes: &mut Vec<crate::model::OcrWordBox>,
    segment: &mut String,
    new_box: crate::model::OcrWordBox,
    lang: &str,
    algo: &str,
) -> usize {
    let orig_spans = ocr_target_word_spans(segment, lang, algo);
    let aligned = orig_spans.len() == boxes.len();
    let new_cy = new_box.y + new_box.height * 0.5;
    let new_h = new_box.height.max(1.0);
    let insert_idx = boxes
        .iter()
        .position(|b| {
            let b_cy = b.y + b.height * 0.5;
            let row_tol = new_h.max(b.height) * 0.55;
            b_cy > new_cy + row_tol || ((b_cy - new_cy).abs() <= row_tol && b.x > new_box.x)
        })
        .unwrap_or(boxes.len());
    let new_text = new_box.text.clone();
    boxes.insert(insert_idx, new_box);
    if aligned && !orig_spans.is_empty() {
        if insert_idx < orig_spans.len() {
            let pos = orig_spans[insert_idx].byte_start;
            if pos <= segment.len() && segment.is_char_boundary(pos) {
                segment.insert_str(pos, &format!("{new_text} "));
            } else {
                *segment = reconstruct_segment_from_boxes(boxes);
            }
        } else {
            if !segment.is_empty() && !segment.ends_with(['\n', ' ']) {
                segment.push('\n');
            }
            segment.push_str(&new_text);
        }
    } else {
        *segment = reconstruct_segment_from_boxes(boxes);
    }
    insert_idx
}

pub(super) fn load_page_ocr_draft(
    app: &WordHunterApp,
    text_id: &str,
    page_1based: u32,
    content: &str,
    lang: &str,
    algo: &str,
) -> Option<(f64, f64, Vec<crate::model::OcrWordBox>, String)> {
    let doc = app.data.text(text_id)?;
    let page_idx = page_1based.saturating_sub(1) as usize;
    let ocr_page = doc.pdf_ocr_pages.get(page_idx)?;
    let segments: Vec<&str> = content.split('\u{C}').collect();
    let seg = segments.get(page_idx).copied().unwrap_or("");
    let effective = if seg.trim().is_empty() {
        ocr_page.effective_text()
    } else {
        seg.to_string()
    };
    let legacy = uses_legacy_pdf_text_layer_bounds(doc, ocr_page);
    let source_words = ocr_page.source_words();
    let targets = ocr_target_words(&effective, lang, algo);
    let target_texts: Vec<String> = targets.iter().map(|(w, _)| w.clone()).collect();
    let raw_boxes = if source_words.is_empty() {
        Vec::new()
    } else {
        crate::model::reconcile_ocr_words(&source_words, &target_texts)
    };
    let page_w = if ocr_page.width > 0.0 {
        ocr_page.width
    } else {
        1000.0
    };
    let page_h = if ocr_page.height > 0.0 {
        ocr_page.height
    } else {
        1400.0
    };
    let boxes = raw_boxes
        .iter()
        .map(|w| bake_ocr_box(w, legacy, page_w, page_h))
        .collect();
    Some((page_w, page_h, boxes, effective))
}

pub(super) fn open_ocr_box_editor(
    app: &mut WordHunterApp,
    text_id: &str,
    page_1based: u32,
    content: &str,
    lang: &str,
    algo: &str,
    preselect: Option<usize>,
) {
    let Some((page_width, page_height, boxes, segment)) =
        load_page_ocr_draft(app, text_id, page_1based, content, lang, algo)
    else {
        return;
    };
    let selected = preselect.filter(|&i| i < boxes.len());
    let mut ed = OcrBoxEditorState {
        text_id: text_id.to_string(),
        page: page_1based,
        page_width,
        page_height,
        boxes,
        segment,
        selected,
        tool: OcrEditTool::Select,
        drag: None,
        undo_stack: Vec::new(),
        redo_stack: Vec::new(),
        dirty: false,
        word_draft: String::new(),
        word_draft_for: None,
        focus_word_input: false,
        confirm_discard: false,
    };
    ed.sync_word_draft();
    app.reader.ocr_box_editor = Some(ed);
    app.reader.pdf_view_mode = "overlay".to_string();
    app.reader.pdf_quick_edit_target = None;
}

pub(super) fn persist_pdf_ocr_page_edit(
    app: &mut WordHunterApp,
    text_id: &str,
    page_1based: u32,
    mut boxes: Vec<crate::model::OcrWordBox>,
    mut segment: String,
    lang: &str,
    algo: &str,
) -> bool {
    let mut target_texts: Vec<String> = ocr_target_words(&segment, lang, algo)
        .into_iter()
        .map(|(w, _)| w)
        .collect();
    if target_texts.len() != boxes.len() {
        segment = reconstruct_segment_from_boxes(&boxes);
        target_texts = ocr_target_words(&segment, lang, algo)
            .into_iter()
            .map(|(w, _)| w)
            .collect();
        if target_texts.len() != boxes.len() && !boxes.is_empty() && !target_texts.is_empty() {
            boxes = crate::model::reconcile_ocr_words(&boxes, &target_texts);
        }
    }
    let Some(doc) = app.data.text_mut(text_id) else {
        return false;
    };
    let page_idx = page_1based.saturating_sub(1) as usize;
    let segment = crate::import_formats::sanitize_pdf_page_text(&segment);
    let new_content = {
        let mut segments: Vec<&str> = doc.content.split('\u{C}').collect();
        if segments.is_empty() {
            segments.push("");
        }
        let seg_idx = page_idx.min(segments.len().saturating_sub(1));
        segments[seg_idx] = &segment;
        segments.join("\u{C}")
    };
    doc.content = new_content;
    if let Some(ocr_page) = doc.pdf_ocr_pages.get_mut(page_idx) {
        let mut probe = ocr_page.clone();
        probe.corrected_text = None;
        let orig = probe.effective_text();
        let trimmed = segment.trim().to_string();
        ocr_page.words = boxes;
        ocr_page.bounds_version = "text-glyph-v2".to_string();
        ocr_page.corrected_text = if trimmed == orig {
            None
        } else {
            Some(trimmed)
        };
    }
    doc.updated_at = crate::model::now_iso();
    let (doc_kind, doc_lang) = (doc.kind.clone(), doc.language.clone());
    app.store
        .invalidate_text_raw_cache(text_id, &doc_kind, &doc_lang);
    app.reader.doc_cache = None;
    app.reader.para_layout_cache = None;
    app.save();
    true
}

/// Build the overlay boxes for the reader's current PDF page from the
/// stored OCR page (source words reconciled to the effective page
/// text). `None` when the book has no OCR page data for it.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_ocr_overlay(
    app: &WordHunterApp,
    text_id: &str,
    content: &str,
    lang: &str,
    _source_path: &str,
    tokenized: &[Vec<TokenInfo>],
    paragraph_char_offsets: &[usize],
    bookmark_ordinals: &std::collections::HashMap<usize, (egui::Color32, String)>,
) -> Option<OcrOverlayPage> {
    let total = pdf_total_pages(content);
    let current = match &app.reader.pdf_page_override {
        Some((id, page)) if id == text_id => (*page).clamp(1, total),
        _ => page_of_position(content, app.reader.position_chars).clamp(1, total),
    };
    let doc = app.data.text(text_id)?;
    let page = doc.pdf_ocr_pages.get((current - 1) as usize)?;
    let source_words = page.source_words();
    if source_words.is_empty() {
        return None;
    }
    let segments: Vec<&str> = content.split('\u{C}').collect();
    let page_idx = (current - 1) as usize;
    let page_char_start: usize = segments
        .iter()
        .take(page_idx)
        .map(|seg| seg.chars().count() + 1)
        .sum();
    let segment = segments.get(page_idx).copied().unwrap_or("");
    let effective = if segment.trim().is_empty() {
        page.effective_text()
    } else {
        segment.to_string()
    };
    let targets = ocr_target_words(&effective, lang, &app.data.prefs.word_detection_algorithm);
    let target_texts: Vec<String> = targets.iter().map(|(word, _)| word.clone()).collect();
    let reconciled = crate::model::reconcile_ocr_words(&source_words, &target_texts);
    if reconciled.is_empty() {
        return None;
    }
    let legacy_bounds = uses_legacy_pdf_text_layer_bounds(doc, page);
    let profile = app.data.profiles.get(lang);
    let words = reconciled
        .iter()
        .enumerate()
        .map(|(i, word)| {
            let key = tokenizer::vocabulary_word_key(&word.text, lang);
            let entry = profile.and_then(|profile| profile.vocab.get(&key));
            let ordinal = targets.get(i).and_then(|(_, cs)| {
                let global_char = page_char_start + *cs;
                ordinal_for_char_offset(tokenized, paragraph_char_offsets, global_char)
            });
            let bookmark_color = ordinal.and_then(|ord| bookmark_ordinals.get(&ord).map(|(c, _)| *c));
            OcrOverlayWord {
                text: word.text.clone(),
                ordinal,
                x: word.x,
                y: word.y,
                width: word.width,
                height: word.height,
                status: entry.map(|entry| entry.status),
                repetition: entry.map(|entry| entry.repetition).unwrap_or(0),
                selected: app.selected_word_key.as_deref() == Some(key.as_str()),
                playback: app.data.prefs.tts_word_highlight
                    && app.reader.playback_ordinal.is_some()
                    && ordinal == app.reader.playback_ordinal,
                bookmark_color,
            }
        })
        .collect();
    Some(OcrOverlayPage {
        page_width: page.width,
        page_height: page.height,
        legacy_bounds,
        words,
    })
}

/// Map a clicked overlay word index (page-local, aligned with the
/// target words of the page segment) to the document word token at
/// that char offset and select it. Returns false when unmapped.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_overlay_word_click(
    app: &mut WordHunterApp,
    text_id: &str,
    title: &str,
    lang: &str,
    content: &str,
    page: u32,
    word_index: usize,
    paragraphs: &[&str],
    paragraph_char_offsets: &[usize],
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
) -> bool {
    let segments: Vec<&str> = content.split('\u{C}').collect();
    let index = (page.saturating_sub(1) as usize).min(segments.len().saturating_sub(1));
    let Some(segment) = segments.get(index) else {
        return false;
    };
    let page_char_start: usize = segments[..index]
        .iter()
        .map(|segment| segment.chars().count() + 1) // + form feed
        .sum();
    let targets = ocr_target_words(segment, lang, &app.data.prefs.word_detection_algorithm);
    let Some((_, char_start)) = targets.get(word_index) else {
        return false;
    };
    let global_char = page_char_start + *char_start;
    for (p_idx, tokens) in tokenized.iter().enumerate() {
        let para_start = paragraph_char_offsets[p_idx];
        for token in tokens {
            if token.kind != TokenKind::Word {
                continue;
            }
            if global_char >= para_start + token.char_start
                && global_char < para_start + token.char_end
            {
                if let Some(ordinal) = token.ordinal {
                    select_ordinal(
                        app,
                        text_id,
                        title,
                        lang,
                        paragraphs,
                        paragraph_char_offsets,
                        word_positions,
                        tokenized,
                        ordinal,
                    );
                    return true;
                }
            }
        }
    }
    false
}

/// Native PDF zoom bounds/step (allows zooming out to 25% per issue #300;
/// rounded to 0.05 steps to avoid float drift).
pub const PDF_ZOOM_MIN: f64 = 0.25;
pub const PDF_ZOOM_MAX: f64 = 3.0;
pub const PDF_ZOOM_STEP: f64 = 0.15;

pub(super) fn adjust_pdf_zoom(current: f64, delta: f64) -> f64 {
    (((current + delta) * 20.0).round() / 20.0).clamp(PDF_ZOOM_MIN, PDF_ZOOM_MAX)
}

/// Char range `[start, end)` of the 1-based PDF page segment in
/// `content` (segments split on form feeds, production joining).
pub(super) fn pdf_page_char_range(content: &str, page: u32) -> (usize, usize) {
    let mut start = 0usize;
    let mut current = 1u32;
    for (idx, ch) in content.chars().enumerate() {
        if ch == '\u{C}' {
            if current == page {
                return (start, idx);
            }
            current += 1;
            start = idx + 1;
        }
    }
    (start, content.chars().count())
}

pub(super) fn current_pdf_page(
    app: &WordHunterApp,
    text_id: &str,
    content: &str,
    total_pages: u32,
) -> u32 {
    let total = total_pages.max(1);
    match &app.reader.pdf_page_override {
        Some((id, p)) if id == text_id => (*p).clamp(1, total),
        _ => page_of_position(content, app.reader.position_chars).clamp(1, total),
    }
}

pub(super) fn switch_pdf_page(
    app: &mut WordHunterApp,
    text_id: &str,
    content: &str,
    total_pages: u32,
    target: u32,
) {
    let target = target.clamp(1, total_pages.max(1));
    let current = current_pdf_page(app, text_id, content, total_pages);
    if target == current {
        return;
    }
    let (seg_start, _) = pdf_page_char_range(content, target);
    app.reader.pdf_page_override = Some((text_id.to_string(), target));
    app.reader.position_chars = seg_start;
    app.data.update_text_position(text_id, seg_start);
    app.selected_word_key = None;
    app.reader.nav_ordinal = None;
    app.reader.review_revealed_for = None;
    app.reader.review_completed_for = None;
    app.reader.phrase_anchor = None;
    app.reader.transient_range = None;
    app.reader.pdf_selected_word_ctx = None;
    app.reader.pdf_quick_edit_target = None;
    app.reader.ocr_box_editor = None;
    app.reader.pending_scroll_offset = Some(0.0);
    app.reader.scroll_save_due =
        Some(Instant::now() + std::time::Duration::from_millis(600));
}

/// Compact dark translucent icon control matching Tauri `.pdf-ocr-toolbar`.
pub(super) fn paint_pdf_icon_btn(
    ui: &mut egui::Ui,
    icon: crate::svg_assets::UiIcon,
    hover: &str,
    enabled: bool,
    tokens: &crate::app::ThemeTokens,
) -> egui::Response {
    paint_pdf_icon_btn_active(ui, icon, hover, enabled, false, tokens)
}

pub(super) fn paint_pdf_icon_btn_active(
    ui: &mut egui::Ui,
    icon: crate::svg_assets::UiIcon,
    hover: &str,
    enabled: bool,
    active: bool,
    tokens: &crate::app::ThemeTokens,
) -> egui::Response {
    let base_fill = if active {
        tokens.accent.gamma_multiply(0.28)
    } else if tokens.glass {
        crate::app::glass_control_fill(tokens, false, false)
    } else {
        let [fr, fg, fb, _] = tokens.panel_strong.to_srgba_unmultiplied();
        egui::Color32::from_rgba_unmultiplied(fr, fg, fb, 240)
    };
    let hover_fill = if active {
        tokens.accent.gamma_multiply(0.38)
    } else if tokens.glass {
        crate::app::glass_control_fill(tokens, true, false)
    } else {
        crate::app::blend_color(base_fill, tokens.accent, 0.22)
    };
    let size = egui::vec2(34.0, 34.0);
    let (rect, resp) = ui.allocate_exact_size(
        size,
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    let hovered = enabled && resp.hovered();
    let fill = if !enabled {
        base_fill.gamma_multiply(0.55)
    } else if hovered {
        hover_fill
    } else {
        base_fill
    };
    let stroke = if active {
        egui::Stroke::new(1.4, tokens.accent)
    } else if tokens.glass {
        let s = crate::app::glass_control_stroke(tokens, hovered, false);
        egui::Stroke::new(s.width, s.color.gamma_multiply(if enabled { 1.0 } else { 0.55 }))
    } else {
        let stroke_c = if hovered {
            tokens.accent
        } else {
            tokens.line.gamma_multiply(if enabled { 1.0 } else { 0.55 })
        };
        egui::Stroke::new(1.0, stroke_c)
    };
    let icon_c = if !enabled {
        tokens.muted.gamma_multiply(0.55)
    } else if active {
        tokens.accent
    } else {
        tokens.ink
    };
    let cr = egui::CornerRadius::same(if tokens.glass { 8 } else { 7 });
    ui.painter().rect_filled(rect, cr, fill);
    ui.painter()
        .rect_stroke(rect, cr, stroke, egui::StrokeKind::Inside);
    crate::svg_assets::paint_icon_at(
        ui.ctx(),
        ui.painter(),
        rect.center(),
        15.5,
        icon,
        icon_c,
    );
    let resp = if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    };
    resp.on_hover_text(hover)
}

pub(super) fn measure_pager_metrics(
    ui: &egui::Ui,
    total_pages: u32,
    btn_w: f32,
    input_w: f32,
    label_size: f32,
    gap: f32,
) -> (String, egui::FontId, f32, f32) {
    let total_text = format!("/ {total_pages}");
    let label_font = egui::FontId::proportional(label_size);
    let total_text_w = ui
        .painter()
        .layout_no_wrap(total_text.clone(), label_font.clone(), egui::Color32::WHITE)
        .size()
        .x
        .ceil();
    let total_w = btn_w + gap + input_w + gap + total_text_w + gap + btn_w;
    (total_text, label_font, total_text_w, total_w)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_pager_controls(
    ui: &mut egui::Ui,
    current_page: u32,
    total_pages: u32,
    tokens: &crate::app::ThemeTokens,
    prev_tip: &str,
    next_tip: &str,
    page_input_focus_pending: &mut bool,
    row_h: f32,
    btn_w: f32,
    input_w: f32,
    icon_size: f32,
    label_size: f32,
    gap: f32,
    corner_radius: egui::CornerRadius,
) -> Option<u32> {
    if total_pages <= 1 {
        return None;
    }
    let mut goto_page: Option<u32> = None;
    let mut page_num = current_page as i64;
    let (total_text, label_font, total_text_w, total_w) =
        measure_pager_metrics(ui, total_pages, btn_w, input_w, label_size, gap);
    ui.allocate_ui_with_layout(
        egui::vec2(total_w, row_h),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(gap, 0.0);
            ui.spacing_mut().button_padding = egui::vec2(4.0, 0.0);
            ui.spacing_mut().interact_size.y = row_h;
            ui.visuals_mut().widgets.inactive.corner_radius = corner_radius;
            ui.visuals_mut().widgets.hovered.corner_radius = corner_radius;
            ui.visuals_mut().widgets.active.corner_radius = corner_radius;

            let prev_enabled = current_page > 1;
            let prev_btn = ui
                .add_enabled(
                    prev_enabled,
                    egui::Button::new("")
                        .min_size(egui::vec2(btn_w, row_h))
                        .corner_radius(corner_radius)
                        .fill(crate::app::glass_control_fill(tokens, false, false))
                        .stroke(crate::app::glass_control_stroke(tokens, false, false)),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(prev_tip);
            crate::svg_assets::paint_icon_at(
                ui.ctx(),
                ui.painter(),
                prev_btn.rect.center(),
                icon_size,
                crate::svg_assets::UiIcon::ChevronLeft,
                if prev_enabled {
                    tokens.ink
                } else {
                    tokens.muted.gamma_multiply(0.45)
                },
            );
            if prev_btn.clicked() {
                goto_page = Some(current_page.saturating_sub(1).max(1));
            }

            let focus_pending = std::mem::take(page_input_focus_pending);
            let drag_resp = ui.add_sized(
                egui::vec2(input_w, row_h),
                egui::DragValue::new(&mut page_num)
                    .range(1..=total_pages as i64)
                    .speed(0.0),
            );
            if focus_pending {
                drag_resp.request_focus();
            }
            if drag_resp.changed() {
                goto_page = Some((page_num.clamp(1, total_pages as i64)) as u32);
            }

            let (lbl_rect, _) =
                ui.allocate_exact_size(egui::vec2(total_text_w, row_h), egui::Sense::hover());
            ui.painter().text(
                lbl_rect.center(),
                egui::Align2::CENTER_CENTER,
                total_text,
                label_font,
                tokens.muted,
            );

            let next_enabled = current_page < total_pages;
            let next_btn = ui
                .add_enabled(
                    next_enabled,
                    egui::Button::new("")
                        .min_size(egui::vec2(btn_w, row_h))
                        .corner_radius(corner_radius)
                        .fill(crate::app::glass_control_fill(tokens, false, false))
                        .stroke(crate::app::glass_control_stroke(tokens, false, false)),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(next_tip);
            crate::svg_assets::paint_icon_at(
                ui.ctx(),
                ui.painter(),
                next_btn.rect.center(),
                icon_size,
                crate::svg_assets::UiIcon::ChevronRight,
                if next_enabled {
                    tokens.ink
                } else {
                    tokens.muted.gamma_multiply(0.45)
                },
            );
            if next_btn.clicked() {
                goto_page = Some((current_page + 1).min(total_pages));
            }
        },
    );
    goto_page
}


/// Shared centered PDF page pagination footer (`‹ [1] / 260 ›`) used by both
/// PDF OCR overlay mode and PDF text-only mode.
pub(super) fn show_pdf_pagination_footer(
    ui: &mut egui::Ui,
    current_page: u32,
    total_pages: u32,
    tokens: &crate::app::ThemeTokens,
    prev_tip: &str,
    next_tip: &str,
    page_input_focus_pending: &mut bool,
) -> Option<u32> {
    if total_pages <= 1 {
        return None;
    }
    let row_h = 28.0;
    let btn_w = 32.0;
    let input_w = if total_pages >= 1000 { 54.0 } else { 46.0 };
    let icon_size = 13.5;
    let label_size = 12.5;
    let gap = 6.0;
    let radius = egui::CornerRadius::same(if tokens.glass { 8 } else { 7 });
    let (_, _, _, ctrl_w) =
        measure_pager_metrics(ui, total_pages, btn_w, input_w, label_size, gap);
    let mut goto_page: Option<u32> = None;
    ui.add_space(4.0);
    ui.separator();
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let pad = ((ui.available_width() - ctrl_w) * 0.5).max(0.0);
        if pad > 0.0 {
            ui.add_space(pad);
        }
        goto_page = render_pager_controls(
            ui,
            current_page,
            total_pages,
            tokens,
            prev_tip,
            next_tip,
            page_input_focus_pending,
            row_h,
            btn_w,
            input_w,
            icon_size,
            label_size,
            gap,
            radius,
        );
    });
    goto_page
}


/// Ultra-compact right-aligned pager (`‹ [6] / 260 ›`) placed inside the
/// existing `Text [Ctrl+B]` top row so it adds 0 px of vertical height.
pub(super) fn show_compact_top_pager(
    ui: &mut egui::Ui,
    current_page: u32,
    total_pages: u32,
    tokens: &crate::app::ThemeTokens,
    prev_tip: &str,
    next_tip: &str,
    page_input_focus_pending: &mut bool,
) -> Option<u32> {
    if total_pages <= 1 {
        return None;
    }
    let row_h = 24.0;
    let btn_w = 24.0;
    let input_w = if total_pages >= 1000 { 48.0 } else { 40.0 };
    let icon_size = 12.0;
    let label_size = 12.0;
    let gap = 5.0;
    let radius = egui::CornerRadius::same(if tokens.glass { 6 } else { 5 });
    let mut goto_page: Option<u32> = None;
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        goto_page = render_pager_controls(
            ui,
            current_page,
            total_pages,
            tokens,
            prev_tip,
            next_tip,
            page_input_focus_pending,
            row_h,
            btn_w,
            input_w,
            icon_size,
            label_size,
            gap,
            radius,
        );
    });
    goto_page
}

pub(super) enum PdfToolbarAction {
    CorrectPage,
    CorrectSentence,
    ToggleBoxEditor,
    RegenerateOcr,
    SwitchToText,
    ZoomOut,
    ZoomReset,
    ZoomIn,
}

pub(super) enum OcrBoxBarAction {
    Save,
    Cancel,
    Discard,
}

pub(super) struct OcrEditorLabels {
    pub(super) select_tool: String,
    pub(super) pan_tool: String,
    pub(super) move_all: String,
    pub(super) add_box: String,
    pub(super) undo: String,
    pub(super) redo: String,
    pub(super) cancel: String,
    pub(super) save: String,
    pub(super) merge_prev: String,
    pub(super) merge_next: String,
    pub(super) split_word: String,
    pub(super) delete_box: String,
    pub(super) hint: String,
    pub(super) unsaved: String,
    pub(super) discard: String,
    pub(super) keep_editing: String,
}

pub(super) fn ocr_tr(app: &WordHunterApp, key: &str, fallback: &str) -> String {
    let val = app.t(key);
    if val == key {
        fallback.to_string()
    } else {
        val
    }
}

pub(super) fn ocr_box_word_input_id() -> egui::Id {
    egui::Id::unique("pdf-box-editor-word-input")
}

pub(super) fn pdf_quick_word_edit_id() -> egui::Id {
    egui::Id::unique("pdf-quick-word-edit")
}

pub(super) fn commit_ocr_box_editor_word_draft(ed: &mut OcrBoxEditorState, lang: &str, algo: &str) -> bool {
    let Some(idx) = ed.selected else {
        return false;
    };
    if ed.word_draft_for != Some(idx) || idx >= ed.boxes.len() {
        ed.sync_word_draft();
        return false;
    }
    let draft = ed.word_draft.clone();
    let cur = ed.boxes[idx].text.clone();
    if draft.trim() == cur.trim() {
        return false;
    }
    ed.push_undo();
    let new_sel = ocr_apply_edit_word(&mut ed.boxes, &mut ed.segment, idx, &draft, lang, algo);
    ed.selected = new_sel;
    ed.word_draft_for = None;
    ed.sync_word_draft();
    ed.dirty = true;
    true
}

pub(super) fn ocr_handle_pos(rect: egui::Rect, handle: OcrResizeHandle) -> egui::Pos2 {
    match handle {
        OcrResizeHandle::Nw => rect.left_top(),
        OcrResizeHandle::N => egui::pos2(rect.center().x, rect.top()),
        OcrResizeHandle::Ne => rect.right_top(),
        OcrResizeHandle::E => egui::pos2(rect.right(), rect.center().y),
        OcrResizeHandle::Se => rect.right_bottom(),
        OcrResizeHandle::S => egui::pos2(rect.center().x, rect.bottom()),
        OcrResizeHandle::Sw => rect.left_bottom(),
        OcrResizeHandle::W => egui::pos2(rect.left(), rect.center().y),
    }
}

pub(super) fn ocr_handle_cursor(handle: OcrResizeHandle) -> egui::CursorIcon {
    match handle {
        OcrResizeHandle::Nw | OcrResizeHandle::Se => egui::CursorIcon::ResizeNwSe,
        OcrResizeHandle::Ne | OcrResizeHandle::Sw => egui::CursorIcon::ResizeNeSw,
        OcrResizeHandle::E | OcrResizeHandle::W => egui::CursorIcon::ResizeHorizontal,
        OcrResizeHandle::N | OcrResizeHandle::S => egui::CursorIcon::ResizeVertical,
    }
}

pub(super) fn ocr_hit_handle(rect: egui::Rect, pos: egui::Pos2, touch_mode: bool) -> Option<OcrResizeHandle> {
    let show_edges = rect.width() >= 28.0 && rect.height() >= 22.0;
    let corner_r = if touch_mode { 18.0 } else { 8.5 };
    let edge_r = if touch_mode { 16.0 } else { 7.5 };
    let corners = [
        OcrResizeHandle::Nw,
        OcrResizeHandle::Ne,
        OcrResizeHandle::Se,
        OcrResizeHandle::Sw,
    ];
    let edges = [
        OcrResizeHandle::N,
        OcrResizeHandle::E,
        OcrResizeHandle::S,
        OcrResizeHandle::W,
    ];
    let mut best_corner: Option<(OcrResizeHandle, f32)> = None;
    for h in corners {
        let d = ocr_handle_pos(rect, h).distance(pos);
        if d <= corner_r && best_corner.is_none_or(|(_, bd)| d < bd) {
            best_corner = Some((h, d));
        }
    }
    if let Some((h, _)) = best_corner {
        return Some(h);
    }
    if show_edges {
        let mut best_edge: Option<(OcrResizeHandle, f32)> = None;
        for h in edges {
            let d = ocr_handle_pos(rect, h).distance(pos);
            if d <= edge_r && best_edge.is_none_or(|(_, bd)| d < bd) {
                best_edge = Some((h, d));
            }
        }
        if let Some((h, _)) = best_edge {
            return Some(h);
        }
    }
    None
}

pub(super) fn ocr_hit_box_index(scaled: &[egui::Rect], pos: egui::Pos2) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    for (i, r) in scaled.iter().enumerate() {
        if r.contains(pos) {
            let area = r.width().max(1.0) * r.height().max(1.0);
            if best.is_none_or(|(_, ba)| area <= ba) {
                best = Some((i, area));
            }
        }
    }
    best.map(|(i, _)| i)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn ocr_pill_button(
    ui: &mut egui::Ui,
    icon: crate::svg_assets::UiIcon,
    label: &str,
    active: bool,
    enabled: bool,
    danger: bool,
    touch_mode: bool,
    tokens: &crate::app::ThemeTokens,
) -> egui::Response {
    let fill = if !enabled {
        tokens.panel.gamma_multiply(0.5)
    } else if active {
        tokens.accent.gamma_multiply(0.26)
    } else if danger {
        tokens.red.gamma_multiply(0.14)
    } else if tokens.glass {
        crate::app::glass_control_fill(tokens, false, false)
    } else {
        tokens.panel_strong
    };
    let stroke = if active {
        egui::Stroke::new(1.2, tokens.accent)
    } else if danger && enabled {
        egui::Stroke::new(1.0, tokens.red.gamma_multiply(0.55))
    } else if tokens.glass {
        crate::app::glass_control_stroke(tokens, false, false)
    } else {
        egui::Stroke::new(1.0, tokens.line)
    };
    let fg = if !enabled {
        tokens.muted.gamma_multiply(0.55)
    } else if active {
        tokens.accent
    } else if danger {
        tokens.red
    } else {
        tokens.ink
    };
    let mut text_w = 0.0_f32;
    let galley = if !label.is_empty() {
        let g = ui.painter().layout_no_wrap(
            label.to_string(),
            egui::FontId::proportional(if touch_mode { 12.5 } else { 11.5 }),
            fg,
        );
        text_w = g.size().x + 6.0;
        Some(g)
    } else {
        None
    };
    let w = if touch_mode {
        (28.0 + text_w).max(34.0)
    } else {
        (24.0 + text_w).max(28.0)
    };
    let h = if touch_mode { 34.0 } else { 26.0 };
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(w, h),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    let hovered = enabled && resp.hovered();
    let final_fill = if hovered {
        if danger {
            tokens.red.gamma_multiply(0.26)
        } else {
            crate::app::blend_color(fill, tokens.accent, 0.22)
        }
    } else {
        fill
    };
    let cr = egui::CornerRadius::same(6);
    ui.painter().rect_filled(rect, cr, final_fill);
    ui.painter()
        .rect_stroke(rect, cr, stroke, egui::StrokeKind::Inside);
    let icon_cx = if galley.is_some() {
        rect.left() + if touch_mode { 14.0 } else { 12.0 }
    } else {
        rect.center().x
    };
    crate::svg_assets::paint_icon_at(
        ui.ctx(),
        ui.painter(),
        egui::pos2(icon_cx, rect.center().y),
        if touch_mode { 15.0 } else { 13.0 },
        icon,
        fg,
    );
    if let Some(g) = galley {
        ui.painter().galley(
            egui::pos2(
                rect.left() + if touch_mode { 24.0 } else { 21.0 },
                rect.center().y - g.size().y * 0.5,
            ),
            g,
            fg,
        );
    }
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

pub(super) fn show_ocr_box_edit_bar(
    ui: &mut egui::Ui,
    ed: &mut OcrBoxEditorState,
    lang: &str,
    algo: &str,
    touch_mode: bool,
    tokens: &crate::app::ThemeTokens,
    labels: &OcrEditorLabels,
) -> Option<OcrBoxBarAction> {
    ed.sync_word_draft();
    let mut action: Option<OcrBoxBarAction> = None;
    let btn_h = if touch_mode { 34.0 } else { 26.0 };
    let frame_fill = if tokens.glass {
        let [r, g, b, _] = tokens.sidebar_bg.to_srgba_unmultiplied();
        egui::Color32::from_rgba_unmultiplied(r, g, b, 212)
    } else {
        tokens.panel
    };
    let border = egui::Stroke::new(1.0, tokens.accent.gamma_multiply(0.55));
    egui::Frame::new()
        .fill(frame_fill)
        .stroke(border)
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(8, 6))
        .outer_margin(egui::Margin::symmetric(4, 2))
        .show(ui, |ui| {
            ui.set_width((ui.available_width()).max(180.0));
            // Row 1: Tools + Undo/Redo + Cancel/Save
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(5.0, 4.0);
                if ocr_pill_button(
                    ui,
                    crate::svg_assets::UiIcon::LayoutEdit,
                    &labels.select_tool,
                    ed.tool == OcrEditTool::Select,
                    true,
                    false,
                    touch_mode,
                    tokens,
                )
                .on_hover_text(&labels.select_tool)
                .clicked()
                {
                    ed.tool = OcrEditTool::Select;
                }
                if ocr_pill_button(
                    ui,
                    crate::svg_assets::UiIcon::Move,
                    &labels.pan_tool,
                    ed.tool == OcrEditTool::Pan,
                    true,
                    false,
                    touch_mode,
                    tokens,
                )
                .on_hover_text(&labels.pan_tool)
                .clicked()
                {
                    ed.tool = if ed.tool == OcrEditTool::Pan {
                        OcrEditTool::Select
                    } else {
                        OcrEditTool::Pan
                    };
                }
                if ocr_pill_button(
                    ui,
                    crate::svg_assets::UiIcon::Move,
                    &labels.move_all,
                    ed.tool == OcrEditTool::MoveAll,
                    true,
                    false,
                    touch_mode,
                    tokens,
                )
                .on_hover_text(&labels.move_all)
                .clicked()
                {
                    ed.tool = if ed.tool == OcrEditTool::MoveAll {
                        OcrEditTool::Select
                    } else {
                        OcrEditTool::MoveAll
                    };
                }
                if ocr_pill_button(
                    ui,
                    crate::svg_assets::UiIcon::Plus,
                    &labels.add_box,
                    ed.tool == OcrEditTool::AddBox,
                    true,
                    false,
                    touch_mode,
                    tokens,
                )
                .on_hover_text(&labels.add_box)
                .clicked()
                {
                    ed.tool = if ed.tool == OcrEditTool::AddBox {
                        OcrEditTool::Select
                    } else {
                        OcrEditTool::AddBox
                    };
                }
                ui.separator();
                if ocr_pill_button(
                    ui,
                    crate::svg_assets::UiIcon::Undo,
                    "",
                    false,
                    !ed.undo_stack.is_empty(),
                    false,
                    touch_mode,
                    tokens,
                )
                .on_hover_text(format!("{} (Ctrl+Z)", labels.undo))
                .clicked()
                {
                    ed.undo();
                }
                if ocr_pill_button(
                    ui,
                    crate::svg_assets::UiIcon::Redo,
                    "",
                    false,
                    !ed.redo_stack.is_empty(),
                    false,
                    touch_mode,
                    tokens,
                )
                .on_hover_text(format!("{} (Ctrl+Y)", labels.redo))
                .clicked()
                {
                    ed.redo();
                }
                ui.add_space(6.0);
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(&labels.cancel)
                                .size(if touch_mode { 12.5 } else { 11.5 })
                                .color(tokens.ink),
                        )
                        .min_size(egui::vec2(56.0, btn_h))
                        .corner_radius(egui::CornerRadius::same(6))
                        .fill(if tokens.glass {
                            crate::app::glass_control_fill(tokens, false, false)
                        } else {
                            tokens.panel_strong
                        })
                        .stroke(egui::Stroke::new(1.0, tokens.line)),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    if ed.dirty {
                        ed.confirm_discard = true;
                    } else {
                        action = Some(OcrBoxBarAction::Cancel);
                    }
                }
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(&labels.save)
                                .size(if touch_mode { 12.5 } else { 11.5 })
                                .strong()
                                .color(tokens.accent_ink),
                        )
                        .min_size(egui::vec2(60.0, btn_h))
                        .corner_radius(egui::CornerRadius::same(6))
                        .fill(tokens.accent),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(format!("{} (Ctrl+S)", labels.save))
                    .clicked()
                {
                    commit_ocr_box_editor_word_draft(ed, lang, algo);
                    action = Some(OcrBoxBarAction::Save);
                }
            });
            ui.add_space(4.0);
            // Row 2: Unsaved confirm OR Selected tile inspector OR hint
            if ed.confirm_discard {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                    ui.label(
                        egui::RichText::new(&labels.unsaved)
                            .size(11.5)
                            .strong()
                            .color(tokens.amber),
                    );
                    if ui
                        .small_button(egui::RichText::new(&labels.save).color(tokens.accent))
                        .clicked()
                    {
                        commit_ocr_box_editor_word_draft(ed, lang, algo);
                        action = Some(OcrBoxBarAction::Save);
                    }
                    if ui
                        .small_button(egui::RichText::new(&labels.discard).color(tokens.red))
                        .clicked()
                    {
                        action = Some(OcrBoxBarAction::Discard);
                    }
                    if ui.small_button(&labels.keep_editing).clicked() {
                        ed.confirm_discard = false;
                    }
                });
            } else if let Some(sel) = ed.selected.filter(|&i| i < ed.boxes.len()) {
                let total = ed.boxes.len();
                let can_merge_prev = sel > 0;
                let can_merge_next = sel + 1 < total;
                let can_split = ed.boxes[sel].text.trim().chars().count() >= 2;
                let mut do_merge_prev = false;
                let mut do_merge_next = false;
                let mut do_split = false;
                let mut do_delete = false;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(5.0, 4.0);
                    ui.label(
                        egui::RichText::new(format!("#{}/{total}", sel + 1))
                            .size(11.0)
                            .strong()
                            .color(tokens.accent),
                    );
                    let edit_resp = ui.add(
                        egui::TextEdit::singleline(&mut ed.word_draft)
                            .id(ocr_box_word_input_id())
                            .desired_width(140.0)
                            .font(egui::FontId::proportional(12.0)),
                    );
                    if ed.focus_word_input {
                        ed.focus_word_input = false;
                        edit_resp.request_focus();
                    }
                    let enter_commit =
                        edit_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if enter_commit || edit_resp.lost_focus() {
                        commit_ocr_box_editor_word_draft(ed, lang, algo);
                    }
                    if ocr_pill_button(
                        ui,
                        crate::svg_assets::UiIcon::MergeLeft,
                        &labels.merge_prev,
                        false,
                        can_merge_prev,
                        false,
                        touch_mode,
                        tokens,
                    )
                    .on_hover_text(&labels.merge_prev)
                    .clicked()
                    {
                        do_merge_prev = true;
                    }
                    if ocr_pill_button(
                        ui,
                        crate::svg_assets::UiIcon::MergeRight,
                        &labels.merge_next,
                        false,
                        can_merge_next,
                        false,
                        touch_mode,
                        tokens,
                    )
                    .on_hover_text(&labels.merge_next)
                    .clicked()
                    {
                        do_merge_next = true;
                    }
                    if ocr_pill_button(
                        ui,
                        crate::svg_assets::UiIcon::Split,
                        &labels.split_word,
                        false,
                        can_split,
                        false,
                        touch_mode,
                        tokens,
                    )
                    .on_hover_text(&labels.split_word)
                    .clicked()
                    {
                        do_split = true;
                    }
                    if ocr_pill_button(
                        ui,
                        crate::svg_assets::UiIcon::Trash,
                        "",
                        false,
                        true,
                        true,
                        touch_mode,
                        tokens,
                    )
                    .on_hover_text(format!("{} (Del)", labels.delete_box))
                    .clicked()
                    {
                        do_delete = true;
                    }
                });
                if do_merge_prev {
                    commit_ocr_box_editor_word_draft(ed, lang, algo);
                    if let Some(cur) = ed.selected.filter(|&i| i > 0) {
                        ed.push_undo();
                        ed.selected = ocr_apply_merge_pair(
                            &mut ed.boxes,
                            &mut ed.segment,
                            cur - 1,
                            lang,
                            algo,
                        );
                        ed.word_draft_for = None;
                        ed.sync_word_draft();
                        ed.dirty = true;
                    }
                } else if do_merge_next {
                    commit_ocr_box_editor_word_draft(ed, lang, algo);
                    if let Some(cur) = ed.selected.filter(|&i| i + 1 < ed.boxes.len()) {
                        ed.push_undo();
                        ed.selected = ocr_apply_merge_pair(
                            &mut ed.boxes,
                            &mut ed.segment,
                            cur,
                            lang,
                            algo,
                        );
                        ed.word_draft_for = None;
                        ed.sync_word_draft();
                        ed.dirty = true;
                    }
                } else if do_split {
                    commit_ocr_box_editor_word_draft(ed, lang, algo);
                    if let Some(cur) = ed.selected {
                        let snap = ed.snapshot();
                        if let Some(next_sel) = ocr_apply_split_box(
                            &mut ed.boxes,
                            &mut ed.segment,
                            cur,
                            lang,
                            algo,
                        ) {
                            ed.undo_stack.push(snap);
                            if ed.undo_stack.len() > 64 {
                                ed.undo_stack.remove(0);
                            }
                            ed.redo_stack.clear();
                            ed.selected = Some(next_sel);
                            ed.word_draft_for = None;
                            ed.sync_word_draft();
                            ed.dirty = true;
                        }
                    }
                } else if do_delete {
                    if let Some(cur) = ed.selected {
                        ed.push_undo();
                        ed.selected =
                            ocr_apply_delete_box(&mut ed.boxes, &mut ed.segment, cur, lang, algo);
                        ed.word_draft_for = None;
                        ed.sync_word_draft();
                        ed.dirty = true;
                    }
                }
            } else {
                ui.label(
                    egui::RichText::new(&labels.hint)
                        .size(11.0)
                        .color(tokens.muted),
                );
            }
        });
    action
}

pub(super) fn paint_ocr_box_tag(
    painter: &egui::Painter,
    anchor: egui::Rect,
    label: &str,
    clip: egui::Rect,
    accent: egui::Color32,
) {
    if label.trim().is_empty() {
        return;
    }
    let galley = painter.layout_no_wrap(
        label.to_string(),
        egui::FontId::proportional(10.5),
        egui::Color32::WHITE,
    );
    let pad = egui::vec2(5.0, 2.0);
    let size = galley.size() + pad * 2.0;
    let mut x = anchor.left().clamp(clip.left() + 2.0, (clip.right() - size.x - 2.0).max(clip.left() + 2.0));
    let mut y = anchor.top() - size.y - 3.0;
    if y < clip.top() + 2.0 {
        y = (anchor.bottom() + 3.0).min(clip.bottom() - size.y - 2.0);
    }
    if x < clip.left() + 2.0 {
        x = clip.left() + 2.0;
    }
    let pill = egui::Rect::from_min_size(egui::pos2(x, y), size);
    painter.rect_filled(
        pill,
        egui::CornerRadius::same(4),
        egui::Color32::from_rgba_unmultiplied(18, 22, 34, 228),
    );
    painter.rect_stroke(
        pill,
        egui::CornerRadius::same(4),
        egui::Stroke::new(0.8, accent.gamma_multiply(0.75)),
        egui::StrokeKind::Inside,
    );
    painter.galley(pill.min + pad, galley, egui::Color32::WHITE);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_ocr_box_canvas(
    ui: &mut egui::Ui,
    image_response: &egui::Response,
    ed: &mut OcrBoxEditorState,
    tex_size: egui::Vec2,
    lang: &str,
    algo: &str,
    touch_mode: bool,
    tokens: &crate::app::ThemeTokens,
) {
    let rect = image_response.rect;
    if rect.width() <= 1.0 || rect.height() <= 1.0 {
        return;
    }
    let page_w_src = if ed.page_width > 0.0 {
        ed.page_width
    } else {
        f64::from(tex_size.x.max(1.0))
    };
    let page_h_src = if ed.page_height > 0.0 {
        ed.page_height
    } else {
        f64::from(tex_size.y.max(1.0))
    };
    let to_screen = |x: f64, y: f64, w: f64, h: f64| -> egui::Rect {
        egui::Rect::from_min_max(
            rect.min
                + egui::vec2(
                    (x / page_w_src) as f32 * rect.width(),
                    (y / page_h_src) as f32 * rect.height(),
                ),
            rect.min
                + egui::vec2(
                    ((x + w) / page_w_src) as f32 * rect.width(),
                    ((y + h) / page_h_src) as f32 * rect.height(),
                ),
        )
    };
    let to_page = |pos: egui::Pos2| -> egui::Pos2 {
        egui::pos2(
            ((pos.x - rect.min.x) / rect.width() * page_w_src as f32).clamp(0.0, page_w_src as f32),
            ((pos.y - rect.min.y) / rect.height() * page_h_src as f32)
                .clamp(0.0, page_h_src as f32),
        )
    };

    let mut scaled: Vec<egui::Rect> = ed
        .boxes
        .iter()
        .map(|b| to_screen(b.x, b.y, b.width, b.height))
        .collect();

    let (hover_pos, shift_held, primary_down, press_origin) = ui.input(|i| {
        (
            i.pointer.hover_pos(),
            i.modifiers.shift,
            i.pointer.primary_down(),
            i.pointer.press_origin(),
        )
    });

    if ed.tool == OcrEditTool::Pan {
        ed.drag = None;
        if image_response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
    } else {
    // Cursor feedback
    if ed.drag.is_some() {
        let icon = match ed.drag.as_ref() {
            Some(OcrDragOp::ResizeBox { handle, .. }) => ocr_handle_cursor(*handle),
            Some(OcrDragOp::DrawNew { .. }) => egui::CursorIcon::Crosshair,
            _ => egui::CursorIcon::Grabbing,
        };
        ui.ctx().set_cursor_icon(icon);
    } else if image_response.hovered() {
        if let Some(pos) = hover_pos {
            let handle_cursor = ed
                .selected
                .and_then(|s| scaled.get(s))
                .and_then(|sr| ocr_hit_handle(*sr, pos, touch_mode))
                .map(ocr_handle_cursor);
            if let Some(hc) = handle_cursor {
                ui.ctx().set_cursor_icon(hc);
            } else if ed.tool == OcrEditTool::AddBox {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
            } else if ed.tool == OcrEditTool::MoveAll
                || shift_held
                || ocr_hit_box_index(&scaled, pos).is_some()
            {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }
        }
    }

    // Start drag
    if image_response.drag_started_by(egui::PointerButton::Primary) {
        if let Some(origin) = press_origin.or_else(|| ui.input(|i| i.pointer.interact_pos())) {
            let start_page = to_page(origin);
            let sel_handle = ed
                .selected
                .and_then(|s| scaled.get(s).map(|sr| (s, *sr)))
                .and_then(|(s, sr)| ocr_hit_handle(sr, origin, touch_mode).map(|h| (s, h)));
            if let Some((index, handle)) = sel_handle {
                let b = &ed.boxes[index];
                ed.drag = Some(OcrDragOp::ResizeBox {
                    index,
                    handle,
                    start_page_pos: start_page,
                    orig_rect: (b.x, b.y, b.width, b.height),
                    pushed_undo: false,
                });
            } else if ed.tool == OcrEditTool::MoveAll || shift_held {
                let orig_positions = ed.boxes.iter().map(|b| (b.x, b.y)).collect();
                ed.drag = Some(OcrDragOp::MoveAll {
                    start_page_pos: start_page,
                    orig_positions,
                    last_delta: (0.0, 0.0),
                    pushed_undo: false,
                });
            } else if ed.tool == OcrEditTool::AddBox {
                ed.drag = Some(OcrDragOp::DrawNew {
                    start_page_pos: start_page,
                    current_page_pos: start_page,
                });
            } else if let Some(hit) = ocr_hit_box_index(&scaled, origin) {
                if ed.selected != Some(hit) {
                    commit_ocr_box_editor_word_draft(ed, lang, algo);
                    ed.selected = Some(hit);
                    ed.word_draft_for = None;
                    ed.sync_word_draft();
                }
                let b = &ed.boxes[hit];
                ed.drag = Some(OcrDragOp::MoveBox {
                    index: hit,
                    start_page_pos: start_page,
                    orig_x: b.x,
                    orig_y: b.y,
                    pushed_undo: false,
                });
            } else {
                commit_ocr_box_editor_word_draft(ed, lang, algo);
                ed.selected = None;
                ed.word_draft_for = None;
                ed.sync_word_draft();
            }
        }
    }

    // Active drag update
    if image_response.dragged_by(egui::PointerButton::Primary) {
        if let (Some(cur_screen), Some(mut op)) =
            (ui.input(|i| i.pointer.interact_pos()), ed.drag.take())
        {
            let cur_page = to_page(cur_screen);
            match &mut op {
                OcrDragOp::MoveBox {
                    index,
                    start_page_pos,
                    orig_x,
                    orig_y,
                    pushed_undo,
                } => {
                    let dx = f64::from(cur_page.x - start_page_pos.x);
                    let dy = f64::from(cur_page.y - start_page_pos.y);
                    if (dx.abs() > 0.5 || dy.abs() > 0.5) && *index < ed.boxes.len() {
                        if !*pushed_undo {
                            ed.push_undo();
                            *pushed_undo = true;
                        }
                        let b = &mut ed.boxes[*index];
                        b.x = (*orig_x + dx).clamp(0.0, (page_w_src - b.width).max(0.0));
                        b.y = (*orig_y + dy).clamp(0.0, (page_h_src - b.height).max(0.0));
                        ed.dirty = true;
                    }
                }
                OcrDragOp::ResizeBox {
                    index,
                    handle,
                    start_page_pos,
                    orig_rect,
                    pushed_undo,
                } => {
                    let dx = f64::from(cur_page.x - start_page_pos.x);
                    let dy = f64::from(cur_page.y - start_page_pos.y);
                    if (dx.abs() > 0.5 || dy.abs() > 0.5) && *index < ed.boxes.len() {
                        if !*pushed_undo {
                            ed.push_undo();
                            *pushed_undo = true;
                        }
                        let min_sz = 8.0_f64;
                        let (ox, oy, ow, oh) = *orig_rect;
                        let mut left = ox;
                        let mut top = oy;
                        let mut right = ox + ow;
                        let mut bottom = oy + oh;
                        if matches!(
                            handle,
                            OcrResizeHandle::Nw | OcrResizeHandle::W | OcrResizeHandle::Sw
                        ) {
                            left = (ox + dx).clamp(0.0, right - min_sz);
                        }
                        if matches!(
                            handle,
                            OcrResizeHandle::Ne | OcrResizeHandle::E | OcrResizeHandle::Se
                        ) {
                            right = (ox + ow + dx).clamp(left + min_sz, page_w_src);
                        }
                        if matches!(
                            handle,
                            OcrResizeHandle::Nw | OcrResizeHandle::N | OcrResizeHandle::Ne
                        ) {
                            top = (oy + dy).clamp(0.0, bottom - min_sz);
                        }
                        if matches!(
                            handle,
                            OcrResizeHandle::Sw | OcrResizeHandle::S | OcrResizeHandle::Se
                        ) {
                            bottom = (oy + oh + dy).clamp(top + min_sz, page_h_src);
                        }
                        let b = &mut ed.boxes[*index];
                        b.x = left;
                        b.y = top;
                        b.width = (right - left).max(min_sz);
                        b.height = (bottom - top).max(min_sz);
                        ed.dirty = true;
                    }
                }
                OcrDragOp::MoveAll {
                    start_page_pos,
                    orig_positions,
                    last_delta,
                    pushed_undo,
                } => {
                    let raw_dx = f64::from(cur_page.x - start_page_pos.x);
                    let raw_dy = f64::from(cur_page.y - start_page_pos.y);
                    if (raw_dx.abs() > 0.5 || raw_dy.abs() > 0.5)
                        && orig_positions.len() == ed.boxes.len()
                        && !orig_positions.is_empty()
                    {
                        if !*pushed_undo {
                            ed.push_undo();
                            *pushed_undo = true;
                        }
                        let mut min_dx = f64::NEG_INFINITY;
                        let mut max_dx = f64::INFINITY;
                        let mut min_dy = f64::NEG_INFINITY;
                        let mut max_dy = f64::INFINITY;
                        for (b, &(ox, oy)) in ed.boxes.iter().zip(orig_positions.iter()) {
                            min_dx = min_dx.max(-ox);
                            max_dx = max_dx.min((page_w_src - b.width) - ox);
                            min_dy = min_dy.max(-oy);
                            max_dy = max_dy.min((page_h_src - b.height) - oy);
                        }
                        let dx = raw_dx.clamp(min_dx, max_dx.max(min_dx));
                        let dy = raw_dy.clamp(min_dy, max_dy.max(min_dy));
                        for (b, &(ox, oy)) in ed.boxes.iter_mut().zip(orig_positions.iter()) {
                            b.x = ox + dx;
                            b.y = oy + dy;
                        }
                        *last_delta = (dx, dy);
                        ed.dirty = true;
                    }
                }
                OcrDragOp::DrawNew {
                    current_page_pos, ..
                } => {
                    *current_page_pos = cur_page;
                }
            }
            ed.drag = Some(op);
        }
        scaled = ed
            .boxes
            .iter()
            .map(|b| to_screen(b.x, b.y, b.width, b.height))
            .collect();
    }

    // Finish drag (or safety cleanup when primary mouse is no longer down)
    if image_response.drag_stopped() || (ed.drag.is_some() && !primary_down) {
        if let Some(OcrDragOp::DrawNew {
            start_page_pos,
            current_page_pos,
        }) = ed.drag.take()
        {
            let x = f64::from(start_page_pos.x.min(current_page_pos.x));
            let y = f64::from(start_page_pos.y.min(current_page_pos.y));
            let w = f64::from((current_page_pos.x - start_page_pos.x).abs());
            let h = f64::from((current_page_pos.y - start_page_pos.y).abs());
            if w >= 6.0 && h >= 6.0 {
                ed.push_undo();
                let new_box = crate::model::OcrWordBox {
                    text: "word".to_string(),
                    x,
                    y,
                    width: w,
                    height: h,
                    confidence: None,
                };
                let idx = ocr_apply_add_box(&mut ed.boxes, &mut ed.segment, new_box, lang, algo);
                ed.selected = Some(idx);
                ed.tool = OcrEditTool::Select;
                ed.word_draft_for = None;
                ed.sync_word_draft();
                ed.focus_word_input = true;
                ed.dirty = true;
            }
        }
        ed.drag = None;
        scaled = ed
            .boxes
            .iter()
            .map(|b| to_screen(b.x, b.y, b.width, b.height))
            .collect();
    } else if image_response.double_clicked() {
        if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
            if let Some(hit) = ocr_hit_box_index(&scaled, pos) {
                commit_ocr_box_editor_word_draft(ed, lang, algo);
                ed.selected = Some(hit);
                ed.word_draft_for = None;
                ed.sync_word_draft();
                ed.focus_word_input = true;
            }
        }
    } else if image_response.clicked() && ed.tool == OcrEditTool::Select {
        if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
            let hit = ocr_hit_box_index(&scaled, pos);
            commit_ocr_box_editor_word_draft(ed, lang, algo);
            ed.selected = hit;
            ed.word_draft_for = None;
            ed.sync_word_draft();
        }
    }
    }

    // Paint all boxes
    let painter = ui.painter();
    let hovered_idx = if ed.tool != OcrEditTool::Pan && ed.drag.is_none() && image_response.hovered() {
        hover_pos.and_then(|p| ocr_hit_box_index(&scaled, p))
    } else {
        None
    };
    let tile_blue = egui::Color32::from_rgb(56, 152, 255);
    for (i, r) in scaled.iter().enumerate() {
        if ed.selected == Some(i) {
            continue;
        }
        let is_hov = hovered_idx == Some(i);
        let fill_alpha = if is_hov { 0.20 } else { 0.10 };
        let stroke_w = if is_hov { 1.8 } else { 1.0 };
        let stroke_c = if is_hov {
            tokens.accent
        } else {
            tile_blue.gamma_multiply(0.65)
        };
        painter.rect_filled(
            *r,
            egui::CornerRadius::same(2),
            tile_blue.gamma_multiply(fill_alpha),
        );
        painter.rect_stroke(
            *r,
            egui::CornerRadius::same(2),
            egui::Stroke::new(stroke_w, stroke_c),
            egui::StrokeKind::Inside,
        );
    }

    // Paint hovered tag (below selected overlay so selected stays on top)
    if let Some(hi) = hovered_idx.filter(|&i| ed.selected != Some(i)) {
        if let (Some(r), Some(b)) = (scaled.get(hi), ed.boxes.get(hi)) {
            paint_ocr_box_tag(painter, *r, &b.text, ui.clip_rect(), tile_blue);
        }
    }

    // Paint selected box + handles + label tag
    if let Some(sel) = ed.selected {
        if let (Some(sr), Some(b)) = (scaled.get(sel), ed.boxes.get(sel)) {
            painter.rect_filled(
                *sr,
                egui::CornerRadius::same(2),
                tokens.accent.gamma_multiply(0.20),
            );
            painter.rect_stroke(
                *sr,
                egui::CornerRadius::same(2),
                egui::Stroke::new(2.2, tokens.accent),
                egui::StrokeKind::Outside,
            );
            let show_edges = sr.width() >= 28.0 && sr.height() >= 22.0;
            let mut handles: Vec<OcrResizeHandle> = vec![
                OcrResizeHandle::Nw,
                OcrResizeHandle::Ne,
                OcrResizeHandle::Se,
                OcrResizeHandle::Sw,
            ];
            if show_edges {
                handles.extend([
                    OcrResizeHandle::N,
                    OcrResizeHandle::E,
                    OcrResizeHandle::S,
                    OcrResizeHandle::W,
                ]);
            }
            let handle_sq = if touch_mode { 11.0 } else { 7.0 };
            for h in handles {
                let hp = ocr_handle_pos(*sr, h);
                let hr = egui::Rect::from_center_size(hp, egui::vec2(handle_sq, handle_sq));
                painter.rect_filled(hr, egui::CornerRadius::same(2), egui::Color32::WHITE);
                painter.rect_stroke(
                    hr,
                    egui::CornerRadius::same(2),
                    egui::Stroke::new(1.6, tokens.accent),
                    egui::StrokeKind::Inside,
                );
            }
            paint_ocr_box_tag(
                painter,
                *sr,
                &format!("#{} · {}", sel + 1, b.text),
                ui.clip_rect(),
                tokens.accent,
            );
        }
    }

    // Paint active MoveAll group outline + delta pill
    if let Some(OcrDragOp::MoveAll { last_delta, .. }) = ed.drag.as_ref() {
        if !scaled.is_empty() {
            let mut union = scaled[0];
            for r in &scaled[1..] {
                union = union.union(*r);
            }
            painter.rect_stroke(
                union.expand(3.0),
                egui::CornerRadius::same(4),
                egui::Stroke::new(1.5, tokens.amber),
                egui::StrokeKind::Outside,
            );
            paint_ocr_box_tag(
                painter,
                union,
                &format!("Δ {:.0}, {:.0} px", last_delta.0, last_delta.1),
                ui.clip_rect(),
                tokens.amber,
            );
        }
    }

    // Paint active DrawNew preview rect
    if let Some(OcrDragOp::DrawNew {
        start_page_pos,
        current_page_pos,
    }) = ed.drag.as_ref()
    {
        let x = f64::from(start_page_pos.x.min(current_page_pos.x));
        let y = f64::from(start_page_pos.y.min(current_page_pos.y));
        let w = f64::from((current_page_pos.x - start_page_pos.x).abs());
        let h = f64::from((current_page_pos.y - start_page_pos.y).abs());
        let preview = to_screen(x, y, w, h);
        painter.rect_filled(
            preview,
            egui::CornerRadius::same(2),
            tokens.accent.gamma_multiply(0.18),
        );
        painter.rect_stroke(
            preview,
            egui::CornerRadius::same(2),
            egui::Stroke::new(2.0, tokens.accent),
            egui::StrokeKind::Inside,
        );
    }
}

pub(super) fn show_pdf_quick_word_bar(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    compact_mode: bool,
) {
    if app.reader.ocr_box_editor.is_some() {
        return;
    }
    let Some(ctx) = app.reader.pdf_selected_word_ctx.clone() else {
        return;
    };
    let target_tuple = (ctx.text_id.clone(), ctx.page, ctx.word_index);
    let editing = app.reader.pdf_quick_edit_target.as_ref() == Some(&target_tuple);
    let merge_prev_lbl = ocr_tr(app, "reader.pdfMergePrev", "Merge with previous word");
    let merge_next_lbl = ocr_tr(app, "reader.pdfMergeNext", "Merge with next word");
    let edit_lbl = ocr_tr(app, "reader.pdfEditWord", "Edit OCR word");
    let layout_lbl = ocr_tr(app, "reader.pdfEditBoxes", "Edit OCR tiles");
    let save_lbl = ocr_tr(app, "editBook.save", "Save");
    let cancel_lbl = ocr_tr(app, "editBook.cancel", "Cancel");

    let fill = if tokens.glass {
        crate::app::glass_control_fill(tokens, false, false)
    } else {
        tokens.panel
    };
    let stroke = if tokens.glass {
        crate::app::glass_control_stroke(tokens, false, false)
    } else {
        egui::Stroke::new(1.0, tokens.line)
    };
    let touch_mode = compact_mode || cfg!(target_os = "android");
    egui::Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(egui::CornerRadius::same(7))
        .inner_margin(egui::Margin::symmetric(5, 4))
        .show(ui, |ui| {
            let avail_w = ui.available_width();
            if editing {
                let mut do_commit = false;
                let mut do_cancel = false;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let input_w = (avail_w - if touch_mode { 76.0 } else { 60.0 }).max(72.0);
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut app.reader.pdf_quick_edit_draft)
                            .id(pdf_quick_word_edit_id())
                            .desired_width(input_w)
                            .font(egui::FontId::proportional(if compact_mode { 13.5 } else { 12.5 })),
                    );
                    if app.reader.pdf_quick_edit_focus_pending {
                        app.reader.pdf_quick_edit_focus_pending = false;
                        resp.request_focus();
                    }
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        do_commit = true;
                    }
                    if ocr_pill_button(
                        ui,
                        crate::svg_assets::UiIcon::Check,
                        "",
                        true,
                        true,
                        false,
                        touch_mode,
                        tokens,
                    )
                    .on_hover_text(&save_lbl)
                    .clicked()
                    {
                        do_commit = true;
                    }
                    if ocr_pill_button(
                        ui,
                        crate::svg_assets::UiIcon::X,
                        "",
                        false,
                        true,
                        false,
                        touch_mode,
                        tokens,
                    )
                    .on_hover_text(&cancel_lbl)
                    .clicked()
                    {
                        do_cancel = true;
                    }
                });
                if do_commit {
                    let draft = std::mem::take(&mut app.reader.pdf_quick_edit_draft);
                    app.reader.pdf_quick_edit_target = None;
                    app.reader.pending_quick_pdf_action =
                        Some(QuickPdfWordAction::EditText(draft));
                } else if do_cancel {
                    app.reader.pdf_quick_edit_target = None;
                    app.reader.pdf_quick_edit_draft.clear();
                }
            } else {
                let can_prev = ctx.word_index > 0;
                let can_next = ctx.word_index + 1 < ctx.word_count;
                let prev_tip = match (&ctx.prev_word_text, &ctx.merged_prev_preview) {
                    (Some(p), Some(m)) => format!("{merge_prev_lbl}: «{p}» + «{}» → «{m}»", ctx.word_text),
                    _ => merge_prev_lbl.clone(),
                };
                let next_tip = match (&ctx.next_word_text, &ctx.merged_next_preview) {
                    (Some(n), Some(m)) => format!("{merge_next_lbl}: «{}» + «{n}» → «{m}»", ctx.word_text),
                    _ => merge_next_lbl.clone(),
                };
                let show_edit_text = avail_w >= 175.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if ocr_pill_button(
                        ui,
                        crate::svg_assets::UiIcon::MergeLeft,
                        "",
                        false,
                        can_prev,
                        false,
                        touch_mode,
                        tokens,
                    )
                    .on_hover_text(&prev_tip)
                    .clicked()
                    {
                        app.reader.pending_quick_pdf_action = Some(QuickPdfWordAction::MergePrev);
                    }
                    let edit_txt = if show_edit_text { "OCR" } else { "" };
                    if ocr_pill_button(
                        ui,
                        crate::svg_assets::UiIcon::Pencil,
                        edit_txt,
                        false,
                        true,
                        false,
                        touch_mode,
                        tokens,
                    )
                    .on_hover_text(&edit_lbl)
                    .clicked()
                    {
                        app.reader.pdf_quick_edit_target = Some(target_tuple.clone());
                        app.reader.pdf_quick_edit_draft = ctx.word_text.clone();
                        app.reader.pdf_quick_edit_focus_pending = true;
                    }
                    if ocr_pill_button(
                        ui,
                        crate::svg_assets::UiIcon::MergeRight,
                        "",
                        false,
                        can_next,
                        false,
                        touch_mode,
                        tokens,
                    )
                    .on_hover_text(&next_tip)
                    .clicked()
                    {
                        app.reader.pending_quick_pdf_action = Some(QuickPdfWordAction::MergeNext);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ocr_pill_button(
                            ui,
                            crate::svg_assets::UiIcon::LayoutEdit,
                            "",
                            false,
                            true,
                            false,
                            touch_mode,
                            tokens,
                        )
                        .on_hover_text(&layout_lbl)
                        .clicked()
                        {
                            app.reader.pending_quick_pdf_action =
                                Some(QuickPdfWordAction::OpenBoxEditor);
                        }
                    });
                });
            }
        });
    ui.add_space(6.0);
}

/// Full-height scrollable PDF OCR page viewer matching Tauri:
/// crisp width-scaled white page card, subtle rounded bottom underlines directly
/// under each word (no boxes obscuring text/images), and a sticky floating
/// top-right 7-control PDF toolbar.
#[allow(clippy::too_many_arguments)]
pub(super) fn show_pdf_ocr_viewer(
    ui: &mut egui::Ui,
    text_id: &str,
    source_path: &str,
    stored_image_name: Option<&str>,
    data_dir: &std::path::Path,
    records_dir: Option<&std::path::Path>,
    current: u32,
    scroll_max_h: f32,
    animations_enabled: bool,
    reader_modal_open: bool,
    pending_scroll_offset: &mut Option<f32>,
    sentence_enabled: bool,
    correct_label: &str,
    sentence_label: &str,
    edit_boxes_label: &str,
    regen_ocr_label: &str,
    overlay: Option<&OcrOverlayPage>,
    mut box_editor: Option<&mut OcrBoxEditorState>,
    editor_lang: &str,
    editor_algo: &str,
    overlay_clicked: &mut Option<usize>,
    overlay_dblclicked: &mut Option<usize>,
    tokens: &crate::app::ThemeTokens,
    colors: &TokenColors,
    pdf_zoom: &mut f64,
    pdf_pinch_zoom_dirty: &mut bool,
    pdf_highlight_thickness: &str,
    highlight_tokens: bool,
    hide_known_ignored: bool,
    highlight_new: bool,
    zoom_out_label: &str,
    zoom_in_label: &str,
    zoom_reset_label: &str,
    show_text_label: &str,
    playback_follow_changed: bool,
    pdf_page_total: u32,
    prev_page_tip: &str,
    next_page_tip: &str,
    page_input_focus_pending: &mut bool,
    touch_mode: bool,
) -> (Option<egui::Rect>, Option<PdfToolbarAction>, bool, Option<u32>, bool) {
    let stage_w = (ui.available_width() - 24.0).max(240.0);
    let zoom = (*pdf_zoom as f32).clamp(PDF_ZOOM_MIN as f32, PDF_ZOOM_MAX as f32);
    let ppp = ui.ctx().pixels_per_point();
    let stored_tex = stored_image_name
        .filter(|s| !s.trim().is_empty())
        .and_then(|name| book_image_texture(ui, data_dir, records_dir, text_id, name));
    let stored_too_small = stored_tex.as_ref().is_some_and(|t| {
        let tw = t.resolution_vec2().x;
        tw > 0.0 && tw < stage_w * zoom * ppp * 0.85
    });
    let stored_aspect_mismatch = stored_tex.as_ref().zip(overlay).is_some_and(|(t, ov)| {
        let sz = t.resolution_vec2();
        if sz.x > 0.0 && sz.y > 0.0 && ov.page_width > 0.0 && ov.page_height > 0.0 {
            let tex_ratio = f64::from(sz.x) / f64::from(sz.y);
            let ov_ratio = ov.page_width / ov.page_height;
            ((tex_ratio - ov_ratio).abs() / ov_ratio.max(0.001)) > 0.025
        } else {
            false
        }
    });
    let prefer_crisp_pdf =
        (stored_tex.is_none() || *pdf_zoom > 1.05 || stored_too_small || stored_aspect_mismatch)
            && !source_path.trim().is_empty()
            && std::path::Path::new(source_path).is_file();
    let pdf_key: Option<PdfPageKey> = if !source_path.trim().is_empty() {
        std::fs::metadata(source_path)
            .ok()
            .filter(|m| m.is_file())
            .map(|meta| {
                let mtime_nanos = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                let dpi = ((165.0 * *pdf_zoom).round() as u32).clamp(110, 450);
                (
                    source_path.to_string(),
                    current,
                    mtime_nanos,
                    meta.len(),
                    dpi,
                )
            })
    } else {
        None
    };
    let pdf_tex_fn = || pdf_key.as_ref().and_then(|key| pdf_page_texture(ui, key));
    let texture = if prefer_crisp_pdf {
        pdf_tex_fn().or(stored_tex)
    } else {
        stored_tex.or_else(pdf_tex_fn)
    };
    let image_still_loading = texture.is_none()
        && (pdf_key.as_ref().is_some_and(pdf_page_is_pending)
            || stored_image_name
                .filter(|s| !s.trim().is_empty())
                .is_some_and(|name| book_image_is_pending(text_id, name)));
    let mut failed_switch_to_text = false;
    let editing_boxes = box_editor.is_some();
    let box_editor_panning = box_editor
        .as_deref()
        .is_some_and(|ed| ed.tool == OcrEditTool::Pan);
    let multi_touch_active = ui.ctx().input(|i| i.multi_touch().is_some());
    let mut scroll_area = egui::ScrollArea::both()
        .id_salt("pdf-ocr-page-scroll")
        .auto_shrink([false, false])
        .max_height(scroll_max_h)
        .animated(animations_enabled);
    if (editing_boxes && !box_editor_panning) || multi_touch_active {
        scroll_area = scroll_area.scroll_source(egui::scroll_area::ScrollSource {
            drag: egui::scroll_area::DragScroll::Never,
            ..Default::default()
        });
    }
    if let Some(off) = pending_scroll_offset.take() {
        scroll_area = scroll_area.vertical_scroll_offset(off.max(0.0));
    }
    let mut playback_followed = false;
    let mut pdf_footer_goto: Option<u32> = None;
    let out = scroll_area.show(ui, |ui| {
        ui.add_space(10.0);
        if let Some(texture) = &texture {
            let size = texture.resolution_vec2();
            if size.x > 0.0 && size.y > 0.0 {
                let page_w = (stage_w * zoom).max(120.0);
                let page_h = page_w * (size.y / size.x);
                let left_pad = ((stage_w - page_w) * 0.5).max(0.0);
                let sized = egui::load::SizedTexture::new(texture.id(), size);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.add_space(4.0 + left_pad);
                    let page_frame = egui::Frame::new()
                        .fill(egui::Color32::WHITE)
                        .stroke(egui::Stroke::new(1.0, tokens.line))
                        .corner_radius(egui::CornerRadius::same(6))
                        .shadow(egui::Shadow {
                            offset: [0, 3],
                            blur: 14,
                            spread: 0,
                            color: egui::Color32::from_black_alpha(64),
                        });
                    page_frame.show(ui, |ui| {
                        let image_response = ui.add(
                            egui::Image::new(sized)
                                .fit_to_exact_size(egui::vec2(page_w, page_h))
                                .corner_radius(egui::CornerRadius::same(5))
                                .sense(if editing_boxes && !box_editor_panning {
                                    egui::Sense::click_and_drag()
                                } else {
                                    egui::Sense::click()
                                }),
                        );
                        if let Some(ed) = box_editor.as_deref_mut() {
                            handle_ocr_box_canvas(
                                ui,
                                &image_response,
                                ed,
                                size,
                                editor_lang,
                                editor_algo,
                                touch_mode,
                                tokens,
                            );
                        } else if let Some(overlay) = overlay {
                            let rect = image_response.rect;
                            let page_w_src = if overlay.page_width > 0.0 {
                                overlay.page_width
                            } else {
                                f64::from(size.x)
                            };
                            let page_h_src = if overlay.page_height > 0.0 {
                                overlay.page_height
                            } else {
                                f64::from(size.y)
                            };
                            let mut scaled: Vec<egui::Rect> =
                                Vec::with_capacity(overlay.words.len());
                            for word in &overlay.words {
                                let (mut x, mut y, mut w, mut h) =
                                    (word.x, word.y, word.width, word.height);
                                if overlay.legacy_bounds {
                                    let font_height = (h / 1.24).max(1.0);
                                    y -= font_height * 0.82;
                                    h = font_height * 1.04;
                                }
                                x = x.clamp(0.0, page_w_src);
                                y = y.clamp(0.0, page_h_src);
                                w = w.clamp(1.0, (page_w_src - x).max(1.0));
                                h = h.clamp(1.0, (page_h_src - y).max(1.0));
                                let word_rect = egui::Rect::from_min_max(
                                    rect.min
                                        + egui::vec2(
                                            (x / page_w_src) as f32 * rect.width(),
                                            (y / page_h_src) as f32 * rect.height(),
                                        ),
                                    rect.min
                                        + egui::vec2(
                                            ((x + w) / page_w_src) as f32 * rect.width(),
                                            ((y + h) / page_h_src) as f32 * rect.height(),
                                        ),
                                );
                                scaled.push(word_rect);
                                let color = match word.status {
                                    Some(VocabStatus::Learning) => {
                                        if colors.dynamic {
                                            colors.learning_levels
                                                [crate::model::get_srs_level(word.repetition) - 1]
                                        } else {
                                            colors.learning
                                        }
                                    }
                                    Some(VocabStatus::Known) => colors.known,
                                    Some(VocabStatus::Ignored) => colors.ignored,
                                    _ => colors.new,
                                };
                                let is_hovered = image_response.hovered()
                                    && ui
                                        .input(|i| i.pointer.hover_pos())
                                        .is_some_and(|p| word_rect.contains(p));
                                if is_hovered {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                                let suppress_status = !highlight_tokens
                                    || (hide_known_ignored
                                        && matches!(
                                            word.status,
                                            Some(VocabStatus::Known | VocabStatus::Ignored)
                                        ))
                                    || (!highlight_new
                                        && matches!(word.status, None | Some(VocabStatus::New)));
                                if !suppress_status {
                                    let thickness_mul = match pdf_highlight_thickness {
                                        "thin" => 0.72_f32,
                                        "thick" => 1.45_f32,
                                        _ => 1.0_f32,
                                    };
                                    let mark_h =
                                        (word_rect.height() * 0.095 * thickness_mul).clamp(1.0, 4.0);
                                    let mark_bottom =
                                        word_rect.bottom() - (word_rect.height() * 0.03).min(1.5);
                                    let ul_rect = egui::Rect::from_min_max(
                                        egui::pos2(word_rect.left(), mark_bottom - mark_h),
                                        egui::pos2(word_rect.right(), mark_bottom),
                                    );
                                    let ul_alpha =
                                        if matches!(word.status, Some(VocabStatus::Ignored)) {
                                            0.40
                                        } else {
                                            0.95
                                        };
                                    ui.painter().rect_filled(
                                        ul_rect,
                                        egui::CornerRadius::same((mark_h * 0.5).ceil() as u8),
                                        color.gamma_multiply(ul_alpha),
                                    );
                                }
                                let outline_color = if suppress_status {
                                    tokens.accent
                                } else {
                                    color
                                };
                                if word.playback {
                                    let pb_rect = word_rect.expand2(egui::vec2(2.0, 1.5));
                                    ui.painter().rect_filled(
                                        pb_rect,
                                        egui::CornerRadius::same(3),
                                        tokens.amber.gamma_multiply(0.28),
                                    );
                                    ui.painter().rect_stroke(
                                        pb_rect,
                                        egui::CornerRadius::same(3),
                                        egui::Stroke::new(2.0, tokens.amber),
                                        egui::StrokeKind::Outside,
                                    );
                                    if playback_follow_changed
                                        && !ui.clip_rect().contains_rect(word_rect)
                                    {
                                        ui.scroll_to_rect(
                                            word_rect.expand(36.0),
                                            Some(egui::Align::Center),
                                        );
                                    }
                                    playback_followed = true;
                                } else if word.selected {
                                    ui.painter().rect_filled(
                                        word_rect.expand2(egui::vec2(1.5, 1.0)),
                                        egui::CornerRadius::same(3),
                                        outline_color.gamma_multiply(0.10),
                                    );
                                    ui.painter().rect_stroke(
                                        word_rect.expand2(egui::vec2(1.5, 1.0)),
                                        egui::CornerRadius::same(3),
                                        egui::Stroke::new(2.0, outline_color),
                                        egui::StrokeKind::Outside,
                                    );
                                } else if is_hovered {
                                    ui.painter().rect_filled(
                                        word_rect.expand2(egui::vec2(1.5, 1.0)),
                                        egui::CornerRadius::same(3),
                                        outline_color.gamma_multiply(0.08),
                                    );
                                    ui.painter().rect_stroke(
                                        word_rect.expand2(egui::vec2(1.5, 1.0)),
                                        egui::CornerRadius::same(3),
                                        egui::Stroke::new(1.8, outline_color),
                                        egui::StrokeKind::Outside,
                                    );
                                }
                                if let Some(bm_color) = word.bookmark_color {
                                    paint_bookmark_ribbon(
                                        ui.painter(),
                                        word_rect.right(),
                                        word_rect.top(),
                                        word_rect.height().clamp(10.0, 22.0),
                                        bm_color,
                                    );
                                }
                            }
                            if image_response.double_clicked() {
                                if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                                    if let Some(index) =
                                        scaled.iter().rposition(|r| r.contains(pos))
                                    {
                                        *overlay_dblclicked = Some(index);
                                    }
                                }
                            } else if image_response.clicked() {
                                if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                                    if let Some(index) =
                                        scaled.iter().rposition(|r| r.contains(pos))
                                    {
                                        *overlay_clicked = Some(index);
                                    }
                                }
                            }
                        }
                    });
                    ui.add_space(4.0 + left_pad);
                });
            }
        } else if image_still_loading {
            ui.centered_and_justified(|ui| {
                ui.spinner();
            });
        } else {
            ui.vertical_centered(|ui| {
                ui.add_space(40.0);
                ui.label(
                    egui::RichText::new("Could not load PDF page image.")
                        .color(tokens.muted),
                );
                ui.add_space(8.0);
                if ui.button(show_text_label).clicked() {
                    failed_switch_to_text = true;
                }
            });
        }
        if pdf_page_total > 1 {
            pdf_footer_goto = show_pdf_pagination_footer(
                ui,
                current,
                pdf_page_total,
                tokens,
                prev_page_tip,
                next_page_tip,
                page_input_focus_pending,
            );
        }
        ui.add_space(16.0);
    });
    let viewport_rect = out.inner_rect;
    let mut persist_zoom = false;
    let mut zoom_changed_this_frame = false;
    if !reader_modal_open {
        let zoom_factor = ui.ctx().input(|i| {
            if let Some(mt) = i.multi_touch() {
                if viewport_rect.expand(48.0).contains(mt.center_pos)
                    && (mt.zoom_delta - 1.0).abs() > 0.002
                {
                    return Some(mt.zoom_delta);
                }
            }
            let hovered = i
                .pointer
                .hover_pos()
                .is_some_and(|p| viewport_rect.contains(p));
            if hovered {
                let zd = i.zoom_delta();
                if (zd - 1.0).abs() > 0.002 {
                    return Some(zd);
                }
            }
            None
        });
        if let Some(zd) = zoom_factor {
            let prev = *pdf_zoom;
            *pdf_zoom = (*pdf_zoom * f64::from(zd)).clamp(PDF_ZOOM_MIN, PDF_ZOOM_MAX);
            if (*pdf_zoom - prev).abs() > 0.0005 {
                *pdf_pinch_zoom_dirty = true;
                zoom_changed_this_frame = true;
            }
        }
    }
    if zoom_changed_this_frame && !multi_touch_active {
        ui.ctx().request_repaint();
    }
    if *pdf_pinch_zoom_dirty && !multi_touch_active && !zoom_changed_this_frame {
        *pdf_pinch_zoom_dirty = false;
        persist_zoom = true;
    }
    let full_toolbar_w: f32 = 7.0 * 34.0 + 54.0 + 7.0 * 5.0 + 6.0;
    let max_toolbar_w = (viewport_rect.width() - 16.0).max(120.0);
    let effective_toolbar_w = full_toolbar_w.min(max_toolbar_w);
    let mut action: Option<PdfToolbarAction> = if failed_switch_to_text {
        Some(PdfToolbarAction::SwitchToText)
    } else {
        None
    };
    let tb_order = if reader_modal_open {
        egui::Order::Middle
    } else {
        egui::Order::Foreground
    };
    egui::Area::new(egui::Id::unique("pdf-ocr-floating-toolbar"))
        .order(tb_order)
        .interactable(!reader_modal_open)
        .fixed_pos(egui::pos2(
            (viewport_rect.right() - effective_toolbar_w - 8.0).max(viewport_rect.left() + 8.0),
            viewport_rect.top() + 10.0,
        ))
        .movable(false)
        .constrain(false)
        .show(ui.ctx(), |ui| {
            let [br, bg, bb, _] = tokens.bg.to_srgba_unmultiplied();
            egui::Frame::new()
                .fill(egui::Color32::from_rgba_unmultiplied(br, bg, bb, 150))
                .corner_radius(egui::CornerRadius::same(10))
                .inner_margin(egui::Margin::same(3))
                .shadow(egui::Shadow {
                    offset: [0, 3],
                    blur: 10,
                    spread: 0,
                    color: egui::Color32::from_black_alpha(70),
                })
                .show(ui, |ui| {
                    ui.set_max_width((max_toolbar_w - 6.0).max(114.0));
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(5.0, 4.0);
                        if paint_pdf_icon_btn(
                            ui,
                            crate::svg_assets::UiIcon::Edit,
                            correct_label,
                            true,
                            tokens,
                        )
                        .clicked()
                        {
                            action = Some(PdfToolbarAction::CorrectPage);
                        }
                        if paint_pdf_icon_btn(
                            ui,
                            crate::svg_assets::UiIcon::SentenceEdit,
                            sentence_label,
                            sentence_enabled,
                            tokens,
                        )
                        .clicked()
                        {
                            action = Some(PdfToolbarAction::CorrectSentence);
                        }
                        if paint_pdf_icon_btn_active(
                            ui,
                            crate::svg_assets::UiIcon::LayoutEdit,
                            edit_boxes_label,
                            editing_boxes || overlay.is_some(),
                            editing_boxes,
                            tokens,
                        )
                        .clicked()
                        {
                            action = Some(PdfToolbarAction::ToggleBoxEditor);
                        }
                        if paint_pdf_icon_btn(
                            ui,
                            crate::svg_assets::UiIcon::Reload,
                            regen_ocr_label,
                            true,
                            tokens,
                        )
                        .clicked()
                        {
                            action = Some(PdfToolbarAction::RegenerateOcr);
                        }
                        if paint_pdf_icon_btn(
                            ui,
                            crate::svg_assets::UiIcon::FileText,
                            show_text_label,
                            true,
                            tokens,
                        )
                        .clicked()
                        {
                            action = Some(PdfToolbarAction::SwitchToText);
                        }
                        if paint_pdf_icon_btn(
                            ui,
                            crate::svg_assets::UiIcon::Minus,
                            zoom_out_label,
                            *pdf_zoom > PDF_ZOOM_MIN + 0.001,
                            tokens,
                        )
                        .clicked()
                        {
                            action = Some(PdfToolbarAction::ZoomOut);
                        }
                        let pct_fill = if tokens.glass {
                            crate::app::glass_control_fill(tokens, false, false)
                        } else {
                            let [fr, fg, fb, _] = tokens.panel_strong.to_srgba_unmultiplied();
                            egui::Color32::from_rgba_unmultiplied(fr, fg, fb, 240)
                        };
                        let pct_btn = ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(format!("{:.0}%", *pdf_zoom * 100.0))
                                        .font(egui::FontId::proportional(12.0))
                                        .strong()
                                        .color(tokens.ink),
                                )
                                .min_size(egui::vec2(54.0, 34.0))
                                .corner_radius(egui::CornerRadius::same(if tokens.glass { 8 } else { 7 }))
                                .fill(pct_fill)
                                .stroke(crate::app::glass_control_stroke(tokens, false, false)),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(zoom_reset_label);
                        if pct_btn.clicked() {
                            action = Some(PdfToolbarAction::ZoomReset);
                        }
                        if paint_pdf_icon_btn(
                            ui,
                            crate::svg_assets::UiIcon::Plus,
                            zoom_in_label,
                            *pdf_zoom < PDF_ZOOM_MAX - 0.001,
                            tokens,
                        )
                        .clicked()
                        {
                            action = Some(PdfToolbarAction::ZoomIn);
                        }
                    });
                });
        });
    (Some(viewport_rect), action, playback_followed, pdf_footer_goto, persist_zoom)
}

/// Reset the OCR correction dialog state (save / cancel / window ×);
/// the draft is dropped so a later open re-seeds from the page segment.
pub(super) fn clear_ocr_correction(app: &mut WordHunterApp) {
    app.reader.ocr_correction_open = false;
    app.reader.ocr_correction_text_id = None;
    app.reader.ocr_correction_page = 0;
    app.reader.ocr_correction_sentence = None;
    app.reader.ocr_correction_segment.clear();
    app.reader.ocr_correction_draft.clear();
    app.reader.ocr_correction_original.clear();
    app.reader.ocr_correction_focus_pending = false;
}

/// Byte range of the sentence containing [`word_start`, `word_end`) in a
/// page segment: production `findPdfSentenceRange`'s fallback boundary
/// scan (last `. ! ? 。 ！ ？`/newline before the word; first terminator
/// run plus closing quotes/brackets after it), whitespace-trimmed.
pub(super) fn pdf_sentence_range(segment: &str, word_start: usize, word_end: usize) -> Option<(usize, usize)> {
    fn is_terminator(c: char) -> bool {
        matches!(c, '.' | '!' | '?' | '。' | '！' | '？')
    }
    let mut start = 0usize;
    for (i, c) in segment.char_indices() {
        if i >= word_start {
            break;
        }
        if is_terminator(c) || c == '\n' || c == '\r' {
            start = i + c.len_utf8();
        }
    }
    let mut end = segment.len();
    let mut chars = segment[word_end.min(segment.len())..]
        .char_indices()
        .peekable();
    while let Some((rel, c)) = chars.next() {
        if is_terminator(c) {
            end = word_end + rel + c.len_utf8();
            // Consume the rest of the terminator run, then closers.
            while let Some(&(rel2, c2)) = chars.peek() {
                if is_terminator(c2) {
                    end = word_end + rel2 + c2.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
            while let Some(&(rel2, c2)) = chars.peek() {
                if matches!(c2, '”' | '"' | '\'' | '»' | ')') {
                    end = word_end + rel2 + c2.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
            break;
        }
    }
    while start < end
        && segment[start..]
            .chars()
            .next()
            .is_some_and(|c| c.is_whitespace())
    {
        start += segment[start..].chars().next().unwrap().len_utf8();
    }
    while end > start
        && segment[..end]
            .chars()
            .last()
            .is_some_and(|c| c.is_whitespace())
    {
        end -= segment[..end].chars().last().unwrap().len_utf8();
    }
    if start >= end {
        None
    } else {
        Some((start, end))
    }
}

/// Byte range of the word token containing `local_byte` in a page
/// segment (production's page-local `wordIndex` token).
pub(super) fn pdf_word_byte_range(
    segment: &str,
    local_byte: usize,
    lang: &str,
    algorithm: &str,
) -> Option<(usize, usize)> {
    let mut offset = 0usize;
    let mut found: Option<(usize, usize)> = None;
    tokenizer::for_each_token(segment, lang, Some(algorithm), |kind, token| {
        let start = offset;
        offset += token.len();
        if found.is_none()
            && kind == TokenKind::Word
            && local_byte >= start
            && local_byte < start + token.len()
        {
            found = Some((start, start + token.len()));
        }
    });
    found
}

/// Resolve a document-global byte offset to its PDF page segment and
/// sentence range: `(1-based page, segment, (start, end))`.
pub(super) fn pdf_sentence_seed(
    content: &str,
    global_byte: usize,
    lang: &str,
    algorithm: &str,
) -> Option<(u32, String, (usize, usize))> {
    let mut seg_start = 0usize;
    let mut page = 1u32;
    for (i, c) in content.char_indices() {
        if global_byte < i {
            break;
        }
        if c == '\u{C}' {
            page += 1;
            seg_start = i + c.len_utf8();
        }
    }
    let seg_end = content[seg_start..]
        .find('\u{C}')
        .map(|e| seg_start + e)
        .unwrap_or(content.len());
    let segment = &content[seg_start..seg_end];
    let (ws, we) = pdf_word_byte_range(segment, global_byte - seg_start, lang, algorithm)?;
    let range = pdf_sentence_range(segment, ws, we)?;
    Some((page, segment.to_string(), range))
}

/// OCR page-text correction window (production `openPdfOcrCorrection`):
/// page mode edits the current page's segment of the `\u{C}`-joined
/// content; sentence mode edits only the sentence containing the chosen
/// word (seeded via `ocr_correction_sentence`). Save splices the edited
/// segment (or sentence) back and persists (production trims the
/// corrected text and allows it to be empty; the native splice keeps
/// the edit verbatim, empty included). Cancel / × discards.
pub(super) fn show_ocr_correction_window(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    if !app.reader.ocr_correction_open {
        return;
    }
    let title = {
        let text = app.t("reader.pdfCorrectionTitle");
        if text == "reader.pdfCorrectionTitle" {
            "Correct OCR text".to_string()
        } else {
            text
        }
    };
    let hint = {
        let text = app.t("reader.pdfCorrectionHint");
        if text == "reader.pdfCorrectionHint" {
            String::new()
        } else {
            text
        }
    };
    let save_label = {
        let text = app.t("editBook.save");
        if text == "editBook.save" {
            "Save".to_string()
        } else {
            text
        }
    };
    let cancel_label = {
        let text = app.t("editBook.cancel");
        if text == "editBook.cancel" {
            "Cancel".to_string()
        } else {
            text
        }
    };
    let focus_pending = app.reader.ocr_correction_focus_pending;
    let sentence_range = app.reader.ocr_correction_sentence;
    let field_label = {
        let key = if sentence_range.is_some() {
            "reader.pdfCorrectionSentenceLabel"
        } else {
            "reader.pdfCorrectionLabel"
        };
        let text = app.t(key);
        if text == key {
            String::new()
        } else {
            text
        }
    };
    let mut open = true;
    let mut save_clicked = false;
    let mut cancel_clicked = false;
    let safe_ocr = app.modal_safe_rect(ui.ctx());
    let ocr_corr_w = (safe_ocr.width() - 32.0).clamp(240.0, 540.0);
    let ocr_corr_max_h = (safe_ocr.height() - 100.0).max(160.0);
    let ocr_rows = if sentence_range.is_some() {
        if safe_ocr.height() < 420.0 { 4 } else { 7 }
    } else if safe_ocr.height() < 420.0 {
        7
    } else {
        18
    };
    if let Some(resp) = egui::Window::new(title)
        .id(egui::Id::unique("reader-ocr-correction-modal"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, app.modal_center_offset(ui.ctx()))
        .default_width(ocr_corr_w + 20.0)
        .show(ui.ctx(), |ui| {
            ui.set_width(ocr_corr_w);
            egui::ScrollArea::vertical()
                .id_salt("reader-ocr-correction-scroll")
                .max_height(ocr_corr_max_h)
                .show(ui, |ui| {
                    if !hint.is_empty() {
                        ui.label(egui::RichText::new(&hint).small());
                        ui.add_space(6.0);
                    }
                    if !field_label.is_empty() {
                        ui.label(egui::RichText::new(&field_label).small());
                        ui.add_space(4.0);
                    }
                    let response = ui.add(
                        egui::TextEdit::multiline(&mut app.reader.ocr_correction_draft)
                            .id(ocr_correction_edit_id())
                            .desired_width(ocr_corr_w)
                            .desired_rows(ocr_rows),
                    );
                    if focus_pending {
                        response.request_focus();
                    }
                    ui.add_space(8.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(&save_label).clicked() {
                            save_clicked = true;
                        }
                        if ui.button(&cancel_label).clicked() {
                            cancel_clicked = true;
                        }
                    });
                    crate::app::scroll_focused_into_view(ui, app.ime_scroll_needed);
                });
        })
    {
        crate::app::bring_modal_to_front(ui.ctx(), resp.response.layer_id);
    }
    app.reader.ocr_correction_focus_pending = false;
    if save_clicked {
        let text_id = app.reader.ocr_correction_text_id.clone();
        let page = app.reader.ocr_correction_page;
        let draft = app.reader.ocr_correction_draft.clone();
        let original = app.reader.ocr_correction_original.clone();
        let segment_snapshot = app.reader.ocr_correction_segment.clone();
        let word_detection_algorithm = app.data.prefs.word_detection_algorithm.clone();
        clear_ocr_correction(app);
        let mut saved = false;
        if draft != original {
            // Sentence mode splices the edited sentence back into the
            // snapshot segment (production `replacePdfTextRange`);
            // page mode replaces the whole segment with the draft.
            let new_segment: Option<String> = match sentence_range {
                Some((start, end))
                    if start <= end
                        && end <= segment_snapshot.len()
                        && segment_snapshot.is_char_boundary(start)
                        && segment_snapshot.is_char_boundary(end) =>
                {
                    Some(format!(
                        "{}{}{}",
                        &segment_snapshot[..start],
                        draft,
                        &segment_snapshot[end..]
                    ))
                }
                Some(_) => None,
                None => Some(draft.clone()),
            };
            if let (Some(text_id), Some(new_segment)) = (&text_id, &new_segment) {
                if let Some(doc) = app.data.text_mut(text_id) {
                    let new_segment_for_ocr =
                        crate::import_formats::sanitize_pdf_page_text(new_segment);
                    let new_content = {
                        let mut segments: Vec<&str> = doc.content.split('\u{C}').collect();
                        if segments.is_empty() {
                            segments.push("");
                        }
                        let index =
                            (page.saturating_sub(1) as usize).min(segments.len().saturating_sub(1));
                        segments[index] = &new_segment_for_ocr;
                        segments.join("\u{C}")
                    };
                    doc.content = new_content;
                    // Reconcile the page's stored OCR words to the
                    // corrected text (production
                    // `updatePdfOcrPageText`): words are rewritten from
                    // the LCS-anchored reconciliation, and
                    // correctedText is set (or cleared when the edit
                    // restores the original OCR text).
                    let page_index = page.saturating_sub(1) as usize;
                    if page_index < doc.pdf_ocr_pages.len() {
                        let language = doc.language.clone();
                        let ocr_page = &mut doc.pdf_ocr_pages[page_index];
                        let mut probe = ocr_page.clone();
                        probe.corrected_text = None;
                        let original = probe.effective_text();
                        let corrected = new_segment_for_ocr.trim().to_string();
                        let target_words: Vec<String> = ocr_target_words(
                            &new_segment_for_ocr,
                            &language,
                            &word_detection_algorithm,
                        )
                        .into_iter()
                        .map(|(word, _)| word)
                        .collect();
                        let source_words = ocr_page.source_words();
                        ocr_page.words =
                            crate::model::reconcile_ocr_words(&source_words, &target_words);
                        ocr_page.corrected_text = if corrected == original {
                            None
                        } else {
                            Some(corrected)
                        };
                    }
                    doc.updated_at = crate::model::now_iso();
                    let (doc_kind, doc_lang) = (doc.kind.clone(), doc.language.clone());
                    app.store
                        .invalidate_text_raw_cache(text_id, &doc_kind, &doc_lang);
                    saved = true;
                }
            }
        }
        if saved {
            // Production clears the reader selection after a correction
            // save (word indices shift under the panel).
            app.selected_word_key = None;
            app.reader.nav_ordinal = None;
            app.reader.phrase_anchor = None;
            app.reader.review_revealed_for = None;
            app.reader.review_completed_for = None;
            app.save();
            app.set_status("OCR correction saved.");
        }
    } else if cancel_clicked || !open {
        clear_ocr_correction(app);
    }
}
