//! Reader view: annotated text with clickable words and a word panel.
//!
//! Hit-testing approach used: per-paragraph `egui::Label::layout_in_ui`
//! (egui 0.38.1) returns a `Galley`; we paint it ourselves with
//! `TextShape` (section colors in the `LayoutJob` are preserved) and, on
//! click, map the pointer position back with `Galley::cursor_from_pos`
//! (a *character* index, converted to a byte offset) to the token that
//! contains that character. The cruder horizontal-flow fallback was not
//! needed.
//!
//! Known limitation: the whole document is laid out every frame (no
//! virtualization), which may be slow for very large texts — acceptable
//! for this oneshot experiment.

use crate::app::{View, WordHunterApp};
use crate::model::{
    clean_bookmark_color, clean_bookmark_label, BookmarkItem, Profile,
    VocabStatus, WordEntry,
};
use crate::srs;
use crate::tokenizer::{self, TokenKind};
use eframe::egui;
use eframe::egui::text::{LayoutJob, TextFormat};
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
#[cfg(not(target_os = "android"))]
use std::process::Command;
use std::sync::{mpsc, Arc};
use std::time::Instant;

#[derive(Debug)]
pub struct ReaderState {
    pub show_word_panel: bool,
    /// Mirror of the open text's `position_chars` (see module docs).
    pub position_chars: usize,
    /// Text id for which the saved position was already scrolled to.
    pub scroll_restored_for: Option<String>,
    /// Last paragraph index seen at the top of the reader viewport `(text_id, p_idx)`.
    pub last_scrolled_para: Option<(String, usize)>,
    /// Debounced save deadline after user scrolling (discussion #59 pt 2).
    pub scroll_save_due: Option<Instant>,
    /// Index among WORD tokens flattened across paragraphs (reading order)
    /// of the word last selected by mouse or keyboard navigation.
    pub nav_ordinal: Option<usize>,
    /// Paragraph to scroll into view on the next render pass (set by
    /// keyboard navigation, consumed by the paragraph loop).
    pub nav_scroll_para: Option<usize>,
    /// Phrase-selection anchor (global word ordinal) set by the first
    /// Shift+←/→ press; the phrase spans anchor..=nav_ordinal.
    pub phrase_anchor: Option<usize>,
    /// AI explain request in flight / its last reply (word panel).
    /// `ai_for_key`/`ai_for_lang` snapshot the target entry at spawn so a
    /// late reply persists to the right word (and only displays/persists
    /// while it is still the selection, like production's generation
    /// guard). `ai_note_choice` holds a completed explanation whose note
    /// write awaits the Append/Replace/Cancel dialog.
    pub ai_loading: bool,
    pub ai_text: Option<String>,
    pub ai_receiver: Option<mpsc::Receiver<Result<crate::app::AiStreamMsg, String>>>,
    pub ai_for_key: Option<String>,
    pub ai_for_lang: Option<String>,
    pub ai_note_choice: Option<(String, String, String)>,
    /// Read-aloud TTS: player, pending sentence jobs, the in-flight
    /// synthesis result channel, and the currently playing sentence.
    pub tts_player: crate::tts::TtsPlayer,
    pub tts_queue: VecDeque<TtsJob>,
    pub tts_receiver: Option<mpsc::Receiver<Result<TtsAudio, String>>>,
    pub playback: Option<Playback>,
    /// Word ordinal currently highlighted by read-along playback.
    pub playback_ordinal: Option<usize>,
    /// Last spoken word ordinal that the viewport scrolled/checked to follow.
    pub playback_follow_ordinal: Option<usize>,
    /// True when the spoken word's exact galley Y wasn't measured yet and should
    /// be refined on the next frame once its paragraph is laid out.
    pub playback_follow_refine: bool,
    /// Word-panel TextEdit to focus on the next panel render (set by the
    /// plain `e`/`n` keys and by Ctrl+Enter/F6 focusing the panel, then
    /// consumed by `show_word_panel` via `Response::request_focus`).
    pub focus_field: Option<WordPanelField>,
    /// Ctrl+E pressed: ask the word panel to run its AI-explain request on
    /// the next panel render (consumed by `show_word_panel`).
    pub ai_explain_pending: bool,
    /// Vocabulary key the AI auto-trigger last fired for (production
    /// `aiExplanationAutoTrigger` + its explained-words guard): the
    /// panel auto-requests an explanation at most once per key in a
    /// row, so a failed/cancelled fetch does not loop every frame.
    pub ai_auto_triggered_for: Option<String>,
    /// Two-press `x` confirmation (production `confirmAndDeleteWord` shows
    /// a dialog when the entry has progress; native has no dialog here, so
    /// the first `x` arms this key and a second `x` deletes). Cleared on
    /// any new word selection (`select_word`).
    pub pending_delete_key: Option<String>,
    /// Per-word visual position from the previous frame's layout pass
    /// (index = global word ordinal), for visual-line ↑/↓ navigation.
    pub visual_positions: Vec<Option<VisualPos>>,
    /// Text id `visual_positions` was built for; keyboard navigation only
    /// trusts the map while it matches the open text.
    pub visual_text_id: Option<String>,
    /// In-text find (production find.ts): bar open, current query, the
    /// matching word-token ordinals (reading order, one entry per match
    /// occurrence), and the index of the current match within them.
    pub find_open: bool,
    pub find_query: String,
    pub find_matches: Vec<usize>,
    pub find_current: usize,
    /// Text id `find_matches` were computed for; a mismatch clears them.
    pub find_text_id: Option<String>,
    /// Ask the find TextEdit to take focus on its next render (set by
    /// F3-open and by Enter-in-field stepping, consumed by the find bar).
    pub find_focus_pending: bool,
    /// Auto-translate worker (word panel, `translate_text`): in-flight
    /// flag/receiver plus the key+lang the result belongs to (the result
    /// applies to that entry even if the selection moved on meanwhile).
    /// `translate_overwrite` is true for the manual button (replace an
    /// existing translation) and false for auto-translate (fill only).
    pub translate_receiver: Option<mpsc::Receiver<Result<String, String>>>,
    pub translate_loading: bool,
    pub translate_for_key: Option<String>,
    pub translate_for_lang: Option<String>,
    pub translate_for_target: Option<String>,
    pub translate_for_provider: Option<String>,
    pub translate_overwrite: bool,
    /// Auto-translate queued by `select_word` (new/empty translation);
    /// consumed by the `show()` poll near the AI poll, which spawns the
    /// worker when none is active.
    pub translate_pending_for: Option<String>,
    /// Vocabulary key whose in-text answer was revealed for the current
    /// selection; reset by every `select_word`.
    pub review_revealed_for: Option<String>,
    /// Vocabulary key graded in-text for the current selection
    /// (production `inTextReviewCompleted`): the panel then shows the
    /// recorded state instead of the grade row. Reset by every
    /// `select_word`, like the reveal state.
    pub review_completed_for: Option<String>,
    /// Manual PDF page override `(text_id, 1-based page)` set by the page
    /// ‹ › buttons; ignored when its text id differs from the open text
    /// (mirrors the find/visual per-text id guards) and cleared on text
    /// switch. `None` = follow the page of `position_chars`.
    pub pdf_page_override: Option<(String, u32)>,
    /// Word-pagination page (1-based, production `readerPage`): the
    /// rendered token slice shows `words_per_page` words starting at
    /// `(page - 1) * words_per_page`. `page_text_id`/`page_wpp` guard
    /// re-derivation when the text or the pref changes.
    pub page: usize,
    pub page_text_id: Option<String>,
    pub page_wpp: i64,
    /// PDF page-image zoom (production `readerPdfZoom`, persisted in
    /// `ui-state.json`: 0.25..=3.0, step 0.15; not exported as a pref).
    pub pdf_zoom: f64,
    /// PDF view mode: "overlay" (page image + page segment only) or
    /// "text" (clean text only, no page image); production
    /// `readerPdfViewMode`, session-only here.
    pub pdf_view_mode: String,
    /// OCR page-text correction dialog (production `ocr-correction.ts`,
    /// page mode): the draft is keyed by `(text_id, page)` and only
    /// re-initialized from the page segment when that key changes, so
    /// typing in the multiline edit is never clobbered by a re-render.
    /// `original` is the segment the draft started from (save is a no-op
    /// when they are equal). Cleared on save/cancel/close.
    pub ocr_correction_open: bool,
    pub ocr_correction_text_id: Option<String>,
    pub ocr_correction_page: u32,
    pub ocr_correction_draft: String,
    pub ocr_correction_original: String,
    pub ocr_correction_focus_pending: bool,
    /// Sentence mode (production `findPdfSentenceRange`): byte range of
    /// the sentence being edited within `ocr_correction_segment`;
    /// `None` = whole-page mode. The segment snapshot is kept so Save
    /// can splice the edited sentence back into exactly the text the
    /// range was computed from.
    pub ocr_correction_sentence: Option<(usize, usize)>,
    pub ocr_correction_segment: String,
    /// Quick per-word PDF OCR action context for the currently selected PDF word.
    pub pdf_selected_word_ctx: Option<PdfSelectedWordCtx>,
    pub pdf_quick_edit_target: Option<(String, u32, usize)>,
    pub pdf_quick_edit_draft: String,
    pub pdf_quick_edit_focus_pending: bool,
    pub pending_quick_pdf_action: Option<QuickPdfWordAction>,
    pub pending_select_pdf_word: Option<(String, u32, usize)>,
    /// Interactive visual PDF OCR bounding-box editor (active for one page).
    pub ocr_box_editor: Option<OcrBoxEditorState>,
    /// Wikipedia image picker for the selected word (production word
    /// panel `search-image` / `renderImageSearch`): up to 3 thumbnail
    /// candidates from the shared flashcards fetcher; picking one stores
    /// its 300px `thumbnail.source` into the snapshotted entry.
    pub image_picker_open: bool,
    pub image_picker_key: Option<String>,
    pub image_picker_lang: Option<String>,
    pub image_picker_word: String,
    pub image_picker_candidates: Vec<String>,
    pub image_picker_loading: bool,
    pub image_picker_error: bool,
    pub image_picker_receiver: Option<mpsc::Receiver<Result<Vec<String>, String>>>,
    /// Cached Tier 1 (tokenized) + Tier 2 (vocab/stats overlay) document.
    doc_cache: Option<Arc<CachedReaderDoc>>,
    /// Virtualized per-paragraph layout cache powering both paged and continuous modes.
    para_layout_cache: Option<ParagraphLayoutCache>,
    next_doc_rev: u64,
    /// Last word key rendered in the word panel (resets panel scroll on change).
    last_word_panel_key: Option<String>,
    /// One-shot vertical scroll offset override for continuous-mode jumps / PageUp / PageDown.
    pending_scroll_offset: Option<f32>,
    /// Pending relative scroll delta (PageUp/PageDown in continuous mode).
    pending_scroll_delta: f32,
    /// One-shot scroll offset delta compensating for measured paragraph heights above the viewport.
    scroll_compensation_dy: f32,
    /// Last viewport height observed in the reader scroll area.
    last_viewport_height: f32,
    /// Whether the desktop right-column keyboard shortcuts card is expanded.
    pub shortcuts_expanded: bool,
    /// User explicitly collapsed the Keyboard Shortcuts card while no word was selected.
    pub shortcuts_collapsed_empty: bool,
    /// Guard for optional `WORDHUNTER_NATIVE_SELECT_FIRST_WORD=1` screenshot helper.
    auto_selected_initial: bool,
    /// Bookmarks modal dialog (classic `#reader-bookmarks-dialog` parity).
    pub bookmarks_modal_open: bool,
    pub bookmark_pending_pos: Option<PendingBookmarkPos>,
    pub bookmark_editing_id: Option<String>,
    pub bookmark_draft_label: String,
    pub bookmark_draft_color: String,
    /// Context/sentence translation state inside Word Panel `"context"`.
    pub context_tx_gen: u64,
    pub context_translation: Option<String>,
    pub context_translation_error: Option<String>,
    pub context_translating_for: Option<String>,
    context_tx_rx: Option<mpsc::Receiver<(u64, String, Result<String, String>)>>,
    /// One-shot focus requests for `Ctrl+B` (book selector) and `Ctrl+G` (page jump).
    pub book_selector_focus_pending: bool,
    pub page_input_focus_pending: bool,
    /// In-place word edit modal (opened from Word Panel Edit button).
    pub edit_modal_open: bool,
    pub edit_modal_key: String,
    pub edit_modal_lang: String,
    pub edit_modal_word: String,
    pub edit_modal_article: String,
    pub edit_modal_status: VocabStatus,
    pub edit_modal_translation: String,
    pub edit_modal_example: String,
    pub edit_modal_note: String,
    /// In-place word delete confirmation modal (opened when entry has progress).
    pub delete_confirm_open: bool,
    pub delete_confirm_key: String,
    pub delete_confirm_lang: String,
    pub delete_confirm_word: String,
    /// Pocket / Android bottom-sheet state and measured gesture rects.
    pub pocket_sheet_expanded: bool,
    pub pocket_sheet_drag_dy: Option<f32>,
    pub pocket_sheet_rect: Option<egui::Rect>,
    pub pocket_sheet_scroll_y: f32,
    pub pocket_sheet_scroll_max_y: f32,
    pub desktop_word_panel_rect: Option<egui::Rect>,
    pub reader_body_rect: Option<egui::Rect>,
    pub bookmark_tabs_rect: Option<egui::Rect>,
    /// Arrival pulse highlight `(char_offset, started_at)` after bookmark jump / resume.
    pub arrival_pulse: Option<(usize, Instant)>,
    /// Lock scroll overwrite for N frames while virtualized paragraphs measure.
    pub scroll_restore_lock_frames: u8,
    /// Non-polluting transient multi-word selection `(start_ord, end_ord)`.
    pub transient_range: Option<(usize, usize)>,
    /// 350ms debounced Word Panel save deadline.
    pub panel_save_due: Option<Instant>,
    /// Tracks whether Android keep-screen-on / TTS notification are currently active
    /// so JNI calls only fire on state transitions.
    pub tts_android_active_effects: bool,
    /// Snapshot `(scroll_y, max_y)` when a touch begins inside the Pocket bottom sheet.
    pub pocket_sheet_touch_start_scroll: Option<(f32, f32)>,
    /// True while an active touch drag is resizing the Pocket bottom sheet vertically.
    pub pocket_sheet_touch_dragging_height: bool,
    /// Last saved intra-paragraph scroll fraction for continuous scroll resume.
    pub last_scrolled_sub_frac: f32,
    /// Single-fire guard so holding a long-press only triggers once per touch.
    pub long_press_fired: bool,
    /// Smoothly animated Pocket Word Sheet height fraction.
    pub pocket_sheet_frac_anim: crate::anim::Tween,
    /// Synchronized YouTube video player UI state.
    pub video_auto_follow: bool,
    pub video_size_mode: u8,
    pub video_last_follow_para: Option<usize>,
    pub video_last_saved_pos: f64,
    pub video_scrub_draft: Option<f64>,
    pub video_last_id: Option<String>,
    video_sub_fetch_rx: Option<
        mpsc::Receiver<(
            String,
            Result<crate::import_formats::YtFetchedVideo, String>,
        )>,
    >,
    /// Desktop mouse-drag text selection (multi-word / multi-paragraph copy).
    pub text_sel_anchor: Option<TextCursorPos>,
    pub text_sel_head: Option<TextCursorPos>,
    pub text_sel_dragging: bool,
    pub text_sel_press_pos: Option<egui::Pos2>,
    pub text_sel_press_cursor: Option<TextCursorPos>,
    pub text_sel_just_finished: bool,
    pub bookmark_focus_pending: bool,
    #[cfg(target_os = "android")]
    pub image_upload_rx: Option<mpsc::Receiver<Result<String, String>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextCursorPos {
    pub para_idx: usize,
    pub char_idx: usize,
}

fn normalized_text_selection(r: &ReaderState) -> Option<(TextCursorPos, TextCursorPos)> {
    match (r.text_sel_anchor, r.text_sel_head) {
        (Some(a), Some(b)) if a != b => Some(if a <= b { (a, b) } else { (b, a) }),
        _ => None,
    }
}

fn clear_text_selection(r: &mut ReaderState) {
    r.text_sel_anchor = None;
    r.text_sel_head = None;
    r.text_sel_dragging = false;
    r.text_sel_press_pos = None;
    r.text_sel_press_cursor = None;
    r.text_sel_just_finished = false;
}

fn extract_text_selection(
    tokenized: &[Vec<TokenInfo>],
    lo: TextCursorPos,
    hi: TextCursorPos,
) -> String {
    if tokenized.is_empty() {
        return String::new();
    }
    let last_p = hi.para_idx.min(tokenized.len() - 1);
    if lo.para_idx > last_p {
        return String::new();
    }
    let mut parts: Vec<String> = Vec::new();
    for (p, tokens) in tokenized.iter().enumerate().take(last_p + 1).skip(lo.para_idx) {
        let start_c = if p == lo.para_idx { lo.char_idx } else { 0 };
        let end_c = if p == hi.para_idx {
            hi.char_idx
        } else {
            usize::MAX
        };
        let mut buf = String::new();
        for t in tokens {
            if t.kind == TokenKind::Image {
                continue;
            }
            if t.plain_char_end <= start_c || t.plain_char_start >= end_c {
                continue;
            }
            let skip = start_c.saturating_sub(t.plain_char_start);
            let take = end_c
                .saturating_sub(t.plain_char_start)
                .saturating_sub(skip);
            for ch in t.display.chars().skip(skip).take(take) {
                buf.push(ch);
            }
        }
        if !buf.is_empty() || (p > lo.para_idx && p < last_p) {
            parts.push(buf);
        }
    }
    parts.join("\n\n")
}

fn format_copied_status(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let preview = if collapsed.chars().count() > 64 {
        let cut: String = collapsed.chars().take(63).collect();
        format!("{cut}…")
    } else {
        collapsed
    };
    format!("Copied: {preview}")
}

impl ReaderState {
    pub fn clear_selection_and_caches(&mut self) {
        self.doc_cache = None;
        self.para_layout_cache = None;
        self.visual_positions.clear();
        self.visual_text_id = None;
        self.find_matches.clear();
        self.find_current = 0;
        self.find_text_id = None;
        self.pending_delete_key = None;
        self.review_revealed_for = None;
        self.review_completed_for = None;
        self.ai_note_choice = None;
        self.scroll_restored_for = None;
        self.last_scrolled_para = None;
        self.last_word_panel_key = None;
        self.pending_scroll_offset = None;
        self.pending_scroll_delta = 0.0;
        self.scroll_compensation_dy = 0.0;
        self.page_text_id = None;
        self.pdf_page_override = None;
        self.ai_text = None;
        self.context_tx_gen = self.context_tx_gen.wrapping_add(1);
        self.context_translation = None;
        self.context_translation_error = None;
        self.context_translating_for = None;
        self.context_tx_rx = None;
        self.edit_modal_open = false;
        self.delete_confirm_open = false;
        self.pocket_sheet_expanded = false;
        self.pocket_sheet_drag_dy = None;
        self.pocket_sheet_rect = None;
        self.pocket_sheet_scroll_y = 0.0;
        self.pocket_sheet_scroll_max_y = 0.0;
        self.reader_body_rect = None;
        self.bookmark_tabs_rect = None;
        self.arrival_pulse = None;
        self.scroll_restore_lock_frames = 2;
        self.transient_range = None;
        self.panel_save_due = None;
        #[cfg(target_os = "android")]
        if self.tts_android_active_effects {
            crate::android_jni::set_keep_screen_on(false);
            crate::android_jni::dismiss_tts_notification();
        }
        self.tts_android_active_effects = false;
        self.playback_follow_ordinal = None;
        self.playback_follow_refine = false;
        self.pocket_sheet_touch_start_scroll = None;
        self.pocket_sheet_touch_dragging_height = false;
        self.last_scrolled_sub_frac = 0.0;
        self.long_press_fired = false;
        self.pdf_selected_word_ctx = None;
        self.pdf_quick_edit_target = None;
        self.pdf_quick_edit_draft.clear();
        self.pdf_quick_edit_focus_pending = false;
        self.pending_quick_pdf_action = None;
        self.pending_select_pdf_word = None;
        self.ocr_box_editor = None;
        clear_text_selection(self);
    }
}

#[derive(Debug, Clone)]
pub struct PendingBookmarkPos {
    pub offset: usize,
    pub word_index: Option<usize>,
    pub page: usize,
    pub anchor_word: Option<String>,
    pub anchor_before: Option<String>,
    pub anchor_after: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PdfSelectedWordCtx {
    pub text_id: String,
    pub page: u32,
    pub word_index: usize,
    pub word_count: usize,
    pub word_text: String,
    pub prev_word_text: Option<String>,
    pub next_word_text: Option<String>,
    pub merged_prev_preview: Option<String>,
    pub merged_next_preview: Option<String>,
}

#[derive(Debug, Clone)]
pub enum QuickPdfWordAction {
    MergePrev,
    MergeNext,
    EditText(String),
    OpenBoxEditor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OcrEditTool {
    Select,
    MoveAll,
    AddBox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OcrResizeHandle {
    Nw,
    N,
    Ne,
    E,
    Se,
    S,
    Sw,
    W,
}

#[derive(Debug, Clone)]
struct OcrBoxSnapshot {
    boxes: Vec<crate::model::OcrWordBox>,
    segment: String,
    selected: Option<usize>,
}

#[derive(Debug, Clone)]
enum OcrDragOp {
    MoveBox {
        index: usize,
        start_page_pos: egui::Pos2,
        orig_x: f64,
        orig_y: f64,
        pushed_undo: bool,
    },
    ResizeBox {
        index: usize,
        handle: OcrResizeHandle,
        start_page_pos: egui::Pos2,
        orig_rect: (f64, f64, f64, f64),
        pushed_undo: bool,
    },
    MoveAll {
        start_page_pos: egui::Pos2,
        orig_positions: Vec<(f64, f64)>,
        last_delta: (f64, f64),
        pushed_undo: bool,
    },
    DrawNew {
        start_page_pos: egui::Pos2,
        current_page_pos: egui::Pos2,
    },
}

#[derive(Debug, Clone)]
pub struct OcrBoxEditorState {
    pub text_id: String,
    pub page: u32,
    pub page_width: f64,
    pub page_height: f64,
    pub boxes: Vec<crate::model::OcrWordBox>,
    pub segment: String,
    pub selected: Option<usize>,
    pub tool: OcrEditTool,
    drag: Option<OcrDragOp>,
    undo_stack: Vec<OcrBoxSnapshot>,
    redo_stack: Vec<OcrBoxSnapshot>,
    pub dirty: bool,
    pub word_draft: String,
    pub word_draft_for: Option<usize>,
    pub focus_word_input: bool,
    pub confirm_discard: bool,
}

impl OcrBoxEditorState {
    fn snapshot(&self) -> OcrBoxSnapshot {
        OcrBoxSnapshot {
            boxes: self.boxes.clone(),
            segment: self.segment.clone(),
            selected: self.selected,
        }
    }

    fn push_undo(&mut self) {
        self.undo_stack.push(self.snapshot());
        if self.undo_stack.len() > 64 {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(self.snapshot());
        self.boxes = prev.boxes;
        self.segment = prev.segment;
        self.selected = prev.selected.filter(|&i| i < self.boxes.len());
        self.word_draft_for = None;
        self.sync_word_draft();
        self.dirty = true;
        true
    }

    fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(self.snapshot());
        self.boxes = next.boxes;
        self.segment = next.segment;
        self.selected = next.selected.filter(|&i| i < self.boxes.len());
        self.word_draft_for = None;
        self.sync_word_draft();
        self.dirty = true;
        true
    }

    fn sync_word_draft(&mut self) {
        if self.word_draft_for != self.selected {
            self.word_draft_for = self.selected;
            self.word_draft = self
                .selected
                .and_then(|i| self.boxes.get(i))
                .map(|b| b.text.clone())
                .unwrap_or_default();
        }
    }
}

/// Word-panel text fields addressable by keyboard focus shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WordPanelField {
    Article,
    Translation,
    Note,
    Example,
}

/// Stable egui ids for the word-panel TextEdits (`TextEdit::id` exists in
/// egui 0.38.1, widgets/text_edit/builder.rs; `Id::unique` is the
/// non-deprecated name for the old `Id::new` root-id constructor).
/// Stable ids are enough for focus requests and for recognising
/// panel-edit focus (Escape/Ctrl+Enter).
/// Stable egui id of the find bar's TextEdit (same `Id::unique` pattern
/// as the word-panel edits; used for focus checks and Escape handling).
fn find_edit_id() -> egui::Id {
    egui::Id::unique("reader-find")
}

/// Stable egui id of the OCR correction dialog's TextEdit.
fn ocr_correction_edit_id() -> egui::Id {
    egui::Id::unique("reader-ocr-correction")
}

fn word_panel_edit_id(field: WordPanelField) -> egui::Id {
    match field {
        WordPanelField::Article => egui::Id::unique("reader-word-article"),
        WordPanelField::Translation => egui::Id::unique("reader-word-translation"),
        WordPanelField::Note => egui::Id::unique("reader-word-note"),
        WordPanelField::Example => egui::Id::unique("reader-word-example"),
    }
}

/// Resolve the best TTS language code for a book: prefer the book's own
/// language when explicit (not empty or `"other"`), falling back to the
/// active learning language.
fn tts_lang_for_book(book_lang: &str, prefs: &crate::model::Prefs) -> String {
    let trimmed = book_lang.trim();
    if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("other") {
        trimmed.to_string()
    } else {
        crate::model::effective_learning_language(prefs)
    }
}

/// Extract a YouTube video ID from a document without scanning whole multi-MB
/// book bodies every frame (only checks `content` when the doc is a YouTube
/// item or short single-URL text).
fn extract_doc_youtube_id(
    text_kind: &str,
    source_url: &str,
    page_url: &str,
    content: &str,
) -> Option<String> {
    crate::import_formats::extract_youtube_video_id(source_url)
        .or_else(|| crate::import_formats::extract_youtube_video_id(page_url))
        .or_else(|| {
            if text_kind.eq_ignore_ascii_case("youtube") || content.len() <= 512 {
                crate::import_formats::extract_youtube_video_id(content)
            } else {
                None
            }
        })
}

/// One word's position in the laid-out text: paragraph index, visual row
/// within that paragraph's galley, and x of its first glyph in galley
/// coordinates (comparable across paragraphs: same scroll width, x from 0).
#[derive(Debug, Clone, Copy)]
pub struct VisualPos {
    para: usize,
    row: usize,
    x: f32,
}

impl Default for ReaderState {
    fn default() -> Self {
        // Like production, the word panel is visible by default (with a
        // placeholder until a word is clicked); the toolbar checkbox hides it.
        ReaderState {
            show_word_panel: true,
            position_chars: 0,
            scroll_restored_for: None,
            last_scrolled_para: None,
            scroll_save_due: None,
            nav_ordinal: None,
            nav_scroll_para: None,
            phrase_anchor: None,
            ai_loading: false,
            ai_text: None,
            ai_receiver: None,
            ai_for_key: None,
            ai_for_lang: None,
            ai_note_choice: None,
            tts_player: crate::tts::TtsPlayer::new(),
            tts_queue: VecDeque::new(),
            tts_receiver: None,
            playback: None,
            playback_ordinal: None,
            playback_follow_ordinal: None,
            playback_follow_refine: false,
            focus_field: None,
            ai_explain_pending: false,
            ai_auto_triggered_for: None,
            pending_delete_key: None,
            visual_positions: Vec::new(),
            visual_text_id: None,
            find_open: false,
            find_query: String::new(),
            find_matches: Vec::new(),
            find_current: 0,
            find_text_id: None,
            find_focus_pending: false,
            translate_receiver: None,
            translate_loading: false,
            translate_for_key: None,
            translate_for_lang: None,
            translate_for_target: None,
            translate_for_provider: None,
            translate_overwrite: false,
            translate_pending_for: None,

            review_revealed_for: None,
            review_completed_for: None,
            pdf_page_override: None,
            page: 1,
            page_text_id: None,
            page_wpp: 0,
            pdf_zoom: 1.0,
            pdf_view_mode: "overlay".to_string(),
            ocr_correction_open: false,
            ocr_correction_text_id: None,
            ocr_correction_page: 0,
            ocr_correction_draft: String::new(),
            ocr_correction_original: String::new(),
            ocr_correction_focus_pending: false,
            ocr_correction_sentence: None,
            ocr_correction_segment: String::new(),
            pdf_selected_word_ctx: None,
            pdf_quick_edit_target: None,
            pdf_quick_edit_draft: String::new(),
            pdf_quick_edit_focus_pending: false,
            pending_quick_pdf_action: None,
            pending_select_pdf_word: None,
            ocr_box_editor: None,
            image_picker_open: false,
            image_picker_key: None,
            image_picker_lang: None,
            image_picker_word: String::new(),
            image_picker_candidates: Vec::new(),
            image_picker_loading: false,
            image_picker_error: false,
            image_picker_receiver: None,
            doc_cache: None,
            para_layout_cache: None,
            next_doc_rev: 1,
            last_word_panel_key: None,
            pending_scroll_offset: None,
            pending_scroll_delta: 0.0,
            scroll_compensation_dy: 0.0,
            last_viewport_height: 500.0,
            shortcuts_expanded: false,
            shortcuts_collapsed_empty: false,
            auto_selected_initial: false,
            bookmarks_modal_open: false,
            bookmark_pending_pos: None,
            bookmark_editing_id: None,
            bookmark_draft_label: String::new(),
            bookmark_draft_color: "amber".to_string(),
            bookmark_focus_pending: false,
            #[cfg(target_os = "android")]
            image_upload_rx: None,
            context_tx_gen: 1,
            context_translation: None,
            context_translation_error: None,
            context_translating_for: None,
            context_tx_rx: None,
            book_selector_focus_pending: false,
            page_input_focus_pending: false,
            edit_modal_open: false,
            edit_modal_key: String::new(),
            edit_modal_lang: String::new(),
            edit_modal_word: String::new(),
            edit_modal_article: String::new(),
            edit_modal_status: VocabStatus::New,
            edit_modal_translation: String::new(),
            edit_modal_example: String::new(),
            edit_modal_note: String::new(),
            delete_confirm_open: false,
            delete_confirm_key: String::new(),
            delete_confirm_lang: String::new(),
            delete_confirm_word: String::new(),
            pocket_sheet_expanded: false,
            pocket_sheet_drag_dy: None,
            pocket_sheet_rect: None,
            pocket_sheet_scroll_y: 0.0,
            pocket_sheet_scroll_max_y: 0.0,
            desktop_word_panel_rect: None,
            reader_body_rect: None,
            bookmark_tabs_rect: None,
            arrival_pulse: None,
            scroll_restore_lock_frames: 2,
            transient_range: None,
            panel_save_due: None,
            tts_android_active_effects: false,
            pocket_sheet_touch_start_scroll: None,
            pocket_sheet_touch_dragging_height: false,
            last_scrolled_sub_frac: 0.0,
            long_press_fired: false,
            pocket_sheet_frac_anim: crate::anim::Tween::new(0.44),
            video_auto_follow: true,
            video_size_mode: 0,
            video_last_follow_para: None,
            video_last_saved_pos: -1.0,
            video_scrub_draft: None,
            video_last_id: None,
            video_sub_fetch_rx: None,
            text_sel_anchor: None,
            text_sel_head: None,
            text_sel_dragging: false,
            text_sel_press_pos: None,
            text_sel_press_cursor: None,
            text_sel_just_finished: false,
        }
    }
}

/// Fast non-cryptographic content fingerprint for cache invalidation without cloning text.
fn fast_content_hash(s: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let bytes = s.as_bytes();
    bytes.len().hash(&mut h);
    if bytes.len() <= 4096 {
        bytes.hash(&mut h);
    } else {
        bytes[..1024].hash(&mut h);
        let mid = bytes.len() / 2;
        bytes[mid - 512..mid + 512].hash(&mut h);
        bytes[bytes.len() - 1024..].hash(&mut h);
    }
    h.finish()
}

/// Tier 1 (tokenized structure) + Tier 2 (vocab overlay & stats) cache for the open text.
#[derive(Debug, Clone)]
struct CachedReaderDoc {
    text_id: String,
    lang: String,
    algorithm: String,
    is_builtin: bool,
    content_len: usize,
    content_hash: u64,
    doc_rev: u64,
    vocab_data_rev: u64,
    vocab_lang: String,
    vocab_rev: u64,
    title: String,
    author: String,
    text_kind: String,
    source_path: String,
    source_url: String,
    page_url: String,
    content: String,
    paragraph_ranges: Vec<(usize, usize)>,
    paragraph_char_offsets: Vec<usize>,
    tokenized: Vec<Vec<TokenInfo>>,
    unique_keys: Vec<String>,
    word_key_ids: Vec<u32>,
    unique_total: usize,
    occurrence_total: usize,
    known_ignored_count: usize,
    learning_count: usize,
    new_count: usize,
    word_positions: Vec<(usize, usize)>,
    paragraph_word_offsets: Vec<usize>,
    para_token_starts: Vec<usize>,
    word_token_global: Vec<usize>,
    total_tokens: usize,
    total_chars: usize,
}

const PARA_LRU_CAPACITY: usize = 160;
const PARA_OVERSCAN_PX: f32 = 450.0;

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParaLayoutKey {
    text_id: String,
    doc_rev: u64,
    continuous_mode: bool,
    page: usize,
    words_per_page: i64,
    wrap_width_q: i32,
    font_size_bits: u32,
    font_family_id: u8,
    text_smoothing_id: u8,
    line_height_bits: u32,
    justify: bool,
    pdf_segment_range: Option<(usize, usize)>,
    ppp_bits: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParaPaintKey {
    vocab_rev: u64,
    theme: String,
    hide_known_ignored: bool,
    highlight_new: bool,
    highlight_tokens: bool,
    underline_style: String,
    token_colors_sig: u64,
    tts_word_highlight: bool,
    find_sig: u64,
}

#[derive(Debug, Clone, Copy)]
struct TokenDecor {
    x0: f32,
    x1: f32,
    baseline_y: f32,
    ascent: f32,
    row_top: f32,
    row_bottom: f32,
    color: egui::Color32,
}

enum CachedParaSegment {
    Text {
        lo: usize,
        hi: usize,
        seg_start_char: usize,
        galley: Arc<egui::Galley>,
        size: egui::Vec2,
        decorations: Vec<TokenDecor>,
        selected_rects: Vec<(egui::Rect, egui::Color32)>,
    },
    Image {
        token_idx: usize,
        image_name: String,
    },
}

struct CachedParaEntry {
    segments: Vec<CachedParaSegment>,
    height: f32,
}

struct ParagraphLayoutCache {
    layout_key: ParaLayoutKey,
    paint_key: ParaPaintKey,
    /// `(p_idx, lo, hi)` for every visible paragraph in reading order.
    slots: Vec<(usize, usize, usize)>,
    para_to_slot: std::collections::HashMap<usize, usize>,
    heights: Vec<f32>,
    measured: Vec<bool>,
    y_offsets: Vec<f32>,
    para_gap: f32,
    total_height: f32,
    lru: std::collections::HashMap<usize, (u64, CachedParaEntry)>,
    tick: u64,
    last_selected_key: Option<String>,
    last_nav_ordinal: Option<usize>,
    last_phrase_range: Option<(usize, usize)>,
    last_playback_ordinal: Option<usize>,
}

impl std::fmt::Debug for ParagraphLayoutCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParagraphLayoutCache")
            .field("slots", &self.slots.len())
            .field("cached", &self.lru.len())
            .field("total_height", &self.total_height)
            .finish()
    }
}

impl ParagraphLayoutCache {
    fn rebuild_offsets_from(&mut self, start_slot: usize) {
        let mut y = if start_slot == 0 {
            0.0
        } else {
            self.y_offsets[start_slot - 1] + self.heights[start_slot - 1] + self.para_gap
        };
        for i in start_slot..self.slots.len() {
            self.y_offsets[i] = y;
            y += self.heights[i] + self.para_gap;
        }
        self.total_height = y;
    }

    fn slot_at_y(&self, y: f32) -> usize {
        if self.slots.is_empty() {
            return 0;
        }
        match self.y_offsets.binary_search_by(|off| {
            off.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
        }) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        }
    }

    fn insert_lru(&mut self, slot: usize, entry: CachedParaEntry) {
        self.tick = self.tick.wrapping_add(1);
        let t = self.tick;
        self.lru.insert(slot, (t, entry));
        if self.lru.len() > PARA_LRU_CAPACITY {
            if let Some(evict) = self
                .lru
                .iter()
                .min_by_key(|(_, (at, _))| *at)
                .map(|(k, _)| *k)
            {
                self.lru.remove(&evict);
            }
        }
    }
}

fn color_sig(c: egui::Color32, h: &mut std::collections::hash_map::DefaultHasher) {
    c.to_array().hash(h);
}

#[allow(clippy::too_many_arguments)]
fn build_cached_reader_doc(
    text_id: String,
    lang: String,
    algorithm: String,
    is_builtin: bool,
    title: String,
    author: String,
    text_kind: String,
    source_path: String,
    source_url: String,
    page_url: String,
    content: String,
    doc_rev: u64,
) -> CachedReaderDoc {
    let content_len = content.len();
    let content_hash = fast_content_hash(&content);
    let mut paragraph_ranges: Vec<(usize, usize)> = Vec::new();
    let mut paragraph_char_offsets: Vec<usize> = Vec::new();
    let mut tokenized: Vec<Vec<TokenInfo>> = Vec::new();
    let mut unique_keys: Vec<String> = Vec::new();
    let mut key_to_id: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    let mut word_key_ids: Vec<u32> = Vec::new();
    let mut word_positions: Vec<(usize, usize)> = Vec::new();
    let mut paragraph_word_offsets: Vec<usize> = Vec::new();
    let mut para_token_starts: Vec<usize> = Vec::new();
    let mut word_token_global: Vec<usize> = Vec::new();

    let mut byte_cursor = 0usize;
    let mut char_offset = 0usize;
    let mut next_word_ordinal = 0usize;
    let mut token_acc = 0usize;

    for (p_idx, paragraph) in content.split('\n').enumerate() {
        let p_start = byte_cursor;
        let p_end = p_start + paragraph.len();
        byte_cursor = p_end + 1;
        paragraph_ranges.push((p_start, p_end));
        paragraph_char_offsets.push(char_offset);
        char_offset += paragraph.chars().count() + 1;
        paragraph_word_offsets.push(word_positions.len());
        para_token_starts.push(token_acc);

        let mut tokens: Vec<TokenInfo> = Vec::new();
        let stripped = tokenizer::strip_format_markers(paragraph);
        let mut byte_of_char: Vec<usize> = paragraph.char_indices().map(|(b, _)| b).collect();
        byte_of_char.push(paragraph.len());
        let orig_total_chars = byte_of_char.len() - 1;
        let plain_para: &str = &stripped.plain;
        let mut char_pos = 0usize;
        tokenizer::for_each_token(plain_para, &lang, Some(&algorithm), |kind, token| {
            let display = if kind == TokenKind::Image {
                format!("[IMG:{token}]")
            } else {
                token.to_string()
            };
            let char_len = display.chars().count();
            let key = if kind == TokenKind::Word {
                let k = tokenizer::vocabulary_word_key(token, &lang);
                let kid = if let Some(&id) = key_to_id.get(&k) {
                    id
                } else {
                    let id = unique_keys.len() as u32;
                    key_to_id.insert(k.clone(), id);
                    unique_keys.push(k.clone());
                    id
                };
                word_key_ids.push(kid);
                Some(k)
            } else {
                None
            };
            let plain_start = char_pos;
            let plain_end = char_pos + char_len;
            let orig_start = stripped
                .char_map
                .get(plain_start)
                .copied()
                .unwrap_or(orig_total_chars);
            let orig_end = if plain_end > plain_start {
                stripped
                    .char_map
                    .get(plain_end - 1)
                    .map(|c| c + 1)
                    .unwrap_or(orig_total_chars)
            } else {
                orig_start
            };
            let bold = tokenizer::format_span_covers(
                &stripped.spans,
                plain_start,
                plain_end,
                tokenizer::FormatKind::Bold,
            );
            let italic = tokenizer::format_span_covers(
                &stripped.spans,
                plain_start,
                plain_end,
                tokenizer::FormatKind::Italic,
            );
            let ordinal = if kind == TokenKind::Word {
                let ord = next_word_ordinal;
                next_word_ordinal += 1;
                word_positions.push((p_idx, tokens.len()));
                word_token_global.push(token_acc + tokens.len());
                Some(ord)
            } else {
                None
            };
            tokens.push(TokenInfo {
                text: token.to_string(),
                kind,
                display,
                byte_start: byte_of_char[orig_start.min(orig_total_chars)],
                byte_end: byte_of_char[orig_end.min(orig_total_chars)],
                char_start: orig_start,
                char_end: orig_end,
                key,
                phrase_key: None,
                status: None,
                repetition: 0,
                bold,
                italic,
                plain_char_start: plain_start,
                plain_char_end: plain_end,
                ordinal,
            });
            char_pos += char_len;
        });
        token_acc += tokens.len();
        tokenized.push(tokens);
    }

    let unique_total = unique_keys.len();
    let occurrence_total = word_positions.len();

    CachedReaderDoc {
        text_id,
        lang,
        algorithm,
        is_builtin,
        content_len,
        content_hash,
        doc_rev,
        vocab_data_rev: 0,
        vocab_lang: String::new(),
        vocab_rev: 0,
        title,
        author,
        text_kind,
        source_path,
        source_url,
        page_url,
        content,
        paragraph_ranges,
        paragraph_char_offsets,
        tokenized,
        unique_keys,
        word_key_ids,
        unique_total,
        occurrence_total,
        known_ignored_count: 0,
        learning_count: 0,
        new_count: occurrence_total,
        word_positions,
        paragraph_word_offsets,
        para_token_starts,
        word_token_global,
        total_tokens: token_acc,
        total_chars: char_offset.saturating_sub(1),
    }
}

fn refresh_reader_doc_vocab(
    doc: &mut CachedReaderDoc,
    profile: Option<&Profile>,
    lang: &str,
    data_rev: u64,
) {
    let mut resolved: Vec<(Option<VocabStatus>, i64)> = Vec::with_capacity(doc.unique_keys.len());
    for key in &doc.unique_keys {
        let entry = profile.and_then(|p| p.vocab.get(key));
        resolved.push((
            entry.map(|e| e.status),
            entry.map(|e| e.repetition).unwrap_or(0),
        ));
    }
    let (mut known_ignored, mut learning, mut new) = (0usize, 0usize, 0usize);
    for (&(p_idx, t_idx), &kid) in doc.word_positions.iter().zip(doc.word_key_ids.iter()) {
        let (status, rep) = resolved[kid as usize];
        let tok = &mut doc.tokenized[p_idx][t_idx];
        tok.status = status;
        tok.repetition = rep;
        match status {
            Some(VocabStatus::Known | VocabStatus::Ignored) => known_ignored += 1,
            Some(VocabStatus::Learning) => learning += 1,
            _ => new += 1,
        }
    }
    doc.known_ignored_count = known_ignored;
    doc.learning_count = learning;
    doc.new_count = new;
    // Overlay saved multi-word vocab phrases (zero allocation/work when none exist).
    let mut multiword_by_first: HashMap<String, Vec<(Vec<String>, String, VocabStatus, i64)>> =
        HashMap::new();
    if let Some(p) = profile {
        for (k, entry) in &p.vocab {
            if k.contains(' ') {
                let parts: Vec<String> = k
                    .split_whitespace()
                    .map(|w| tokenizer::vocabulary_word_key(w, lang))
                    .filter(|w| !w.is_empty())
                    .collect();
                if parts.len() >= 2 {
                    let first = parts[0].clone();
                    multiword_by_first.entry(first).or_default().push((
                        parts,
                        k.clone(),
                        entry.status,
                        entry.repetition,
                    ));
                }
            }
        }
    }
    for (&(p_idx, t_idx), _) in doc.word_positions.iter().zip(doc.word_key_ids.iter()) {
        doc.tokenized[p_idx][t_idx].phrase_key = None;
    }
    if !multiword_by_first.is_empty() {
        for list in multiword_by_first.values_mut() {
            list.sort_by_key(|(parts, _, _, _)| std::cmp::Reverse(parts.len()));
        }
        let n_words = doc.word_positions.len();
        let mut wi = 0usize;
        while wi < n_words {
            let (p_idx, t_idx) = doc.word_positions[wi];
            let Some(first_key) = doc.tokenized[p_idx][t_idx].key.as_deref() else {
                wi += 1;
                continue;
            };
            let Some(candidates) = multiword_by_first.get(first_key) else {
                wi += 1;
                continue;
            };
            let mut matched: Option<(usize, String, VocabStatus, i64)> = None;
            for (parts, full_key, st, rep) in candidates {
                let plen = parts.len();
                if wi + plen > n_words {
                    continue;
                }
                let ok = parts.iter().enumerate().all(|(offset, expected)| {
                    let (cp, ct) = doc.word_positions[wi + offset];
                    cp == p_idx && doc.tokenized[cp][ct].key.as_deref() == Some(expected.as_str())
                });
                if ok {
                    matched = Some((plen, full_key.clone(), *st, *rep));
                    break;
                }
            }
            if let Some((plen, full_key, st, rep)) = matched {
                for offset in 0..plen {
                    let (cp, ct) = doc.word_positions[wi + offset];
                    let tok = &mut doc.tokenized[cp][ct];
                    tok.phrase_key = Some(full_key.clone());
                    tok.status = Some(st);
                    tok.repetition = rep;
                }
                wi += plen;
            } else {
                wi += 1;
            }
        }
    }
    doc.vocab_data_rev = data_rev;
    doc.vocab_lang = lang.to_string();
    doc.vocab_rev = doc.vocab_rev.wrapping_add(1).max(1);
}

/// One sentence awaiting (or undergoing) TTS synthesis, with the global
/// word-token ordinal range it covers (for read-along highlighting).
#[derive(Debug, Clone)]
pub(crate) struct TtsJob {
    text: String,
    lang: String,
    token_range: (usize, usize),
    para_idx: usize,
    token_utf16_starts: Vec<usize>,
}

/// Synthesis output handed from the worker thread back to the UI thread.
#[derive(Debug)]
pub(crate) struct TtsAudio {
    mp3: Vec<u8>,
    job: TtsJob,
    /// Per-word timings from Edge TTS (`synthesize_timed`); empty when the
    /// backend reported none (read-along then interpolates, see pump_tts).
    timings: Vec<crate::tts::WordTiming>,
}

/// The sentence currently being played by the TTS player.
#[derive(Debug)]
pub(crate) struct Playback {
    started: Instant,
    #[cfg_attr(target_os = "android", allow(dead_code))]
    duration: f32,
    token_range: (usize, usize),
    /// Word timings of the playing sentence (spoken order); indexes map
    /// onto `token_range` by word order. Empty = duration interpolation.
    timings: Vec<crate::tts::WordTiming>,
    /// UTF-16 length of the spoken text (used for Android `onRangeStart` karaoke).
    #[allow(dead_code)]
    text_utf16_len: usize,
    /// Per-token UTF-16 start offsets within `job.text` for exact `onRangeStart` mapping.
    #[allow(dead_code)]
    token_utf16_starts: Vec<usize>,
    /// Speech rate factor for elapsed-time karaoke fallback when OEM TTS omits `onRangeStart`.
    #[allow(dead_code)]
    rate_factor: f32,
}

/// How strongly a token participates in the current find: the current
/// match gets the selection background, other matches an amber wash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FindState {
    None,
    Match,
    Current,
}

/// Pending find-bar button action, applied after the toolbar panel closes
/// (so the selection/scroll helpers can run with the document locals).
#[derive(Debug, Clone, Copy)]
enum FindAction {
    Next,
    Prev,
    Close,
}

/// One frame's worth of reader shortcut presses (production
/// `reader-keys.ts` semantics), read under the no-text-edit-focused guard.
struct KeyPresses {
    left: bool,
    right: bool,
    shift_left: bool,
    shift_right: bool,
    up: bool,
    down: bool,
    ctrl_home: bool,
    ctrl_end: bool,
    ctrl_space: bool,
    shift_space: bool,
    space: bool,
    digit_status: Option<VocabStatus>,
    // Production plain-letter / Ctrl-letter actions (reader-keys.ts):
    // e/n focus panel fields, m dictionary, y YouGlish, x delete word,
    // Ctrl+C copy word, Ctrl+E panel AI explain.
    key_e: bool,
    key_n: bool,
    key_m: bool,
    key_y: bool,
    key_x: bool,
    // b bookmark toggle, i image search, 5 accept smart suggestion
    // (production reader-keys.ts).
    key_b: bool,
    key_i: bool,
    key_5: bool,
    ctrl_c: bool,
    ctrl_e: bool,
    // In-text review (production reader-keys.ts): plain Enter reveals the
    // answer, digits 1-5 grade once revealed (taking precedence over the
    // 1-4 status digits and the '5' suggestion). Plain 'r' toggles review
    // mode — a native keyboard-accessibility addition (production toggles
    // via the settings checkbox only).
    key_r: bool,
    enter: bool,
    review_digit: Option<i32>,
    // Word-pagination page keys (production PageUp/PageDown).
    page_up: bool,
    page_down: bool,
}

/// Async decode+texture cache for book inline images
/// (`books/<id>/images/<name>` under the data dir), keyed by `(book_id, name, mtime, len)`
/// so edits/newly written background PNGs show up automatically without permanent blacklisting.
type BookImageKey = (String, String, u128, u64);
type BookImageReceiver = mpsc::Receiver<Option<(u32, u32, Vec<u8>)>>;

#[derive(Default)]
struct BookImageCache {
    textures: std::collections::HashMap<BookImageKey, egui::TextureHandle>,
    pending: std::collections::HashMap<BookImageKey, BookImageReceiver>,
}

fn book_image_cache() -> &'static std::sync::Mutex<BookImageCache> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<BookImageCache>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(BookImageCache::default()))
}

pub fn invalidate_book_images(book_id: &str) {
    let mut cache = book_image_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.textures.retain(|k, _| k.0 != book_id);
    cache.pending.retain(|k, _| k.0 != book_id);
}

/// Cached texture for a book image, spawning the decode worker on
/// first sight. `None` while loading, after a failure, or when the
/// asset name/path is invalid (production `serve_media` rejects).
fn book_image_texture(
    ui: &egui::Ui,
    data_dir: &std::path::Path,
    records_dir: Option<&std::path::Path>,
    book_id: &str,
    name: &str,
) -> Option<egui::TextureHandle> {
    let primary = crate::store::book_image_path(data_dir, book_id, name);
    let path = match primary {
        Some(p) if p.is_file() => p,
        fallback => {
            let mirrored = records_dir.and_then(|rdir| {
                let live_dir = crate::store::live_data_dir_from_records_dir(rdir);
                crate::store::book_image_path(&live_dir, book_id, name).filter(|p| p.is_file())
            });
            mirrored.or(fallback)?
        }
    };
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let len = meta.len();
    let key: BookImageKey = (book_id.to_string(), name.to_string(), mtime_nanos, len);
    let mut cache = book_image_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(texture) = cache.textures.get(&key) {
        return Some(texture.clone());
    }
    let mut ready: Option<Option<(u32, u32, Vec<u8>)>> = None;
    if let Some(rx) = cache.pending.get(&key) {
        match rx.try_recv() {
            Ok(decoded) => ready = Some(decoded),
            Err(mpsc::TryRecvError::Empty) => {
                ui.ctx().request_repaint_after_secs(0.25);
            }
            Err(mpsc::TryRecvError::Disconnected) => ready = Some(None),
        }
    }
    match ready {
        Some(Some((width, height, rgba))) => {
            let color_image =
                egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &rgba);
            let texture = ui.ctx().load_texture(
                format!("book-image:{}:{}:{}:{}", key.0, key.1, key.2, key.3),
                color_image,
                egui::TextureOptions::default(),
            );
            cache.pending.remove(&key);
            cache
                .textures
                .retain(|k, _| !(k.0 == key.0 && k.1 == key.1 && k != &key));
            if cache.textures.len() >= 64 {
                if let Some(evict) = cache.textures.keys().next().cloned() {
                    cache.textures.remove(&evict);
                }
            }
            cache.textures.insert(key.clone(), texture.clone());
            Some(texture)
        }
        Some(None) => {
            cache.pending.remove(&key);
            None
        }
        None => {
            if !cache.pending.contains_key(&key) {
                let (tx, rx) = mpsc::channel();
                cache.pending.insert(key.clone(), rx);
                std::thread::spawn(move || {
                    let decoded = (|| {
                        if len > crate::store::MAX_BOOK_IMAGE_BYTES {
                            return None;
                        }
                        let bytes = std::fs::read(&path).ok()?;
                        let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
                        Some((img.width(), img.height(), img.into_raw()))
                    })();
                    let _ = tx.send(decoded);
                });
            }
            ui.ctx().request_repaint_after_secs(0.15);
            None
        }
    }
}

fn book_image_is_pending(text_id: &str, name: &str) -> bool {
    let cache = book_image_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache
        .pending
        .keys()
        .any(|k| k.0 == text_id && k.1 == name)
}

/// One token of a paragraph, with ranges in both bytes (for slicing the
/// paragraph) and chars (for mapping `CCursor` hit-test results).
#[derive(Debug, Clone)]
struct TokenInfo {
    text: String,
    kind: TokenKind,
    /// Text as shown in the layout job (images are re-wrapped in `[IMG:…]`).
    display: String,
    byte_start: usize,
    byte_end: usize,
    char_start: usize,
    char_end: usize,
    key: Option<String>,
    phrase_key: Option<String>,
    status: Option<VocabStatus>,
    /// Vocab repetition count (0 when untracked) for dynamic
    /// learning-color level resolution (production `getSrsLevel`).
    repetition: i64,
    /// Inline format markers covering this token in the stripped
    /// plain text (production `**bold**` / `*italic*` spans).
    bold: bool,
    italic: bool,
    /// Token range in stripped-plain char coords (galley/click
    /// mapping); `char_start`/`char_end` above stay original-text
    /// coords for offsets/bookmarks.
    plain_char_start: usize,
    plain_char_end: usize,
    /// Global WORD-token ordinal (reading order across paragraphs);
    /// `None` for non-word tokens.
    ordinal: Option<usize>,
}

/// Status token colors resolved once per frame from the color prefs
/// (production `--token-*-bg` + `--learning-lvl-*-bg` variables),
/// falling back to the theme tokens for invalid values.
#[derive(Debug, Clone)]
struct TokenColors {
    new: egui::Color32,
    learning: egui::Color32,
    known: egui::Color32,
    ignored: egui::Color32,
    learning_levels: [egui::Color32; 5],
    dynamic: bool,
}

fn resolve_token_colors(
    prefs: &crate::model::Prefs,
    tokens: &crate::app::ThemeTokens,
) -> TokenColors {
    let levels = crate::model::normalize_learning_colors(&prefs.learning_colors);
    let mut learning_levels = [tokens.amber; 5];
    for (i, hex) in levels.iter().enumerate() {
        let fallback =
            crate::app::parse_hex_color(crate::model::DEFAULT_LEARNING_COLORS[i], tokens.amber);
        learning_levels[i] = crate::app::parse_hex_color(hex, fallback);
    }
    TokenColors {
        new: crate::app::parse_hex_color(&prefs.color_new, tokens.red),
        learning: crate::app::parse_hex_color(&prefs.color_learning, tokens.amber),
        known: crate::app::parse_hex_color(&prefs.color_known, tokens.green),
        ignored: crate::app::parse_hex_color(&prefs.color_ignored, egui::Color32::from_gray(110)),
        learning_levels,
        dynamic: prefs.dynamic_learning_colors,
    }
}

struct ClickedWord {
    token: String,
    paragraph: String,
    byte_start: usize,
    byte_end: usize,
    paragraph_char_offset: usize,
    /// Flattened WORD-token ordinal (see `ReaderState::nav_ordinal`).
    ordinal: Option<usize>,
    /// Saved multi-word vocab phrase key covering this token, if any.
    phrase_key: Option<String>,
}

/// Open a URL with the platform handler after scheme validation (issue #93).
pub fn open_url(url: &str) -> bool {
    let url = url.trim();
    if !crate::app::is_allowed_external_url(url) {
        return false;
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .spawn()
            .is_ok()
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(url).spawn().is_ok()
    }
    #[cfg(target_os = "linux")]
    {
        Command::new("xdg-open").arg(url).spawn().is_ok()
    }
    #[cfg(target_os = "android")]
    {
        // ACTION_VIEW intent via the JNI bridge (production
        // MainActivity.openUrl semantics incl. scheme allowlist).
        crate::android_jni::open_url_android(url)
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "linux",
        target_os = "android"
    )))]
    {
        let _ = url;
        false
    }
}

fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for &b in value.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Translate `text` from `src_lang` to `target_lang` with the configured
/// provider ("google" / "deepl" / "lmstudio"; empty means google).
/// Request/response shapes mirror production `external_translator.rs`,
/// including LM Studio's local-only endpoint + explicit-model guards
/// and the slow (180s) LM Studio timeout. Language codes keep their
/// region suffixes (EN-GB/ZH-HANT/PT-BR), like production; only
/// case/whitespace is normalized here. DeepL endpoint (free vs paid
/// by `:fx` suffix), language mapping and the Latin rejection mirror
/// production.
pub fn translate_text(
    provider: &str,
    deepl_key: &str,
    lm_endpoint: &str,
    lm_model: &str,
    text: &str,
    src_lang: &str,
    target_lang: &str,
) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Nothing to translate".to_string());
    }
    // Full codes including region suffixes (production preserves
    // them: EN-GB, ZH-HANT, PT-BR); providers map what they need.
    let src = src_lang.trim().to_ascii_lowercase();
    let target = target_lang.trim().to_ascii_lowercase();
    let target = if target.is_empty() {
        "en".to_string()
    } else {
        target
    };
    if !src.is_empty() && src.eq_ignore_ascii_case(&target) {
        return Ok(text.to_string());
    }
    match provider.trim().to_ascii_lowercase().as_str() {
        "" | "google" => translate_google(text, &src, &target),
        "deepl" => translate_deepl(text, &src, &target, deepl_key),
        "lmstudio" | "lm_studio" | "lm-studio" => {
            translate_lmstudio(text, &src, &target, lm_endpoint, lm_model)
        }
        // Production's offline (Argos/CTranslate2) provider has no
        // native engine; fail with a clear message instead of the
        // generic unknown-provider error.
        "offline" | "argos" => crate::offline_translator::translate_pair(text, &src, &target),
        other => Err(format!("Unknown translation provider: {other}")),
    }
}

fn translate_agent(timeout_secs: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(timeout_secs))
        .build()
}

/// Language names for the LM Studio prompt; unknown codes pass through.
fn translation_language_name(code: &str) -> String {
    // Region-suffixed codes (en-gb, pt-br) name by primary subtag.
    let primary = code.split(['-', '_']).next().unwrap_or(code);
    let name = match primary {
        "en" => "English",
        "de" => "German",
        "pl" => "Polish",
        "fr" => "French",
        "es" => "Spanish",
        "it" => "Italian",
        "pt" => "Portuguese",
        "nl" => "Dutch",
        "sv" => "Swedish",
        "da" => "Danish",
        "fi" => "Finnish",
        "no" => "Norwegian",
        "cs" => "Czech",
        "sk" => "Slovak",
        "hu" => "Hungarian",
        "ro" => "Romanian",
        "bg" => "Bulgarian",
        "uk" => "Ukrainian",
        "ru" => "Russian",
        "el" => "Greek",
        "grc" => "Ancient Greek",
        "tr" => "Turkish",
        "ar" => "Arabic",
        "fa" => "Persian",
        "he" => "Hebrew",
        "hi" => "Hindi",
        "bn" => "Bengali",
        "ja" => "Japanese",
        "zh" => "Chinese",
        "ko" => "Korean",
        "la" => "Latin",
        _ => return code.to_string(),
    };
    name.to_string()
}

fn google_translate_lang(code: &str) -> &str {
    // Production `google_lang` mapping (external_translator.rs).
    match code {
        "zh" => "zh-CN",
        "grc" => "el",
        other => other,
    }
}

fn translate_google(text: &str, src: &str, target: &str) -> Result<String, String> {
    if text.chars().count() > 5000 {
        return Err("Text is too long for Google Translate (max 5000 characters).".to_string());
    }
    let sl = percent_encode(google_translate_lang(src));
    let tl = percent_encode(google_translate_lang(target));
    let q = percent_encode(text);
    let mut last_err = String::new();
    for client in ["gtx", "dict-chrome-ex"] {
        let url = format!(
            "https://translate.googleapis.com/translate_a/single?client={client}&sl={sl}&tl={tl}&dt=t&q={q}"
        );
        let response = match translate_agent(15).get(&url).call() {
            Ok(r) => r,
            Err(e) => {
                last_err = e.to_string();
                continue;
            }
        };
        let body = match response.into_string() {
            Ok(b) => b,
            Err(e) => {
                last_err = e.to_string();
                continue;
            }
        };
        let value: serde_json::Value = match serde_json::from_str(&body) {
            Ok(v) => v,
            Err(e) => {
                last_err = e.to_string();
                continue;
            }
        };
        if let Some(chunks) = value.get(0).and_then(|chunk| chunk.as_array()) {
            let translated: String = chunks
                .iter()
                .filter_map(|chunk| {
                    chunk
                        .as_array()
                        .and_then(|parts| parts.first())
                        .and_then(|part| part.as_str())
                })
                .collect();
            if !translated.is_empty() {
                return Ok(translated);
            }
        }
        last_err = "Google Translate returned no translation".to_string();
    }
    Err(last_err)
}

/// Production `deepl_lang` (external_translator.rs): English targets need
/// a regional variant (EN-US), everything else is uppercased.
fn deepl_lang(code: &str, target: bool) -> String {
    match code.trim().to_ascii_lowercase().as_str() {
        "en" if target => "EN-US".to_string(),
        "en" => "EN".to_string(),
        "zh" if target => "ZH-HANS".to_string(),
        "zh" => "ZH".to_string(),
        "grc" => "EL".to_string(),
        other => other.to_ascii_uppercase().replace('_', "-"),
    }
}

fn translate_deepl(text: &str, src: &str, target: &str, deepl_key: &str) -> Result<String, String> {
    let key = deepl_key.trim();
    if key.is_empty() {
        return Err("Set a DeepL API key in Settings".to_string());
    }
    // Production rejects Latin in both directions only (JA and ZH are
    // supported; ZH targets map to ZH-HANS in deepl_lang like prod).
    if [src, target]
        .iter()
        .any(|code| code.trim().eq_ignore_ascii_case("la"))
    {
        return Err(
            "DeepL does not support Latin. Choose Google Translate or another provider in Settings."
                .to_string(),
        );
    }
    let target_code = deepl_lang(target, true);
    let source_code = deepl_lang(src, false);
    let mut form: Vec<(&str, &str)> = vec![("text", text), ("target_lang", &target_code)];
    if !src.is_empty() && src != "auto" {
        form.push(("source_lang", &source_code));
    }
    // Production endpoint selection: keys ending in ":fx" are free-plan
    // keys (api-free host); every other key is a paid key (api host).
    let endpoint = if key.ends_with(":fx") {
        "https://api-free.deepl.com/v2/translate"
    } else {
        "https://api.deepl.com/v2/translate"
    };
    // ureq 2.12 `send_form` form-encodes the pairs and sets the
    // application/x-www-form-urlencoded content type itself.
    let response = translate_agent(15)
        .post(endpoint)
        .set("Authorization", &format!("DeepL-Auth-Key {key}"))
        .send_form(&form)
        .map_err(|error| error.to_string())?;
    let body = response.into_string().map_err(|error| error.to_string())?;
    let value: serde_json::Value =
        serde_json::from_str(&body).map_err(|error| error.to_string())?;
    let translated = value
        .pointer("/translations/0/text")
        .and_then(|text| text.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if translated.is_empty() {
        Err("DeepL returned no translation".to_string())
    } else {
        Ok(translated)
    }
}

/// Production `is_local_lmstudio_url`: only localhost hosts may be
/// used (LM Studio runs on the user's own machine by design).
fn is_local_lmstudio_endpoint(endpoint: &str) -> bool {
    let Some(rest) = endpoint.split_once("://").map(|(_, rest)| rest) else {
        return false;
    };
    let host_port = rest.split('/').next().unwrap_or("");
    let host = if let Some(bracketed) = host_port.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or("")
    } else {
        host_port
            .rsplit_once(':')
            .map(|(host, _)| host)
            .unwrap_or(host_port)
    };
    matches!(
        host.to_ascii_lowercase().as_str(),
        "localhost" | "127.0.0.1" | "::1"
    )
}

fn translate_lmstudio(
    text: &str,
    src: &str,
    target: &str,
    lm_endpoint: &str,
    lm_model: &str,
) -> Result<String, String> {
    let endpoint = if lm_endpoint.trim().is_empty() {
        "http://127.0.0.1:1234/v1/chat/completions".to_string()
    } else {
        crate::app::normalize_ai_chat_endpoint(lm_endpoint)
    };
    let endpoint = endpoint.as_str();
    if !is_local_lmstudio_endpoint(endpoint) {
        return Err("LM Studio endpoint must be local".to_string());
    }
    let model = lm_model.trim();
    if model.is_empty() {
        return Err("LM Studio model is missing".to_string());
    }
    let prompt = format!(
        "Translate the following {} text to {}. Return only the translation:\n\n{}",
        translation_language_name(src),
        translation_language_name(target),
        text,
    );
    let body = serde_json::json!({
        "model": model,
        "temperature": 0.1,
        "max_tokens": 512,
        "stream": false,
        "messages": [
            {"role": "system", "content": "You are a concise dictionary and translator. Output only the translation with no explanation or quotes."},
            {"role": "user", "content": prompt}
        ],
    })
    .to_string();
    // A local model can take minutes before answering (production
    // slow agent: 180 s read timeout).
    let response = translate_agent(180)
        .post(endpoint)
        .set("Content-Type", "application/json")
        .send_string(&body)
        .map_err(|error| error.to_string())?;
    let text_body = response.into_string().map_err(|error| error.to_string())?;
    let value: serde_json::Value =
        serde_json::from_str(&text_body).map_err(|error| error.to_string())?;
    let translated = value
        .pointer("/choices/0/message/content")
        .and_then(|content| content.as_str())
        .unwrap_or("")
        .trim()
        .trim_matches('"')
        .to_string();
    if translated.is_empty() {
        Err("LM Studio returned no translation".to_string())
    } else {
        Ok(translated)
    }
}

/// Queue an auto-translation for `key` when the pref is on and the entry's
/// translation is still empty. Production scope note: production also
/// re-translates an automatic translation made into a since-changed
/// target language (it tracks translationSource/Language per entry);
/// the native WordEntry has no such fields, so only empty translations
/// are filled here. DeepL without a key is not queued (production's
/// `canUseTranslationProvider` gate) — the manual button still surfaces
/// the "set a key" error.
fn ai_explanation_cache_key(
    prefs: &crate::model::Prefs,
    lang: &str,
    key: &str,
    reply_lang: &str,
    context: &str,
) -> String {
    let ep = prefs.ai_endpoint.trim();
    let model = if prefs.ai_model.trim().is_empty() {
        "gpt-4o-mini"
    } else {
        prefs.ai_model.trim()
    };
    let effort = prefs.ai_explanation_effort.trim();
    format!(
        "{ep}|{model}|{effort}|{lang}|{key}|{reply_lang}|{}",
        context.trim()
    )
}

pub(crate) fn effective_translation_target(prefs: &crate::model::Prefs) -> String {
    let raw = if !prefs.translation_target_language.trim().is_empty() {
        prefs.translation_target_language.trim()
    } else {
        prefs.locale.trim()
    };
    let normalized = raw.replace('_', "-").to_ascii_lowercase();
    let normalized = normalized.trim().trim_matches('-').to_string();
    if normalized.is_empty() {
        "en".to_string()
    } else {
        normalized
    }
}

fn needs_auto_translation(entry: &WordEntry, to_code: &str) -> bool {
    if entry.translation_auto_rejected {
        return false;
    }
    if entry.translation.trim().is_empty() {
        return true;
    }
    !entry.translation_source.is_empty()
        && !entry.translation_language.eq_ignore_ascii_case(to_code)
}

fn queue_auto_translate(app: &mut WordHunterApp, lang: &str, key: &str) {
    if !app.data.prefs.auto_translate_words {
        return;
    }
    let provider = app.data.prefs.translation_provider.trim().to_ascii_lowercase();
    let target = effective_translation_target(&app.data.prefs);
    let eff_src = crate::model::effective_learning_language(&app.data.prefs);
    match provider.as_str() {
        "deepl" => {
            if !app.data.prefs.online_auto_allowed() || app.data.prefs.deepl_api_key.trim().is_empty() {
                return;
            }
        }
        "lmstudio" | "lm_studio" | "lm-studio" => {
            if app.data.prefs.lmstudio_model.trim().is_empty() {
                return;
            }
        }
        "offline" | "argos" => {
            if !crate::offline_translator::has_pack_or_pivot(&eff_src, &target) {
                return;
            }
        }
        _ => {
            if !app.data.prefs.online_auto_allowed() {
                return;
            }
        }
    }
    let needs = app
        .data
        .profiles
        .get(lang)
        .and_then(|profile| profile.vocab.get(key))
        .is_some_and(|entry| needs_auto_translation(entry, &target));
    if needs {
        app.reader.translate_pending_for = Some(key.to_string());
    }
}

/// Spawn the auto-translate worker thread for one word (mpsc pattern like
/// the AI explain worker). No-op while another translation is in flight.
fn spawn_translate(app: &mut WordHunterApp, lang: &str, key: &str, word: &str, overwrite: bool) {
    if app.reader.translate_loading || app.reader.translate_receiver.is_some() {
        return;
    }
    let word = word.trim().to_string();
    if word.is_empty() {
        return;
    }
    let provider = app.data.prefs.translation_provider.clone();
    let provider_label = if provider.trim().is_empty() {
        "google".to_string()
    } else {
        provider.trim().to_ascii_lowercase()
    };
    let deepl_key = app.data.prefs.deepl_api_key.clone();
    let lm_endpoint = app.data.prefs.lmstudio_endpoint.clone();
    let lm_model = app.data.prefs.lmstudio_model.clone();
    let target = effective_translation_target(&app.data.prefs);
    let src = crate::model::effective_learning_language(&app.data.prefs)
        .replace('_', "-")
        .to_ascii_lowercase();
    app.reader.translate_loading = true;
    app.reader.translate_for_key = Some(key.to_string());
    app.reader.translate_for_lang = Some(lang.to_string());
    app.reader.translate_for_target = Some(target.clone());
    app.reader.translate_for_provider = Some(provider_label);
    app.reader.translate_overwrite = overwrite;
    if app.reader.translate_pending_for.as_deref() == Some(key) {
        app.reader.translate_pending_for = None;
    }
    let (tx, rx) = mpsc::channel();
    app.reader.translate_receiver = Some(rx);
    std::thread::spawn(move || {
        let result = translate_text(
            &provider,
            &deepl_key,
            &lm_endpoint,
            &lm_model,
            &word,
            &src,
            &target,
        );
        let _ = tx.send(result);
    });
}

/// Production `isInTextReviewDue` (sm2.ts): Learning status, first
/// learning date strictly before today, and SRS-due. Native dates are
/// `YYYY-MM-DD` (or full ISO timestamps); the date part is validated via
/// `iso_to_days`, mirroring production's local-date parsing fallback
/// chain (learning_started_at -> added_at -> updated_at when never
/// reviewed and repetition is 0).
fn valid_date_part(value: &str) -> &str {
    let part = value.split('T').next().unwrap_or("");
    if crate::model::iso_to_days(part).is_some() {
        part
    } else {
        ""
    }
}

/// Production `IN_TEXT_REVIEW_PROMPT_COMPLETION_LIMIT`
/// (`src/web/js/constants.ts`): the in-text "what does this word mean?"
/// prompt is shown only until this many guesses were completed.
const IN_TEXT_REVIEW_PROMPT_COMPLETION_LIMIT: i64 = 3;

fn is_in_text_review_due(entry: &WordEntry) -> bool {
    if entry.status != VocabStatus::Learning {
        return false;
    }
    let mut first = valid_date_part(&entry.learning_started_at);
    if first.is_empty() {
        first = valid_date_part(&entry.added_at);
    }
    if first.is_empty() && entry.last_reviewed_at.is_empty() && entry.repetition <= 0 {
        first = valid_date_part(&entry.updated_at);
    }
    let today = crate::model::today_iso();
    if !first.is_empty() && first >= today.as_str() {
        return false;
    }
    srs::is_due(entry)
}

/// Apply one review grade to an entry and record the day (the shared
/// tail of the panel grading row: `apply_review` + `record_review_day`
/// + save). Used by the in-text keyboard grades; the panel's own grade
/// block keeps its `do_save` flow.
fn apply_review_grade(app: &mut WordHunterApp, lang: &str, key: &str, quality: i32) {
    let algorithm = app.data.prefs.srs_algorithm.clone();
    let profile = app
        .data
        .profiles
        .entry(lang.to_string())
        .or_insert_with(|| Profile::new(lang, lang));
    let mut applied = false;
    if let Some(entry) = profile.vocab.get_mut(key) {
        srs::apply_review_with_status(entry, quality, &algorithm);
        entry.updated_at = crate::model::now_iso();
        applied = true;
    }
    srs::record_review_day(profile);
    app.save();
    if applied && app.data.prefs.status_sounds_enabled {
        crate::tts::play_review_grade_sound(quality);
    }
}

/// Render lightweight Markdown (`**bold**`, `*italic*`, `` `code` ``,
/// headings, and `-`/`*` bullets) for AI explanations across Reader,
/// Flashcards, Graphs, and Translator.
pub(crate) fn render_simple_markdown(
    ui: &mut egui::Ui,
    text: &str,
    tokens: &crate::app::ThemeTokens,
) {
    let append_inline = |job: &mut LayoutJob, line: &str, base_size: f32, base_color: egui::Color32, force_bold: bool| {
        let mut rest = line;
        while !rest.is_empty() {
            if let Some(after) = rest.strip_prefix("**") {
                if let Some(end) = after.find("**") {
                    job.append(
                        &after[..end],
                        0.0,
                        TextFormat {
                            font_id: egui::FontId::new(base_size, egui::FontFamily::Name("inter-bold".into())),
                            color: base_color,
                            ..Default::default()
                        },
                    );
                    rest = &after[end + 2..];
                    continue;
                }
            }
            if let Some(after) = rest.strip_prefix('`') {
                if let Some(end) = after.find('`') {
                    job.append(
                        &after[..end],
                        0.0,
                        TextFormat {
                            font_id: egui::FontId::monospace((base_size - 0.5).max(10.0)),
                            color: tokens.accent,
                            background: tokens.panel_strong,
                            ..Default::default()
                        },
                    );
                    rest = &after[end + 1..];
                    continue;
                }
            }
            if let Some(after) = rest.strip_prefix('*') {
                if !after.starts_with('*') && !after.starts_with(' ') {
                    if let Some(end) = after.find('*') {
                        if end > 0 {
                            job.append(
                                &after[..end],
                                0.0,
                                TextFormat {
                                    font_id: egui::FontId::new(base_size, egui::FontFamily::Proportional),
                                    italics: true,
                                    color: base_color,
                                    ..Default::default()
                                },
                            );
                            rest = &after[end + 1..];
                            continue;
                        }
                    }
                }
            }
            let next_special = rest
                .find("**")
                .into_iter()
                .chain(rest.find('`'))
                .chain(rest.find('*'))
                .filter(|&i| i > 0)
                .min()
                .unwrap_or(rest.len());
            let (chunk, tail) = if next_special == 0 {
                let len = rest.chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                (&rest[..len], &rest[len..])
            } else {
                (&rest[..next_special], &rest[next_special..])
            };
            job.append(
                chunk,
                0.0,
                TextFormat {
                    font_id: if force_bold {
                        egui::FontId::new(base_size, egui::FontFamily::Name("inter-bold".into()))
                    } else {
                        egui::FontId::proportional(base_size)
                    },
                    color: base_color,
                    ..Default::default()
                },
            );
            rest = tail;
        }
    };

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        for raw in text.lines() {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                ui.add_space(4.0);
                continue;
            }
            let mut job = LayoutJob::default();
            if let Some(h) = trimmed.strip_prefix("### ") {
                append_inline(&mut job, h, 13.0, tokens.ink, true);
            } else if let Some(h) = trimmed.strip_prefix("## ") {
                append_inline(&mut job, h, 13.5, tokens.ink, true);
            } else if let Some(h) = trimmed.strip_prefix("# ") {
                append_inline(&mut job, h, 14.0, tokens.ink, true);
            } else if let Some(item) = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
                .or_else(|| trimmed.strip_prefix("• "))
            {
                job.append(
                    "• ",
                    0.0,
                    TextFormat {
                        font_id: egui::FontId::proportional(12.5),
                        color: tokens.accent,
                        ..Default::default()
                    },
                );
                append_inline(&mut job, item, 12.5, tokens.ink, false);
            } else {
                append_inline(&mut job, trimmed, 12.5, tokens.ink, false);
            }
            ui.label(job);
        }
    });
}

fn spawn_context_translate(app: &mut WordHunterApp, _lang: &str, key: &str, sentence: &str) {
    let sentence = sentence.trim().to_string();
    if sentence.is_empty() {
        return;
    }
    if !app.data.prefs.online_auto_allowed()
        && app.data.prefs.translation_provider.trim().eq_ignore_ascii_case("google")
    {
        app.reader.context_translation_error = Some(
            "Online translation is disabled in offline privacy mode (change in Settings).".to_string(),
        );
        return;
    }
    let next_gen = app.reader.context_tx_gen.wrapping_add(1).max(1);
    app.reader.context_tx_gen = next_gen;
    app.reader.context_translation = None;
    app.reader.context_translation_error = None;
    app.reader.context_translating_for = Some(key.to_string());

    let provider = app.data.prefs.translation_provider.clone();
    let deepl_key = app.data.prefs.deepl_api_key.clone();
    let lm_endpoint = app.data.prefs.lmstudio_endpoint.clone();
    let lm_model = app.data.prefs.lmstudio_model.clone();
    let target = effective_translation_target(&app.data.prefs);
    let src = crate::model::effective_learning_language(&app.data.prefs)
        .replace('_', "-")
        .to_ascii_lowercase();
    let key_owned = key.to_string();
    let (tx, rx) = mpsc::channel();
    app.reader.context_tx_rx = Some(rx);
    std::thread::spawn(move || {
        let result = translate_text(
            &provider,
            &deepl_key,
            &lm_endpoint,
            &lm_model,
            &sentence,
            &src,
            &target,
        );
        let _ = tx.send((next_gen, key_owned, result));
    });
}

fn poll_context_translate(app: &mut WordHunterApp, ctx: &egui::Context) {
    if let Some(rx) = app.reader.context_tx_rx.take() {
        match rx.try_recv() {
            Ok((req_gen, req_key, result)) => {
                if req_gen == app.reader.context_tx_gen
                    && app.selected_word_key.as_deref() == Some(req_key.as_str())
                {
                    app.reader.context_translating_for = None;
                    match result {
                        Ok(text) => {
                            app.reader.context_translation = Some(text);
                            app.reader.context_translation_error = None;
                        }
                        Err(err) => {
                            app.reader.context_translation = None;
                            app.reader.context_translation_error = Some(err);
                        }
                    }
                }
            }
            Err(mpsc::TryRecvError::Empty) => {
                app.reader.context_tx_rx = Some(rx);
                ctx.request_repaint_after_secs(0.15);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                app.reader.context_translating_for = None;
            }
        }
    }
}

fn has_word_progress(entry: &WordEntry) -> bool {
    entry.status != VocabStatus::New
        || !entry.translation.trim().is_empty()
        || !entry.note.trim().is_empty()
        || !entry.primary_context().is_empty()
        || !entry.article.trim().is_empty()
        || !entry.image_url.trim().is_empty()
        || !entry.known_at.is_empty()
        || !entry.learning_started_at.is_empty()
        || !entry.last_reviewed_at.is_empty()
        || entry.repetition > 0
}

/// Delete the selected word's vocab entry. Opens the in-place confirmation
/// modal when the entry has progress; otherwise deletes immediately and
/// returns `true` so callers can advance `nav_ordinal`.
fn delete_selected_word(app: &mut WordHunterApp, lang: &str) -> bool {
    let Some(key) = app.selected_word_key.clone() else {
        return false;
    };
    let (has_progress, word_label, existing_status) = {
        let profile = app.data.profiles.get(lang);
        match profile.and_then(|p| p.vocab.get(&key)) {
            Some(entry) => (has_word_progress(entry), entry.word.clone(), Some(entry.status)),
            None => (false, key.clone(), None),
        }
    };
    let removal_ignored = app
        .data
        .prefs
        .removal_behavior
        .eq_ignore_ascii_case("ignored");
    if removal_ignored && existing_status.is_some_and(|s| s != VocabStatus::Ignored) {
        let mut changed = false;
        if let Some(entry) = app
            .data
            .profiles
            .get_mut(lang)
            .and_then(|p| p.vocab.get_mut(&key))
        {
            changed = srs::set_entry_status(entry, VocabStatus::Ignored) != VocabStatus::Ignored;
        }
        app.reader.pending_delete_key = None;
        app.save();
        if changed && app.data.prefs.status_sounds_enabled {
            crate::tts::play_status_sound(VocabStatus::Ignored);
        }
        app.set_status(format!("Moved to Ignored: {word_label}"));
        return true;
    }
    if has_progress {
        app.reader.delete_confirm_open = true;
        app.reader.delete_confirm_key = key;
        app.reader.delete_confirm_lang = lang.to_string();
        app.reader.delete_confirm_word = word_label;
        false
    } else {
        if let Some(profile) = app.data.profiles.get_mut(lang) {
            profile.vocab.remove(&key);
        }
        app.reader.pending_delete_key = None;
        app.selected_word_key = None;
        app.reader.phrase_anchor = None;
        app.save();
        app.set_status(format!("Word removed: {word_label}"));
        true
    }
}

fn open_reader_edit_modal(app: &mut WordHunterApp, lang: &str, key: &str) {
    let Some(entry) = app.data.profiles.get(lang).and_then(|p| p.vocab.get(key)) else {
        return;
    };
    app.reader.edit_modal_key = key.to_string();
    app.reader.edit_modal_lang = lang.to_string();
    app.reader.edit_modal_word = entry.word.clone();
    app.reader.edit_modal_article = entry.article.clone();
    app.reader.edit_modal_status = entry.status;
    app.reader.edit_modal_translation = entry.translation.clone();
    app.reader.edit_modal_example = entry.primary_context().to_string();
    app.reader.edit_modal_note = entry.note.clone();
    app.reader.edit_modal_open = true;
}

fn show_reader_edit_word_modal(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    if !app.reader.edit_modal_open {
        return;
    }
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    let title = app.t("vocab.editWordHeading");
    let title = if title == "vocab.editWordHeading" {
        "Edit word".to_string()
    } else {
        title
    };
    let status_labels = [
        app.t("vocab.statusNew"),
        app.t("vocab.statusLearning"),
        app.t("vocab.statusKnown"),
        app.t("vocab.statusIgnored"),
    ];
    let mut open = true;
    let mut save_clicked = false;
    let mut cancel_clicked = false;
    let safe = app.modal_safe_rect(ui.ctx());
    let edit_modal_w = (safe.width() - 32.0).clamp(240.0, 420.0);
    let edit_modal_max_h = (safe.height() - 100.0).max(160.0);
    egui::Window::new(title)
        .id(egui::Id::unique("reader-edit-word-modal"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, app.modal_center_offset(ui.ctx()))
        .default_width(edit_modal_w + 20.0)
        .show(ui.ctx(), |ui| {
            ui.set_width(edit_modal_w);
            egui::ScrollArea::vertical()
                .id_salt("reader-edit-word-scroll")
                .max_height(edit_modal_max_h)
                .show(ui, |ui| {
                    ui.label(egui::RichText::new("Word").small().color(tokens.muted));
                    ui.add(
                        egui::TextEdit::singleline(&mut app.reader.edit_modal_word)
                            .id(egui::Id::unique("reader-edit-modal-word"))
                            .desired_width(ui.available_width()),
                    );
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new("Article").small().color(tokens.muted));
                            ui.add(
                                egui::TextEdit::singleline(&mut app.reader.edit_modal_article)
                                    .id(egui::Id::unique("reader-edit-modal-article"))
                                    .desired_width(120.0),
                            );
                        });
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new("Status").small().color(tokens.muted));
                            let cur_idx = VocabStatus::all()
                                .iter()
                                .position(|s| *s == app.reader.edit_modal_status)
                                .unwrap_or(0);
                            egui::ComboBox::from_id_salt("reader-edit-word-status")
                                .selected_text(status_labels[cur_idx].clone())
                                .show_ui(ui, |ui| {
                                    for (st, label) in
                                        VocabStatus::all().iter().zip(status_labels.iter())
                                    {
                                        ui.selectable_value(
                                            &mut app.reader.edit_modal_status,
                                            *st,
                                            label,
                                        );
                                    }
                                });
                        });
                    });
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new("Translation")
                            .small()
                            .color(tokens.muted),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut app.reader.edit_modal_translation)
                            .id(egui::Id::unique("reader-edit-modal-translation"))
                            .desired_width(ui.available_width()),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new("Example sentence")
                            .small()
                            .color(tokens.muted),
                    );
                    ui.add(
                        egui::TextEdit::multiline(&mut app.reader.edit_modal_example)
                            .id(egui::Id::unique("reader-edit-modal-example"))
                            .desired_rows(2)
                            .desired_width(ui.available_width()),
                    );
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new("Note").small().color(tokens.muted));
                    ui.add(
                        egui::TextEdit::multiline(&mut app.reader.edit_modal_note)
                            .id(egui::Id::unique("reader-edit-modal-note"))
                            .desired_rows(3)
                            .desired_width(ui.available_width()),
                    );
                    ui.add_space(8.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new("Save").color(tokens.accent_ink),
                                )
                                .fill(tokens.accent),
                            )
                            .clicked()
                        {
                            save_clicked = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                    crate::app::scroll_focused_into_view(ui, app.ime_scroll_needed);
                });
        });
    if save_clicked {
        let old_key = app.reader.edit_modal_key.clone();
        let lang = app.reader.edit_modal_lang.clone();
        let new_word = app.reader.edit_modal_word.trim().to_string();
        let new_key = tokenizer::vocabulary_word_key(&new_word, &lang);
        if new_word.is_empty() || new_key.is_empty() {
            app.set_status("Word cannot be empty.");
            return;
        }
        let mut rename_conflict = false;
        if let Some(profile) = app.data.profiles.get_mut(&lang) {
            if new_key != old_key && profile.vocab.contains_key(&new_key) {
                rename_conflict = true;
            } else if let Some(mut entry) = profile.vocab.remove(&old_key) {
                entry.word = new_word.clone();
                entry.article = app.reader.edit_modal_article.trim().to_string();
                srs::set_entry_status(&mut entry, app.reader.edit_modal_status);
                let new_tx = app.reader.edit_modal_translation.trim().to_string();
                if new_tx != entry.translation {
                    entry.translation_auto_rejected =
                        new_tx.is_empty() && !entry.translation.trim().is_empty();
                    entry.translation_source.clear();
                    entry.translation_language.clear();
                    entry.translation = new_tx;
                }
                entry.set_primary_example(app.reader.edit_modal_example.clone());
                entry.note = app.reader.edit_modal_note.clone();
                entry.updated_at = crate::model::now_iso();
                profile.vocab.insert(new_key.clone(), entry);
                if app.selected_word_key.as_deref() == Some(old_key.as_str()) {
                    app.selected_word_key = Some(new_key);
                }
            }
        }
        if rename_conflict {
            app.set_status("Another word with that spelling already exists.");
            return;
        }
        app.reader.edit_modal_open = false;
        app.save();
        app.set_status("Word updated.");
    } else if cancel_clicked || !open {
        app.reader.edit_modal_open = false;
    }
}

fn show_reader_delete_confirm_modal(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    text_id: &str,
    title: &str,
    lang: &str,
    paragraphs: &[&str],
    paragraph_char_offsets: &[usize],
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
) {
    if !app.reader.delete_confirm_open {
        return;
    }
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    let mut open = true;
    let mut confirm = false;
    let mut cancel = false;
    let safe_del = app.modal_safe_rect(ui.ctx());
    let del_modal_w = (safe_del.width() - 32.0).clamp(240.0, 360.0);
    egui::Window::new("Delete word?")
        .id(egui::Id::unique("reader-delete-word-modal"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, app.modal_center_offset(ui.ctx()))
        .default_width(del_modal_w + 20.0)
        .show(ui.ctx(), |ui| {
            ui.set_width(del_modal_w);
            ui.label(format!(
                "Remove '{}' from your vocabulary? Translation, note, examples, and review progress will be lost.",
                app.reader.delete_confirm_word
            ));
            ui.add_space(10.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new("Delete").color(egui::Color32::WHITE))
                            .fill(tokens.red),
                    )
                    .clicked()
                {
                    confirm = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });
    if confirm {
        let del_key = app.reader.delete_confirm_key.clone();
        let del_lang = app.reader.delete_confirm_lang.clone();
        let del_word = app.reader.delete_confirm_word.clone();
        app.reader.delete_confirm_open = false;
        let next_ord = app
            .reader
            .nav_ordinal
            .map(|o| (o + 1).min(word_positions.len().saturating_sub(1)));
        if let Some(profile) = app.data.profiles.get_mut(&del_lang) {
            profile.vocab.remove(&del_key);
        }
        app.reader.pending_delete_key = None;
        app.reader.phrase_anchor = None;
        app.selected_word_key = None;
        app.save();
        app.set_status(format!("Word removed: {del_word}"));
        if let Some(ord) = next_ord {
            if ord < word_positions.len() {
                focus_ordinal(
                    app,
                    text_id,
                    title,
                    lang,
                    paragraphs,
                    paragraph_char_offsets,
                    word_positions,
                    tokenized,
                    ord,
                    false,
                );
            }
        }
    } else if cancel || !open {
        app.reader.delete_confirm_open = false;
    }
}

#[allow(clippy::too_many_arguments)]
fn open_bookmarks_modal(
    app: &mut WordHunterApp,
    text_id: &str,
    lang: &str,
    content: &str,
    is_pdf_source: bool,
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
    paragraph_char_offsets: &[usize],
) {
    let wpp = crate::model::effective_words_per_page(app.data.prefs.words_per_page).max(1) as usize;
    let pending = if let Some(ord) = app
        .reader
        .nav_ordinal
        .filter(|&o| o < word_positions.len())
    {
        let (p_idx, t_idx) = word_positions[ord];
        let tok = &tokenized[p_idx][t_idx];
        let offset = paragraph_char_offsets[p_idx] + tok.char_start;
        let page = if is_pdf_source {
            page_of_position(content, offset).max(1) as usize
        } else {
            ord / wpp + 1
        };
        let anchor_word = Some(tokenizer::vocabulary_word_key(&tok.text, lang));
        let anchor_before = tokenized[p_idx][..t_idx]
            .iter()
            .rev()
            .find(|t| t.kind == TokenKind::Word)
            .map(|t| tokenizer::vocabulary_word_key(&t.text, lang));
        let anchor_after = tokenized[p_idx][t_idx + 1..]
            .iter()
            .find(|t| t.kind == TokenKind::Word)
            .map(|t| tokenizer::vocabulary_word_key(&t.text, lang));
        PendingBookmarkPos {
            offset,
            word_index: Some(ord),
            page,
            anchor_word,
            anchor_before,
            anchor_after,
        }
    } else {
        let top_p = app
            .reader
            .last_scrolled_para
            .as_ref()
            .filter(|(id, _)| id == text_id)
            .map(|(_, p)| *p);
        let offset = top_p
            .and_then(|p| paragraph_char_offsets.get(p).copied())
            .unwrap_or(app.reader.position_chars);
        let ord = ordinal_for_char_offset(tokenized, paragraph_char_offsets, offset);
        let page = if is_pdf_source {
            page_of_position(content, offset).max(1) as usize
        } else if let Some(o) = ord {
            o / wpp + 1
        } else {
            app.reader.page.max(1)
        };
        PendingBookmarkPos {
            offset,
            word_index: ord,
            page,
            anchor_word: None,
            anchor_before: None,
            anchor_after: None,
        }
    };
    app.reader.bookmark_pending_pos = Some(pending);
    app.reader.bookmark_editing_id = None;
    app.reader.bookmark_draft_label.clear();
    app.reader.bookmark_draft_color = "amber".to_string();
    app.reader.bookmarks_modal_open = true;
}

/// Remap stored reader bookmarks onto word indices produced by `new_algo`,
/// matching saved `(anchor_word, anchor_before, anchor_after)` near `bm.offset`.
pub fn remap_reader_bookmarks_for_algorithm(data: &mut crate::model::AppData, new_algo: &str) {
    let text_ids_with_bms: Vec<String> = data
        .prefs
        .reader_bookmarks
        .iter()
        .filter(|(_, list)| !list.is_empty())
        .map(|(id, _)| id.clone())
        .collect();
    for tid in text_ids_with_bms {
        let Some((lang, content)) = data
            .text(&tid)
            .map(|d| (d.language.clone(), d.content.clone()))
        else {
            continue;
        };
        // Collect (word_lower, global_char_offset) using the target algorithm.
        let mut words: Vec<(String, usize)> = Vec::new();
        let mut char_cursor = 0usize;
        for para in content.split('\n') {
            let stripped = tokenizer::strip_format_markers(para);
            let mut plain_pos = 0usize;
            let para_chars = para.chars().count();
            tokenizer::for_each_token(&stripped.plain, &lang, Some(new_algo), |kind, tok| {
                let display_len = if kind == TokenKind::Image {
                    tok.chars().count() + 6
                } else {
                    tok.chars().count()
                };
                if kind == TokenKind::Word {
                    let orig_start = stripped
                        .char_map
                        .get(plain_pos)
                        .copied()
                        .unwrap_or(para_chars);
                    words.push((tok.to_lowercase(), char_cursor + orig_start));
                }
                plain_pos += display_len;
            });
            char_cursor += para_chars + 1;
        }
        let Some(list) = data.prefs.reader_bookmarks.get_mut(&tid) else {
            continue;
        };
        for bm in list.iter_mut() {
            if words.is_empty() {
                bm.word_index = None;
                bm.word_algorithm = Some(new_algo.to_string());
                continue;
            }
            let target_word = bm.anchor_word.as_deref().unwrap_or("").trim().to_lowercase();
            let target_before = bm.anchor_before.as_deref().unwrap_or("").trim().to_lowercase();
            let target_after = bm.anchor_after.as_deref().unwrap_or("").trim().to_lowercase();
            let best = if !target_word.is_empty() {
                let mut best_entry: Option<(i32, usize, usize)> = None; // (score, dist, ord)
                for (ord, (w, off)) in words.iter().enumerate() {
                    if w != &target_word {
                        continue;
                    }
                    let dist = off.abs_diff(bm.offset);
                    let mut score = if dist <= 400 { 1 } else { 0 };
                    if !target_before.is_empty()
                        && ord > 0
                        && words[ord - 1].0 == target_before
                    {
                        score += 2;
                    }
                    if !target_after.is_empty()
                        && ord + 1 < words.len()
                        && words[ord + 1].0 == target_after
                    {
                        score += 2;
                    }
                    let better = match best_entry {
                        None => true,
                        Some((bs, bd, _)) => score > bs || (score == bs && dist < bd),
                    };
                    if better {
                        best_entry = Some((score, dist, ord));
                    }
                }
                best_entry.map(|(_, _, ord)| ord)
            } else {
                None
            };
            let chosen = best.unwrap_or_else(|| {
                let idx = words.partition_point(|&(_, off)| off < bm.offset);
                if idx < words.len() {
                    idx
                } else {
                    words.len() - 1
                }
            });
            bm.word_index = Some(chosen);
            bm.offset = words[chosen].1;
            bm.word_algorithm = Some(new_algo.to_string());
        }
    }
}

/// Non-mutating jump to a bookmark (restores page/scroll/highlight without
/// creating a vocab entry or firing auto-TTS/auto-translate).
#[allow(clippy::too_many_arguments)]
fn jump_to_bookmark(
    app: &mut WordHunterApp,
    text_id: &str,
    content: &str,
    is_pdf_source: bool,
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
    paragraph_char_offsets: &[usize],
    bm: &BookmarkItem,
) {
    if is_pdf_source {
        app.reader.pdf_page_override =
            Some((text_id.to_string(), page_of_position(content, bm.offset).max(1)));
    }
    let algo_matches =
        bm.word_algorithm.as_deref() == Some(app.data.prefs.word_detection_algorithm.as_str());
    let ord = bm
        .word_index
        .filter(|&o| algo_matches && o < word_positions.len())
        .or_else(|| ordinal_for_char_offset(tokenized, paragraph_char_offsets, bm.offset));
    app.reader.phrase_anchor = None;
    app.reader.transient_range = None;
    app.reader.arrival_pulse = Some((bm.offset, Instant::now()));
    if let Some(ordinal) = ord {
        let wpp =
            crate::model::effective_words_per_page(app.data.prefs.words_per_page).max(1) as usize;
        app.reader.page = (ordinal / wpp + 1).max(1);
        app.reader.page_text_id = Some(text_id.to_string());
        app.reader.page_wpp = wpp as i64;
        let (p_idx, t_idx) = word_positions[ordinal];
        app.reader.nav_ordinal = Some(ordinal);
        app.reader.nav_scroll_para = Some(p_idx);
        let pos = paragraph_char_offsets[p_idx] + tokenized[p_idx][t_idx].char_start;
        app.reader.position_chars = pos;
        app.data.update_text_position(text_id, pos);
    } else {
        app.reader.position_chars = bm.offset;
        if let Some(p_idx) = paragraph_char_offsets.iter().rposition(|&s| s <= bm.offset) {
            app.reader.nav_scroll_para = Some(p_idx);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn show_bookmarks_modal(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    text_id: &str,
    content: &str,
    is_pdf_source: bool,
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
    paragraph_char_offsets: &[usize],
) {
    if !app.reader.bookmarks_modal_open {
        return;
    }
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    let title = {
        let t = app.t("reader.bookmarksTitle");
        if t == "reader.bookmarksTitle" {
            "Bookmarks in this book".to_string()
        } else {
            t
        }
    };
    let mut items_snapshot: Vec<BookmarkItem> = app
        .data
        .prefs
        .reader_bookmarks
        .get(text_id)
        .cloned()
        .unwrap_or_default();
    let wpp = crate::model::effective_words_per_page(app.data.prefs.words_per_page).max(1) as usize;
    items_snapshot.sort_by_key(|bm| {
        let page = if is_pdf_source {
            page_of_position(content, bm.offset).max(1) as usize
        } else if let Some(o) = bm.word_index {
            o / wpp + 1
        } else {
            bm.page.max(1)
        };
        (page, bm.word_index.unwrap_or(usize::MAX), bm.offset)
    });

    let mut open = true;
    let mut submit = false;
    let mut cancel_edit = false;
    let mut edit_item: Option<BookmarkItem> = None;
    let mut delete_id: Option<String> = None;
    let mut jump_item: Option<BookmarkItem> = None;

    const COLORS: &[(&str, &str)] = &[
        ("amber", "Amber"),
        ("red", "Red"),
        ("green", "Green"),
        ("blue", "Blue"),
        ("purple", "Purple"),
    ];

    let safe_bm = app.modal_safe_rect(ui.ctx());
    let modal_w = (safe_bm.width() - 24.0).clamp(240.0, 460.0);
    let list_max_h = (safe_bm.height() - 180.0).clamp(110.0, 300.0);
    egui::Window::new(title)
        .id(egui::Id::unique("reader-bookmarks-modal"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, app.modal_center_offset(ui.ctx()))
        .default_width(modal_w + 20.0)
        .show(ui.ctx(), |ui| {
            ui.set_width(modal_w);
            let editing = app.reader.bookmark_editing_id.is_some();
            let draft_hint = if let Some(pos) = &app.reader.bookmark_pending_pos {
                format!("Label (optional) — Page {}", pos.page)
            } else {
                "Label (optional)".to_string()
            };
            ui.horizontal(|ui| {
                let edit_resp = ui.add(
                    egui::TextEdit::singleline(&mut app.reader.bookmark_draft_label)
                        .id(egui::Id::unique("reader-bookmark-label-input"))
                        .char_limit(160)
                        .hint_text(draft_hint)
                        .desired_width(ui.available_width()),
                );
                if std::mem::take(&mut app.reader.bookmark_focus_pending) {
                    edit_resp.request_focus();
                }
                if edit_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                for &(cname, clabel) in COLORS {
                    let color = bookmark_dot_color(&tokens, cname);
                    let selected = clean_bookmark_color(&app.reader.bookmark_draft_color) == cname;
                    let (rect, resp) =
                        ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::click());
                    let resp = resp
                        .on_hover_text(clabel)
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if selected {
                        ui.painter().circle_stroke(
                            rect.center(),
                            11.5,
                            egui::Stroke::new(2.0, tokens.ink),
                        );
                    }
                    ui.painter().circle_filled(rect.center(), 8.5, color);
                    if resp.clicked() {
                        app.reader.bookmark_draft_color = cname.to_string();
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let btn_label = if editing { "Save" } else { "Add here" };
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(btn_label).color(tokens.accent_ink),
                            )
                            .fill(tokens.accent),
                        )
                        .clicked()
                    {
                        submit = true;
                    }
                    if editing && ui.button("Cancel").clicked() {
                        cancel_edit = true;
                    }
                });
            });
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);
            if items_snapshot.is_empty() {
                ui.label(
                    egui::RichText::new("No bookmarks in this book yet. Enter a label above and click Add here.")
                        .small()
                        .color(tokens.muted),
                );
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("bookmarks-modal-list")
                    .max_height(list_max_h)
                    .show(ui, |ui| {
                        for bm in &items_snapshot {
                            let page = if is_pdf_source {
                                page_of_position(content, bm.offset).max(1) as usize
                            } else if let Some(o) = bm.word_index {
                                o / wpp + 1
                            } else {
                                bm.page.max(1)
                            };
                            let display_label = if bm.label.trim().is_empty() {
                                bookmark_snippet(content, bm.offset)
                            } else {
                                bm.label.trim().to_string()
                            };
                            let dot_color = bookmark_dot_color(&tokens, &bm.color);
                            egui::Frame::new()
                                .fill(tokens.panel_strong)
                                .stroke(egui::Stroke::new(1.0, tokens.line))
                                .corner_radius(egui::CornerRadius::same(6))
                                .inner_margin(egui::Margin::symmetric(10, 6))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        let (drect, _) = ui.allocate_exact_size(
                                            egui::vec2(12.0, 12.0),
                                            egui::Sense::hover(),
                                        );
                                        ui.painter().circle_filled(drect.center(), 5.0, dot_color);
                                        let label_resp = ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new(&display_label)
                                                        .strong()
                                                        .color(tokens.ink),
                                                )
                                                .fill(egui::Color32::TRANSPARENT)
                                                .stroke(egui::Stroke::NONE),
                                            )
                                            .on_hover_text(format!("Jump to page {page}"))
                                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                                        if label_resp.clicked() {
                                            jump_item = Some(bm.clone());
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if ui
                                                    .small_button("×")
                                                    .on_hover_text("Delete bookmark")
                                                    .clicked()
                                                {
                                                    delete_id = Some(bm.id.clone());
                                                }
                                                let edit_btn = ui
                                                    .add(
                                                        egui::Button::new("")
                                                            .fill(egui::Color32::TRANSPARENT)
                                                            .stroke(egui::Stroke::NONE)
                                                            .min_size(egui::vec2(24.0, 24.0)),
                                                    )
                                                    .on_hover_text("Edit bookmark");
                                                crate::svg_assets::paint_icon_at(
                                                    ui.ctx(),
                                                    ui.painter(),
                                                    edit_btn.rect.center(),
                                                    13.0,
                                                    crate::svg_assets::UiIcon::Edit,
                                                    tokens.muted,
                                                );
                                                if edit_btn.clicked() {
                                                    edit_item = Some(bm.clone());
                                                }
                                                ui.label(
                                                    egui::RichText::new(format!("Page {page}"))
                                                        .small()
                                                        .color(tokens.muted),
                                                );
                                            },
                                        );
                                    });
                                });
                            ui.add_space(4.0);
                        }
                    });
            }
        });

    if cancel_edit {
        app.reader.bookmark_editing_id = None;
        app.reader.bookmark_draft_label.clear();
        app.reader.bookmark_draft_color = "amber".to_string();
    } else if let Some(bm) = edit_item {
        app.reader.bookmark_editing_id = Some(bm.id);
        app.reader.bookmark_draft_label = bm.label;
        app.reader.bookmark_draft_color = clean_bookmark_color(&bm.color).to_string();
        app.reader.bookmark_focus_pending = true;
    } else if let Some(id) = delete_id {
        let now_empty = match app.data.prefs.reader_bookmarks.get_mut(text_id) {
            Some(items) => {
                items.retain(|b| b.id != id);
                items.is_empty()
            }
            None => false,
        };
        if now_empty {
            app.data.prefs.reader_bookmarks.remove(text_id);
        }
        if app.reader.bookmark_editing_id.as_deref() == Some(id.as_str()) {
            app.reader.bookmark_editing_id = None;
            app.reader.bookmark_draft_label.clear();
        }
        app.save();
        app.set_status("Bookmark deleted.");
    } else if submit {
        let label = clean_bookmark_label(&app.reader.bookmark_draft_label);
        let color = clean_bookmark_color(&app.reader.bookmark_draft_color).to_string();
        if let Some(editing_id) = app.reader.bookmark_editing_id.take() {
            if let Some(item) = app
                .data
                .prefs
                .reader_bookmarks
                .get_mut(text_id)
                .and_then(|list| list.iter_mut().find(|b| b.id == editing_id))
            {
                item.label = label;
                item.color = color;
            }
            app.reader.bookmark_draft_label.clear();
            app.reader.bookmark_draft_color = "amber".to_string();
            app.save();
            app.set_status("Bookmark updated.");
        } else if let Some(pos) = app.reader.bookmark_pending_pos.clone() {
            let list = app
                .data
                .prefs
                .reader_bookmarks
                .entry(text_id.to_string())
                .or_default();
            if list.len() >= 200 {
                app.set_status("Bookmark limit (200) reached for this text.");
            } else {
                let mut item = BookmarkItem::new(pos.offset);
                item.label = label;
                item.color = color;
                item.page = pos.page.max(1);
                item.word_index = pos.word_index;
                item.anchor_word = pos.anchor_word;
                item.anchor_before = pos.anchor_before;
                item.anchor_after = pos.anchor_after;
                item.word_algorithm = Some(app.data.prefs.word_detection_algorithm.clone());
                item.created_at = crate::model::now_iso();
                list.push(item);
                list.sort_by_key(|b| (b.page, b.word_index.unwrap_or(usize::MAX), b.offset));
                app.reader.bookmark_draft_label.clear();
                app.reader.bookmark_draft_color = "amber".to_string();
                app.save();
                app.set_status("Bookmark added.");
            }
        }
    } else if let Some(bm) = jump_item {
        jump_to_bookmark(
            app,
            text_id,
            content,
            is_pdf_source,
            word_positions,
            tokenized,
            paragraph_char_offsets,
            &bm,
        );
        app.reader.bookmarks_modal_open = false;
    } else if !open {
        app.reader.bookmarks_modal_open = false;
        app.reader.bookmark_editing_id = None;
    }
}

/// Selects a word ordinal for keyboard/toolbar navigation and Find.
/// Always selects the word and ensures a `New` vocab entry exists so the
/// Word Panel immediately shows it (matching Tauri arrow navigation without
/// triggering `auto_learn_on_click`). Disk writes are debounced via
/// `scroll_save_due` so rapid arrow stepping stays smooth.
#[allow(clippy::too_many_arguments)]
fn focus_ordinal(
    app: &mut WordHunterApp,
    text_id: &str,
    title: &str,
    lang: &str,
    paragraphs: &[&str],
    paragraph_char_offsets: &[usize],
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
    ordinal: usize,
    trigger_auto_actions: bool,
) {
    if ordinal >= word_positions.len() {
        return;
    }
    let wpp = crate::model::effective_words_per_page(app.data.prefs.words_per_page).max(1) as usize;
    app.reader.page = ordinal / wpp + 1;
    app.reader.page_text_id = Some(text_id.to_string());
    app.reader.page_wpp = wpp as i64;
    if app
        .reader
        .pdf_page_override
        .as_ref()
        .is_some_and(|(id, _)| id == text_id)
    {
        app.reader.pdf_page_override = None;
    }
    let (p_idx, t_idx) = word_positions[ordinal];
    let token = &tokenized[p_idx][t_idx];
    let prev_key = app.selected_word_key.clone();
    let prev_ordinal = app.reader.nav_ordinal;
    let saved_phrase = token.phrase_key.as_deref().filter(|pk| {
        app.data
            .profiles
            .get(lang)
            .is_some_and(|p| p.vocab.contains_key(*pk))
    });
    let lookup_key = saved_phrase
        .map(str::to_string)
        .or_else(|| token.key.clone())
        .unwrap_or_else(|| tokenizer::vocabulary_word_key(&token.text, lang));
    let selection_changed =
        prev_key.as_deref() != Some(lookup_key.as_str()) || prev_ordinal != Some(ordinal);
    if prev_key.as_deref() != Some(lookup_key.as_str()) {
        app.reader.ai_text = None;
        app.reader.ai_for_key = None;
        app.reader.ai_for_lang = None;
        app.reader.context_tx_gen = app.reader.context_tx_gen.wrapping_add(1);
        app.reader.context_translation = None;
        app.reader.context_translation_error = None;
        app.reader.context_translating_for = None;
        app.reader.context_tx_rx = None;
    }
    app.selected_word_key = Some(lookup_key.clone());
    app.reader.nav_ordinal = Some(ordinal);
    app.reader.nav_scroll_para = Some(p_idx);
    app.reader.pending_delete_key = None;
    app.reader.review_revealed_for = None;
    app.reader.review_completed_for = None;
    app.reader.ai_note_choice = None;
    let pos = paragraph_char_offsets[p_idx] + token.char_start;
    app.reader.position_chars = pos;

    let extracted_sentence = tokenizer::strip_format_markers(&extract_sentence(
        paragraphs[p_idx],
        token.byte_start,
        token.byte_end,
    ))
    .plain;
    let mut entry_mutated = false;
    {
        let profile = app
            .data
            .profiles
            .entry(lang.to_string())
            .or_insert_with(|| Profile::new(lang, lang));
        if !profile.vocab.contains_key(&lookup_key) {
            let now = crate::model::now_iso();
            let mut entry = WordEntry {
                word: token.text.clone(),
                status: VocabStatus::New,
                source_title: title.to_string(),
                added_at: now.clone(),
                updated_at: now,
                next_date: crate::model::today_iso(),
                ..WordEntry::default()
            };
            entry.record_context(&extracted_sentence);
            profile.vocab.insert(lookup_key.clone(), entry);
            entry_mutated = true;
        } else if let Some(entry) = profile.vocab.get_mut(&lookup_key) {
            if entry.record_context(&extracted_sentence) {
                entry.updated_at = crate::model::now_iso();
                entry_mutated = true;
            }
            if entry.source_title.trim().is_empty() && !title.trim().is_empty() {
                entry.source_title = title.to_string();
            }
        }
    }
    if trigger_auto_actions {
        let auto_tts_headword = if selection_changed && app.data.prefs.auto_tts_on_word_focus {
            Some(
                app.data
                    .profiles
                    .get(lang)
                    .and_then(|p| p.vocab.get(&lookup_key))
                    .map(|entry| {
                        crate::views::flashcards::format_headword(&entry.word, &entry.article)
                    })
                    .unwrap_or_else(|| token.text.clone()),
            )
        } else {
            None
        };
        queue_auto_translate(app, lang, &lookup_key);
        if let Some(headword) = auto_tts_headword {
            let eff_lang = crate::model::effective_learning_language(&app.data.prefs);
            #[cfg(not(target_os = "android"))]
            {
                stop_tts(app);
                let tts_cfg = crate::tts::TtsConfig::from_prefs(&app.data.prefs);
                crate::tts::speak_word_with_config(headword, eff_lang, tts_cfg);
            }
            #[cfg(target_os = "android")]
            {
                stop_tts(app);
                let _ = crate::tts::speak_android(&headword, &eff_lang, &app.data.prefs.tts_rate);
            }
        }
    }
    app.data
        .update_text_position(text_id, paragraph_char_offsets[p_idx]);
    if entry_mutated {
        app.bump_data_rev();
    }
    app.reader.scroll_save_due =
        Some(Instant::now() + std::time::Duration::from_millis(1200));
}

/// Ensure the currently focused `nav_ordinal` has a persisted vocab entry
/// before mutating actions (`1`–`4`, `e`, `n`, `Ctrl+E`, etc.).
#[allow(clippy::too_many_arguments)]
fn ensure_nav_word_selected(
    app: &mut WordHunterApp,
    text_id: &str,
    title: &str,
    lang: &str,
    paragraphs: &[&str],
    paragraph_char_offsets: &[usize],
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
) -> Option<String> {
    if let Some(key) = app.selected_word_key.clone() {
        return Some(key);
    }
    let ord = app.reader.nav_ordinal?;
    if ord >= word_positions.len() {
        return None;
    }
    select_ordinal(
        app,
        text_id,
        title,
        lang,
        paragraphs,
        paragraph_char_offsets,
        word_positions,
        tokenized,
        ord,
    );
    app.selected_word_key.clone()
}

// ---------------------------------------------------------------------------
// PDF page image: pdftoppm render on desktop, platform PdfRenderer
// on Android (import_formats::render_pdf_page_png); PNG decode on a
// worker thread, egui texture created on the UI thread
// (flashcards.rs image-cache pattern, keyed by local file identity
// instead of URL).
// ---------------------------------------------------------------------------

use std::collections::{HashMap, HashSet};

/// 1-based PDF page containing char offset `pos_chars`: 1 + the number of
/// form-feed page separators before it (pages joined with `"\n\u{C}\n"`).
fn page_of_position(content: &str, pos_chars: usize) -> u32 {
    1 + content
        .chars()
        .take(pos_chars)
        .filter(|&c| c == '\u{C}')
        .count() as u32
}

fn pdf_total_pages(content: &str) -> u32 {
    1 + content.chars().filter(|&c| c == '\u{C}').count() as u32
}

struct PdfPageImage {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

/// `(path, 1-based page, mtime nanos since epoch, file length, dpi)`
type PdfPageKey = (String, u32, u128, u64, u32);

#[derive(Default)]
struct PdfPageCache {
    textures: HashMap<PdfPageKey, egui::TextureHandle>,
    pending: HashMap<PdfPageKey, mpsc::Receiver<Option<PdfPageImage>>>,
    failed: HashSet<PdfPageKey>,
}

fn pdf_page_cache() -> &'static std::sync::Mutex<PdfPageCache> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<PdfPageCache>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(PdfPageCache::default()))
}

fn render_and_decode_pdf_page(pdf_path: &str, page: u32, dpi: u32) -> Option<PdfPageImage> {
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
fn pdf_page_texture(ui: &egui::Ui, key: &PdfPageKey) -> Option<egui::TextureHandle> {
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

fn pdf_page_is_pending(key: &PdfPageKey) -> bool {
    pdf_page_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .pending
        .contains_key(key)
}

/// One reconciled OCR word box scaled for painting over the page
/// image (production `.pdf-ocr-word` buttons).
#[derive(Debug, Clone)]
struct OcrOverlayWord {
    text: String,
    ordinal: Option<usize>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    status: Option<VocabStatus>,
    repetition: i64,
    selected: bool,
    playback: bool,
    bookmark_color: Option<egui::Color32>,
}

/// Reconciled word boxes for one OCR page, in page-image pixels.
#[derive(Debug, Clone)]
struct OcrOverlayPage {
    page_width: f64,
    page_height: f64,
    /// Legacy pdf-text-layer bounds need the production y/height
    /// correction when painted (see `pdfOcrRect` in production).
    legacy_bounds: bool,
    words: Vec<OcrOverlayWord>,
}

/// One tokenized target word with exact char and UTF-8 byte spans inside a
/// PDF page segment.
#[derive(Debug, Clone)]
struct OcrTargetSpan {
    text: String,
    word_only: String,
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
fn uses_legacy_pdf_text_layer_bounds(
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

fn ocr_target_word_spans(text: &str, lang: &str, algorithm: &str) -> Vec<OcrTargetSpan> {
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
fn ocr_target_words(text: &str, lang: &str, algorithm: &str) -> Vec<(String, usize)> {
    ocr_target_word_spans(text, lang, algorithm)
        .into_iter()
        .map(|s| (s.text, s.char_start))
        .collect()
}

fn smart_join_ocr_words(left: &str, right: &str) -> String {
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

fn bake_ocr_box(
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

fn merge_ocr_word_boxes(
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

fn reconstruct_segment_from_boxes(boxes: &[crate::model::OcrWordBox]) -> String {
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

fn ocr_apply_merge_pair(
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

fn ocr_apply_delete_box(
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

fn ocr_apply_edit_word(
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

fn ocr_apply_split_box(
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

fn ocr_apply_add_box(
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

fn load_page_ocr_draft(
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

fn open_ocr_box_editor(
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

fn persist_pdf_ocr_page_edit(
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
    app.reader.doc_cache = None;
    app.reader.para_layout_cache = None;
    app.save();
    true
}

/// Build the overlay boxes for the reader's current PDF page from the
/// stored OCR page (source words reconciled to the effective page
/// text). `None` when the book has no OCR page data for it.
#[allow(clippy::too_many_arguments)]
fn build_ocr_overlay(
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
fn resolve_overlay_word_click(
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

fn adjust_pdf_zoom(current: f64, delta: f64) -> f64 {
    (((current + delta) * 20.0).round() / 20.0).clamp(PDF_ZOOM_MIN, PDF_ZOOM_MAX)
}

/// Char range `[start, end)` of the 1-based PDF page segment in
/// `content` (segments split on form feeds, production joining).
fn pdf_page_char_range(content: &str, page: u32) -> (usize, usize) {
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

fn current_pdf_page(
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

fn switch_pdf_page(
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
fn paint_pdf_icon_btn(
    ui: &mut egui::Ui,
    icon: crate::svg_assets::UiIcon,
    hover: &str,
    enabled: bool,
    tokens: &crate::app::ThemeTokens,
) -> egui::Response {
    paint_pdf_icon_btn_active(ui, icon, hover, enabled, false, tokens)
}

fn paint_pdf_icon_btn_active(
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

fn measure_pager_metrics(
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
fn render_pager_controls(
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
fn show_pdf_pagination_footer(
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
fn show_compact_top_pager(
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

fn reader_tr(app: &WordHunterApp, key: &str, fallback: &str) -> String {
    let s = app.t(key);
    if s == key {
        fallback.to_string()
    } else {
        s
    }
}

fn format_video_time(secs: f64) -> String {
    let total = secs.max(0.0).floor() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[allow(clippy::too_many_arguments)]
fn show_embedded_video_panel(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    video_id: &str,
    text_id: &str,
    thumb_url: &str,
    saved_pos: f64,
    fallback_dur: f64,
    avail_h: f32,
    needs_subs: bool,
    lang: &str,
) -> crate::video_player::VideoSnapshot {
    let tex_id = crate::video_player::poll_and_update_texture(ui.ctx(), video_id);
    let snap = crate::video_player::snapshot(video_id, saved_pos);
    let effective_dur = snap.duration_secs.max(fallback_dur);
    let collapsed = app.ui_state.video_player_collapsed;
    let fetching_subs = app.reader.video_sub_fetch_rx.is_some();

    let radius = egui::CornerRadius::same(if tokens.glass { 10 } else { 8 });
    let frame_fill = crate::app::glass_subpanel_fill(tokens);
    let frame_stroke = crate::app::glass_card_stroke(tokens);

    let mut toggle_collapse = false;
    let mut cycle_size = false;
    let mut fetch_subs_clicked = false;
    let mut open_external = false;
    let mut toggle_play = false;
    let mut seek_to: Option<f64> = None;
    let mut next_speed: Option<f32> = None;
    let mut toggle_mute = false;
    let mut toggle_follow = false;

    let size_label = match app.reader.video_size_mode {
        1 => "L",
        2 => "S",
        _ => "M",
    };
    let mode_cap_h = match app.reader.video_size_mode {
        1 => 360.0_f32,
        2 => 175.0_f32,
        _ => 250.0_f32,
    };
    let max_stage_h = (avail_h * 0.44).clamp(140.0, 380.0).min(mode_cap_h);
    let avail_w = ui.available_width().max(220.0);

    egui::Frame::new()
        .fill(frame_fill)
        .stroke(frame_stroke)
        .corner_radius(radius)
        .inner_margin(egui::Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width((avail_w - 22.0).max(200.0));
            ui.set_max_width((avail_w - 22.0).max(200.0));

            // Compact header bar
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                egui::Frame::new()
                    .fill(tokens.accent.gamma_multiply(0.18))
                    .stroke(egui::Stroke::new(1.0, tokens.accent.gamma_multiply(0.55)))
                    .corner_radius(egui::CornerRadius::same(5))
                    .inner_margin(egui::Margin::symmetric(6, 2))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new("YouTube")
                                .size(11.0)
                                .strong()
                                .color(tokens.accent),
                        );
                    });
                let toggle_lbl = if collapsed {
                    reader_tr(app, "reader.videoShow", "Show video")
                } else {
                    reader_tr(app, "reader.videoHide", "Hide video")
                };
                if ui
                    .small_button(format!(
                        "{} {toggle_lbl}",
                        if collapsed { "▾" } else { "▴" }
                    ))
                    .clicked()
                {
                    toggle_collapse = true;
                }
                if snap.playing {
                    ui.label(
                        egui::RichText::new(format_video_time(snap.position_secs))
                            .size(11.5)
                            .color(tokens.muted),
                    );
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if ui
                        .small_button(format!(
                            "{} ↗",
                            reader_tr(app, "reader.videoOpenExternal", "Open on YouTube")
                        ))
                        .clicked()
                    {
                        open_external = true;
                    }
                    if needs_subs || fetching_subs {
                        let sub_lbl = if fetching_subs {
                            reader_tr(app, "reader.videoFetchingSubs", "Fetching subtitles…")
                        } else {
                            reader_tr(app, "reader.videoFetchSubs", "Fetch subtitles")
                        };
                        if ui
                            .add_enabled(
                                !fetching_subs,
                                egui::Button::new(
                                    egui::RichText::new(sub_lbl)
                                        .size(11.5)
                                        .color(tokens.accent_ink),
                                )
                                .fill(tokens.accent)
                                .corner_radius(egui::CornerRadius::same(6))
                                .min_size(egui::vec2(0.0, 22.0)),
                            )
                            .clicked()
                        {
                            fetch_subs_clicked = true;
                        }
                    }
                    if !collapsed && !snap.ffmpeg_missing {
                        if ui
                            .small_button(format!("{size_label}"))
                            .on_hover_text("S / M / L")
                            .clicked()
                        {
                            cycle_size = true;
                        }
                    }
                });
            });

            if !collapsed {
                ui.add_space(6.0);
                let aspect = snap.aspect.clamp(0.5, 3.0);
                let stage_max_w = (ui.available_width() - 4.0).max(180.0);
                let mut stage_h = max_stage_h;
                let mut stage_w = stage_h * aspect;
                if stage_w > stage_max_w {
                    stage_w = stage_max_w;
                    stage_h = (stage_w / aspect).max(120.0);
                }
                let pad_x = ((stage_max_w - stage_w) * 0.5).max(0.0);
                ui.horizontal(|ui| {
                    if pad_x > 0.0 {
                        ui.add_space(pad_x);
                    }
                    let (stage_rect, stage_resp) = ui.allocate_exact_size(
                        egui::vec2(stage_w, stage_h),
                        egui::Sense::click(),
                    );
                    let stage_rad = egui::CornerRadius::same(8);
                    ui.painter()
                        .rect_filled(stage_rect, stage_rad, egui::Color32::from_rgb(10, 14, 20));
                    if let Some(tid) = tex_id {
                        ui.painter().image(
                            tid,
                            stage_rect,
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            egui::Color32::WHITE,
                        );
                    } else {
                        crate::views::flashcards::paint_cover_image(ui, thumb_url, stage_rect);
                        ui.painter().rect_filled(
                            stage_rect,
                            stage_rad,
                            egui::Color32::from_black_alpha(96),
                        );
                    }
                    ui.painter().rect_stroke(
                        stage_rect,
                        stage_rad,
                        crate::app::glass_card_stroke(tokens),
                        egui::StrokeKind::Inside,
                    );

                    // Centered play / loading overlay when not actively rendering live video.
                    if snap.loading {
                        let pill_rect = egui::Rect::from_center_size(
                            stage_rect.center(),
                            egui::vec2(180.0, 34.0),
                        );
                        ui.painter().rect_filled(
                            pill_rect,
                            egui::CornerRadius::same(17),
                            egui::Color32::from_black_alpha(180),
                        );
                        ui.painter().text(
                            pill_rect.center(),
                            egui::Align2::CENTER_CENTER,
                            reader_tr(app, "reader.videoLoading", "Loading video stream…"),
                            egui::FontId::proportional(12.5),
                            egui::Color32::WHITE,
                        );
                    } else if !snap.playing {
                        let center = stage_rect.center();
                        let circle_r = if stage_resp.hovered() { 29.0 } else { 26.0 };
                        ui.painter().circle_filled(
                            center,
                            circle_r,
                            if stage_resp.hovered() {
                                tokens.accent
                            } else {
                                egui::Color32::from_black_alpha(175)
                            },
                        );
                        ui.painter().circle_stroke(
                            center,
                            circle_r,
                            egui::Stroke::new(1.5, egui::Color32::from_white_alpha(190)),
                        );
                        crate::svg_assets::paint_icon_at(
                            ui.ctx(),
                            ui.painter(),
                            center + egui::vec2(1.5, 0.0),
                            20.0,
                            crate::svg_assets::UiIcon::Play,
                            if stage_resp.hovered() {
                                tokens.accent_ink
                            } else {
                                egui::Color32::WHITE
                            },
                        );
                    }

                    // Bottom status pill for errors or missing ffmpeg.
                    let notice = if cfg!(target_os = "android") {
                        Some(reader_tr(
                            app,
                            "reader.videoOpenYoutube",
                            "Tap to open video on YouTube",
                        ))
                    } else if snap.ffmpeg_missing {
                        Some(reader_tr(
                            app,
                            "reader.videoFfmpegMissing",
                            "Install ffmpeg to play YouTube video inline.",
                        ))
                    } else {
                        snap.error.clone()
                    };
                    if let Some(msg) = notice {
                        let bar_rect = egui::Rect::from_min_max(
                            egui::pos2(stage_rect.min.x + 8.0, stage_rect.max.y - 30.0),
                            egui::pos2(stage_rect.max.x - 8.0, stage_rect.max.y - 6.0),
                        );
                        ui.painter().rect_filled(
                            bar_rect,
                            egui::CornerRadius::same(6),
                            egui::Color32::from_black_alpha(200),
                        );
                        ui.painter().text(
                            bar_rect.center(),
                            egui::Align2::CENTER_CENTER,
                            msg,
                            egui::FontId::proportional(11.0),
                            egui::Color32::from_rgb(255, 210, 160),
                        );
                    }

                    if stage_resp
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        if cfg!(target_os = "android") || snap.ffmpeg_missing {
                            open_external = true;
                        } else {
                            toggle_play = true;
                        }
                    }
                });

                // Transport controls bar (desktop with ffmpeg)
                if !cfg!(target_os = "android") && !snap.ffmpeg_missing {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let play_tip = if snap.playing {
                            reader_tr(app, "reader.videoPause", "Pause")
                        } else {
                            reader_tr(app, "reader.videoPlay", "Play")
                        };
                        let play_btn = ui
                            .add(
                                egui::Button::new("")
                                    .min_size(egui::vec2(28.0, 24.0))
                                    .fill(tokens.accent)
                                    .corner_radius(egui::CornerRadius::same(6)),
                            )
                            .on_hover_text(play_tip);
                        crate::svg_assets::paint_icon_at(
                            ui.ctx(),
                            ui.painter(),
                            play_btn.rect.center(),
                            13.0,
                            if snap.playing {
                                crate::svg_assets::UiIcon::Pause
                            } else {
                                crate::svg_assets::UiIcon::Play
                            },
                            tokens.accent_ink,
                        );
                        if play_btn.clicked() {
                            toggle_play = true;
                        }
                        if ui
                            .add(
                                egui::Button::new(egui::RichText::new("−5s").size(11.0))
                                    .min_size(egui::vec2(34.0, 24.0)),
                            )
                            .on_hover_text(reader_tr(app, "reader.videoBack5s", "Back 5s"))
                            .clicked()
                        {
                            seek_to = Some((snap.position_secs - 5.0).max(0.0));
                        }
                        if ui
                            .add(
                                egui::Button::new(egui::RichText::new("+5s").size(11.0))
                                    .min_size(egui::vec2(34.0, 24.0)),
                            )
                            .on_hover_text(reader_tr(app, "reader.videoFwd5s", "Forward 5s"))
                            .clicked()
                        {
                            let cap = if effective_dur > 0.0 {
                                effective_dur
                            } else {
                                snap.position_secs + 5.0
                            };
                            seek_to = Some((snap.position_secs + 5.0).min(cap));
                        }

                        let time_text = if effective_dur > 0.0 {
                            format!(
                                "{} / {}",
                                format_video_time(
                                    app.reader.video_scrub_draft.unwrap_or(snap.position_secs)
                                ),
                                format_video_time(effective_dur)
                            )
                        } else {
                            format_video_time(
                                app.reader.video_scrub_draft.unwrap_or(snap.position_secs),
                            )
                        };
                        ui.label(
                            egui::RichText::new(time_text)
                                .size(11.5)
                                .color(tokens.muted),
                        );

                        let speed_lbl = format!("{:.2}×", snap.speed)
                            .replace(".00×", "×")
                            .replace(".50×", ".5×");
                        let right_reserve = 190.0_f32;
                        let slider_w = (ui.available_width() - right_reserve).max(70.0);
                        let dur_max = effective_dur.max(1.0);
                        let mut draft_pos = app
                            .reader
                            .video_scrub_draft
                            .unwrap_or(snap.position_secs)
                            .clamp(0.0, dur_max);
                        let slider_resp = ui.add_sized(
                            egui::vec2(slider_w, 22.0),
                            egui::Slider::new(&mut draft_pos, 0.0..=dur_max).show_value(false),
                        );
                        if slider_resp.dragged() {
                            app.reader.video_scrub_draft = Some(draft_pos);
                        }
                        if slider_resp.drag_stopped()
                            || (slider_resp.clicked() && !slider_resp.dragged())
                        {
                            seek_to = Some(draft_pos);
                            app.reader.video_scrub_draft = None;
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            let follow = app.reader.video_auto_follow;
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(reader_tr(
                                            app,
                                            "reader.videoAutoFollow",
                                            "Auto-follow",
                                        ))
                                        .size(11.0)
                                        .color(if follow {
                                            tokens.accent
                                        } else {
                                            tokens.muted
                                        }),
                                    )
                                    .fill(if follow {
                                        tokens.accent.gamma_multiply(0.16)
                                    } else {
                                        egui::Color32::TRANSPARENT
                                    })
                                    .stroke(egui::Stroke::new(
                                        1.0,
                                        if follow {
                                            tokens.accent.gamma_multiply(0.55)
                                        } else {
                                            tokens.line
                                        },
                                    ))
                                    .corner_radius(egui::CornerRadius::same(10))
                                    .min_size(egui::vec2(0.0, 22.0)),
                                )
                                .clicked()
                            {
                                toggle_follow = true;
                            }
                            let mute_btn = ui
                                .add(
                                    egui::Button::new("")
                                        .min_size(egui::vec2(26.0, 22.0))
                                        .corner_radius(egui::CornerRadius::same(6)),
                                )
                                .on_hover_text(if snap.muted { "Unmute" } else { "Mute" });
                            crate::svg_assets::paint_icon_at(
                                ui.ctx(),
                                ui.painter(),
                                mute_btn.rect.center(),
                                13.5,
                                if snap.muted {
                                    crate::svg_assets::UiIcon::VolumeOff
                                } else {
                                    crate::svg_assets::UiIcon::Speaker
                                },
                                if snap.muted { tokens.red } else { tokens.ink },
                            );
                            if mute_btn.clicked() {
                                toggle_mute = true;
                            }
                            if ui
                                .small_button(speed_lbl)
                                .on_hover_text(reader_tr(
                                    app,
                                    "reader.videoSpeed",
                                    "Playback speed",
                                ))
                                .clicked()
                            {
                                let next = if snap.speed < 0.9 {
                                    1.0
                                } else if snap.speed < 1.15 {
                                    1.25
                                } else if snap.speed < 1.4 {
                                    1.5
                                } else {
                                    0.75
                                };
                                next_speed = Some(next);
                            }
                        });
                    });
                }
            }
        });

    if toggle_collapse {
        app.ui_state.video_player_collapsed = !collapsed;
        app.store.save_ui_state(&app.ui_state);
    }
    if cycle_size {
        app.reader.video_size_mode = (app.reader.video_size_mode + 1) % 3;
    }
    if toggle_follow {
        app.reader.video_auto_follow = !app.reader.video_auto_follow;
    }
    if toggle_mute {
        crate::video_player::toggle_mute();
    }
    if let Some(sp) = next_speed {
        crate::video_player::set_speed(ui.ctx(), video_id, sp);
    }
    if let Some(target) = seek_to {
        crate::video_player::seek(ui.ctx(), video_id, target);
        app.ui_state
            .video_positions
            .insert(text_id.to_string(), target);
        app.store.save_ui_state(&app.ui_state);
        app.reader.video_last_saved_pos = target;
    }
    if toggle_play {
        crate::video_player::toggle_play_pause(ui.ctx(), video_id, saved_pos);
    }
    if open_external {
        let t_secs = snap.position_secs.floor() as u64;
        let url = if t_secs > 2 {
            format!("https://www.youtube.com/watch?v={video_id}&t={t_secs}s")
        } else {
            crate::import_formats::canonical_youtube_watch_url(video_id)
        };
        open_url(&url);
    }
    if fetch_subs_clicked && app.reader.video_sub_fetch_rx.is_none() {
        let watch_url = crate::import_formats::canonical_youtube_watch_url(video_id);
        let pref_lang = lang.to_string();
        let tid = text_id.to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        app.reader.video_sub_fetch_rx = Some(rx);
        std::thread::spawn(move || {
            let res =
                crate::import_formats::fetch_youtube_video_with_captions(&watch_url, &pref_lang);
            let _ = tx.send((tid, res));
        });
        ui.ctx().request_repaint_after_secs(0.15);
        app.set_status(reader_tr(
            app,
            "reader.videoFetchingSubs",
            "Fetching subtitles…",
        ));
    }

    snap
}

enum PdfToolbarAction {
    CorrectPage,
    CorrectSentence,
    ToggleBoxEditor,
    SwitchToText,
    ZoomOut,
    ZoomReset,
    ZoomIn,
}

enum OcrBoxBarAction {
    Save,
    Cancel,
    Discard,
}

struct OcrEditorLabels {
    select_tool: String,
    move_all: String,
    add_box: String,
    undo: String,
    redo: String,
    cancel: String,
    save: String,
    merge_prev: String,
    merge_next: String,
    split_word: String,
    delete_box: String,
    hint: String,
    unsaved: String,
    discard: String,
    keep_editing: String,
}

fn ocr_tr(app: &WordHunterApp, key: &str, fallback: &str) -> String {
    let val = app.t(key);
    if val == key {
        fallback.to_string()
    } else {
        val
    }
}

fn ocr_box_word_input_id() -> egui::Id {
    egui::Id::unique("pdf-box-editor-word-input")
}

fn pdf_quick_word_edit_id() -> egui::Id {
    egui::Id::unique("pdf-quick-word-edit")
}

fn commit_ocr_box_editor_word_draft(ed: &mut OcrBoxEditorState, lang: &str, algo: &str) -> bool {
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

fn ocr_handle_pos(rect: egui::Rect, handle: OcrResizeHandle) -> egui::Pos2 {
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

fn ocr_handle_cursor(handle: OcrResizeHandle) -> egui::CursorIcon {
    match handle {
        OcrResizeHandle::Nw | OcrResizeHandle::Se => egui::CursorIcon::ResizeNwSe,
        OcrResizeHandle::Ne | OcrResizeHandle::Sw => egui::CursorIcon::ResizeNeSw,
        OcrResizeHandle::E | OcrResizeHandle::W => egui::CursorIcon::ResizeHorizontal,
        OcrResizeHandle::N | OcrResizeHandle::S => egui::CursorIcon::ResizeVertical,
    }
}

fn ocr_hit_handle(rect: egui::Rect, pos: egui::Pos2) -> Option<OcrResizeHandle> {
    let show_edges = rect.width() >= 28.0 && rect.height() >= 22.0;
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
    for h in corners {
        if ocr_handle_pos(rect, h).distance(pos) <= 8.5 {
            return Some(h);
        }
    }
    if show_edges {
        for h in edges {
            if ocr_handle_pos(rect, h).distance(pos) <= 7.5 {
                return Some(h);
            }
        }
    }
    None
}

fn ocr_hit_box_index(scaled: &[egui::Rect], pos: egui::Pos2) -> Option<usize> {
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

fn ocr_pill_button(
    ui: &mut egui::Ui,
    icon: crate::svg_assets::UiIcon,
    label: &str,
    active: bool,
    enabled: bool,
    danger: bool,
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
        let g = ui
            .painter()
            .layout_no_wrap(label.to_string(), egui::FontId::proportional(11.5), fg);
        text_w = g.size().x + 5.0;
        Some(g)
    } else {
        None
    };
    let w = (24.0 + text_w).max(28.0);
    let h = 26.0;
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
        rect.left() + 12.0
    } else {
        rect.center().x
    };
    crate::svg_assets::paint_icon_at(
        ui.ctx(),
        ui.painter(),
        egui::pos2(icon_cx, rect.center().y),
        13.0,
        icon,
        fg,
    );
    if let Some(g) = galley {
        ui.painter().galley(
            egui::pos2(rect.left() + 21.0, rect.center().y - g.size().y * 0.5),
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

fn show_ocr_box_edit_bar(
    ui: &mut egui::Ui,
    ed: &mut OcrBoxEditorState,
    lang: &str,
    algo: &str,
    tokens: &crate::app::ThemeTokens,
    labels: &OcrEditorLabels,
) -> Option<OcrBoxBarAction> {
    ed.sync_word_draft();
    let mut action: Option<OcrBoxBarAction> = None;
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
                    &labels.move_all,
                    ed.tool == OcrEditTool::MoveAll,
                    true,
                    false,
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
                            egui::RichText::new(&labels.cancel).size(11.5).color(tokens.ink),
                        )
                        .min_size(egui::vec2(52.0, 26.0))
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
                                .size(11.5)
                                .strong()
                                .color(tokens.accent_ink),
                        )
                        .min_size(egui::vec2(56.0, 26.0))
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

fn paint_ocr_box_tag(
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
fn handle_ocr_box_canvas(
    ui: &mut egui::Ui,
    image_response: &egui::Response,
    ed: &mut OcrBoxEditorState,
    tex_size: egui::Vec2,
    lang: &str,
    algo: &str,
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
                .and_then(|sr| ocr_hit_handle(*sr, pos))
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
                .and_then(|(s, sr)| ocr_hit_handle(sr, origin).map(|h| (s, h)));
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

    // Paint all boxes
    let painter = ui.painter();
    let hovered_idx = if ed.drag.is_none() && image_response.hovered() {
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
            for h in handles {
                let hp = ocr_handle_pos(*sr, h);
                let hr = egui::Rect::from_center_size(hp, egui::vec2(7.0, 7.0));
                painter.rect_filled(hr, egui::CornerRadius::same(1), egui::Color32::WHITE);
                painter.rect_stroke(
                    hr,
                    egui::CornerRadius::same(1),
                    egui::Stroke::new(1.5, tokens.accent),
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

fn show_pdf_quick_word_bar(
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
                    let input_w = (avail_w - 60.0).max(72.0);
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
fn show_pdf_ocr_viewer(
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
    overlay: Option<&OcrOverlayPage>,
    mut box_editor: Option<&mut OcrBoxEditorState>,
    editor_lang: &str,
    editor_algo: &str,
    overlay_clicked: &mut Option<usize>,
    overlay_dblclicked: &mut Option<usize>,
    tokens: &crate::app::ThemeTokens,
    colors: &TokenColors,
    pdf_zoom: &mut f64,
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
) -> (Option<egui::Rect>, Option<PdfToolbarAction>, bool, Option<u32>) {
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
    let prefer_crisp_pdf = (stored_tex.is_none() || *pdf_zoom > 1.05 || stored_too_small)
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
    let mut scroll_area = egui::ScrollArea::both()
        .id_salt("pdf-ocr-page-scroll")
        .auto_shrink([false, false])
        .max_height(scroll_max_h)
        .animated(animations_enabled);
    if editing_boxes {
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
                                .sense(if editing_boxes {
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
            *pdf_zoom = (*pdf_zoom * f64::from(zd)).clamp(PDF_ZOOM_MIN, PDF_ZOOM_MAX);
        }
    }
    let toolbar_w = 6.0 * 34.0 + 54.0 + 6.0 * 5.0 + 6.0;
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
            (viewport_rect.right() - toolbar_w - 14.0).max(viewport_rect.left() + 6.0),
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
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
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
    (Some(viewport_rect), action, playback_followed, pdf_footer_goto)
}

/// Reset the OCR correction dialog state (save / cancel / window ×);
/// the draft is dropped so a later open re-seeds from the page segment.
fn clear_ocr_correction(app: &mut WordHunterApp) {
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
fn pdf_sentence_range(segment: &str, word_start: usize, word_end: usize) -> Option<(usize, usize)> {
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
fn pdf_word_byte_range(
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
fn pdf_sentence_seed(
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
fn show_ocr_correction_window(app: &mut WordHunterApp, ui: &mut egui::Ui) {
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
    egui::Window::new(title)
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
        });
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
                    let new_segment_for_ocr = new_segment.clone();
                    let new_content = {
                        let mut segments: Vec<&str> = doc.content.split('\u{C}').collect();
                        if segments.is_empty() {
                            segments.push("");
                        }
                        let index =
                            (page.saturating_sub(1) as usize).min(segments.len().saturating_sub(1));
                        segments[index] = new_segment;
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

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    let Some(text_id) = app.selected_text_id.clone() else {
        show_no_text_hint(app, ui);
        return;
    };

    let word_detection_algorithm = app.data.prefs.word_detection_algorithm.clone();
    let _prof_resolve_t0 = if crate::profiler::enabled() {
        Some(Instant::now())
    } else {
        None
    };
    let (saved_position, lang, is_builtin_text, needs_tier1_rebuild) = {
        let user_doc = app.data.text(&text_id);
        let fallback_lang = app.current_lang();
        if let Some(doc) = user_doc {
            let lang = if doc.language.trim().is_empty() {
                fallback_lang
            } else {
                doc.language.clone()
            };
            let content_len = doc.content.len();
            let content_hash = fast_content_hash(&doc.content);
            let hit = app.reader.doc_cache.as_ref().is_some_and(|c| {
                !c.is_builtin
                    && c.text_id == text_id
                    && c.lang == lang
                    && c.algorithm == word_detection_algorithm
                    && c.content_len == content_len
                    && c.content_hash == content_hash
                    && c.title == doc.title
                    && c.author == doc.author
                    && c.text_kind == doc.kind
                    && c.source_path == doc.source_path
            });
            (doc.position_chars, lang, false, !hit)
        } else if let Some(meta) = crate::starter_books::find(&text_id) {
            let lang = if meta.lang.trim().is_empty() {
                fallback_lang
            } else {
                meta.lang.clone()
            };
            let pos = app
                .data
                .prefs
                .builtin_positions
                .get(&text_id)
                .copied()
                .unwrap_or(0);
            let hit = app.reader.doc_cache.as_ref().is_some_and(|c| {
                c.is_builtin
                    && c.text_id == text_id
                    && c.lang == lang
                    && c.algorithm == word_detection_algorithm
            });
            (pos, lang, true, !hit)
        } else {
            show_no_text_hint(app, ui);
            return;
        }
    };
    if let Some(t0) = _prof_resolve_t0 {
        crate::profiler::add_resolve(t0.elapsed().as_micros() as u64);
    }

    let _prof_tok_t0 = if crate::profiler::enabled() {
        Some(Instant::now())
    } else {
        None
    };
    if needs_tier1_rebuild {
        let resolved = if is_builtin_text {
            crate::starter_books::as_text_doc(&text_id, saved_position)
        } else {
            app.data.text(&text_id).cloned()
        };
        let Some(doc) = resolved else {
            show_no_text_hint(app, ui);
            return;
        };
        let doc_rev = app.reader.next_doc_rev;
        app.reader.next_doc_rev = app.reader.next_doc_rev.wrapping_add(1).max(1);
        let built = build_cached_reader_doc(
            text_id.clone(),
            lang.clone(),
            word_detection_algorithm.clone(),
            is_builtin_text,
            doc.title,
            doc.author,
            doc.kind,
            doc.source_path,
            doc.source_url,
            doc.page_url,
            doc.content,
            doc_rev,
        );
        app.reader.doc_cache = Some(Arc::new(built));
        app.reader.para_layout_cache = None;
    }
    if let Some(t0) = _prof_tok_t0 {
        crate::profiler::add_tokenize(t0.elapsed().as_micros() as u64);
    }

    let _prof_stats_t0 = if crate::profiler::enabled() {
        Some(Instant::now())
    } else {
        None
    };
    let need_tier2 = app.reader.doc_cache.as_ref().is_some_and(|c| {
        c.vocab_rev == 0 || c.vocab_data_rev != app.data_rev || c.vocab_lang != lang
    });
    if need_tier2 {
        let profile = app.data.profiles.get(&lang);
        if let Some(arc) = app.reader.doc_cache.as_mut() {
            let doc_mut = Arc::make_mut(arc);
            refresh_reader_doc_vocab(doc_mut, profile, &lang, app.data_rev);
        }
    }
    if let Some(t0) = _prof_stats_t0 {
        crate::profiler::add_stats(t0.elapsed().as_micros() as u64);
    }

    let doc_arc = app.reader.doc_cache.as_ref().unwrap().clone();
    let title = doc_arc.title.clone();
    let author = doc_arc.author.clone();
    let text_kind = doc_arc.text_kind.clone();
    let source_path = doc_arc.source_path.clone();
    let source_url = doc_arc.source_url.clone();
    let page_url = doc_arc.page_url.clone();
    let content: &str = &doc_arc.content;
    let paragraphs: Vec<&str> = doc_arc
        .paragraph_ranges
        .iter()
        .map(|&(s, e)| &doc_arc.content[s..e])
        .collect();
    let paragraph_char_offsets: &[usize] = &doc_arc.paragraph_char_offsets;
    let tokenized: &[Vec<TokenInfo>] = &doc_arc.tokenized;
    let word_positions: &[(usize, usize)] = &doc_arc.word_positions;
    let paragraph_word_offsets: &[usize] = &doc_arc.paragraph_word_offsets;
    let para_token_starts: &[usize] = &doc_arc.para_token_starts;
    let word_token_global: &[usize] = &doc_arc.word_token_global;
    let total_tokens = doc_arc.total_tokens;
    let unique_total = doc_arc.unique_total;
    let occurrence_total = doc_arc.occurrence_total;
    let known_ignored_count = doc_arc.known_ignored_count;
    let learning_count = doc_arc.learning_count;
    let new_count = doc_arc.new_count;

    let total_chars = doc_arc.total_chars;
    let eff_lang = crate::model::effective_learning_language(&app.data.prefs);
    let theme_tokens = crate::app::tokens_for(&app.data.prefs.theme);
    let token_colors = resolve_token_colors(&app.data.prefs, &theme_tokens);
    let data_dir = app
        .store
        .path()
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default();
    let line_height_factor =
        crate::model::reader_line_height_factor(&app.data.prefs.reader_line_height);
    let justify_text = app.data.prefs.reader_text_align == "justify";
    let reader_max_width = crate::model::reader_max_width_px(&app.data.prefs.reader_max_width);
    let word_panel_width =
        crate::model::clamp_reader_sidebar_width(app.data.prefs.reader_sidebar_width) as f32;
    // PDF imports or stored OCR pages expose page-image/overlay affordances.
    let is_pdf_with_ocr_early = app
        .data
        .text(&text_id)
        .is_some_and(|d| !d.pdf_ocr_pages.is_empty());
    let is_pdf_source = source_path.to_lowercase().ends_with(".pdf") || is_pdf_with_ocr_early;
    let font_size = app.data.prefs.reader_font_size;
    // Reader body font family from prefs ("serif" default, "sans",
    // "dyslexia"); unknown values fall back to the serif family. The
    // "reader-dyslexia" face is registered in lib.rs like "reader-serif".
    let reader_font_family = match app.data.prefs.reader_font_family.as_str() {
        "sans" => egui::FontFamily::Proportional,
        "mono" => egui::FontFamily::Monospace,
        "atkinson" => egui::FontFamily::Name("reader-atkinson".into()),
        "dyslexia" => egui::FontFamily::Name("reader-dyslexia".into()),
        _ => egui::FontFamily::Name("reader-serif".into()),
    };
    let reader_font_family_id: u8 = match app.data.prefs.reader_font_family.as_str() {
        "sans" => 1,
        "dyslexia" => 2,
        "mono" => 3,
        "atkinson" => 4,
        _ => 0,
    };
    let hide_known_ignored = app.data.prefs.hide_known_ignored;
    let highlight_new = app.data.prefs.highlight_new;
    let highlight_tokens = app.data.prefs.highlight_tokens;
    let mut selected_key = app.selected_word_key.clone();

    if let Some((pend_tid, pend_page, pend_word_idx)) = app.reader.pending_select_pdf_word.take() {
        if pend_tid == text_id {
            resolve_overlay_word_click(
                app,
                &text_id,
                &title,
                &lang,
                content,
                pend_page,
                pend_word_idx,
                &paragraphs,
                paragraph_char_offsets,
                word_positions,
                tokenized,
            );
            selected_key = app.selected_word_key.clone();
        }
    }

    if !app.reader.auto_selected_initial
        && app.selected_word_key.is_none()
        && !word_positions.is_empty()
        && std::env::var("WORDHUNTER_NATIVE_SELECT_FIRST_WORD")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        app.reader.auto_selected_initial = true;
        select_ordinal(
            app,
            &text_id,
            &title,
            &lang,
            &paragraphs,
            paragraph_char_offsets,
            word_positions,
            tokenized,
            0,
        );
        selected_key = app.selected_word_key.clone();
    }

    if app.reader.scroll_restored_for.as_deref() != Some(text_id.as_str()) {
        app.reader.position_chars = saved_position;
    }

    // Precision resume: prefer ui-state.json `reader_scrolls` anchor over coarse `position_chars`.
    let restore_paragraph = if let Some(anchor) = app.ui_state.reader_scrolls.get(&text_id).cloned() {
        if anchor.para_idx < paragraphs.len() {
            Some(anchor.para_idx)
        } else if anchor.char_offset > 0 {
            paragraph_char_offsets
                .iter()
                .rposition(|&start| start <= anchor.char_offset)
        } else {
            None
        }
    } else if saved_position > 0 {
        paragraph_char_offsets
            .iter()
            .rposition(|&start| start <= saved_position)
    } else {
        None
    };

    // Inline bookmark indicators (production
    // `renderInlineBookmarkIndicators`): ordinal -> first bookmark's
    // color for this text; items without a stored wordIndex resolve
    // through their char offset like the jump target does.
    let bookmark_ordinals: std::collections::HashMap<usize, (egui::Color32, String)> = app
        .data
        .prefs
        .reader_bookmarks
        .get(&text_id)
        .map(|items| {
            let mut map: std::collections::HashMap<usize, (egui::Color32, String)> =
                std::collections::HashMap::new();
            let wpp_bm =
                crate::model::effective_words_per_page(app.data.prefs.words_per_page).max(1)
                    as usize;
            let active_algo = app.data.prefs.word_detection_algorithm.as_str();
            for bm in items {
                let algo_ok = bm.word_algorithm.as_deref() == Some(active_algo);
                let Some(ordinal) = bm.word_index.filter(|_| algo_ok).or_else(|| {
                    ordinal_for_char_offset(tokenized, paragraph_char_offsets, bm.offset)
                }) else {
                    continue;
                };
                let page_bm = if is_pdf_source {
                    page_of_position(content, bm.offset).max(1) as usize
                } else {
                    ordinal / wpp_bm + 1
                };
                let tip_label = if bm.label.trim().is_empty() {
                    bookmark_snippet(content, bm.offset)
                } else {
                    bm.label.trim().to_string()
                };
                map.entry(ordinal).or_insert_with(|| {
                    (
                        bookmark_dot_color(&theme_tokens, &bm.color),
                        format!("{tip_label} — Page {page_bm}"),
                    )
                });
            }
            map
        })
        .unwrap_or_default();

    // Word pagination (disabled in continuous dynamic-loading mode unless in PDF overlay).
    let pdf_overlay_active = is_pdf_source && app.reader.pdf_view_mode != "text";
    let continuous_mode = !pdf_overlay_active
        && (app.data.prefs.reader_continuous_scroll || app.data.prefs.words_per_page >= 999_999);
    let words_per_page = crate::model::effective_words_per_page(app.data.prefs.words_per_page);
    let wpp_usize = words_per_page.max(1) as usize;
    let total_pages = if continuous_mode {
        1
    } else {
        word_positions.len().div_ceil(wpp_usize).max(1)
    };
    if app.reader.page_text_id.as_deref() != Some(text_id.as_str()) {
        let initial_pos = app
            .ui_state
            .reader_scrolls
            .get(&text_id)
            .map(|a| a.char_offset)
            .unwrap_or(saved_position);
        let ordinal = app
            .ui_state
            .reader_scrolls
            .get(&text_id)
            .and_then(|a| a.word_ordinal)
            .filter(|&o| o < word_positions.len())
            .or_else(|| ordinal_for_char_offset(tokenized, paragraph_char_offsets, initial_pos))
            .unwrap_or(0);
        app.reader.page = if continuous_mode {
            1
        } else {
            ordinal / wpp_usize + 1
        };
        app.reader.page_text_id = Some(text_id.clone());
        app.reader.page_wpp = words_per_page;
    } else if !continuous_mode && app.reader.page_wpp != words_per_page {
        let ordinal =
            ordinal_for_char_offset(tokenized, paragraph_char_offsets, app.reader.position_chars)
                .unwrap_or(0);
        app.reader.page = (ordinal / wpp_usize + 1).max(1);
        app.reader.page_wpp = words_per_page;
    }
    app.reader.page = app.reader.page.clamp(1, total_pages);
    let mut current_page = app.reader.page;
    let mut start_word = if continuous_mode {
        0
    } else {
        (current_page - 1) * wpp_usize
    };
    let mut page_start_token = if continuous_mode || start_word == 0 {
        0
    } else {
        word_token_global
            .get(start_word)
            .copied()
            .unwrap_or(total_tokens)
    };
    let mut page_end_token = if continuous_mode {
        total_tokens
    } else {
        word_token_global
            .get(start_word + wpp_usize)
            .copied()
            .unwrap_or(total_tokens)
    };

    // Find matches belong to one text; switching texts invalidates them
    // (the bar/query stay, matches recompute on the next step/typing).
    if app.reader.find_text_id.as_deref() != Some(text_id.as_str()) {
        app.reader.find_text_id = Some(text_id.clone());
        app.reader.find_matches.clear();
        app.reader.find_current = 0;
    }

    // Keyboard shortcuts (production reader-keys.ts semantics), all gated
    // by the same no-text-edit-focused guard so arrows/digits keep editing
    // text fields while one has focus:
    //   ←/→ word navigation (clears phrase), Shift+←/→ phrase extension,
    //   ↑/↓ visual-line movement (previous frame's galley rows; falls back
    //   to same-index paragraph movement on the first frame / stale map),
    //   Ctrl+Home/End jump to first/last word,
    //   1-4 set status New/Learning/Known/Ignored (verified against
    //   production reader-keys.ts + word-editor.ts shortcut maps),
    //   Space speaks the word, Ctrl+Space the phrase/sentence,
    //   Shift+Space toggles read-aloud (production clicks the tts
    //   play/stop control; `toggle_read_aloud` is the same code path as
    //   the toolbar button: stop when busy, else queue from the current
    //   word's paragraph onward),
    //   e/n focus the word-panel translation/note fields, m opens the
    //   dictionary URL, y opens YouGlish, x deletes the word (two-press
    //   confirm when the entry has progress), Ctrl+C copies the selected
    //   word/phrase, Ctrl+E asks the panel for an AI explanation.
    //
    // Bookmark/find/image/suggestion actions (this round):
    //   b toggles a persisted bookmark at the current word's global char
    //     offset (production toggleReaderBookmarkAtCurrentWord toggles by
    //     wordIndex; the native model stores `BookmarkItem`s keyed by char
    //     offset per text, with the production label/color fields);
    //   F3 / Ctrl+F open the find bar (Shift+F3 previous, Enter in the
    //     field next; Ctrl+F only opens/refocuses, never steps) — handled
    //     OUTSIDE the guard below, like production's find input keydown,
    //     because the find field itself has focus then;
    //   i opens the Wikipedia thumbnail picker for the selected word
    //     (production clicks the panel's search-image button, fetches
    //     thumbnails in-panel, and saves the pick into entry.imageUrl);
    //   5 accepts the panel's smart suggestion (German separable-verb
    //     subset and article subset both applied — see smart_suggestion).
    //
    // In-text review (production reader-keys.ts + word-panel.ts): with
    // review mode on, a Learning word that is in-text-due shows a masked
    // translation; plain Enter reveals it and digits 1-5 then grade it
    // (production grade meanings 1-5, taking precedence over the 1-4
    // status digits and the '5' suggestion, exactly like production).
    // Plain 'r' toggles review mode (native keyboard addition;
    // production toggles it in Settings).
    //
    // Escape / Ctrl+Enter / F6 are read OUTSIDE the guard below because
    // their whole point is to act while a panel edit has focus:
    //   Escape: panel edit focused -> surrender focus (production returns
    //     focus to the current token; native tokens are non-focusable
    //     Labels, so "back to text" = no widget focused); nothing focused
    //     -> clear selection/phrase (production clearReaderSelection).
    //   Ctrl+Enter / F6: toggle panel-edit focus vs. text. Production
    //     Ctrl+Enter only (re)focuses+selects the current token (and
    //     speaks it) and F6 only toggles pane focus; native tokens cannot
    //     hold egui focus, so the toggle is surrender-focus (in an edit)
    //     vs. focus the translation field (nothing focused).
    // Global Ctrl+E from app.rs works even while Translation/Note input is focused.
    if app.global_ai_explain_requested {
        app.global_ai_explain_requested = false;
        if app.reader.show_word_panel && app.reader.nav_ordinal.is_some() {
            ensure_nav_word_selected(
                app,
                &text_id,
                &title,
                &lang,
                &paragraphs,
                paragraph_char_offsets,
                word_positions,
                tokenized,
            );
            if app.selected_word_key.is_some() {
                app.reader.ai_explain_pending = true;
            }
        }
    }
    {
        let focused_id = ui.ctx().memory(|m| m.focused());
        let in_panel_edit = focused_id.map_or(false, |id| {
            id == word_panel_edit_id(WordPanelField::Article)
                || id == word_panel_edit_id(WordPanelField::Translation)
                || id == word_panel_edit_id(WordPanelField::Note)
                || id == word_panel_edit_id(WordPanelField::Example)
        });
        let find_edit_focused = focused_id == Some(find_edit_id());
        let any_reader_modal_open = app.sidebar_open
            || app.quick_translator.open
            || app.update_available.is_some()
            || app.reader.ocr_correction_open
            || app.reader.ocr_box_editor.is_some()
            || app.reader.bookmarks_modal_open
            || app.reader.edit_modal_open
            || app.reader.delete_confirm_open
            || app.reader.image_picker_open
            || app.reader.ai_note_choice.is_some();
        let (
            escape_pressed,
            pane_toggle_pressed,
            f3_plain,
            f3_shift,
            enter_pressed,
            ctrl_f_pressed,
            ctrl_b_pressed,
            ctrl_g_pressed,
            ctrl_zoom_in,
            ctrl_zoom_out,
            ctrl_zoom_reset,
        ) = ui.ctx().input(|i| {
            let m = &i.modifiers;
            let exact_ctrl = m.ctrl && !m.alt && !m.shift && !m.mac_cmd;
            let ctrl_no_alt = m.ctrl && !m.alt && !m.mac_cmd;
            let no_mod = !m.ctrl && !m.alt && !m.mac_cmd && !m.shift;
            let shift_only = m.shift && !m.ctrl && !m.alt && !m.mac_cmd;
            (
                i.key_pressed(egui::Key::Escape),
                (exact_ctrl && i.key_pressed(egui::Key::Enter))
                    || (no_mod && i.key_pressed(egui::Key::F6)),
                no_mod && i.key_pressed(egui::Key::F3),
                shift_only && i.key_pressed(egui::Key::F3),
                i.key_pressed(egui::Key::Enter),
                exact_ctrl && i.key_pressed(egui::Key::F),
                exact_ctrl && i.key_pressed(egui::Key::B),
                exact_ctrl && i.key_pressed(egui::Key::G),
                ctrl_no_alt
                    && (i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals)),
                ctrl_no_alt && i.key_pressed(egui::Key::Minus),
                ctrl_no_alt && !m.shift && i.key_pressed(egui::Key::Num0),
            )
        });
        let pdf_overlay_active = is_pdf_source && app.reader.pdf_view_mode != "text";
        let has_multi_page = if is_pdf_source {
            pdf_total_pages(content) > 1
        } else {
            !continuous_mode
                && word_positions.len()
                    > crate::model::effective_words_per_page(app.data.prefs.words_per_page).max(1)
                        as usize
        };
        if !has_multi_page {
            app.reader.page_input_focus_pending = false;
        }
        if !any_reader_modal_open {
            if ctrl_b_pressed {
                app.reader.book_selector_focus_pending = true;
            }
            if ctrl_g_pressed && has_multi_page {
                app.reader.page_input_focus_pending = true;
            }
            if ctrl_zoom_in {
                if pdf_overlay_active {
                    app.reader.pdf_zoom = adjust_pdf_zoom(app.reader.pdf_zoom, PDF_ZOOM_STEP);
                    app.ui_state.pdf_zoom = app.reader.pdf_zoom;
                    app.store.save_ui_state(&app.ui_state);
                } else {
                    app.data.prefs.reader_font_size =
                        (app.data.prefs.reader_font_size + 1.0).clamp(14.0, 28.0);
                    app.save_without_vocab_rev();
                }
            }
            if ctrl_zoom_out {
                if pdf_overlay_active {
                    app.reader.pdf_zoom = adjust_pdf_zoom(app.reader.pdf_zoom, -PDF_ZOOM_STEP);
                    app.ui_state.pdf_zoom = app.reader.pdf_zoom;
                    app.store.save_ui_state(&app.ui_state);
                } else {
                    app.data.prefs.reader_font_size =
                        (app.data.prefs.reader_font_size - 1.0).clamp(14.0, 28.0);
                    app.save_without_vocab_rev();
                }
            }
            if ctrl_zoom_reset && pdf_overlay_active {
                app.reader.pdf_zoom = 1.0;
                app.ui_state.pdf_zoom = app.reader.pdf_zoom;
                app.store.save_ui_state(&app.ui_state);
            }
        }
        if escape_pressed {
            if app.reader.pdf_quick_edit_target.is_some() {
                app.reader.pdf_quick_edit_target = None;
                app.reader.pdf_quick_edit_draft.clear();
                app.reader.pdf_quick_edit_focus_pending = false;
                if let Some(id) = focused_id {
                    if id == pdf_quick_word_edit_id() {
                        ui.ctx().memory_mut(|mem| mem.surrender_focus(id));
                    }
                }
            } else if app.reader.ocr_box_editor.is_some() {
                let word_input_focused = focused_id == Some(ocr_box_word_input_id());
                if word_input_focused {
                    if let Some(ed) = app.reader.ocr_box_editor.as_mut() {
                        ed.word_draft_for = None;
                        ed.sync_word_draft();
                    }
                    if let Some(id) = focused_id {
                        ui.ctx().memory_mut(|mem| mem.surrender_focus(id));
                    }
                } else {
                    let close_now = if let Some(ed) = app.reader.ocr_box_editor.as_mut() {
                        if ed.tool != OcrEditTool::Select {
                            ed.tool = OcrEditTool::Select;
                            false
                        } else if ed.dirty {
                            ed.confirm_discard = !ed.confirm_discard;
                            false
                        } else {
                            true
                        }
                    } else {
                        false
                    };
                    if close_now {
                        app.reader.ocr_box_editor = None;
                    }
                }
            } else if app.reader.bookmarks_modal_open {
                app.reader.bookmarks_modal_open = false;
                app.reader.bookmark_editing_id = None;
            } else if app.reader.edit_modal_open {
                app.reader.edit_modal_open = false;
            } else if app.reader.delete_confirm_open {
                app.reader.delete_confirm_open = false;
            } else if app.reader.image_picker_open {
                clear_reader_image_picker(app);
            } else if app.reader.ocr_correction_open {
                clear_ocr_correction(app);
            } else if app.reader.ai_note_choice.is_some() {
                app.reader.ai_note_choice = None;
            } else if app.reader.find_open {
                // Find open: Escape closes find first (production
                // closeReaderFind), ahead of panel-edit surrender and
                // selection clearing. Matches clear; the query text is
                // kept (production keeps the input value too).
                app.reader.find_open = false;
                app.reader.find_matches.clear();
                app.reader.find_current = 0;
                app.reader.find_focus_pending = false;
                if find_edit_focused {
                    if let Some(id) = focused_id {
                        ui.ctx().memory_mut(|mem| mem.surrender_focus(id));
                    }
                }
            } else if app.reader.text_sel_anchor.is_some() || app.reader.text_sel_dragging {
                clear_text_selection(&mut app.reader);
            } else if in_panel_edit {
                if let Some(id) = focused_id {
                    ui.ctx().memory_mut(|mem| mem.surrender_focus(id));
                }
            } else {
                app.selected_word_key = None;
                app.reader.nav_ordinal = None;
                app.reader.phrase_anchor = None;
                app.reader.transient_range = None;
                app.reader.pending_delete_key = None;
                selected_key = None;
            }
        }
        // F3 / Shift+F3 (production reader-keys.ts + find.ts input
        // keydown): read here, outside the no-edit guard, because the
        // find field legitimately holds focus while it is open. F3 with
        // the bar closed opens it and focuses the input; with it open,
        // F3/Enter-in-field step to the next match, Shift+F3 previous.
        // (Production's reader-keys F3 gate is `plainKey`, which makes
        // its Shift+F3 branch unreachable there; the find input's own
        // keydown handles Shift+F3 — native mirrors the input handler.)
        if !any_reader_modal_open && (f3_plain || f3_shift) {
            let dir = if f3_shift { -1 } else { 1 };
            if !app.reader.find_open {
                app.reader.find_open = true;
                app.reader.find_focus_pending = true;
                if !app.reader.find_query.trim().is_empty() && app.reader.find_matches.is_empty() {
                    app.reader.find_matches = compute_find_matches(
                        &content,
                        &tokenized,
                        &paragraph_char_offsets,
                        &app.reader.find_query,
                    );
                    app.reader.find_current = 0;
                }
            } else {
                step_find(
                    app,
                    &text_id,
                    &content,
                    &paragraph_char_offsets,
                    &word_positions,
                    &tokenized,
                    dir,
                );
                if find_edit_focused {
                    app.reader.find_focus_pending = true;
                }
            }
        }
        if !any_reader_modal_open && ctrl_f_pressed {
            app.reader.find_open = true;
            app.reader.find_focus_pending = true;
            if !app.reader.find_query.trim().is_empty() && app.reader.find_matches.is_empty() {
                app.reader.find_matches = compute_find_matches(
                    &content,
                    &tokenized,
                    &paragraph_char_offsets,
                    &app.reader.find_query,
                );
                app.reader.find_current = 0;
            }
        }
        if !any_reader_modal_open && enter_pressed && find_edit_focused && app.reader.find_open {
            // Enter in the find field = next match (production find input
            // keydown: runFind(!shiftKey)). Shift+Enter = previous.
            let shift = ui.ctx().input(|i| i.modifiers.shift);
            step_find(
                app,
                &text_id,
                &content,
                &paragraph_char_offsets,
                &word_positions,
                &tokenized,
                if shift { -1 } else { 1 },
            );
            // Singleline TextEdit surrenders focus on Enter; reclaim it
            // so typing/F3 keep working in the field (production keeps
            // focus in the input).
            app.reader.find_focus_pending = true;
        }
        if !any_reader_modal_open && pane_toggle_pressed {
            if in_panel_edit {
                if let Some(id) = focused_id {
                    ui.ctx().memory_mut(|mem| mem.surrender_focus(id));
                }
            } else if focused_id.is_none()
                && app.reader.show_word_panel
                && app.selected_word_key.is_some()
            {
                app.reader.focus_field = Some(WordPanelField::Translation);
            }
        }
    }

    if app.reader.ocr_box_editor.is_some() {
        let mut save_from_key: Option<(String, u32, Vec<crate::model::OcrWordBox>, String)> = None;
        if ui.ctx().memory(|m| m.focused().is_none()) {
            let (ctrl_s, ctrl_z, ctrl_y, tab, shift_tab, enter, f2, del_key, arrow_l, arrow_r, arrow_u, arrow_d, shift_held) =
                ui.ctx().input_mut(|i| {
                    let m = i.modifiers;
                    let cmd = m.ctrl || m.mac_cmd;
                    let tab_pressed = i.consume_key(egui::Modifiers::NONE, egui::Key::Tab);
                    let shift_tab_pressed = i.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab);
                    (
                        cmd && !m.alt && !m.shift && i.key_pressed(egui::Key::S),
                        cmd && !m.alt && !m.shift && i.key_pressed(egui::Key::Z),
                        cmd && !m.alt && (i.key_pressed(egui::Key::Y) || (m.shift && i.key_pressed(egui::Key::Z))),
                        tab_pressed,
                        shift_tab_pressed,
                        !cmd && !m.alt && !m.shift && i.key_pressed(egui::Key::Enter),
                        !cmd && !m.alt && !m.shift && i.key_pressed(egui::Key::F2),
                        !cmd && !m.alt && (i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace)),
                        !cmd && !m.alt && i.key_pressed(egui::Key::ArrowLeft),
                        !cmd && !m.alt && i.key_pressed(egui::Key::ArrowRight),
                        !cmd && !m.alt && i.key_pressed(egui::Key::ArrowUp),
                        !cmd && !m.alt && i.key_pressed(egui::Key::ArrowDown),
                        m.shift,
                    )
                });
            if let Some(ed) = app.reader.ocr_box_editor.as_mut() {
                if ctrl_s {
                    commit_ocr_box_editor_word_draft(ed, &lang, &word_detection_algorithm);
                    save_from_key = Some((
                        ed.text_id.clone(),
                        ed.page,
                        ed.boxes.clone(),
                        ed.segment.clone(),
                    ));
                } else if ctrl_z {
                    ed.undo();
                } else if ctrl_y {
                    ed.redo();
                } else if (tab || shift_tab) && !ed.boxes.is_empty() {
                    commit_ocr_box_editor_word_draft(ed, &lang, &word_detection_algorithm);
                    let n = ed.boxes.len();
                    let next = match ed.selected {
                        Some(cur) if shift_tab => (cur + n - 1) % n,
                        Some(cur) => (cur + 1) % n,
                        None if shift_tab => n - 1,
                        None => 0,
                    };
                    ed.selected = Some(next);
                    ed.word_draft_for = None;
                    ed.sync_word_draft();
                } else if (enter || f2) && ed.selected.is_some() {
                    ed.focus_word_input = true;
                } else if del_key {
                    if let Some(cur) = ed.selected {
                        ed.push_undo();
                        ed.selected = ocr_apply_delete_box(
                            &mut ed.boxes,
                            &mut ed.segment,
                            cur,
                            &lang,
                            &word_detection_algorithm,
                        );
                        ed.word_draft_for = None;
                        ed.sync_word_draft();
                        ed.dirty = true;
                    }
                } else if arrow_l || arrow_r || arrow_u || arrow_d {
                    let step = if shift_held { 10.0_f64 } else { 2.0_f64 };
                    let raw_dx = if arrow_r { step } else if arrow_l { -step } else { 0.0 };
                    let raw_dy = if arrow_d { step } else if arrow_u { -step } else { 0.0 };
                    let pw = ed.page_width.max(1.0);
                    let ph = ed.page_height.max(1.0);
                    if ed.tool == OcrEditTool::MoveAll && !ed.boxes.is_empty() {
                        ed.push_undo();
                        let mut min_dx = f64::NEG_INFINITY;
                        let mut max_dx = f64::INFINITY;
                        let mut min_dy = f64::NEG_INFINITY;
                        let mut max_dy = f64::INFINITY;
                        for b in &ed.boxes {
                            min_dx = min_dx.max(-b.x);
                            max_dx = max_dx.min((pw - b.width) - b.x);
                            min_dy = min_dy.max(-b.y);
                            max_dy = max_dy.min((ph - b.height) - b.y);
                        }
                        let dx = raw_dx.clamp(min_dx, max_dx.max(min_dx));
                        let dy = raw_dy.clamp(min_dy, max_dy.max(min_dy));
                        for b in &mut ed.boxes {
                            b.x += dx;
                            b.y += dy;
                        }
                        ed.dirty = true;
                    } else if let Some(cur) = ed.selected.filter(|&i| i < ed.boxes.len()) {
                        ed.push_undo();
                        let b = &mut ed.boxes[cur];
                        b.x = (b.x + raw_dx).clamp(0.0, (pw - b.width).max(0.0));
                        b.y = (b.y + raw_dy).clamp(0.0, (ph - b.height).max(0.0));
                        ed.dirty = true;
                    }
                }
            }
        }
        if let Some((tid, pg, boxes, seg)) = save_from_key {
            let algo = app.data.prefs.word_detection_algorithm.clone();
            if persist_pdf_ocr_page_edit(app, &tid, pg, boxes, seg, &lang, &algo) {
                app.reader.ocr_box_editor = None;
                app.selected_word_key = None;
                app.reader.nav_ordinal = None;
                app.reader.phrase_anchor = None;
                app.reader.pdf_selected_word_ctx = None;
                app.reader.pdf_quick_edit_target = None;
                let msg = ocr_tr(app, "reader.pdfBoxSaved", "OCR layout saved.");
                app.set_status(msg);
                ui.ctx().request_repaint();
            }
        }
    } else if ui.ctx().memory(|m| m.focused().is_none())
        && !(app.sidebar_open
            || app.quick_translator.open
            || app.update_available.is_some()
            || app.reader.ocr_correction_open
            || app.reader.ocr_box_editor.is_some()
            || app.reader.bookmarks_modal_open
            || app.reader.edit_modal_open
            || app.reader.delete_confirm_open
            || app.reader.image_picker_open
            || app.reader.ai_note_choice.is_some())
    {
        let keys = ui.ctx().input(|i| {
            let m = &i.modifiers;
            let plain = !m.ctrl && !m.alt && !m.shift && !m.mac_cmd;
            let exact_ctrl = m.ctrl && !m.alt && !m.shift && !m.mac_cmd;
            let digit_status = if plain {
                if i.key_pressed(egui::Key::Num1) {
                    Some(VocabStatus::New)
                } else if i.key_pressed(egui::Key::Num2) {
                    Some(VocabStatus::Learning)
                } else if i.key_pressed(egui::Key::Num3) {
                    Some(VocabStatus::Known)
                } else if i.key_pressed(egui::Key::Num4) {
                    Some(VocabStatus::Ignored)
                } else {
                    None
                }
            } else {
                None
            };
            let review_digit = if plain {
                if i.key_pressed(egui::Key::Num1) {
                    Some(1)
                } else if i.key_pressed(egui::Key::Num2) {
                    Some(2)
                } else if i.key_pressed(egui::Key::Num3) {
                    Some(3)
                } else if i.key_pressed(egui::Key::Num4) {
                    Some(4)
                } else if i.key_pressed(egui::Key::Num5) {
                    Some(5)
                } else {
                    None
                }
            } else {
                None
            };
            KeyPresses {
                left: plain && i.key_pressed(egui::Key::ArrowLeft),
                right: plain && i.key_pressed(egui::Key::ArrowRight),
                shift_left: m.shift
                    && !m.ctrl
                    && !m.alt
                    && !m.mac_cmd
                    && i.key_pressed(egui::Key::ArrowLeft),
                shift_right: m.shift
                    && !m.ctrl
                    && !m.alt
                    && !m.mac_cmd
                    && i.key_pressed(egui::Key::ArrowRight),
                up: (plain || exact_ctrl) && i.key_pressed(egui::Key::ArrowUp),
                down: (plain || exact_ctrl) && i.key_pressed(egui::Key::ArrowDown),
                ctrl_home: exact_ctrl && i.key_pressed(egui::Key::Home),
                ctrl_end: exact_ctrl && i.key_pressed(egui::Key::End),
                ctrl_space: exact_ctrl && i.key_pressed(egui::Key::Space),
                shift_space: m.shift
                    && !m.ctrl
                    && !m.alt
                    && !m.mac_cmd
                    && i.key_pressed(egui::Key::Space),
                space: plain && i.key_pressed(egui::Key::Space),
                digit_status,
                key_e: plain && i.key_pressed(egui::Key::E),
                key_n: plain && i.key_pressed(egui::Key::N),
                key_m: plain && i.key_pressed(egui::Key::M),
                key_y: plain && i.key_pressed(egui::Key::Y),
                key_x: plain && i.key_pressed(egui::Key::X),
                key_b: plain && i.key_pressed(egui::Key::B),
                key_i: plain && i.key_pressed(egui::Key::I),
                key_5: plain && i.key_pressed(egui::Key::Num5),
                ctrl_c: ((exact_ctrl || (m.mac_cmd && !m.ctrl && !m.alt && !m.shift))
                    && i.key_pressed(egui::Key::C))
                    || i.events.iter().any(|e| matches!(e, egui::Event::Copy)),
                ctrl_e: exact_ctrl && i.key_pressed(egui::Key::E),
                key_r: plain && i.key_pressed(egui::Key::R),
                enter: plain && i.key_pressed(egui::Key::Enter),
                review_digit,
                page_up: plain && i.key_pressed(egui::Key::PageUp),
                page_down: plain && i.key_pressed(egui::Key::PageDown),
            }
        });
        let count = word_positions.len();
        let any_reader_modal_open = app.reader.ocr_correction_open
            || app.reader.ocr_box_editor.is_some()
            || app.reader.bookmarks_modal_open
            || app.reader.edit_modal_open
            || app.reader.delete_confirm_open
            || app.reader.image_picker_open
            || app.reader.ai_note_choice.is_some();
        if !any_reader_modal_open && (keys.page_up || keys.page_down) {
            if is_pdf_source {
                let pdf_total = pdf_total_pages(&content);
                if pdf_total > 1 {
                    let cur_pdf = current_pdf_page(app, &text_id, &content, pdf_total);
                    let target = if keys.page_up {
                        cur_pdf.saturating_sub(1).max(1)
                    } else {
                        (cur_pdf + 1).min(pdf_total)
                    };
                    switch_pdf_page(app, &text_id, &content, pdf_total, target);
                }
            } else if count > 0 {
                if keys.page_up {
                    if continuous_mode {
                        app.reader.pending_scroll_delta -=
                            (app.reader.last_viewport_height * 0.85).max(180.0);
                    } else {
                        let next = app.reader.page.saturating_sub(1);
                        apply_reader_page(
                            app,
                            &text_id,
                            &word_positions,
                            &tokenized,
                            &paragraph_char_offsets,
                            next,
                        );
                    }
                } else if continuous_mode {
                    app.reader.pending_scroll_delta +=
                        (app.reader.last_viewport_height * 0.85).max(180.0);
                } else {
                    let next = app.reader.page + 1;
                    apply_reader_page(
                        app,
                        &text_id,
                        &word_positions,
                        &tokenized,
                        &paragraph_char_offsets,
                        next,
                    );
                }
            }
        }
        if count > 0 {
            if keys.ctrl_home || keys.ctrl_end {
                app.reader.phrase_anchor = None;
                app.reader.transient_range = None;
                let target = if keys.ctrl_home { 0 } else { count - 1 };
                focus_ordinal(
                    app,
                    &text_id,
                    &title,
                    &lang,
                    &paragraphs,
                    &paragraph_char_offsets,
                    &word_positions,
                    &tokenized,
                    target,
                    true,
                );
            } else if keys.shift_left || keys.shift_right {
                // Non-polluting transient multi-word phrase selection across paragraphs
                // (no 12-word cap; never inserts into vocab until user saves/translates).
                let current = app
                    .reader
                    .transient_range
                    .map(|(_, end)| end)
                    .or_else(|| resolve_current_ordinal(app, &word_positions, &tokenized))
                    .unwrap_or(if keys.shift_right { 0 } else { count - 1 });
                let anchor = app
                    .reader
                    .transient_range
                    .map(|(a, _)| a)
                    .or(app.reader.phrase_anchor)
                    .unwrap_or(current);
                let new_ordinal = if keys.shift_right {
                    (current + 1).min(count - 1)
                } else {
                    current.saturating_sub(1)
                };
                app.reader.phrase_anchor = Some(anchor);
                app.reader.transient_range = Some((anchor, new_ordinal));
                app.reader.nav_ordinal = Some(new_ordinal);
                if let Some(&(p_idx, _)) = word_positions.get(new_ordinal) {
                    app.reader.nav_scroll_para = Some(p_idx);
                }
            } else if keys.up || keys.down {
                if let Some(current) = resolve_current_ordinal(app, &word_positions, &tokenized) {
                    if let Some(target) = visual_line_target(app, &text_id, count, current, keys.up)
                    {
                        app.reader.phrase_anchor = None;
                app.reader.transient_range = None;
                        focus_ordinal(
                            app,
                            &text_id,
                            &title,
                            &lang,
                            &paragraphs,
                            &paragraph_char_offsets,
                            &word_positions,
                            &tokenized,
                            target,
                            true,
                        );
                    } else {
                        let (p_idx, t_idx) = word_positions[current];
                        let word_idx_in_para = tokenized[p_idx][..=t_idx]
                            .iter()
                            .filter(|t| t.kind == TokenKind::Word)
                            .count()
                            .saturating_sub(1);
                        let dir: i32 = if keys.up { -1 } else { 1 };
                        let mut p = p_idx as i32 + dir;
                        let mut target: Option<usize> = None;
                        while p >= 0 && (p as usize) < tokenized.len() {
                            let words_in_para = tokenized[p as usize]
                                .iter()
                                .filter(|t| t.kind == TokenKind::Word)
                                .count();
                            if words_in_para > 0 {
                                let wi = word_idx_in_para.min(words_in_para - 1);
                                target = Some(paragraph_word_offsets[p as usize] + wi);
                                break;
                            }
                            p += dir;
                        }
                        if let Some(target) = target {
                            app.reader.phrase_anchor = None;
                app.reader.transient_range = None;
                            focus_ordinal(
                                app,
                                &text_id,
                                &title,
                                &lang,
                                &paragraphs,
                                &paragraph_char_offsets,
                                &word_positions,
                                &tokenized,
                                target,
                                true,
                            );
                        }
                    }
                }
            } else if keys.left || keys.right {
                step_word_nav(
                    app,
                    &text_id,
                    &title,
                    &lang,
                    &paragraphs,
                    &paragraph_char_offsets,
                    &word_positions,
                    &tokenized,
                    if keys.right { 1 } else { -1 },
                    false,
                );
            }
        }
        let book_tts_lang = tts_lang_for_book(&lang, &app.data.prefs);
        if keys.ctrl_space {
            if tts_busy(app) {
                stop_tts(app);
            } else if let Some(current) = resolve_current_ordinal(app, &word_positions, &tokenized) {
                if let Some(anchor) = app.reader.phrase_anchor {
                    // Speak the phrase: token texts in the range, space-joined.
                    let (lo, hi) = (anchor.min(current), anchor.max(current).min(count - 1));
                    let text: Vec<&str> = (lo..=hi)
                        .map(|ordinal| {
                            let (p_idx, t_idx) = word_positions[ordinal];
                            tokenized[p_idx][t_idx].text.as_str()
                        })
                        .collect();
                    let text = text.join(" ");
                    if !text.trim().is_empty() {
                        speak_single(app, text, (lo, hi), word_positions[lo].0, &book_tts_lang);
                    }
                } else {
                    let (p_idx, t_idx) = word_positions[current];
                    let token = &tokenized[p_idx][t_idx];
                    let (start, end) =
                        sentence_byte_range(paragraphs[p_idx], token.byte_start, token.byte_end);
                    let text =
                        tokenizer::strip_format_markers(paragraphs[p_idx][start..end].trim()).plain;
                    let range = sentence_ordinal_range(&tokenized[p_idx], start, end)
                        .unwrap_or((current, current));
                    if !text.is_empty() {
                        speak_single(app, text, range, p_idx, &book_tts_lang);
                    }
                }
            }
        } else if keys.shift_space {
            let fallback = read_aloud_fallback_ordinal(
                app,
                &text_id,
                continuous_mode,
                wpp_usize,
                word_positions.len(),
                &tokenized,
                &paragraph_char_offsets,
            );
            toggle_read_aloud(app, &tokenized, &paragraphs, &book_tts_lang, fallback);
        } else if keys.space {
            if let Some(current) = resolve_current_ordinal(app, &word_positions, &tokenized) {
                let (p_idx, t_idx) = word_positions[current];
                let text = if let Some(sel_key) = app.selected_word_key.as_deref() {
                    app.data
                        .profiles
                        .get(&lang)
                        .and_then(|p| p.vocab.get(sel_key))
                        .map(|e| crate::views::flashcards::format_headword(&e.word, &e.article))
                        .unwrap_or_else(|| tokenized[p_idx][t_idx].text.clone())
                } else {
                    selected_action_text(app, &word_positions, &tokenized)
                        .unwrap_or_else(|| tokenized[p_idx][t_idx].text.clone())
                };
                speak_single(app, text, (current, current), p_idx, &book_tts_lang);
            }
        }
        // In-text review keyboard flow (production reader-keys.ts):
        // plain Enter reveals a masked due word; digits 1-5 grade a
        // revealed one and take precedence over the 1-4 status digits
        // and the '5' suggestion below. Plain 'r' toggles review mode
        // (native addition; production toggles it in Settings).
        let mut review_digit_consumed = false;
        if keys.key_r {
            app.data.prefs.in_text_review = !app.data.prefs.in_text_review;
            app.save();
            app.set_status(if app.data.prefs.in_text_review {
                "In-text review on."
            } else {
                "In-text review off."
            });
        }
        if app.data.prefs.in_text_review {
            if let Some(key) = app.selected_word_key.clone() {
                let due = selected_entry_snapshot(app, &lang)
                    .map_or(false, |entry| is_in_text_review_due(&entry));
                if due
                    && keys.enter
                    && app.reader.review_revealed_for.as_deref() != Some(key.as_str())
                {
                    app.reader.review_revealed_for = Some(key.clone());
                }
                if due
                    && app.reader.review_revealed_for.as_deref() == Some(key.as_str())
                    && app.reader.review_completed_for.as_deref() != Some(key.as_str())
                {
                    if let Some(quality) = keys.review_digit {
                        apply_review_grade(app, &lang, &key, quality);
                        // Production parity: record the completed state on
                        // this word (panel shows "Review recorded.") and
                        // count the guess toward the prompt limit; the
                        // selection stays put (no auto-advance).
                        app.reader.review_completed_for = Some(key.clone());
                        app.data.prefs.in_text_review_completed_guesses =
                            (app.data.prefs.in_text_review_completed_guesses.max(0) + 1)
                                .min(IN_TEXT_REVIEW_PROMPT_COMPLETION_LIMIT);
                        app.save();
                        review_digit_consumed = true;
                        app.set_status("Review recorded.");
                    }
                }
            }
        }
        if !review_digit_consumed {
            if let Some(status) = keys.digit_status {
                if let Some(key) = ensure_nav_word_selected(
                    app,
                    &text_id,
                    &title,
                    &lang,
                    &paragraphs,
                    paragraph_char_offsets,
                    word_positions,
                    tokenized,
                ) {
                    let mut word_label = key.clone();
                    let mut status_changed = false;
                    {
                        let profile = app
                            .data
                            .profiles
                            .entry(lang.clone())
                            .or_insert_with(|| Profile::new(&lang, &lang));
                        if let Some(entry) = profile.vocab.get_mut(&key) {
                            status_changed = srs::set_entry_status(entry, status) != status;
                            word_label = entry.word.clone();
                        }
                    }
                    app.save();
                    if status_changed && app.data.prefs.status_sounds_enabled {
                        crate::tts::play_status_sound(status);
                    }
                    app.set_status(format!("{word_label}: {}", status.as_str()));
                }
            }
        }
        // Plain-letter and Ctrl-letter word actions (production
        // reader-keys.ts). All require an actual selection, like
        // production's `if (!state.selectedWord) return false` gate;
        // m/y/Ctrl+C take their text from `selected_action_text`.
        if keys.key_e || keys.key_n {
            if app.reader.show_word_panel
                && ensure_nav_word_selected(
                    app,
                    &text_id,
                    &title,
                    &lang,
                    &paragraphs,
                    paragraph_char_offsets,
                    word_positions,
                    tokenized,
                )
                .is_some()
            {
                app.reader.focus_field = Some(if keys.key_e {
                    WordPanelField::Translation
                } else {
                    WordPanelField::Note
                });
            }
        }
        if keys.key_m || keys.key_y {
            if let Some(text) = selected_action_text(app, &word_positions, &tokenized) {
                if keys.key_m {
                    // m: dictionary; when offline/Argos provider is active, open
                    // the in-app Quick Translator modal instead of a browser URL.
                    if app.data.prefs.offline_translator
                        && app.data.prefs.argos_as_dict
                        && matches!(
                            app.data.prefs.translation_provider.as_str(),
                            "offline" | "argos"
                        )
                    {
                        app.open_quick_translator(Some(text));
                    } else {
                        let template = {
                            let url = app.data.prefs.dictionary_url.clone();
                            if url.is_empty() {
                                crate::model::default_dictionary_url(&eff_lang).to_string()
                            } else {
                                url
                            }
                        };
                        open_url(&template.replace("{{word}}", &percent_encode(&text)));
                    }
                } else {
                    // y: YouGlish. Production (youglish.ts youglishPageUrl)
                    // opens https://youglish.com/pronounce/<word>/<lang
                    // name> (NOT /search/<lang>/<word>); its in-app widget
                    // modal has no native equivalent, so open the site
                    // directly like production's own fallback.
                    let url = format!(
                        "https://youglish.com/pronounce/{}/{}",
                        percent_encode(&text),
                        youglish_lang_name(&eff_lang)
                    );
                    open_url(&url);
                }
            }
        }
        if keys.ctrl_c {
            // Ctrl+C / Cmd+C: copy active mouse-drag text selection first,
            // otherwise fall back to the selected word/phrase.
            if let Some((lo, hi)) = normalized_text_selection(&app.reader) {
                let text = extract_text_selection(tokenized, lo, hi);
                if !text.trim().is_empty() {
                    ui.ctx().copy_text(text.clone());
                    app.set_status(format_copied_status(&text));
                }
            } else if let Some(text) = selected_action_text(app, &word_positions, &tokenized) {
                ui.ctx().copy_text(text.clone());
                app.set_status(format_copied_status(&text));
            }
        }
        if keys.ctrl_e
            && app.reader.show_word_panel
            && ensure_nav_word_selected(
                app,
                &text_id,
                &title,
                &lang,
                &paragraphs,
                paragraph_char_offsets,
                word_positions,
                tokenized,
            )
            .is_some()
        {
            // Ctrl+E: panel AI explain (word-panel badge; production
            // navigation.ts clicks [data-ai-explain]).
            app.reader.ai_explain_pending = true;
        }
        if keys.key_x {
            let deleted = delete_selected_word(app, &lang);
            if deleted {
                if let Some(ord) = app.reader.nav_ordinal {
                    let next = (ord + 1).min(word_positions.len().saturating_sub(1));
                    if next < word_positions.len() {
                        focus_ordinal(
                            app,
                            &text_id,
                            &title,
                            &lang,
                            &paragraphs,
                            paragraph_char_offsets,
                            word_positions,
                            tokenized,
                            next,
                            false,
                        );
                    }
                }
            }
        }
        if keys.key_b {
            // b: toggle a bookmark at the current word (production
            // toggleReaderBookmarkAtCurrentWord: removes the bookmark at
            // the same wordIndex if one exists, else adds one; multiple
            // per text allowed, capped at MAX_BOOKMARKS_PER_BOOK = 200).
            // Native storage (model.rs): per-text `BookmarkItem`s sorted
            // by global char offset, so "same word" = same token
            // char_start regardless of label/color — toggle equivalence
            // holds for an unedited text/algorithm. New bookmarks carry
            // an empty label + the production default color (amber);
            // label/color are edited in the Bookmarks menu below.
            if let Some(current) = resolve_current_ordinal(app, &word_positions, &tokenized) {
                let (p_idx, t_idx) = word_positions[current];
                let offset = paragraph_char_offsets[p_idx] + tokenized[p_idx][t_idx].char_start;
                let word = tokenized[p_idx][t_idx].text.clone();
                let (message, now_empty) = {
                    let entry = app
                        .data
                        .prefs
                        .reader_bookmarks
                        .entry(text_id.clone())
                        .or_default();
                    entry.sort_by_key(|item| item.offset);
                    match entry.binary_search_by(|item| item.offset.cmp(&offset)) {
                        Ok(pos) => {
                            entry.remove(pos);
                            (format!("Bookmark removed at '{word}'."), entry.is_empty())
                        }
                        Err(pos) => {
                            if entry.len() >= 200 {
                                (
                                    "Bookmark limit (200) reached for this text.".to_string(),
                                    false,
                                )
                            } else {
                                // Fill the production bookmark fields
                                // (wordIndex/anchors/page/algorithm/
                                // createdAt); label stays empty (the
                                // menu shows the snippet as hint).
                                let mut item = BookmarkItem::new(offset);
                                item.word_index = Some(current);
                                item.anchor_word =
                                    Some(tokenizer::vocabulary_word_key(&word, &lang));
                                item.anchor_before = tokenized[p_idx][..t_idx]
                                    .iter()
                                    .rev()
                                    .find(|t| t.kind == TokenKind::Word)
                                    .map(|t| tokenizer::vocabulary_word_key(&t.text, &lang));
                                item.anchor_after = tokenized[p_idx][t_idx + 1..]
                                    .iter()
                                    .find(|t| t.kind == TokenKind::Word)
                                    .map(|t| tokenizer::vocabulary_word_key(&t.text, &lang));
                                item.word_algorithm =
                                    Some(app.data.prefs.word_detection_algorithm.clone());
                                item.created_at = crate::model::now_iso();
                                item.page = if is_pdf_source {
                                    page_of_position(&content, offset).max(1) as usize
                                } else {
                                    let wpp = crate::model::effective_words_per_page(
                                        app.data.prefs.words_per_page,
                                    )
                                    .max(1) as usize;
                                    current / wpp + 1
                                };
                                entry.insert(pos, item);
                                (format!("Bookmark added at '{word}'."), false)
                            }
                        }
                    }
                };
                if now_empty {
                    app.data.prefs.reader_bookmarks.remove(&text_id);
                }
                app.save();
                app.set_status(message);
            }
        }
        if keys.key_i {
            // i: open the 3-thumbnail picker for the selected word
            // (production clicks the panel's [data-action="search-image"]
            // button, which fetches Wikipedia thumbnails in-panel).
            // When the image panel item is hidden — or an image already
            // exists, so production renders no search button — it
            // toasts `toast.wordPanelItemHidden` instead.
            let image_visible = crate::model::word_panel_item_visible(
                &app.data.prefs.selected_word_panel_items,
                "image",
            );
            let has_image = selected_entry_snapshot(app, &lang)
                .map(|entry| !entry.image_url.is_empty())
                .unwrap_or(false);
            if !image_visible || has_image {
                app.set_status(app.t("toast.wordPanelItemHidden"));
            } else if let Some(word) =
                selected_word_display(app, &lang, &word_positions, &tokenized)
            {
                open_reader_image_picker(app, ui.ctx(), &lang, &word);
            }
        }
        if keys.key_5 && !review_digit_consumed {
            // 5: accept the smart suggestion, if any (production clicks
            // #word-panel [data-suggest-word]; separable-verb suggestions
            // select the combined word, article suggestions set the
            // target entry's article when still empty).
            if let Some(suggestion) = selected_smart_suggestion(app, &lang) {
                // Production clicks the rendered suggestion button, so
                // a hidden suggestion/article panel item disables 5.
                let items = &app.data.prefs.selected_word_panel_items;
                match suggestion {
                    SmartSuggestion::Separable { word }
                        if crate::model::word_panel_item_visible(items, "suggestion") =>
                    {
                        let (context, source_title) = selected_entry_snapshot(app, &lang)
                            .map(|entry| (entry.context, entry.source_title))
                            .unwrap_or_default();
                        apply_separable_suggestion(app, &lang, &word, &context, &source_title);
                    }
                    SmartSuggestion::Article { article, word }
                        if crate::model::word_panel_item_visible(items, "article") =>
                    {
                        let context = selected_entry_snapshot(app, &lang)
                            .map(|entry| entry.context)
                            .unwrap_or_default();
                        apply_article_suggestion(app, &lang, &article, &word, &context);
                    }
                    _ => {}
                }
            }
        }
        // Refresh the highlight snapshot so this frame already paints the
        // newly selected word as selected.
        selected_key = app.selected_word_key.clone();
    }

    // Poll the AI explain worker (if any) so its reply lands in the panel.
    // Streaming workers send cumulative `Partial`s (shown live, still
    // loading) and one terminal `Done` (persisted, loading cleared).
    if let Some(rx) = app.reader.ai_receiver.take() {
        match rx.try_recv() {
            Ok(Ok(crate::app::AiStreamMsg::Partial(text))) => {
                let still_selected = match (&app.reader.ai_for_key, &app.selected_word_key) {
                    (Some(k), Some(sel)) => k == sel,
                    (Some(_), None) => false,
                    (None, _) => true,
                };
                if still_selected {
                    app.reader.ai_text = Some(text);
                }
                app.reader.ai_receiver = Some(rx);
                ui.ctx().request_repaint_after_secs(0.1);
            }
            Ok(Ok(crate::app::AiStreamMsg::Done(text))) => {
                app.reader.ai_loading = false;
                let for_key = app.reader.ai_for_key.take();
                let for_lang = app.reader.ai_for_lang.take();
                let still_selected = match (&for_key, &app.selected_word_key) {
                    (Some(k), Some(sel)) => k == sel,
                    (Some(_), None) => false,
                    (None, _) => true,
                };
                if still_selected {
                    // Persist into the word's note (production
                    // ai-note-append); a non-empty note without the block
                    // defers to the Append/Replace/Cancel dialog.
                    if let (Some(k), Some(l)) = (&for_key, &for_lang) {
                        let reply_lang = effective_translation_target(&app.data.prefs);
                        let ctx_text = app
                            .data
                            .profiles
                            .get(l)
                            .and_then(|p| p.vocab.get(k))
                            .map(|e| e.primary_context().trim().to_string())
                            .unwrap_or_default();
                        let cache_key =
                            ai_explanation_cache_key(&app.data.prefs, l, k, &reply_lang, &ctx_text);
                        if app.ui_state.ai_explanation_cache.len() >= 300 {
                            if let Some(oldest) =
                                app.ui_state.ai_explanation_cache.keys().next().cloned()
                            {
                                app.ui_state.ai_explanation_cache.remove(&oldest);
                            }
                        }
                        app.ui_state
                            .ai_explanation_cache
                            .insert(cache_key, text.clone());
                        let word_tag = format!("{l}|{k}");
                        if !app.ui_state.ai_explained_words.contains(&word_tag) {
                            if app.ui_state.ai_explained_words.len() >= 1000 {
                                app.ui_state.ai_explained_words.remove(0);
                            }
                            app.ui_state.ai_explained_words.push(word_tag);
                        }
                        let _ = app.store.save_ui_state(&app.ui_state);
                        if matches!(
                            app.persist_ai_explanation(l, k, &text),
                            crate::app::AiNotePersist::NeedsChoice
                        ) {
                            app.reader.ai_note_choice = Some((k.clone(), l.clone(), text.clone()));
                        }
                    }
                    app.reader.ai_text = Some(text);
                } else {
                    app.reader.ai_text = None;
                }
            }
            Ok(Err(error)) => {
                app.reader.ai_loading = false;
                app.set_status(format!("AI explain failed: {error}"));
            }
            Err(mpsc::TryRecvError::Empty) => {
                app.reader.ai_receiver = Some(rx);
                ui.ctx().request_repaint_after_secs(0.08);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                app.reader.ai_loading = false;
            }
        }
    }

    // Poll the auto-translate worker (if any) and apply its result to the
    // entry it was spawned for (`translate_for_key`/`translate_for_lang`,
    // captured at spawn time — the text-language profile, like the panel,
    // not the global learning-language profile). Auto results fill only a
    // still-empty translation; manual results overwrite.
    if let Some(rx) = app.reader.translate_receiver.take() {
        match rx.try_recv() {
            Ok(Ok(translated)) => {
                app.reader.translate_loading = false;
                let for_key = app.reader.translate_for_key.take();
                let for_lang = app.reader.translate_for_lang.take();
                let for_target = app.reader.translate_for_target.take();
                let for_provider = app.reader.translate_for_provider.take();
                let overwrite = app.reader.translate_overwrite;
                app.reader.translate_overwrite = false;
                let current_target = effective_translation_target(&app.data.prefs);
                // Discard results produced for a native/target language the user switched away from.
                let target_matches = for_target
                    .as_deref()
                    .is_some_and(|t| t.eq_ignore_ascii_case(&current_target));
                if let (Some(for_key), Some(for_lang)) = (for_key, for_lang) {
                    if target_matches {
                        let mut translated_saved = false;
                        {
                            let profile = app
                                .data
                                .profiles
                                .entry(for_lang.clone())
                                .or_insert_with(|| Profile::new(&for_lang, &for_lang));
                            if let Some(entry) = profile.vocab.get_mut(&for_key) {
                                if overwrite || needs_auto_translation(entry, &current_target) {
                                    entry.translation = translated;
                                    entry.translation_source =
                                        for_provider.unwrap_or_else(|| "google".to_string());
                                    entry.translation_language = current_target.clone();
                                    entry.translation_auto_rejected = false;
                                    entry.updated_at = crate::model::now_iso();
                                    translated_saved = true;
                                }
                            }
                        }
                        if translated_saved {
                            // Match Tauri: auto-translate fills the panel quietly without covering the top bar.
                            app.save();
                        }
                    }
                }
            }
            Ok(Err(error)) => {
                app.reader.translate_loading = false;
                app.reader.translate_for_key = None;
                app.reader.translate_for_lang = None;
                app.reader.translate_for_target = None;
                app.reader.translate_for_provider = None;
                app.reader.translate_overwrite = false;
                app.set_status(format!("Translation failed: {error}"));
            }
            Err(mpsc::TryRecvError::Empty) => {
                app.reader.translate_receiver = Some(rx);
                ui.ctx().request_repaint();
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                app.reader.translate_loading = false;
                app.reader.translate_for_key = None;
                app.reader.translate_for_lang = None;
                app.reader.translate_for_target = None;
                app.reader.translate_for_provider = None;
                app.reader.translate_overwrite = false;
            }
        }
    }
    // Poll the image-candidates worker (shared flashcards fetcher);
    // candidates land in `ReaderState` for the picker window rendered
    // at the end of `show()`.
    if let Some(rx) = app.reader.image_picker_receiver.take() {
        match rx.try_recv() {
            Ok(Ok(candidates)) => {
                app.reader.image_picker_loading = false;
                app.reader.image_picker_candidates = candidates;
            }
            Ok(Err(_)) => {
                app.reader.image_picker_loading = false;
                app.reader.image_picker_error = true;
                app.reader.image_picker_candidates.clear();
                app.set_status("No image found on Wikipedia for this word.");
            }
            Err(mpsc::TryRecvError::Empty) => {
                app.reader.image_picker_receiver = Some(rx);
                ui.ctx().request_repaint_after_secs(0.25);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                app.reader.image_picker_loading = false;
                app.reader.image_picker_error = true;
            }
        }
    }

    // Spawn a queued auto-translation (`select_word` sets the pending key
    // for a newly created / still-empty entry) once no worker is active.
    if app.reader.translate_pending_for.is_some()
        && app.reader.translate_receiver.is_none()
        && !app.reader.translate_loading
    {
        let pending_key = app.reader.translate_pending_for.take();
        if let Some(pending_key) = pending_key {
            if app.selected_word_key.as_deref() == Some(pending_key.as_str()) {
                let target = effective_translation_target(&app.data.prefs);
                if let Some(entry) = selected_entry_snapshot(app, &lang) {
                    if needs_auto_translation(&entry, &target) {
                        spawn_translate(app, &lang, &pending_key, &entry.word, false);
                    }
                }
            }
        }
    }

    poll_context_translate(app, ui.ctx());

    // Find/bookmark toolbar actions are collected in Cells (the nested
    // egui closures cannot move the outer variables) and applied after
    // the toolbar panel, where select_ordinal's document locals exist.
    let find_query_before_toolbar = app.reader.find_query.clone();
    let find_toolbar_action = std::cell::Cell::<Option<FindAction>>::new(None);
    let bookmark_jump_offset = std::cell::Cell::<Option<usize>>::new(None);
    let bookmark_jump_item = std::cell::Cell::<Option<BookmarkItem>>::new(None);
    let open_bookmarks_requested = std::cell::Cell::<bool>::new(false);

    // Toolbar actions that must run after the panel closes (text switch,
    // prev/next word step) are collected in Cells, like the find/bookmark
    // actions above.
    let nav_step_action = std::cell::Cell::<Option<i32>>::new(None);
    let text_switch_to = std::cell::Cell::<Option<String>>::new(None);
    let text_options: Vec<(String, String)> = {
        let cur_lang = app.current_lang();
        let hidden: std::collections::HashSet<&str> = app
            .data
            .profile()
            .map(|p| p.hidden_built_in_books.iter().map(|s| s.as_str()).collect())
            .unwrap_or_default();
        let mut opts: Vec<(String, String)> = crate::starter_books::for_lang(&cur_lang)
            .into_iter()
            .filter(|b| !hidden.contains(b.id.as_str()))
            .map(|b| (b.id.clone(), b.title.clone()))
            .collect();
        for t in &app.data.texts {
            if t.language.trim().is_empty() || t.language.eq_ignore_ascii_case(&cur_lang) {
                opts.push((t.id.clone(), t.title.clone()));
            }
        }
        if !opts.iter().any(|(id, _)| id == &text_id) {
            opts.push((text_id.clone(), title.clone()));
        }
        opts
    };
    let current_title = if title.is_empty() {
        app.t("reader.title")
    } else {
        title.clone()
    };
    let bookmark_count_for_text = app
        .data
        .prefs
        .reader_bookmarks
        .get(&text_id)
        .map_or(0, |items| items.len());
    let focus_mode = app.data.prefs.reader_focus_mode;
    let compact_reader = app.compact_layout;

    // Compact mobile (< 700px): calm Tauri Pocket header (book dropdown + circular find)
    // and compact stats + hairline progress bar. Menu lives on the deep-navy bottom bar.
    if compact_reader {
        let find_tip = {
            let s = app.t("reader.findPlaceholder");
            if s == "reader.findPlaceholder" {
                "Find in book".to_string()
            } else {
                s
            }
        };
        let tb_resp = egui::Panel::top("reader-toolbar-compact")
            .frame(
                egui::Frame::new()
                    .fill(theme_tokens.panel)
                    .stroke(if theme_tokens.glass {
                        crate::app::glass_card_stroke(&theme_tokens)
                    } else {
                        egui::Stroke::new(
                            1.0,
                            crate::app::blend_color(theme_tokens.panel, theme_tokens.line, 0.72),
                        )
                    })
                    .corner_radius(egui::CornerRadius::same(if theme_tokens.glass { 10 } else { 8 }))
                    .inner_margin(egui::Margin::symmetric(10, 7)),
            )
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let find_btn_sz = 38.0;
                        let combo_w = (ui.available_width() - find_btn_sz - 10.0).max(120.0);
                        ui.allocate_ui(egui::vec2(combo_w, find_btn_sz), |ui| {
                            ui.set_max_width(combo_w);
                            egui::ComboBox::from_id_salt("reader-text-select")
                                .selected_text(current_title.clone())
                                .width(combo_w)
                                .wrap_mode(egui::TextWrapMode::Truncate)
                                .show_ui(ui, |ui| {
                                    for (option_id, option_title) in &text_options {
                                        if ui
                                            .selectable_label(
                                                option_id == &text_id,
                                                option_title.clone(),
                                            )
                                            .clicked()
                                            && option_id != &text_id
                                        {
                                            text_switch_to.set(Some(option_id.clone()));
                                        }
                                    }
                                });
                        });
                        let find_btn = ui
                            .add(
                                egui::Button::new("")
                                    .min_size(egui::vec2(find_btn_sz, find_btn_sz))
                                    .fill(if app.reader.find_open {
                                        theme_tokens.sidebar_active
                                    } else {
                                        theme_tokens.sidebar_bg
                                    })
                                    .stroke(egui::Stroke::new(
                                        1.0,
                                        egui::Color32::from_white_alpha(36),
                                    ))
                                    .corner_radius(egui::CornerRadius::same(19)),
                            )
                            .on_hover_text(find_tip);
                        crate::svg_assets::paint_icon_at(
                            ui.ctx(),
                            ui.painter(),
                            find_btn.rect.center(),
                            17.0,
                            crate::svg_assets::UiIcon::Search,
                            theme_tokens.sidebar_ink,
                        );
                        if find_btn.clicked() {
                            app.reader.find_open = !app.reader.find_open;
                            if app.reader.find_open {
                                app.reader.find_focus_pending = true;
                            }
                        }
                    });
                    if occurrence_total > 0 && !focus_mode {
                        let total = occurrence_total as f32;
                        let pct_f = |c: usize| (c as f32 / total).clamp(0.0, 1.0);
                        let known_pct = ((known_ignored_count as f32 / total) * 100.0).round() as i32;
                        let learning_pct = ((learning_count as f32 / total) * 100.0).round() as i32;
                        let new_pct = ((new_count as f32 / total) * 100.0).round() as i32;
                        let unique_label = {
                            let s = app
                                .t("reader.uniqueSummary")
                                .replace("{n}", &unique_total.to_string());
                            if s == "reader.uniqueSummary" {
                                format!("{unique_total} unique words")
                            } else {
                                s
                            }
                        };
                        ui.add_space(5.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            ui.label(
                                egui::RichText::new(format!("{known_pct}%"))
                                    .font(crate::app::semibold_font(12.0, &app.data.prefs.theme))
                                    .color(theme_tokens.green),
                            )
                            .on_hover_text(app.t("reader.statsKnownIgnored"));
                            ui.label(
                                egui::RichText::new(format!("{learning_pct}%"))
                                    .font(crate::app::semibold_font(12.0, &app.data.prefs.theme))
                                    .color(theme_tokens.blue),
                            )
                            .on_hover_text(app.t("reader.statsLearning"));
                            ui.label(
                                egui::RichText::new(format!("{new_pct}%"))
                                    .font(crate::app::semibold_font(12.0, &app.data.prefs.theme))
                                    .color(theme_tokens.amber),
                            )
                            .on_hover_text(app.t("reader.statsNew"));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(unique_label)
                                                .size(11.5)
                                                .color(theme_tokens.muted),
                                        )
                                        .truncate(),
                                    );
                                },
                            );
                        });
                        ui.add_space(3.0);
                        let bar_w = ui.available_width().max(60.0);
                        let (bar_rect, _) =
                            ui.allocate_exact_size(egui::vec2(bar_w, 4.0), egui::Sense::hover());
                        let p = ui.painter();
                        p.rect_filled(bar_rect, egui::CornerRadius::same(2), theme_tokens.panel_strong);
                        let kw = bar_w * pct_f(known_ignored_count);
                        let lw = bar_w * pct_f(learning_count);
                        if kw > 0.5 {
                            p.rect_filled(
                                egui::Rect::from_min_size(bar_rect.min, egui::vec2(kw, 4.0)),
                                egui::CornerRadius::same(2),
                                theme_tokens.green,
                            );
                        }
                        if lw > 0.5 {
                            p.rect_filled(
                                egui::Rect::from_min_size(
                                    egui::pos2(bar_rect.min.x + kw, bar_rect.min.y),
                                    egui::vec2(lw, 4.0),
                                ),
                                egui::CornerRadius::ZERO,
                                theme_tokens.blue,
                            );
                        }
                    }
                    if app.reader.find_open {
                        ui.separator();
                        ui.horizontal(|ui| {
                            let focus_pending = app.reader.find_focus_pending;
                            app.reader.find_focus_pending = false;
                            let input_w = (ui.available_width() - 150.0).max(80.0);
                            let find_hint = app.t("reader.findPlaceholder");
                            let response = ui.add(
                                egui::TextEdit::singleline(&mut app.reader.find_query)
                                    .id(find_edit_id())
                                    .desired_width(input_w)
                                    .hint_text(find_hint),
                            );
                            if focus_pending {
                                response.request_focus();
                            }
                            let total = app.reader.find_matches.len();
                            let shown = if total > 0 {
                                app.reader.find_current.min(total - 1) + 1
                            } else {
                                0
                            };
                            ui.label(format!("{shown}/{total}"));
                            if ui.small_button("‹").clicked() {
                                find_toolbar_action.set(Some(FindAction::Prev));
                            }
                            if ui.small_button("›").clicked() {
                                find_toolbar_action.set(Some(FindAction::Next));
                            }
                            if ui.small_button("×").clicked() {
                                find_toolbar_action.set(Some(FindAction::Close));
                            }
                        });
                    }
                });
            });
        crate::app::paint_glass_sheen(ui.painter(), tb_resp.response.rect, 10, &theme_tokens);
    }

    // Toolbar text switch (Row A ComboBox): applies from the next frame
    // (this frame's document locals are the old text); reset the scroll /
    // navigation / find state so the new text restores its saved position
    // and starts with no selection carried over.
    let mut switched_text = false;
    if let Some(target_id) = text_switch_to.take() {
        switch_reader_text(app, target_id);
        switched_text = true;
    }
    // Toolbar prev/next word buttons (same step as the arrow keys).
    if !switched_text {
        if let Some(dir) = nav_step_action.take() {
            step_word_nav(
                app,
                &text_id,
                &title,
                &lang,
                &paragraphs,
                &paragraph_char_offsets,
                &word_positions,
                &tokenized,
                dir,
                false,
            );
        }
    }

    // Apply non-mutating bookmark jump action + 1.4s arrival pulse.
    if let Some(bm) = bookmark_jump_item.take() {
        jump_to_bookmark(
            app,
            &text_id,
            &content,
            is_pdf_source,
            &word_positions,
            &tokenized,
            &paragraph_char_offsets,
            &bm,
        );
    } else if let Some(offset) = bookmark_jump_offset.take() {
        let dummy = BookmarkItem::new(offset);
        jump_to_bookmark(
            app,
            &text_id,
            &content,
            is_pdf_source,
            &word_positions,
            &tokenized,
            &paragraph_char_offsets,
            &dummy,
        );
    }

    // Find bar actions + query-change recompute, applied after the
    // toolbar so selection/scroll use this frame's document locals.
    match find_toolbar_action.take() {
        Some(FindAction::Close) => {
            app.reader.find_open = false;
            app.reader.find_matches.clear();
            app.reader.find_current = 0;
            app.reader.find_focus_pending = false;
            if ui.ctx().memory(|m| m.focused()) == Some(find_edit_id()) {
                ui.ctx()
                    .memory_mut(|mem| mem.surrender_focus(find_edit_id()));
            }
        }
        Some(FindAction::Next) => {
            step_find(
                app,
                &text_id,
                &content,
                &paragraph_char_offsets,
                &word_positions,
                &tokenized,
                1,
            );
        }
        Some(FindAction::Prev) => {
            step_find(
                app,
                &text_id,
                &content,
                &paragraph_char_offsets,
                &word_positions,
                &tokenized,
                -1,
            );
        }
        None => {}
    }
    if app.reader.find_open && app.reader.find_query != find_query_before_toolbar {
        // Query changed this frame (production input event -> runFind):
        // recompute and highlight/scroll to the first match without creating
        // a vocab entry or opening the Pocket bottom sheet on every keystroke.
        app.reader.find_matches = compute_find_matches(
            &content,
            &tokenized,
            &paragraph_char_offsets,
            &app.reader.find_query,
        );
        app.reader.find_current = 0;
        if let Some(&first) = app.reader.find_matches.first() {
            highlight_find_ordinal(app, &text_id, &word_positions, first);
        }
    }
    let find_query_after_compact = app.reader.find_query.clone();

    // Word panel: bottom sheet on Pocket widths (mirrors the
    // production Android reader); on desktop it is laid out beside
    // the document in the horizontal row below. An
    // `egui::Panel::right` added inside the CentralPanel's child Ui
    // does not reserve space (the panel never showed on desktop),
    // so the desktop column is allocated manually instead.
    // Floating card (production word panel): the panel frame itself
    // is the card — panel fill, hairline border, rounded corners,
    // with an outer margin so the app background shows around it.
    // Status-tinted word card matching src/web/styles.css (.word-panel-status-*):
    // New uses warm amber_soft (never red), Learning uses blue_soft, Known uses
    // green_soft, Ignored uses muted wash — calm and readable in every theme.
    let selected_status: Option<VocabStatus> = app
        .selected_word_key
        .as_deref()
        .and_then(|key| app.data.profiles.get(&lang).and_then(|p| p.vocab.get(key)))
        .map(|entry| entry.status);
    let compact_word_mode = compact_reader || cfg!(target_os = "android");
    let word_panel_surface = || {
        let tint_amt = if theme_tokens.glass { 0.24 } else { 0.76 };
        let base_panel = if theme_tokens.glass && compact_reader {
            crate::app::glass_elevated_fill(&theme_tokens, 216)
        } else {
            theme_tokens.panel
        };
        let (mut fill, mut border) = match selected_status {
            Some(VocabStatus::New) => (
                crate::app::blend_color(base_panel, theme_tokens.amber_soft, tint_amt),
                crate::app::blend_color(
                    theme_tokens.line,
                    theme_tokens.amber,
                    if theme_tokens.glass { 0.40 } else { 0.34 },
                ),
            ),
            Some(VocabStatus::Learning) => (
                crate::app::blend_color(base_panel, theme_tokens.blue_soft, tint_amt),
                crate::app::blend_color(
                    theme_tokens.line,
                    theme_tokens.blue,
                    if theme_tokens.glass { 0.40 } else { 0.34 },
                ),
            ),
            Some(VocabStatus::Known) => (
                crate::app::blend_color(base_panel, theme_tokens.green_soft, tint_amt),
                crate::app::blend_color(
                    theme_tokens.line,
                    theme_tokens.green,
                    if theme_tokens.glass { 0.40 } else { 0.34 },
                ),
            ),
            Some(VocabStatus::Ignored) => (
                crate::app::blend_color(base_panel, theme_tokens.muted, 0.10),
                crate::app::blend_color(theme_tokens.line, theme_tokens.muted, 0.30),
            ),
            None => (base_panel, theme_tokens.line),
        };
        if theme_tokens.glass {
            let [br, bg, bb, ba] = border.to_srgba_unmultiplied();
            let target_a = if selected_status.is_some() {
                ba.clamp(64, 74)
            } else {
                ba.min(54)
            };
            border = egui::Color32::from_rgba_unmultiplied(br, bg, bb, target_a);
            if compact_reader {
                let [r, g, b, a] = fill.to_srgba_unmultiplied();
                fill = egui::Color32::from_rgba_unmultiplied(r, g, b, a.max(216));
            }
        }
        (fill, border)
    };
    let (wp_fill, wp_border) = word_panel_surface();
    let word_panel_frame = |floating: bool| {
        let radius = if compact_reader || theme_tokens.glass { 12 } else { 8 };
        let mut frame = egui::Frame::new()
            .fill(wp_fill)
            .stroke(egui::Stroke::new(
                if theme_tokens.glass { 1.25 } else { 1.0 },
                wp_border,
            ))
            .corner_radius(egui::CornerRadius::same(radius))
            .inner_margin(egui::Margin::same(14))
            .outer_margin(egui::Margin::ZERO);
        if theme_tokens.glass && floating {
            frame = frame.shadow(egui::Shadow {
                offset: [0, 8],
                blur: 22,
                spread: 0,
                color: egui::Color32::from_black_alpha(86),
            });
        }
        frame
    };
    let reader_modal_open = app.sidebar_open
        || app.quick_translator.open
        || app.update_available.is_some()
        || app.reader.bookmarks_modal_open
        || app.reader.edit_modal_open
        || app.reader.delete_confirm_open
        || app.reader.ocr_correction_open
        || app.reader.ocr_box_editor.is_some()
        || app.reader.image_picker_open
        || app.reader.ai_note_choice.is_some();
    let desktop_panel = app.reader.show_word_panel && !compact_reader;
    if !compact_reader {
        app.reader.pocket_sheet_rect = None;
        app.reader.pocket_sheet_drag_dy = None;
    } else {
        app.reader.desktop_word_panel_rect = None;
    }
    if compact_reader {
        let content_rect = ui.ctx().content_rect();
        let safe_rect = app.modal_safe_rect(ui.ctx());
        let ime_open = app.safe_insets.4 > 10.0;
        let bottom_inset = (content_rect.max.y - safe_rect.max.y).max(0.0);
        let bar_h = 54.0_f32;
        let show_pocket_bar = !ime_open;
        if show_pocket_bar {
        // Pocket calm deep-navy bottom bar (android-pocket.css:675):
        // Menu | Highlight eye | Play/Stop | Prev | Next | Bookmarks.
        egui::Area::new(egui::Id::unique("pocket-reader-bar"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::LEFT_BOTTOM, egui::vec2(0.0, -bottom_inset))
            .show(ui.ctx(), |ui| {
                let frame_resp = egui::Frame::new()
                    .fill(if theme_tokens.glass {
                        let [r, g, b, a] = theme_tokens.sidebar_bg.to_srgba_unmultiplied();
                        egui::Color32::from_rgba_unmultiplied(r, g, b, a.max(214))
                    } else {
                        theme_tokens.sidebar_bg
                    })
                    .inner_margin(egui::Margin::symmetric(0, 0))
                    .show(ui, |ui| {
                        let bar_w = content_rect.width().max(240.0);
                        ui.set_width(bar_w);
                        ui.set_height(bar_h);
                        ui.horizontal_centered(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            let slot_w = bar_w / 6.0;
                            let fg = theme_tokens.sidebar_ink;
                            let bar_slot = |ui: &mut egui::Ui, hover: &str| {
                                ui.add(
                                    egui::Button::new("")
                                        .fill(egui::Color32::TRANSPARENT)
                                        .stroke(egui::Stroke::NONE)
                                        .min_size(egui::vec2(slot_w, bar_h)),
                                )
                                .on_hover_text(hover)
                            };
                            // 1. Navigation drawer menu
                            let menu_r = bar_slot(ui, "Navigation");
                            crate::svg_assets::paint_icon_at(
                                ui.ctx(),
                                ui.painter(),
                                menu_r.rect.center(),
                                20.0,
                                crate::svg_assets::UiIcon::Menu,
                                fg,
                            );
                            if menu_r.clicked() {
                                app.sidebar_open = !app.sidebar_open;
                            }
                            // 2. Toggle word status highlights
                            let hl_off = !app.data.prefs.highlight_tokens;
                            let hl_r = bar_slot(
                                ui,
                                if hl_off {
                                    "Show word highlights"
                                } else {
                                    "Hide word highlights"
                                },
                            );
                            if hl_off {
                                ui.painter().rect_filled(
                                    hl_r.rect.shrink(4.0),
                                    egui::CornerRadius::same(6),
                                    theme_tokens.sidebar_active,
                                );
                                let indicator = egui::Rect::from_min_max(
                                    egui::pos2(hl_r.rect.left() + 8.0, hl_r.rect.bottom() - 3.0),
                                    egui::pos2(hl_r.rect.right() - 8.0, hl_r.rect.bottom()),
                                );
                                ui.painter().rect_filled(
                                    indicator,
                                    egui::CornerRadius::same(2),
                                    theme_tokens.accent,
                                );
                            }
                            crate::svg_assets::paint_icon_at(
                                ui.ctx(),
                                ui.painter(),
                                hl_r.rect.center(),
                                20.0,
                                if hl_off {
                                    crate::svg_assets::UiIcon::EyeOff
                                } else {
                                    crate::svg_assets::UiIcon::Eye
                                },
                                fg,
                            );
                            if hl_r.clicked() {
                                app.data.prefs.highlight_tokens = !app.data.prefs.highlight_tokens;
                                app.save_without_vocab_rev();
                            }
                            // 3. Read aloud (play / stop with danger tint when active)
                            let busy = tts_busy(app);
                            let tts_r = bar_slot(ui, if busy { "Stop reading" } else { "Read aloud" });
                            if busy {
                                let stop_rect = tts_r.rect.shrink2(egui::vec2(6.0, 6.0));
                                ui.painter().rect_filled(
                                    stop_rect,
                                    egui::CornerRadius::same(6),
                                    theme_tokens.red_soft,
                                );
                                ui.painter().rect_stroke(
                                    stop_rect,
                                    egui::CornerRadius::same(6),
                                    egui::Stroke::new(1.0, theme_tokens.red),
                                    egui::StrokeKind::Inside,
                                );
                            }
                            crate::svg_assets::paint_icon_at(
                                ui.ctx(),
                                ui.painter(),
                                tts_r.rect.center(),
                                20.0,
                                if busy {
                                    crate::svg_assets::UiIcon::Stop
                                } else {
                                    crate::svg_assets::UiIcon::Play
                                },
                                if busy { theme_tokens.red } else { fg },
                            );
                            if tts_r.clicked() {
                                let fallback = read_aloud_fallback_ordinal(
                                    app,
                                    &text_id,
                                    continuous_mode,
                                    wpp_usize,
                                    word_positions.len(),
                                    &tokenized,
                                    &paragraph_char_offsets,
                                );
                                let pocket_tts_lang = tts_lang_for_book(&lang, &app.data.prefs);
                                toggle_read_aloud(app, &tokenized, &paragraphs, &pocket_tts_lang, fallback);
                            }
                            // 4. Previous word chevron
                            let prev_r = bar_slot(ui, "Previous word");
                            crate::svg_assets::paint_icon_at(
                                ui.ctx(),
                                ui.painter(),
                                prev_r.rect.center(),
                                20.0,
                                crate::svg_assets::UiIcon::ChevronLeft,
                                fg,
                            );
                            if prev_r.clicked() {
                                nav_step_action.set(Some(-1));
                            }
                            // 5. Next word chevron
                            let next_r = bar_slot(ui, "Next word");
                            crate::svg_assets::paint_icon_at(
                                ui.ctx(),
                                ui.painter(),
                                next_r.rect.center(),
                                20.0,
                                crate::svg_assets::UiIcon::ChevronRight,
                                fg,
                            );
                            if next_r.clicked() {
                                nav_step_action.set(Some(1));
                            }
                            // 6. Bookmark ribbon (opens Bookmarks modal)
                            let bm_r = bar_slot(ui, "Bookmarks");
                            crate::svg_assets::paint_icon_at(
                                ui.ctx(),
                                ui.painter(),
                                bm_r.rect.center(),
                                19.0,
                                crate::svg_assets::UiIcon::Bookmark,
                                fg,
                            );
                            if bookmark_count_for_text > 0 {
                                let bp = egui::pos2(
                                    bm_r.rect.center().x + 10.0,
                                    bm_r.rect.top() + 13.0,
                                );
                                ui.painter()
                                    .circle_filled(bp, 7.0, theme_tokens.amber);
                                ui.painter().text(
                                    bp,
                                    egui::Align2::CENTER_CENTER,
                                    bookmark_count_for_text.to_string(),
                                    egui::FontId::proportional(9.5),
                                    egui::Color32::from_rgb(20, 20, 20),
                                );
                            }
                            if bm_r.clicked() {
                                open_bookmarks_requested.set(true);
                            }
                        });
                    });
                let br = frame_resp.response.rect;
                ui.painter().line_segment(
                    [br.left_top(), br.right_top()],
                    egui::Stroke::new(
                        1.0,
                        if theme_tokens.glass {
                            egui::Color32::from_rgba_unmultiplied(195, 236, 255, 76)
                        } else {
                            egui::Color32::from_white_alpha(36)
                        },
                    ),
                );
            });
        }
        // Pocket free-height draggable word-panel bottom sheet (26%–88% of viewport).
        if (app.selected_word_key.is_some() || app.reader.transient_range.is_some())
            && app.reader.show_word_panel
        {
            let sheet_w = (content_rect.width() - 12.0).clamp(260.0, 540.0);
            let reserved_bar = if show_pocket_bar { bar_h } else { 0.0 };
            let avail_h = (safe_rect.height() - reserved_bar - 8.0).max(140.0);
            let cur_frac = if app.ui_state.pocket_sheet_height_frac < 0.05 {
                0.44
            } else {
                app.ui_state.pocket_sheet_height_frac.clamp(0.26, 0.88)
            };
            let target_frac = if ime_open {
                cur_frac.max(0.92)
            } else {
                cur_frac
            };
            let base_h = (avail_h * target_frac).clamp(avail_h * 0.24, avail_h * 0.96);
            let sheet_bottom_y = safe_rect.max.y - reserved_bar - 4.0;
            let base_sheet_x = content_rect.center().x - sheet_w * 0.5;
            let base_sheet_rect = egui::Rect::from_min_size(
                egui::pos2(base_sheet_x, sheet_bottom_y - base_h),
                egui::vec2(sheet_w, base_h),
            );
            let header_zone_rect = egui::Rect::from_min_size(
                base_sheet_rect.min,
                egui::vec2(sheet_w, 110.0_f32.min(base_h)),
            );
            let min_dy = avail_h * (target_frac - 0.96);
            let max_dy = avail_h * (target_frac - 0.10);
            if let Some(dy) = app.reader.pocket_sheet_drag_dy.as_mut() {
                *dy = dy.clamp(min_dy, max_dy);
            }
            if app
                .gestures
                .active()
                .is_some_and(|a| base_sheet_rect.contains(a.start_pos))
            {
                if app.reader.pocket_sheet_touch_start_scroll.is_none() {
                    app.reader.pocket_sheet_touch_start_scroll = Some((
                        app.reader.pocket_sheet_scroll_y,
                        app.reader.pocket_sheet_scroll_max_y,
                    ));
                }
            } else if app.gestures.active().is_none() && app.gestures.completed().is_none() {
                app.reader.pocket_sheet_touch_start_scroll = None;
                app.reader.pocket_sheet_touch_dragging_height = false;
            }
            let mut sheet_drag_dx = 0.0_f32;
            let mut touch_sheet_dy: Option<f32> = None;
            let mut sheet_disable_scroll_drag = false;
            if !reader_modal_open && !ui.ctx().egui_wants_keyboard_input() {
                if let Some(a) = app.gestures.active().cloned() {
                    if base_sheet_rect.contains(a.start_pos) {
                        let d = a.current_pos - a.start_pos;
                        if a.axis == crate::gestures::GestureAxis::Horizontal {
                            sheet_drag_dx = d.x.clamp(-sheet_w * 0.72, sheet_w * 0.72);
                            sheet_disable_scroll_drag = true;
                        } else if a.axis == crate::gestures::GestureAxis::Vertical {
                            let (start_sy, _) = app
                                .reader
                                .pocket_sheet_touch_start_scroll
                                .unwrap_or((
                                    app.reader.pocket_sheet_scroll_y,
                                    app.reader.pocket_sheet_scroll_max_y,
                                ));
                            let in_header = header_zone_rect.contains(a.start_pos);
                            let pull_up_expand = d.y < 0.0 && cur_frac < 0.76;
                            let pull_down_from_top = d.y > 0.0 && start_sy <= 4.0;
                            if app.reader.pocket_sheet_touch_dragging_height
                                || in_header
                                || pull_up_expand
                                || pull_down_from_top
                            {
                                app.reader.pocket_sheet_touch_dragging_height = true;
                                touch_sheet_dy = Some(d.y.clamp(min_dy, max_dy));
                                sheet_disable_scroll_drag = true;
                            }
                        }
                    }
                }
            }
            let active_dy = touch_sheet_dy
                .or(app.reader.pocket_sheet_drag_dy)
                .unwrap_or(0.0)
                .clamp(min_dy, max_dy);
            let sheet_now = ui.ctx().input(|i| i.time);
            let sheet_dragging =
                touch_sheet_dy.is_some() || app.reader.pocket_sheet_drag_dy.is_some();
            if sheet_dragging {
                let drag_frac = ((avail_h * target_frac - active_dy) / avail_h).clamp(0.14, 0.96);
                app.reader.pocket_sheet_frac_anim.snap(drag_frac);
            } else if ime_open {
                app.reader.pocket_sheet_frac_anim.snap(target_frac);
            } else {
                app.reader
                    .pocket_sheet_frac_anim
                    .set_target(target_frac, sheet_now, crate::anim::LONG_DUR);
            }
            let anim_frac = app.reader.pocket_sheet_frac_anim.value(ui.ctx(), sheet_now);
            let sheet_open_t = crate::anim::bool_t(
                ui.ctx(),
                egui::Id::unique("anim-pocket-sheet-open"),
                true,
                crate::anim::MED_DUR,
            );
            let live_h = (avail_h * anim_frac).clamp(avail_h * 0.14, avail_h * 0.96);
            let open_slide_y = (1.0 - sheet_open_t) * 80.0;
            let sheet_area = egui::Area::new(egui::Id::unique("pocket-word-sheet"))
                .order(egui::Order::Foreground)
                .fixed_pos(egui::pos2(
                    base_sheet_x + sheet_drag_dx,
                    sheet_bottom_y - live_h + open_slide_y,
                ))
                .constrain(false)
                .movable(false)
                .show(ui.ctx(), |ui| {
                    ui.multiply_opacity(0.35 + 0.65 * sheet_open_t);
                    let inner_w = (sheet_w - 30.0).max(220.0);
                    let inner_h = (live_h - 30.0).max(80.0);
                    let frame_resp = word_panel_frame(true)
                        .outer_margin(egui::Margin::ZERO)
                        .show(ui, |ui| {
                            ui.set_width(inner_w);
                            ui.set_max_width(inner_w);
                            ui.set_min_height(inner_h);
                            ui.set_max_height(inner_h);
                            let frame_top = ui.cursor().top();
                            // Clean grab handle band + subtle edge-to-edge hairline divider
                            // (matches Tauri Pocket sheet — prev/next live on the bottom bar).
                            let (handle_rect, handle_resp) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), 30.0),
                                egui::Sense::click_and_drag(),
                            );
                            let handle_resp =
                                handle_resp.on_hover_cursor(egui::CursorIcon::ResizeVertical);
                            let pill = egui::Rect::from_center_size(
                                handle_rect.center() - egui::vec2(0.0, 2.0),
                                egui::vec2(52.0, 4.5),
                            );
                            ui.painter().rect_filled(
                                pill,
                                egui::CornerRadius::same(3),
                                if handle_resp.hovered()
                                    || handle_resp.dragged()
                                    || touch_sheet_dy.is_some()
                                {
                                    theme_tokens.accent
                                } else {
                                    theme_tokens.muted.gamma_multiply(0.58)
                                },
                            );
                            let divider_y = handle_rect.bottom();
                            ui.painter().line_segment(
                                [
                                    egui::pos2(handle_rect.left() - 14.0, divider_y),
                                    egui::pos2(handle_rect.right() + 14.0, divider_y),
                                ],
                                egui::Stroke::new(
                                    1.0,
                                    crate::app::blend_color(
                                        theme_tokens.panel,
                                        theme_tokens.line,
                                        0.85,
                                    ),
                                ),
                            );
                            ui.add_space(10.0);
                            let desktop_pill_drag = !ui.ctx().input(|i| i.any_touches())
                                && app.gestures.active().is_none();
                            if desktop_pill_drag && handle_resp.dragged() {
                                let dy = app.reader.pocket_sheet_drag_dy.get_or_insert(0.0);
                                *dy = (*dy + handle_resp.drag_delta().y).clamp(min_dy, max_dy);
                                ui.ctx().request_repaint();
                            }
                            if handle_resp.drag_stopped() && app.reader.pocket_sheet_drag_dy.is_some()
                            {
                                let dy = app.reader.pocket_sheet_drag_dy.take().unwrap_or(0.0);
                                let vy = ui.ctx().input(|i| i.pointer.velocity().y);
                                let new_frac = (cur_frac - dy / avail_h).clamp(0.0, 0.90);
                                if new_frac < 0.16 || vy > 700.0 {
                                    app.selected_word_key = None;
                                    app.reader.transient_range = None;
                                    app.reader.phrase_anchor = None;
                                } else {
                                    // Soft snap zones (peek 0.30, mid 0.52, full 0.84), else keep exact dragged height.
                                    let snapped = [0.30_f32, 0.52, 0.84]
                                        .into_iter()
                                        .find(|&target| (new_frac - target).abs() < 0.045)
                                        .unwrap_or(new_frac)
                                        .clamp(0.24, 0.88);
                                    app.ui_state.pocket_sheet_height_frac = snapped;
                                    let _ = app.store.save_ui_state(&app.ui_state);
                                }
                                app.gestures.take_completed();
                                app.gestures.suppress_clicks(0.25);
                                ui.ctx().request_repaint();
                            } else if handle_resp.clicked()
                                && !app.gestures.clicks_suppressed()
                                && !app.reader.pocket_sheet_touch_dragging_height
                            {
                                let next = if cur_frac < 0.42 {
                                    0.56
                                } else if cur_frac < 0.72 {
                                    0.84
                                } else {
                                    0.34
                                };
                                app.ui_state.pocket_sheet_height_frac = next;
                                let _ = app.store.save_ui_state(&app.ui_state);
                            }
                            let used_chrome = (ui.cursor().top() - frame_top).max(0.0);
                            let remaining_panel_h = (inner_h - used_chrome).max(0.0);
                            show_word_panel_with_sticky_header(
                                app,
                                ui,
                                &lang,
                                &title,
                                &paragraphs,
                                word_positions,
                                tokenized,
                                remaining_panel_h,
                                "reader-word-panel-scroll",
                                sheet_disable_scroll_drag,
                                compact_word_mode,
                            );
                        });
                    crate::app::paint_glass_sheen(
                        ui.painter(),
                        frame_resp.response.rect,
                        12,
                        &theme_tokens,
                    );
                    if sheet_drag_dx.abs() > 28.0 {
                        let sr = frame_resp.response.rect;
                        let (label, align, pos) = if sheet_drag_dx < 0.0 {
                            (
                                "Next ›",
                                egui::Align2::RIGHT_TOP,
                                egui::pos2(sr.max.x - 12.0, sr.min.y + 8.0),
                            )
                        } else {
                            (
                                "‹ Prev",
                                egui::Align2::LEFT_TOP,
                                egui::pos2(sr.min.x + 12.0, sr.min.y + 8.0),
                            )
                        };
                        ui.painter().text(
                            pos,
                            align,
                            label,
                            egui::FontId::proportional(12.0),
                            theme_tokens.accent,
                        );
                    }
                });
            let _ = sheet_area;
            app.reader.pocket_sheet_rect = Some(egui::Rect::from_min_size(
                egui::pos2(base_sheet_x, sheet_bottom_y - live_h),
                egui::vec2(sheet_w, live_h),
            ));
            if !reader_modal_open
                && !ui.ctx().egui_wants_keyboard_input()
                && app.reader.pocket_sheet_drag_dy.is_none()
            {
                if let Some(c) = app.gestures.completed().cloned() {
                    if base_sheet_rect.contains(c.start_pos) {
                        if app.reader.pocket_sheet_touch_dragging_height
                            || (c.axis == crate::gestures::GestureAxis::Vertical
                                && header_zone_rect.contains(c.start_pos))
                        {
                            app.reader.pocket_sheet_touch_dragging_height = false;
                            app.reader.pocket_sheet_touch_start_scroll = None;
                            let dy = c.delta.y.clamp(min_dy, max_dy);
                            let vy = c.velocity.y;
                            let new_frac = (cur_frac - dy / avail_h).clamp(0.0, 0.90);
                            if vy < -450.0 && dy < -20.0 {
                                app.ui_state.pocket_sheet_height_frac =
                                    if cur_frac < 0.45 { 0.56 } else { 0.84 };
                                let _ = app.store.save_ui_state(&app.ui_state);
                            } else if vy > 550.0 && dy > 20.0 {
                                if cur_frac <= 0.38 {
                                    app.selected_word_key = None;
                                    app.reader.transient_range = None;
                                    app.reader.phrase_anchor = None;
                                } else {
                                    app.ui_state.pocket_sheet_height_frac =
                                        if cur_frac > 0.65 { 0.48 } else { 0.28 };
                                    let _ = app.store.save_ui_state(&app.ui_state);
                                }
                            } else if new_frac < 0.16 {
                                app.selected_word_key = None;
                                app.reader.transient_range = None;
                                app.reader.phrase_anchor = None;
                            } else {
                                let snapped = [0.30_f32, 0.52, 0.84]
                                    .into_iter()
                                    .find(|&target| (new_frac - target).abs() < 0.045)
                                    .unwrap_or(new_frac)
                                    .clamp(0.24, 0.88);
                                app.ui_state.pocket_sheet_height_frac = snapped;
                                let _ = app.store.save_ui_state(&app.ui_state);
                            }
                            app.gestures.take_completed();
                            app.gestures.suppress_clicks(0.28);
                            ui.ctx().request_repaint();
                        } else if let Some(dir) = app
                            .gestures
                            .horizontal_swipe_dir(base_sheet_rect, 44.0, 1.15, 150.0)
                        {
                            app.gestures.take_completed();
                            app.reader.pocket_sheet_touch_start_scroll = None;
                            app.reader.pocket_sheet_touch_dragging_height = false;
                            app.gestures.suppress_clicks(0.32);
                            nav_step_action.set(Some(dir));
                            ui.ctx().request_repaint();
                        }
                    }
                }
            }
            if app.gestures.active().is_none() && app.gestures.completed().is_none() {
                app.reader.pocket_sheet_touch_dragging_height = false;
            }
        } else {
            let _ = crate::anim::bool_t(
                ui.ctx(),
                egui::Id::unique("anim-pocket-sheet-open"),
                false,
                0.0,
            );
            app.reader.pocket_sheet_rect = None;
            app.reader.pocket_sheet_drag_dy = None;
            app.reader.pocket_sheet_touch_start_scroll = None;
            app.reader.pocket_sheet_touch_dragging_height = false;
        }
    }

    // Advance TTS synthesis playback / read-along highlighting before
    // building overlays or laying out the document, so page flips apply
    // immediately on this same frame.
    let page_before_tts = app.reader.page;
    pump_tts(app, ui.ctx());
    app.reader.page = app.reader.page.clamp(1, total_pages);
    current_page = app.reader.page;
    start_word = if continuous_mode {
        0
    } else {
        (current_page - 1) * wpp_usize
    };
    page_start_token = if continuous_mode || start_word == 0 {
        0
    } else {
        word_token_global
            .get(start_word)
            .copied()
            .unwrap_or(total_tokens)
    };
    page_end_token = if continuous_mode {
        total_tokens
    } else {
        word_token_global
            .get(start_word + wpp_usize)
            .copied()
            .unwrap_or(total_tokens)
    };
    if let Some(pb_ord) = app.reader.playback_ordinal {
        if let Some(&(pb_p, pb_t)) = word_positions.get(pb_ord) {
            let word_char_off = paragraph_char_offsets[pb_p] + tokenized[pb_p][pb_t].char_start;
            if is_pdf_source {
                let pdf_total = pdf_total_pages(&content);
                let cur_pdf = match &app.reader.pdf_page_override {
                    Some((id, p)) if id == &text_id => (*p).clamp(1, pdf_total),
                    _ => page_of_position(&content, app.reader.position_chars).clamp(1, pdf_total),
                };
                let needed_pdf = page_of_position(&content, word_char_off).clamp(1, pdf_total);
                if needed_pdf != cur_pdf {
                    app.reader.pdf_page_override = Some((text_id.clone(), needed_pdf));
                    app.reader.position_chars = word_char_off;
                    app.data.update_text_position(&text_id, word_char_off);
                    app.reader.pending_scroll_offset = Some(0.0);
                    app.reader.playback_follow_refine = true;
                    app.reader.scroll_save_due =
                        Some(Instant::now() + std::time::Duration::from_millis(600));
                    ui.ctx().request_repaint();
                }
            } else if !continuous_mode && app.reader.page != page_before_tts {
                app.reader.page_text_id = Some(text_id.clone());
                app.reader.page_wpp = words_per_page;
                app.reader.position_chars = word_char_off;
                app.data.update_text_position(&text_id, word_char_off);
                app.ui_state.reader_scrolls.insert(
                    text_id.clone(),
                    crate::store::ReaderScrollAnchor {
                        char_offset: word_char_off,
                        word_ordinal: Some(pb_ord),
                        para_idx: pb_p,
                        sub_para_fraction: 0.0,
                        page: app.reader.page,
                    },
                );
                app.reader.scroll_save_due =
                    Some(Instant::now() + std::time::Duration::from_millis(600));
                app.reader.playback_follow_refine = true;
                ui.ctx().request_repaint();
            }
        }
    }

    // Document body, inside a card frame (production .reader-text panel
    // with the toolbar card above it). The click result is returned from
    // the frame closure.
    let default_color = ui.visuals().text_color();
    let fallback_color = ui.visuals().text_color();
    let phrase_range = app
        .reader
        .transient_range
        .map(|(a, b)| (a.min(b), a.max(b)))
        .or_else(|| match (app.reader.phrase_anchor, app.reader.nav_ordinal) {
            (Some(anchor), Some(current)) => Some((anchor.min(current), anchor.max(current))),
            _ => None,
        });
    // Find highlights: every match gets the amber wash, the current
    // match the selection background (production .find-match class,
    // which paints all matches on the rendered page).
    let find_match_set: std::collections::HashSet<usize> = if app.reader.find_open {
        app.reader.find_matches.iter().copied().collect()
    } else {
        std::collections::HashSet::new()
    };
    let find_current_ordinal: Option<usize> = if app.reader.find_open {
        app.reader
            .find_matches
            .get(app.reader.find_current)
            .copied()
    } else {
        None
    };
    // Document card + desktop word-panel column in one horizontal
    // row (see the placement note above). The row height is taken
    // from the parent (vertical) Ui before entering the horizontal
    // row: inside it, `available_height()` reports only the row's
    // initial height and both cards would collapse to ~100px.
    // Bookmark tabs row (production `.reader-bookmark-tabs` /
    // `renderReaderBookmarks`): compact scrollable strip between the
    // toolbar card and document row, hidden when there are no bookmarks.
    let mut tab_jump_item: Option<BookmarkItem> = None;
    let is_pdf_with_ocr = app
        .data
        .text(&text_id)
        .is_some_and(|d| !d.pdf_ocr_pages.is_empty());
    let mut bookmark_tabs: Vec<(u32, usize, BookmarkItem, String)> = app
        .data
        .prefs
        .reader_bookmarks
        .get(&text_id)
        .map(|items| {
            let active_algo_tabs = app.data.prefs.word_detection_algorithm.as_str();
            items
                .iter()
                .map(|bm| {
                    let algo_ok = bm.word_algorithm.as_deref() == Some(active_algo_tabs);
                    let ord = bm.word_index.filter(|_| algo_ok).or_else(|| {
                        ordinal_for_char_offset(&tokenized, &paragraph_char_offsets, bm.offset)
                    });
                    let page = if is_pdf_with_ocr || is_pdf_source {
                        let p = page_of_position(&content, bm.offset);
                        if p > 0 {
                            p
                        } else {
                            bm.page.max(1) as u32
                        }
                    } else if let Some(o) = ord {
                        (o / wpp_usize + 1) as u32
                    } else {
                        bm.page.max(1) as u32
                    };
                    let raw_label = if bm.label.trim().is_empty() {
                        bookmark_snippet(&content, bm.offset)
                    } else {
                        bm.label.trim().to_string()
                    };
                    let label = if raw_label.chars().count() > 24 {
                        let s: String = raw_label.chars().take(23).collect();
                        format!("{s}…")
                    } else {
                        raw_label
                    };
                    (page, ord.unwrap_or(usize::MAX), bm.clone(), label)
                })
                .collect()
        })
        .unwrap_or_default();
    if !bookmark_tabs.is_empty() {
        bookmark_tabs.sort_by_key(|t| (t.0, t.1, t.2.offset));
    }

    // OCR word overlay for the current PDF page (built from the
    // stored OCR page, reconciled to the corrected text).
    let ocr_overlay_data = build_ocr_overlay(
        app,
        &text_id,
        &content,
        &lang,
        &source_path,
        &tokenized,
        &paragraph_char_offsets,
        &bookmark_ordinals,
    );
    let current_pdf_page_for_img =
        current_pdf_page(app, &text_id, &content, pdf_total_pages(&content));
    // Track the currently selected word inside the PDF OCR overlay so the Word
    // Panel can show quick Merge Prev / Edit / Merge Next / Layout controls.
    if is_pdf_source && app.selected_word_key.is_some() {
        if let Some(ov) = ocr_overlay_data.as_ref() {
            let word_idx = app
                .reader
                .nav_ordinal
                .and_then(|ord| ov.words.iter().position(|w| w.ordinal == Some(ord)))
                .or_else(|| ov.words.iter().position(|w| w.selected));
            if let Some(idx) = word_idx {
                let segments: Vec<&str> = content.split('\u{C}').collect();
                let seg_idx = (current_pdf_page_for_img.saturating_sub(1) as usize)
                    .min(segments.len().saturating_sub(1));
                let seg = segments.get(seg_idx).copied().unwrap_or("");
                let spans = ocr_target_word_spans(
                    seg,
                    &lang,
                    &app.data.prefs.word_detection_algorithm,
                );
                let aligned = spans.len() == ov.words.len();
                let cur_text = if aligned {
                    spans[idx].word_only.clone()
                } else {
                    ov.words[idx].text.clone()
                };
                let prev_text = if idx > 0 {
                    Some(if aligned {
                        spans[idx - 1].word_only.clone()
                    } else {
                        ov.words[idx - 1].text.clone()
                    })
                } else {
                    None
                };
                let next_text = if idx + 1 < ov.words.len() {
                    Some(if aligned {
                        spans[idx + 1].word_only.clone()
                    } else {
                        ov.words[idx + 1].text.clone()
                    })
                } else {
                    None
                };
                let merged_prev_preview = prev_text.as_deref().map(|p| smart_join_ocr_words(p, &cur_text));
                let merged_next_preview = next_text.as_deref().map(|n| smart_join_ocr_words(&cur_text, n));
                let target_tuple = (text_id.clone(), current_pdf_page_for_img, idx);
                if app.reader.pdf_quick_edit_target.as_ref() != Some(&target_tuple) {
                    app.reader.pdf_quick_edit_target = None;
                }
                app.reader.pdf_selected_word_ctx = Some(PdfSelectedWordCtx {
                    text_id: text_id.clone(),
                    page: current_pdf_page_for_img,
                    word_index: idx,
                    word_count: ov.words.len(),
                    word_text: cur_text,
                    prev_word_text: prev_text,
                    next_word_text: next_text,
                    merged_prev_preview,
                    merged_next_preview,
                });
            } else {
                app.reader.pdf_selected_word_ctx = None;
                app.reader.pdf_quick_edit_target = None;
            }
        } else {
            app.reader.pdf_selected_word_ctx = None;
            app.reader.pdf_quick_edit_target = None;
        }
    } else {
        app.reader.pdf_selected_word_ctx = None;
        app.reader.pdf_quick_edit_target = None;
    }
    let stored_pdf_image_name: Option<String> = app
        .data
        .text(&text_id)
        .and_then(|d| {
            d.pdf_ocr_pages
                .get(current_pdf_page_for_img.saturating_sub(1) as usize)
        })
        .map(|p| p.image_name.clone())
        .filter(|s| !s.trim().is_empty());
    let mut overlay_word_click: Option<usize> = None;
    let mut overlay_word_dblclick: Option<usize> = None;
    let bottom_bar_h = if compact_reader { 58.0 } else { 0.0 };
    let row_height = (ui.available_height() - bottom_bar_h).max(120.0);
    let row_origin = ui.cursor().min;
    let (clicked, dblclicked, header_page, long_press_ord, word_panel_handle_info) = ui
        .horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let total_avail_w = ui.available_width();
            let row_right = row_origin.x + total_avail_w;
            let mut word_panel_handle_info: Option<(f32, f32, f32, f32)> = None;
            let panel_t = if compact_reader {
                0.0
            } else {
                crate::anim::bool_t(
                    ui.ctx(),
                    egui::Id::unique("anim-reader-word-panel"),
                    desktop_panel,
                    crate::anim::LONG_DUR,
                )
            };
            let desktop_overlay_panel = !compact_reader && total_avail_w < 640.0;
            let splitter_w = if !desktop_overlay_panel && panel_t > 0.02 {
                (16.0 * panel_t).round().max(1.0)
            } else {
                0.0
            };
            let (target_panel_w, effective_panel_w, doc_width_raw) = if desktop_overlay_panel {
                let ow = word_panel_width.clamp(260.0, (total_avail_w - 12.0).max(260.0));
                (ow, 0.0, total_avail_w)
            } else {
                let min_doc_w = 340.0_f32;
                let max_panel_w = (total_avail_w - splitter_w - min_doc_w)
                    .max(260.0)
                    .min((total_avail_w * 0.44).max(260.0));
                let min_panel_w = 276.0_f32.min(max_panel_w);
                let tp = word_panel_width.clamp(min_panel_w, max_panel_w);
                let ep = (tp * panel_t)
                    .round()
                    .min((total_avail_w - splitter_w).max(0.0));
                let dw = if panel_t > 0.002 {
                    (total_avail_w - ep - splitter_w).max(0.0)
                } else {
                    total_avail_w
                };
                (tp, ep, dw)
            };
            let (doc_col_rect, _) = ui.allocate_exact_size(
                egui::vec2(doc_width_raw, row_height),
                egui::Sense::hover(),
            );
            let doc_inner_w = (doc_width_raw - if compact_reader { 26.0 } else { 38.0 }).max(160.0);
            let doc_inner_min_h = (row_height - if compact_reader { 26.0 } else { 22.0 }).max(120.0);
            let doc_inner_bottom = doc_col_rect.bottom() - if compact_reader { 13.0 } else { 11.0 };
            let clicked = ui
                .scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(doc_col_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                    |ui| {
                        ui.set_clip_rect(doc_col_rect);
                        let doc_frame = if theme_tokens.glass {
                            crate::app::card_frame(
                                &theme_tokens,
                                10,
                                if compact_reader {
                                    egui::Margin::same(12)
                                } else {
                                    egui::Margin::symmetric(18, 10)
                                },
                            )
                        } else {
                            egui::Frame::new()
                                .fill(theme_tokens.panel)
                                .stroke(egui::Stroke::new(1.0, theme_tokens.line))
                                .corner_radius(egui::CornerRadius::same(8))
                                .inner_margin(if compact_reader {
                                    egui::Margin::same(12)
                                } else {
                                    egui::Margin::symmetric(18, 10)
                                })
                        };
                        let doc_resp = doc_frame.show(ui, |ui| {
                                ui.set_width(doc_inner_w);
                                ui.set_max_width(doc_inner_w);
                                ui.set_min_height(doc_inner_min_h);
                                let mut clicked: Option<(ClickedWord, bool)> = None;
                                let mut dblclicked: Option<ClickedWord> = None;
                                let mut long_press_ord: Option<usize> = None;
                                if app.gestures.active().is_none() {
                                    app.reader.long_press_fired = false;
                                }
                                #[allow(unused_assignments)]
                                let mut header_page = 1u32;
                                #[allow(unused_assignments)]
                                let mut pdf_segment_range: Option<
                                    (usize, usize),
                                > = None;
                                let pdf_page_total = pdf_total_pages(&content);
                                let mut current_pdf_page = self::current_pdf_page(
                                    app,
                                    &text_id,
                                    &content,
                                    pdf_page_total,
                                );
                                let page_prev_tip = app.t("reader.prevPageTitle");
                                let page_next_tip = app.t("reader.nextPageTitle");
                                let yt_video_id = if !is_pdf_source {
                                    extract_doc_youtube_id(
                                        &text_kind,
                                        &source_url,
                                        &page_url,
                                        content,
                                    )
                                } else {
                                    None
                                };
                                let is_youtube_doc = yt_video_id.is_some();
                                // Desktop collapsible grouped 1-row toolbar + Find bar + compact .reader-meta
                                if !compact_reader {
                                    let header_collapsed =
                                        app.ui_state.reader_header_collapsed && !focus_mode;
                                    let mut top_goto_pdf: Option<u32> = None;
                                    let mut top_goto_word: Option<usize> = None;
                                    if header_collapsed {
                                        let show_bar_tip = reader_tr(
                                            app,
                                            "reader.showHeader",
                                            "Show reader bar",
                                        );
                                        let mut expand_header = false;
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            let exp_btn = ui
                                                .add(
                                                    egui::Button::new("")
                                                        .min_size(egui::vec2(22.0, 20.0))
                                                        .corner_radius(egui::CornerRadius::same(5)),
                                                )
                                                .on_hover_text(&show_bar_tip);
                                            crate::svg_assets::paint_icon_at(
                                                ui.ctx(),
                                                ui.painter(),
                                                exp_btn.rect.center(),
                                                12.0,
                                                crate::svg_assets::UiIcon::ChevronDown,
                                                theme_tokens.muted,
                                            );
                                            if exp_btn.clicked() {
                                                expand_header = true;
                                            }
                                            let right_reserve =
                                                if (is_pdf_source && pdf_page_total > 1)
                                                    || (!continuous_mode && total_pages > 1)
                                                {
                                                    155.0
                                                } else {
                                                    48.0
                                                };
                                            let title_max_w =
                                                (ui.available_width() - right_reserve).max(80.0);
                                            ui.add_sized(
                                                egui::vec2(title_max_w, 20.0),
                                                egui::Label::new(
                                                    egui::RichText::new(current_title.clone())
                                                        .size(12.0)
                                                        .color(theme_tokens.muted),
                                                )
                                                .truncate(),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.spacing_mut().item_spacing.x = 6.0;
                                                    if occurrence_total > 0 {
                                                        let kp = ((known_ignored_count as f32
                                                            / occurrence_total as f32)
                                                            * 100.0)
                                                            .round()
                                                            as i32;
                                                        let lp = ((learning_count as f32
                                                            / occurrence_total as f32)
                                                            * 100.0)
                                                            .round()
                                                            as i32;
                                                        let np = ((new_count as f32
                                                            / occurrence_total as f32)
                                                            * 100.0)
                                                            .round()
                                                            as i32;
                                                        let stats_tip = format!(
                                                            "{kp}% {} · {lp}% {} · {np}% {} · {}",
                                                            app.t("reader.statsKnownIgnored"),
                                                            app.t("reader.statsLearning"),
                                                            app.t("reader.statsNew"),
                                                            app.t("reader.uniqueSummary").replace(
                                                                "{n}",
                                                                &unique_total.to_string(),
                                                            ),
                                                        );
                                                        ui.label(
                                                            egui::RichText::new(format!("{kp}%"))
                                                                .font(crate::app::semibold_font(
                                                                    11.5,
                                                                    &app.data.prefs.theme,
                                                                ))
                                                                .color(theme_tokens.green),
                                                        )
                                                        .on_hover_text(stats_tip);
                                                    }
                                                    if is_pdf_source && pdf_page_total > 1 {
                                                        top_goto_pdf = show_compact_top_pager(
                                                            ui,
                                                            current_pdf_page,
                                                            pdf_page_total,
                                                            &theme_tokens,
                                                            &page_prev_tip,
                                                            &page_next_tip,
                                                            &mut app
                                                                .reader
                                                                .page_input_focus_pending,
                                                        );
                                                    } else if !continuous_mode && total_pages > 1 {
                                                        top_goto_word = show_compact_top_pager(
                                                            ui,
                                                            current_page as u32,
                                                            total_pages as u32,
                                                            &theme_tokens,
                                                            &page_prev_tip,
                                                            &page_next_tip,
                                                            &mut app
                                                                .reader
                                                                .page_input_focus_pending,
                                                        )
                                                        .map(|p| p as usize);
                                                    }
                                                },
                                            );
                                        });
                                        if expand_header {
                                            app.ui_state.reader_header_collapsed = false;
                                            app.store.save_ui_state(&app.ui_state);
                                        }
                                        if app.reader.find_open {
                                            ui.add_space(4.0);
                                            ui.horizontal(|ui| {
                                                let find_hint = app.t("reader.findPlaceholder");
                                                ui.label(
                                                    egui::RichText::new(find_hint.clone())
                                                        .small()
                                                        .color(theme_tokens.muted),
                                                );
                                                let focus_pending = app.reader.find_focus_pending;
                                                app.reader.find_focus_pending = false;
                                                let input_w =
                                                    (ui.available_width() - 180.0).max(120.0);
                                                let response = ui.add(
                                                    egui::TextEdit::singleline(
                                                        &mut app.reader.find_query,
                                                    )
                                                    .id(find_edit_id())
                                                    .desired_width(input_w)
                                                    .hint_text(find_hint),
                                                );
                                                if focus_pending {
                                                    response.request_focus();
                                                }
                                                let total = app.reader.find_matches.len();
                                                let shown = if total > 0 {
                                                    app.reader.find_current.min(total - 1) + 1
                                                } else {
                                                    0
                                                };
                                                ui.label(format!("{shown}/{total}"));
                                                if ui.small_button("Prev").clicked() {
                                                    find_toolbar_action.set(Some(FindAction::Prev));
                                                }
                                                if ui.small_button("Next").clicked() {
                                                    find_toolbar_action.set(Some(FindAction::Next));
                                                }
                                                if ui.small_button("×").clicked() {
                                                    find_toolbar_action
                                                        .set(Some(FindAction::Close));
                                                }
                                            });
                                        }
                                        ui.separator();
                                        ui.add_space(4.0);
                                    } else {
                                    let text_label = {
                                        let s = app.t("reader.textLabel");
                                        if s == "reader.textLabel" {
                                            "Text".to_string()
                                        } else {
                                            s
                                        }
                                    };
                                    let prev_word_tip = {
                                        let s = app.t("reader.previousWord");
                                        if s == "reader.previousWord" {
                                            "Previous word (←)".to_string()
                                        } else {
                                            format!("{s} (←)")
                                        }
                                    };
                                    let next_word_tip = {
                                        let s = app.t("reader.nextWord");
                                        if s == "reader.nextWord" {
                                            "Next word (→)".to_string()
                                        } else {
                                            format!("{s} (→)")
                                        }
                                    };
                                    let hide_bar_tip = reader_tr(
                                        app,
                                        "reader.hideHeader",
                                        "Hide reader bar",
                                    );
                                    let mut collapse_header = false;
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        ui.label(
                                            egui::RichText::new(text_label)
                                                .small()
                                                .color(theme_tokens.muted),
                                        );
                                        if !focus_mode {
                                            paint_keycap(ui, &theme_tokens, "Ctrl+B");
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.spacing_mut().item_spacing.x = 6.0;
                                                if !focus_mode {
                                                    let col_btn = ui
                                                        .add(
                                                            egui::Button::new("")
                                                                .min_size(egui::vec2(22.0, 20.0))
                                                                .corner_radius(
                                                                    egui::CornerRadius::same(5),
                                                                ),
                                                        )
                                                        .on_hover_text(&hide_bar_tip);
                                                    crate::svg_assets::paint_icon_at(
                                                        ui.ctx(),
                                                        ui.painter(),
                                                        col_btn.rect.center(),
                                                        12.0,
                                                        crate::svg_assets::UiIcon::ChevronUp,
                                                        theme_tokens.muted,
                                                    );
                                                    if col_btn.clicked() {
                                                        collapse_header = true;
                                                    }
                                                }
                                                if is_pdf_source && pdf_page_total > 1 {
                                                    top_goto_pdf = show_compact_top_pager(
                                                        ui,
                                                        current_pdf_page,
                                                        pdf_page_total,
                                                        &theme_tokens,
                                                        &page_prev_tip,
                                                        &page_next_tip,
                                                        &mut app.reader.page_input_focus_pending,
                                                    );
                                                } else if !continuous_mode && total_pages > 1 {
                                                    top_goto_word = show_compact_top_pager(
                                                        ui,
                                                        current_page as u32,
                                                        total_pages as u32,
                                                        &theme_tokens,
                                                        &page_prev_tip,
                                                        &page_next_tip,
                                                        &mut app.reader.page_input_focus_pending,
                                                    )
                                                    .map(|p| p as usize);
                                                }
                                            },
                                        );
                                    });
                                    if collapse_header {
                                        app.ui_state.reader_header_collapsed = true;
                                        app.store.save_ui_state(&app.ui_state);
                                    }
                                    ui.add_space(3.0);
                                    let pdf_overlay_ui =
                                        is_pdf_source && app.reader.pdf_view_mode != "text";
                                    let show_font_controls = !pdf_overlay_ui;
                                    let avail_w = ui.available_width();
                                    let show_font_slider =
                                        show_font_controls && avail_w >= 690.0;
                                    let nav_w = 68.0_f32;
                                    let div_w = 13.0_f32;
                                    let font_w = if show_font_slider {
                                        154.0 + div_w
                                    } else if show_font_controls {
                                        104.0 + div_w
                                    } else {
                                        0.0
                                    };
                                    let actions_w = 5.0 * 32.0
                                        + 4.0 * 6.0
                                        + if focus_mode { 92.0 } else { 0.0 };
                                    let fixed_w =
                                        10.0 + nav_w + div_w + font_w + actions_w + 8.0;
                                    let single_row_toolbar = avail_w >= fixed_w + 150.0;
                                    let combo_focus_pending =
                                        app.reader.book_selector_focus_pending;
                                    app.reader.book_selector_focus_pending = false;
                                    let render_book_combo = |ui: &mut egui::Ui, combo_w: f32| {
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(combo_w, 32.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.set_max_width(combo_w);
                                                let cb = egui::ComboBox::from_id_salt(
                                                    "reader-text-select",
                                                )
                                                .selected_text(current_title.clone())
                                                .width(combo_w)
                                                .height(260.0)
                                                .wrap_mode(egui::TextWrapMode::Truncate)
                                                .show_ui(ui, |ui| {
                                                    for (option_id, option_title) in &text_options {
                                                        if ui
                                                            .selectable_label(
                                                                option_id == &text_id,
                                                                option_title.clone(),
                                                            )
                                                            .clicked()
                                                            && option_id != &text_id
                                                        {
                                                            text_switch_to
                                                                .set(Some(option_id.clone()));
                                                        }
                                                    }
                                                });
                                                if combo_focus_pending {
                                                    cb.response.request_focus();
                                                }
                                            },
                                        );
                                    };
                                    let mut render_action_groups = |ui: &mut egui::Ui| {
                                        let tb_icon_btn = |ui: &mut egui::Ui,
                                                           icon: crate::svg_assets::UiIcon,
                                                           hover: &str,
                                                           active: bool,
                                                           danger: bool|
                                         -> egui::Response {
                                            let fill = if danger {
                                                theme_tokens.red.gamma_multiply(0.22)
                                            } else if active {
                                                crate::app::glass_control_fill(
                                                    &theme_tokens,
                                                    false,
                                                    true,
                                                )
                                            } else {
                                                crate::app::glass_control_fill(
                                                    &theme_tokens,
                                                    false,
                                                    false,
                                                )
                                            };
                                            let stroke = if danger {
                                                egui::Stroke::new(
                                                    if theme_tokens.glass { 1.25 } else { 1.0 },
                                                    theme_tokens.red,
                                                )
                                            } else if active {
                                                crate::app::glass_control_stroke(
                                                    &theme_tokens,
                                                    false,
                                                    true,
                                                )
                                            } else {
                                                crate::app::glass_control_stroke(
                                                    &theme_tokens,
                                                    false,
                                                    false,
                                                )
                                            };
                                            let fg = if danger {
                                                theme_tokens.red
                                            } else if active {
                                                theme_tokens.accent
                                            } else {
                                                theme_tokens.ink
                                            };
                                            let resp = ui
                                                .add(
                                                    egui::Button::new("")
                                                        .corner_radius(egui::CornerRadius::same(16))
                                                        .min_size(egui::vec2(32.0, 32.0))
                                                        .fill(fill)
                                                        .stroke(stroke),
                                                )
                                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                .on_hover_text(hover);
                                            crate::svg_assets::paint_icon_at(
                                                ui.ctx(),
                                                ui.painter(),
                                                resp.rect.center(),
                                                15.0,
                                                icon,
                                                fg,
                                            );
                                            resp
                                        };
                                        let tb_divider = |ui: &mut egui::Ui| {
                                            let div_w = if single_row_toolbar { 13.0 } else { 9.0 };
                                            let (r, _) = ui.allocate_exact_size(
                                                egui::vec2(div_w, 32.0),
                                                egui::Sense::hover(),
                                            );
                                            ui.painter().vline(
                                                r.center().x,
                                                (r.center().y - 9.0)..=(r.center().y + 9.0),
                                                egui::Stroke::new(
                                                    1.0,
                                                    theme_tokens.line.gamma_multiply(0.75),
                                                ),
                                            );
                                        };
                                        // Group 1 — Word Navigation
                                        if tb_icon_btn(
                                            ui,
                                            crate::svg_assets::UiIcon::ChevronLeft,
                                            &prev_word_tip,
                                            false,
                                            false,
                                        )
                                        .clicked()
                                        {
                                            nav_step_action.set(Some(-1));
                                        }
                                        ui.add_space(4.0);
                                        if tb_icon_btn(
                                            ui,
                                            crate::svg_assets::UiIcon::ChevronRight,
                                            &next_word_tip,
                                            false,
                                            false,
                                        )
                                        .clicked()
                                        {
                                            nav_step_action.set(Some(1));
                                        }
                                        tb_divider(ui);
                                        // Group 2 — Unified Font Size Pill (hidden in PDF OCR overlay mode)
                                        if show_font_controls {
                                            let mut font_changed = false;
                                            egui::Frame::new()
                                                .fill(crate::app::glass_control_fill(
                                                    &theme_tokens,
                                                    false,
                                                    false,
                                                ))
                                                .stroke(crate::app::glass_control_stroke(
                                                    &theme_tokens,
                                                    false,
                                                    false,
                                                ))
                                                .corner_radius(egui::CornerRadius::same(16))
                                                .inner_margin(egui::Margin::symmetric(6, 0))
                                                .show(ui, |ui| {
                                                    ui.set_height(32.0);
                                                    ui.horizontal_centered(|ui| {
                                                        ui.spacing_mut().item_spacing.x = 4.0;
                                                        let down_resp = ui
                                                            .add(
                                                                egui::Button::new(
                                                                    egui::RichText::new("A-")
                                                                        .size(11.5)
                                                                        .strong()
                                                                        .color(theme_tokens.ink),
                                                                )
                                                                .frame(false)
                                                                .min_size(egui::vec2(24.0, 24.0)),
                                                            )
                                                            .on_hover_cursor(
                                                                egui::CursorIcon::PointingHand,
                                                            )
                                                            .on_hover_text(
                                                                "Decrease font size (Ctrl+-)",
                                                            );
                                                        if down_resp.clicked() {
                                                            app.data.prefs.reader_font_size =
                                                                (app.data.prefs.reader_font_size
                                                                    - 1.0)
                                                                    .clamp(14.0, 28.0);
                                                            font_changed = true;
                                                        }
                                                        if show_font_slider {
                                                            ui.spacing_mut().slider_width = 48.0;
                                                            ui.visuals_mut()
                                                                .widgets
                                                                .inactive
                                                                .bg_fill = theme_tokens.line;
                                                            ui.visuals_mut()
                                                                .widgets
                                                                .hovered
                                                                .bg_fill = theme_tokens.line;
                                                            if ui
                                                                .add(
                                                                    egui::Slider::new(
                                                                        &mut app
                                                                            .data
                                                                            .prefs
                                                                            .reader_font_size,
                                                                        14.0..=28.0,
                                                                    )
                                                                    .show_value(false),
                                                                )
                                                                .changed()
                                                            {
                                                                font_changed = true;
                                                            }
                                                        }
                                                        ui.label(
                                                            egui::RichText::new(format!(
                                                                "{:.0}px",
                                                                app.data.prefs.reader_font_size
                                                            ))
                                                            .size(11.5)
                                                            .color(theme_tokens.muted),
                                                        );
                                                        let up_resp = ui
                                                            .add(
                                                                egui::Button::new(
                                                                    egui::RichText::new("A+")
                                                                        .size(11.5)
                                                                        .strong()
                                                                        .color(theme_tokens.ink),
                                                                )
                                                                .frame(false)
                                                                .min_size(egui::vec2(24.0, 24.0)),
                                                            )
                                                            .on_hover_cursor(
                                                                egui::CursorIcon::PointingHand,
                                                            )
                                                            .on_hover_text(
                                                                "Increase font size (Ctrl++)",
                                                            );
                                                        if up_resp.clicked() {
                                                            app.data.prefs.reader_font_size =
                                                                (app.data.prefs.reader_font_size
                                                                    + 1.0)
                                                                    .clamp(14.0, 28.0);
                                                            font_changed = true;
                                                        }
                                                    });
                                                });
                                            if font_changed {
                                                app.save_without_vocab_rev();
                                            }
                                            tb_divider(ui);
                                        }
                                        // Group 3 — Reading & View Actions (6px spacing)
                                        let is_speaking = tts_busy(app);
                                        if tb_icon_btn(
                                            ui,
                                            if is_speaking {
                                                crate::svg_assets::UiIcon::Stop
                                            } else {
                                                crate::svg_assets::UiIcon::Play
                                            },
                                            if is_speaking {
                                                "Stop reading"
                                            } else {
                                                "Read aloud (Shift+Space)"
                                            },
                                            false,
                                            is_speaking,
                                        )
                                        .clicked()
                                        {
                                            let fallback = read_aloud_fallback_ordinal(
                                                app,
                                                &text_id,
                                                continuous_mode,
                                                wpp_usize,
                                                word_positions.len(),
                                                &tokenized,
                                                &paragraph_char_offsets,
                                            );
                                            toggle_read_aloud(
                                                app,
                                                &tokenized,
                                                &paragraphs,
                                                &lang,
                                                fallback,
                                            );
                                        }
                                        let action_gap = if single_row_toolbar { 6.0 } else { 4.0 };
                                        ui.add_space(action_gap);
                                        let hl_off = !app.data.prefs.highlight_tokens;
                                        if tb_icon_btn(
                                            ui,
                                            if hl_off {
                                                crate::svg_assets::UiIcon::EyeOff
                                            } else {
                                                crate::svg_assets::UiIcon::Eye
                                            },
                                            if hl_off {
                                                "Show word highlights"
                                            } else {
                                                "Hide word highlights"
                                            },
                                            hl_off,
                                            false,
                                        )
                                        .clicked()
                                        {
                                            app.data.prefs.highlight_tokens =
                                                !app.data.prefs.highlight_tokens;
                                            app.save_without_vocab_rev();
                                        }
                                        ui.add_space(action_gap);
                                        let bm_btn = tb_icon_btn(
                                            ui,
                                            crate::svg_assets::UiIcon::Bookmark,
                                            &format!("Bookmarks ({bookmark_count_for_text})"),
                                            app.reader.bookmarks_modal_open,
                                            false,
                                        );
                                        if bookmark_count_for_text > 0 {
                                            let bp = egui::pos2(
                                                bm_btn.rect.right() - 4.0,
                                                bm_btn.rect.top() + 5.0,
                                            );
                                            ui.painter().circle_filled(bp, 7.0, theme_tokens.amber);
                                            ui.painter().text(
                                                bp,
                                                egui::Align2::CENTER_CENTER,
                                                bookmark_count_for_text.to_string(),
                                                egui::FontId::proportional(9.0),
                                                egui::Color32::from_rgb(20, 20, 20),
                                            );
                                        }
                                        if bm_btn.clicked() {
                                            open_bookmarks_requested.set(true);
                                        }
                                        ui.add_space(action_gap);
                                        if tb_icon_btn(
                                            ui,
                                            crate::svg_assets::UiIcon::Search,
                                            "Find in text (Ctrl+F)",
                                            app.reader.find_open,
                                            false,
                                        )
                                        .clicked()
                                        {
                                            app.reader.find_open = !app.reader.find_open;
                                            if app.reader.find_open {
                                                app.reader.find_focus_pending = true;
                                            }
                                        }
                                        if !compact_reader && focus_mode {
                                            ui.add_space(action_gap);
                                            let exit_label = {
                                                let s = app.t("reader.exitFocus");
                                                if s == "reader.exitFocus" {
                                                    "Exit focus".to_string()
                                                } else {
                                                    s
                                                }
                                            };
                                            let exit_btn = ui
                                                .add(
                                                    egui::Button::new(
                                                        egui::RichText::new(exit_label)
                                                            .small()
                                                            .strong()
                                                            .color(theme_tokens.accent_ink),
                                                    )
                                                    .corner_radius(egui::CornerRadius::same(16))
                                                    .fill(theme_tokens.accent)
                                                    .min_size(egui::vec2(0.0, 32.0)),
                                                )
                                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                .on_hover_text(app.t("reader.exitFocusTooltip"));
                                            if exit_btn.clicked() {
                                                app.data.prefs.reader_focus_mode = false;
                                                app.ui_state.sidebar_collapsed = false;
                                                app.save_without_vocab_rev();
                                                app.store.save_ui_state(&app.ui_state);
                                                let msg = app.t("toast.exitedFocusMode");
                                                app.set_status(msg);
                                            }
                                        }
                                        ui.add_space(action_gap);
                                        let opt_btn = tb_icon_btn(
                                            ui,
                                            crate::svg_assets::UiIcon::MoreHorizontal,
                                            "Reader options",
                                            false,
                                            false,
                                        );
                                        egui::Popup::menu(&opt_btn).show(|ui| {
                                            ui.set_min_width(230.0);
                                            let hl_new_lbl = app.t("settings.highlightNewTokens");
                                            if ui
                                                .checkbox(
                                                    &mut app.data.prefs.highlight_new,
                                                    hl_new_lbl,
                                                )
                                                .changed()
                                            {
                                                app.save_without_vocab_rev();
                                            }
                                            let hide_ki_lbl = app.t("settings.hideKnownIgnored");
                                            if ui
                                                .checkbox(
                                                    &mut app.data.prefs.hide_known_ignored,
                                                    hide_ki_lbl,
                                                )
                                                .changed()
                                            {
                                                app.save_without_vocab_rev();
                                            }
                                            if !is_pdf_source {
                                                let mut cont = app.data.prefs.reader_continuous_scroll
                                                    || app.data.prefs.words_per_page >= 999_999;
                                                let cont_lbl = app.t("settings.continuousScroll");
                                                if ui
                                                    .checkbox(&mut cont, cont_lbl)
                                                    .changed()
                                                {
                                                    app.data.prefs.reader_continuous_scroll = cont;
                                                    if !cont && app.data.prefs.words_per_page >= 999_999 {
                                                        app.data.prefs.words_per_page = 1000;
                                                    }
                                                    app.reader.scroll_restored_for = None;
                                                    app.reader.page_text_id = None;
                                                    app.reader.para_layout_cache = None;
                                                    app.save_without_vocab_rev();
                                                }
                                            }
                                            let itr_lbl = format!("{} (r)", app.t("settings.inTextReview"));
                                            if ui
                                                .checkbox(
                                                    &mut app.data.prefs.in_text_review,
                                                    itr_lbl,
                                                )
                                                .changed()
                                            {
                                                app.save_without_vocab_rev();
                                            }
                                            ui.separator();
                                            let ul_menu_lbl = app.t("settings.underlineStyle");
                                            let cur_ul = crate::model::normalize_reader_underline_style(
                                                &app.data.prefs.reader_underline_style,
                                            );
                                            let ul_opts = [
                                                ("boat", tr_ul_boat(app)),
                                                ("pill", app.t("settings.underlineStylePill")),
                                                ("thin", app.t("settings.underlineStyleThin")),
                                                ("thick", app.t("settings.underlineStyleThick")),
                                                ("dashed", app.t("settings.underlineStyleDashed")),
                                                ("wavy", app.t("settings.underlineStyleWavy")),
                                                ("highlight", app.t("settings.underlineStyleHighlight")),
                                            ];
                                            let mut chosen_ul: Option<&'static str> = None;
                                            ui.menu_button(ul_menu_lbl, |ui| {
                                                for (val, label) in &ul_opts {
                                                    if ui
                                                        .selectable_label(cur_ul == *val, label)
                                                        .clicked()
                                                    {
                                                        chosen_ul = Some(*val);
                                                        ui.close();
                                                    }
                                                }
                                            });
                                            if let Some(val) = chosen_ul {
                                                if val != app.data.prefs.reader_underline_style {
                                                    app.data.prefs.reader_underline_style =
                                                        val.to_string();
                                                    app.save_without_vocab_rev();
                                                }
                                            }
                                            {
                                                let mut ul_off =
                                                    crate::model::clamp_reader_underline_offset(
                                                        app.data.prefs.reader_underline_offset,
                                                    );
                                                let off_txt = if ul_off.abs() < 0.05 {
                                                    "0 px".to_string()
                                                } else {
                                                    format!("{ul_off:+.1} px")
                                                };
                                                let off_lbl = {
                                                    let raw = app.t("settings.underlineOffset");
                                                    if raw == "settings.underlineOffset" {
                                                        format!("Underline vertical offset ({off_txt})")
                                                    } else {
                                                        raw.replace("{n}", &off_txt)
                                                    }
                                                };
                                                ui.label(egui::RichText::new(off_lbl).small());
                                                let sl = ui.add(
                                                    egui::Slider::new(&mut ul_off, -2.0..=8.0)
                                                        .step_by(0.5)
                                                        .show_value(false),
                                                );
                                                if sl.changed() {
                                                    app.data.prefs.reader_underline_offset =
                                                        crate::model::clamp_reader_underline_offset(
                                                            ul_off,
                                                        );
                                                }
                                                if sl.drag_stopped()
                                                    || (sl.changed() && !sl.dragged())
                                                {
                                                    app.save_without_vocab_rev();
                                                }
                                            }
                                            ui.separator();
                                            let focus_label = app.t("reader.focusModeEsc");
                                            if ui
                                                .checkbox(
                                                    &mut app.data.prefs.reader_focus_mode,
                                                    focus_label,
                                                )
                                                .changed()
                                            {
                                                if !app.data.prefs.reader_focus_mode {
                                                    app.ui_state.sidebar_collapsed = false;
                                                    app.store.save_ui_state(&app.ui_state);
                                                }
                                                app.save_without_vocab_rev();
                                            }
                                        });
                                    };
                                    if single_row_toolbar {
                                        let combo_w = (avail_w - fixed_w).clamp(150.0, 460.0);
                                        ui.horizontal(|ui| {
                                            ui.set_height(34.0);
                                            ui.spacing_mut().item_spacing.x = 0.0;
                                            render_book_combo(ui, combo_w);
                                            ui.add_space(10.0);
                                            render_action_groups(ui);
                                        });
                                    } else {
                                        render_book_combo(ui, avail_w.max(120.0));
                                        ui.add_space(6.0);
                                        ui.horizontal_wrapped(|ui| {
                                            ui.spacing_mut().item_spacing = egui::vec2(0.0, 6.0);
                                            render_action_groups(ui);
                                        });
                                    }
                                    if app.reader.find_open {
                                        ui.add_space(4.0);
                                        ui.horizontal(|ui| {
                                            let find_hint = app.t("reader.findPlaceholder");
                                            ui.label(
                                                egui::RichText::new(find_hint.clone())
                                                    .small()
                                                    .color(theme_tokens.muted),
                                            );
                                            let focus_pending = app.reader.find_focus_pending;
                                            app.reader.find_focus_pending = false;
                                            let input_w = (ui.available_width() - 180.0).max(120.0);
                                            let response = ui.add(
                                                egui::TextEdit::singleline(&mut app.reader.find_query)
                                                    .id(find_edit_id())
                                                    .desired_width(input_w)
                                                    .hint_text(find_hint),
                                            );
                                            if focus_pending {
                                                response.request_focus();
                                            }
                                            let total = app.reader.find_matches.len();
                                            let shown = if total > 0 {
                                                app.reader.find_current.min(total - 1) + 1
                                            } else {
                                                0
                                            };
                                            ui.label(format!("{shown}/{total}"));
                                            if ui.small_button("Prev").clicked() {
                                                find_toolbar_action.set(Some(FindAction::Prev));
                                            }
                                            if ui.small_button("Next").clicked() {
                                                find_toolbar_action.set(Some(FindAction::Next));
                                            }
                                            if ui.small_button("×").clicked() {
                                                find_toolbar_action.set(Some(FindAction::Close));
                                            }
                                        });
                                    }
                                    if !focus_mode && occurrence_total > 0 {
                                        ui.add_space(4.0);
                                        ui.separator();
                                        ui.add_space(3.0);
                                        let total = occurrence_total as f32;
                                        let known_frac = known_ignored_count as f32 / total;
                                        let learning_frac = learning_count as f32 / total;
                                        let new_frac = new_count as f32 / total;
                                        let pct = |frac: f32| (frac * 100.0).round() as i32;
                                        let eyebrow = if !author.trim().is_empty() {
                                            author.trim().to_uppercase()
                                        } else if text_kind.trim().eq_ignore_ascii_case("builtin") {
                                            "BOOK".to_string()
                                        } else if !text_kind.trim().is_empty() {
                                            text_kind.trim().to_uppercase()
                                        } else {
                                            "TEXT".to_string()
                                        };
                                        let ext_url = if is_youtube_doc {
                                            None
                                        } else if !page_url.trim().is_empty() {
                                            Some(page_url.as_str())
                                        } else if !source_url.trim().is_empty() {
                                            Some(source_url.as_str())
                                        } else {
                                            None
                                        };
                                        let meta_avail_w = ui.available_width();
                                        let paint_progress_bar = |ui: &mut egui::Ui, bar_w: f32| {
                                            let (rect, _) = ui.allocate_exact_size(
                                                egui::vec2(bar_w.max(80.0), 4.0),
                                                egui::Sense::hover(),
                                            );
                                            let painter = ui.painter();
                                            painter.rect_filled(
                                                rect,
                                                egui::CornerRadius::same(2),
                                                theme_tokens.panel_strong,
                                            );
                                            let mut sx = rect.min.x;
                                            for (frac, color) in [
                                                (known_frac, theme_tokens.green),
                                                (learning_frac, theme_tokens.blue),
                                            ] {
                                                let sw = frac * rect.width();
                                                if sw > 0.0 {
                                                    painter.rect_filled(
                                                        egui::Rect::from_min_max(
                                                            egui::pos2(sx, rect.min.y),
                                                            egui::pos2(
                                                                (sx + sw).min(rect.right()),
                                                                rect.max.y,
                                                            ),
                                                        ),
                                                        egui::CornerRadius::same(2),
                                                        color,
                                                    );
                                                }
                                                sx += sw;
                                            }
                                        };
                                        let unique_txt = app
                                            .t("reader.uniqueSummary")
                                            .replace("{n}", &unique_total.to_string());
                                        let eyebrow_hover =
                                            if !eyebrow.eq_ignore_ascii_case(current_title.trim()) {
                                                Some(current_title.as_str())
                                            } else {
                                                None
                                            };
                                        if meta_avail_w >= 540.0 {
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = 8.0;
                                                let lbl_resp = ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(&eyebrow)
                                                            .size(10.5)
                                                            .strong()
                                                            .color(theme_tokens.muted),
                                                    )
                                                    .truncate(),
                                                );
                                                if let Some(ht) = eyebrow_hover {
                                                    lbl_resp.on_hover_text(ht);
                                                }
                                                if let Some(u) = ext_url {
                                                    if ui
                                                        .small_button("↗")
                                                        .on_hover_text(u)
                                                        .clicked()
                                                    {
                                                        open_url(u);
                                                    }
                                                }
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                        ui.spacing_mut().item_spacing.x = 10.0;
                                                        ui.label(
                                                            egui::RichText::new(&unique_txt)
                                                                .size(11.5)
                                                                .color(theme_tokens.muted),
                                                        );
                                                        ui.label(
                                                            egui::RichText::new(format!(
                                                                "{}% {}",
                                                                pct(new_frac),
                                                                app.t("reader.statsNew")
                                                            ))
                                                            .font(crate::app::semibold_font(
                                                                12.0,
                                                                &app.data.prefs.theme,
                                                            ))
                                                            .color(theme_tokens.amber),
                                                        );
                                                        ui.label(
                                                            egui::RichText::new(format!(
                                                                "{}% {}",
                                                                pct(learning_frac),
                                                                app.t("reader.statsLearning")
                                                            ))
                                                            .font(crate::app::semibold_font(
                                                                12.0,
                                                                &app.data.prefs.theme,
                                                            ))
                                                            .color(theme_tokens.blue),
                                                        );
                                                        ui.label(
                                                            egui::RichText::new(format!(
                                                                "{}% {}",
                                                                pct(known_frac),
                                                                app.t("reader.statsKnownIgnored")
                                                            ))
                                                            .font(crate::app::semibold_font(
                                                                12.0,
                                                                &app.data.prefs.theme,
                                                            ))
                                                            .color(theme_tokens.green),
                                                        );
                                                    },
                                                );
                                            });
                                        } else {
                                            ui.horizontal_wrapped(|ui| {
                                                ui.spacing_mut().item_spacing =
                                                    egui::vec2(10.0, 2.0);
                                                let lbl_resp = ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(&eyebrow)
                                                            .size(10.5)
                                                            .strong()
                                                            .color(theme_tokens.muted),
                                                    )
                                                    .truncate(),
                                                );
                                                if let Some(ht) = eyebrow_hover {
                                                    lbl_resp.on_hover_text(ht);
                                                }
                                                if let Some(u) = ext_url {
                                                    if ui
                                                        .small_button("↗")
                                                        .on_hover_text(u)
                                                        .clicked()
                                                    {
                                                        open_url(u);
                                                    }
                                                }
                                                ui.label(
                                                    egui::RichText::new(format!(
                                                        "{}% {}",
                                                        pct(known_frac),
                                                        app.t("reader.statsKnownIgnored")
                                                    ))
                                                    .font(crate::app::semibold_font(
                                                        11.5,
                                                        &app.data.prefs.theme,
                                                    ))
                                                    .color(theme_tokens.green),
                                                );
                                                ui.label(
                                                    egui::RichText::new(format!(
                                                        "{}% {}",
                                                        pct(learning_frac),
                                                        app.t("reader.statsLearning")
                                                    ))
                                                    .font(crate::app::semibold_font(
                                                        11.5,
                                                        &app.data.prefs.theme,
                                                    ))
                                                    .color(theme_tokens.blue),
                                                );
                                                ui.label(
                                                    egui::RichText::new(format!(
                                                        "{}% {}",
                                                        pct(new_frac),
                                                        app.t("reader.statsNew")
                                                    ))
                                                    .font(crate::app::semibold_font(
                                                        11.5,
                                                        &app.data.prefs.theme,
                                                    ))
                                                    .color(theme_tokens.amber),
                                                );
                                                ui.label(
                                                    egui::RichText::new(&unique_txt)
                                                        .size(11.0)
                                                        .color(theme_tokens.muted),
                                                );
                                            });
                                        }
                                        ui.add_space(3.0);
                                        paint_progress_bar(ui, meta_avail_w);
                                    }
                                    ui.add_space(4.0);
                                    ui.separator();
                                    ui.add_space(4.0);
                                    }
                                    if let Some(target) = top_goto_pdf {
                                        switch_pdf_page(
                                            app,
                                            &text_id,
                                            &content,
                                            pdf_page_total,
                                            target,
                                        );
                                        current_pdf_page = target;
                                        ui.ctx().request_repaint();
                                    } else if let Some(target) = top_goto_word {
                                        apply_reader_page(
                                            app,
                                            &text_id,
                                            &word_positions,
                                            &tokenized,
                                            &paragraph_char_offsets,
                                            target,
                                        );
                                        ui.ctx().request_repaint();
                                    }
                                }
                                // Bookmark tabs strip inside left reading column.
                                if !bookmark_tabs.is_empty() {
                                    let tab_tokens = &theme_tokens;
                                    let tabs_out = egui::ScrollArea::horizontal()
                                        .id_salt("reader-bookmark-tabs")
                                        .auto_shrink([false, true])
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = 6.0;
                                                for (page, _ord, bm, label) in &bookmark_tabs {
                                                    let bm_color = bookmark_dot_color(tab_tokens, &bm.color);
                                                    let fill = bm_color.gamma_multiply(0.24);
                                                    let mut job = egui::text::LayoutJob::default();
                                                    job.append(
                                                        &format!("{page}"),
                                                        0.0,
                                                        egui::TextFormat {
                                                            font_id: egui::FontId::proportional(11.0),
                                                            color: bm_color,
                                                            ..Default::default()
                                                        },
                                                    );
                                                    job.append(
                                                        &format!("  {label}"),
                                                        0.0,
                                                        egui::TextFormat {
                                                            font_id: egui::FontId::proportional(12.0),
                                                            color: tab_tokens.ink,
                                                            ..Default::default()
                                                        },
                                                    );
                                                    let resp = ui
                                                        .add(
                                                            egui::Button::new(job)
                                                                .fill(fill)
                                                                .stroke(egui::Stroke::new(1.0, bm_color))
                                                                .corner_radius(egui::CornerRadius::same(12)),
                                                        )
                                                        .on_hover_text(format!("{label} — Page {page}"));
                                                    if resp.clicked() {
                                                        tab_jump_item = Some(bm.clone());
                                                    }
                                                }
                                            });
                                        });
                                    app.reader.bookmark_tabs_rect = Some(tabs_out.inner_rect);
                                    ui.add_space(4.0);
                                } else {
                                    app.reader.bookmark_tabs_rect = None;
                                }
                                // Taken out so the paragraph loop can consume it; written back
                                // after the ScrollArea (None when the paragraph was scrolled to).
                                let mut nav_scroll_para =
                                    std::mem::take(&mut app.reader.nav_scroll_para);
                                let mut pdf_image_rect: Option<egui::Rect> = None;
                                let mut text_scroll_inner_rect: Option<egui::Rect> = None;
                                header_page = current_pdf_page;
                                let pdf_has_image_source = stored_pdf_image_name.is_some()
                                    || (!source_path.trim().is_empty()
                                        && std::path::Path::new(&source_path).is_file());
                                let pdf_overlay_renders_body = is_pdf_source
                                    && app.reader.pdf_view_mode != "text"
                                    && pdf_has_image_source;
                                let open_ocr_page_dialog = |app: &mut WordHunterApp, page: u32| {
                                    if app.reader.ocr_correction_text_id.as_deref()
                                        != Some(text_id.as_str())
                                        || app.reader.ocr_correction_page != page
                                    {
                                        let segments: Vec<&str> = content.split('\u{C}').collect();
                                        let idx = (page.saturating_sub(1) as usize)
                                            .min(segments.len().saturating_sub(1));
                                        let seg = segments.get(idx).copied().unwrap_or("");
                                        app.reader.ocr_correction_draft = seg.to_string();
                                        app.reader.ocr_correction_original = seg.to_string();
                                        app.reader.ocr_correction_sentence = None;
                                        app.reader.ocr_correction_segment = seg.to_string();
                                        app.reader.ocr_correction_text_id = Some(text_id.clone());
                                        app.reader.ocr_correction_page = page;
                                        app.reader.ocr_correction_focus_pending = true;
                                    }
                                    app.reader.ocr_correction_open = true;
                                };
                                if is_pdf_source {
                                    let correct_label = {
                                        let label = app.t("reader.pdfCorrectText");
                                        if label == "reader.pdfCorrectText" {
                                            "Correct page text".to_string()
                                        } else {
                                            label
                                        }
                                    };
                                    let sentence_label = {
                                        let label = app.t("reader.pdfCorrectSentence");
                                        if label == "reader.pdfCorrectSentence" {
                                            "Correct sentence".to_string()
                                        } else {
                                            label
                                        }
                                    };
                                    let zoom_out_label = app.t("reader.pdfZoomOut");
                                    let zoom_in_label = app.t("reader.pdfZoomIn");
                                    let zoom_reset_label = app.t("reader.pdfZoomReset");
                                    let show_text_label = app.t("reader.pdfShowText");
                                    let show_background_label = app.t("reader.pdfShowBackground");
                                    let pdf_sentence_seed = app.reader.nav_ordinal.and_then(|ordinal| {
                                        let (p_idx, t_idx) = *word_positions.get(ordinal)?;
                                        let token = tokenized.get(p_idx)?.get(t_idx)?;
                                        let global_char = paragraph_char_offsets
                                            .get(p_idx)
                                            .copied()
                                            .unwrap_or(0)
                                            + token.char_start;
                                        let global_byte = content
                                            .char_indices()
                                            .nth(global_char)
                                            .map(|(i, _)| i)
                                            .unwrap_or(content.len());
                                        pdf_sentence_seed(
                                            &content,
                                            global_byte,
                                            &lang,
                                            &app.data.prefs.word_detection_algorithm,
                                        )
                                    });
                                    if pdf_overlay_renders_body {
                                        let edit_boxes_label =
                                            ocr_tr(app, "reader.pdfEditBoxes", "Edit OCR tiles");
                                        let editor_labels = OcrEditorLabels {
                                            select_tool: ocr_tr(
                                                app,
                                                "reader.pdfSelectTool",
                                                "Select / Move",
                                            ),
                                            move_all: ocr_tr(app, "reader.pdfMoveAll", "Move all"),
                                            add_box: ocr_tr(app, "reader.pdfAddBox", "Add tile"),
                                            undo: ocr_tr(app, "reader.pdfUndo", "Undo"),
                                            redo: ocr_tr(app, "reader.pdfRedo", "Redo"),
                                            cancel: ocr_tr(app, "editBook.cancel", "Cancel"),
                                            save: ocr_tr(app, "reader.pdfSaveLayout", "Save"),
                                            merge_prev: ocr_tr(
                                                app,
                                                "reader.pdfMergePrev",
                                                "Merge with previous word",
                                            ),
                                            merge_next: ocr_tr(
                                                app,
                                                "reader.pdfMergeNext",
                                                "Merge with next word",
                                            ),
                                            split_word: ocr_tr(
                                                app,
                                                "reader.pdfSplitWord",
                                                "Split word",
                                            ),
                                            delete_box: ocr_tr(
                                                app,
                                                "reader.pdfDeleteBox",
                                                "Delete tile",
                                            ),
                                            hint: ocr_tr(
                                                app,
                                                "reader.pdfEditHint",
                                                "Click a tile to select · Drag to move · Corners to resize · Shift+Drag moves all",
                                            ),
                                            unsaved: ocr_tr(
                                                app,
                                                "reader.pdfUnsavedChanges",
                                                "Unsaved OCR changes",
                                            ),
                                            discard: ocr_tr(
                                                app,
                                                "reader.pdfDiscardChanges",
                                                "Discard",
                                            ),
                                            keep_editing: ocr_tr(
                                                app,
                                                "reader.pdfKeepEditing",
                                                "Keep editing",
                                            ),
                                        };
                                        let algo_snap =
                                            app.data.prefs.word_detection_algorithm.clone();
                                        let editor_matches =
                                            app.reader.ocr_box_editor.as_ref().is_some_and(|e| {
                                                e.text_id == text_id && e.page == current_pdf_page
                                            });
                                        if app.reader.ocr_box_editor.is_some() && !editor_matches {
                                            app.reader.ocr_box_editor = None;
                                        }
                                        let mut bar_action: Option<OcrBoxBarAction> = None;
                                        if let Some(ed) = app.reader.ocr_box_editor.as_mut() {
                                            bar_action = show_ocr_box_edit_bar(
                                                ui,
                                                ed,
                                                &lang,
                                                &algo_snap,
                                                &theme_tokens,
                                                &editor_labels,
                                            );
                                        }
                                        let pdf_footer_h = 4.0;
                                        let pdf_scroll_h =
                                            (doc_inner_bottom - ui.cursor().min.y - pdf_footer_h)
                                                .max(120.0);
                                        let playback_follow_changed =
                                            app.reader.playback_ordinal.is_some()
                                                && app.reader.playback_ordinal
                                                    != app.reader.playback_follow_ordinal;
                                        let mut pdf_scroll_focus_pending = if compact_reader {
                                            std::mem::take(&mut app.reader.page_input_focus_pending)
                                        } else {
                                            false
                                        };
                                        let (img_rect, tb_action, playback_followed, pdf_footer_goto) =
                                            show_pdf_ocr_viewer(
                                            ui,
                                            &text_id,
                                            &source_path,
                                            stored_pdf_image_name.as_deref(),
                                            &data_dir,
                                            app.store.records_dir(),
                                            current_pdf_page,
                                            pdf_scroll_h,
                                            app.ui_state.animations_enabled(),
                                            reader_modal_open,
                                            &mut app.reader.pending_scroll_offset,
                                            pdf_sentence_seed.is_some(),
                                            &correct_label,
                                            &sentence_label,
                                            &edit_boxes_label,
                                            ocr_overlay_data.as_ref(),
                                            app.reader.ocr_box_editor.as_mut(),
                                            &lang,
                                            &algo_snap,
                                            &mut overlay_word_click,
                                            &mut overlay_word_dblclick,
                                            &theme_tokens,
                                            &token_colors,
                                            &mut app.reader.pdf_zoom,
                                            &app.data.prefs.pdf_highlight_thickness,
                                            highlight_tokens,
                                            hide_known_ignored,
                                            highlight_new,
                                            &zoom_out_label,
                                            &zoom_in_label,
                                            &zoom_reset_label,
                                            &show_text_label,
                                            playback_follow_changed,
                                            pdf_page_total,
                                            &page_prev_tip,
                                            &page_next_tip,
                                            &mut pdf_scroll_focus_pending,
                                        );
                                        if playback_followed && playback_follow_changed {
                                            app.reader.playback_follow_ordinal =
                                                app.reader.playback_ordinal;
                                            app.reader.playback_follow_refine = false;
                                        }
                                        pdf_image_rect = img_rect;
                                        match bar_action {
                                            Some(OcrBoxBarAction::Save) => {
                                                if let Some(ed) = app.reader.ocr_box_editor.take() {
                                                    if persist_pdf_ocr_page_edit(
                                                        app,
                                                        &ed.text_id,
                                                        ed.page,
                                                        ed.boxes,
                                                        ed.segment,
                                                        &lang,
                                                        &algo_snap,
                                                    ) {
                                                        app.selected_word_key = None;
                                                        app.reader.nav_ordinal = None;
                                                        app.reader.phrase_anchor = None;
                                                        app.reader.pdf_selected_word_ctx = None;
                                                        app.reader.pdf_quick_edit_target = None;
                                                        let msg = ocr_tr(
                                                            app,
                                                            "reader.pdfBoxSaved",
                                                            "OCR layout saved.",
                                                        );
                                                        app.set_status(msg);
                                                        ui.ctx().request_repaint();
                                                    }
                                                }
                                            }
                                            Some(OcrBoxBarAction::Cancel)
                                            | Some(OcrBoxBarAction::Discard) => {
                                                app.reader.ocr_box_editor = None;
                                                ui.ctx().request_repaint();
                                            }
                                            None => {}
                                        }
                                        match tb_action {
                                            Some(PdfToolbarAction::CorrectPage) => {
                                                open_ocr_page_dialog(app, current_pdf_page);
                                            }
                                            Some(PdfToolbarAction::CorrectSentence) => {
                                                if let Some((page, segment, range)) =
                                                    pdf_sentence_seed
                                                {
                                                    let sentence_text =
                                                        segment[range.0..range.1].to_string();
                                                    app.reader.ocr_correction_text_id =
                                                        Some(text_id.clone());
                                                    app.reader.ocr_correction_page = page;
                                                    app.reader.ocr_correction_segment = segment;
                                                    app.reader.ocr_correction_sentence =
                                                        Some(range);
                                                    app.reader.ocr_correction_draft =
                                                        sentence_text.clone();
                                                    app.reader.ocr_correction_original =
                                                        sentence_text;
                                                    app.reader.ocr_correction_focus_pending = true;
                                                    app.reader.ocr_correction_open = true;
                                                }
                                            }
                                            Some(PdfToolbarAction::ToggleBoxEditor) => {
                                                let closing = if let Some(ed) =
                                                    app.reader.ocr_box_editor.as_mut()
                                                {
                                                    if ed.dirty {
                                                        ed.confirm_discard = true;
                                                        false
                                                    } else {
                                                        true
                                                    }
                                                } else {
                                                    false
                                                };
                                                if closing {
                                                    app.reader.ocr_box_editor = None;
                                                } else if app.reader.ocr_box_editor.is_none() {
                                                    let preselect = app
                                                        .reader
                                                        .pdf_selected_word_ctx
                                                        .as_ref()
                                                        .filter(|c| {
                                                            c.text_id == text_id
                                                                && c.page == current_pdf_page
                                                        })
                                                        .map(|c| c.word_index);
                                                    open_ocr_box_editor(
                                                        app,
                                                        &text_id,
                                                        current_pdf_page,
                                                        &content,
                                                        &lang,
                                                        &algo_snap,
                                                        preselect,
                                                    );
                                                }
                                            }
                                            Some(PdfToolbarAction::SwitchToText) => {
                                                app.reader.pdf_view_mode = "text".to_string();
                                                app.reader.pending_scroll_offset = Some(0.0);
                                            }
                                            Some(PdfToolbarAction::ZoomOut) => {
                                                app.reader.pdf_zoom = adjust_pdf_zoom(
                                                    app.reader.pdf_zoom,
                                                    -PDF_ZOOM_STEP,
                                                );
                                                app.ui_state.pdf_zoom = app.reader.pdf_zoom;
                                                app.store.save_ui_state(&app.ui_state);
                                            }
                                            Some(PdfToolbarAction::ZoomReset) => {
                                                app.reader.pdf_zoom = 1.0;
                                                app.ui_state.pdf_zoom = app.reader.pdf_zoom;
                                                app.store.save_ui_state(&app.ui_state);
                                            }
                                            Some(PdfToolbarAction::ZoomIn) => {
                                                app.reader.pdf_zoom = adjust_pdf_zoom(
                                                    app.reader.pdf_zoom,
                                                    PDF_ZOOM_STEP,
                                                );
                                                app.ui_state.pdf_zoom = app.reader.pdf_zoom;
                                                app.store.save_ui_state(&app.ui_state);
                                            }
                                            None => {}
                                        }
                                        if let Some(target) = pdf_footer_goto {
                                            switch_pdf_page(
                                                app,
                                                &text_id,
                                                &content,
                                                pdf_page_total,
                                                target,
                                            );
                                        }
                                    } else {
                                        pdf_segment_range =
                                            Some(pdf_page_char_range(&content, current_pdf_page));
                                        ui.horizontal(|ui| {
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.spacing_mut().item_spacing.x = 5.0;
                                                    if pdf_has_image_source
                                                        && paint_pdf_icon_btn(
                                                            ui,
                                                            crate::svg_assets::UiIcon::FileImage,
                                                            &show_background_label,
                                                            true,
                                                            &theme_tokens,
                                                        )
                                                        .clicked()
                                                    {
                                                        app.reader.pdf_view_mode =
                                                            "overlay".to_string();
                                                        app.reader.pending_scroll_offset =
                                                            Some(0.0);
                                                    }
                                                    if paint_pdf_icon_btn(
                                                        ui,
                                                        crate::svg_assets::UiIcon::Edit,
                                                        &correct_label,
                                                        true,
                                                        &theme_tokens,
                                                    )
                                                    .clicked()
                                                    {
                                                        open_ocr_page_dialog(
                                                            app,
                                                            current_pdf_page,
                                                        );
                                                    }
                                                },
                                            );
                                        });
                                        ui.add_space(6.0);
                                    }
                                }
                                if !pdf_overlay_renders_body {
                                let inner_avail = (ui.available_width() - 14.0).max(200.0);
                                let content_col_w = reader_max_width
                                    .map_or(inner_avail, |max_px| inner_avail.min(max_px));
                                let side_pad = ((inner_avail - content_col_w) / 2.0).max(0.0);
                                let token_colors_sig = {
                                    let mut h = std::collections::hash_map::DefaultHasher::new();
                                    color_sig(default_color, &mut h);
                                    color_sig(ui.visuals().selection.bg_fill, &mut h);
                                    color_sig(token_colors.new, &mut h);
                                    color_sig(token_colors.learning, &mut h);
                                    color_sig(token_colors.known, &mut h);
                                    color_sig(token_colors.ignored, &mut h);
                                    for lvl in &token_colors.learning_levels {
                                        color_sig(*lvl, &mut h);
                                    }
                                    token_colors.dynamic.hash(&mut h);
                                    h.finish()
                                };
                                let find_sig = if app.reader.find_open {
                                    let mut h = std::collections::hash_map::DefaultHasher::new();
                                    find_current_ordinal.hash(&mut h);
                                    app.reader.find_matches.len().hash(&mut h);
                                    app.reader.find_matches.hash(&mut h);
                                    h.finish()
                                } else {
                                    0
                                };
                                let underline_style =
                                    crate::model::normalize_reader_underline_style(
                                        &app.data.prefs.reader_underline_style,
                                    )
                                    .to_string();
                                let underline_offset =
                                    crate::model::clamp_reader_underline_offset(
                                        app.data.prefs.reader_underline_offset,
                                    );
                                let layout_key = ParaLayoutKey {
                                    text_id: text_id.clone(),
                                    doc_rev: doc_arc.doc_rev,
                                    continuous_mode,
                                    page: if pdf_segment_range.is_some() {
                                        1
                                    } else {
                                        current_page
                                    },
                                    words_per_page,
                                    wrap_width_q: (content_col_w * 2.0).round() as i32,
                                    font_size_bits: font_size.to_bits(),
                                    font_family_id: reader_font_family_id,
                                    text_smoothing_id: match app.ui_state.text_smoothing_mode() {
                                        "soft" => 1,
                                        "sharp" => 2,
                                        _ => 0,
                                    },
                                    line_height_bits: line_height_factor.to_bits(),
                                    justify: justify_text,
                                    pdf_segment_range,
                                    ppp_bits: ui.ctx().pixels_per_point().to_bits(),
                                };
                                let paint_key = ParaPaintKey {
                                    vocab_rev: doc_arc.vocab_rev,
                                    theme: app.data.prefs.theme.clone(),
                                    hide_known_ignored,
                                    highlight_new,
                                    highlight_tokens,
                                    underline_style: underline_style.clone(),
                                    token_colors_sig,
                                    tts_word_highlight: app.data.prefs.tts_word_highlight,
                                    find_sig,
                                };
                                let para_gap = font_size * 0.35 + 8.0;
                                let mut style_reset_anchor: Option<(usize, f32)> = None;
                                let mut page_flipped_this_frame = false;
                                let need_layout_reset = app
                                    .reader
                                    .para_layout_cache
                                    .as_ref()
                                    .is_none_or(|c| c.layout_key != layout_key);
                                if need_layout_reset {
                                    let prev_layout = app
                                        .reader
                                        .para_layout_cache
                                        .as_ref()
                                        .map(|c| &c.layout_key);
                                    let same_page_style_reset = prev_layout.is_some_and(|prev| {
                                        prev.text_id == layout_key.text_id
                                            && prev.continuous_mode == layout_key.continuous_mode
                                            && prev.page == layout_key.page
                                            && prev.pdf_segment_range == layout_key.pdf_segment_range
                                    });
                                    page_flipped_this_frame = prev_layout.is_some_and(|prev| {
                                        prev.text_id == layout_key.text_id
                                            && !same_page_style_reset
                                    });
                                    if same_page_style_reset
                                        && app.reader.scroll_restored_for.as_deref()
                                            == Some(text_id.as_str())
                                    {
                                        if let Some((saved_tid, p_idx)) =
                                            app.reader.last_scrolled_para.as_ref()
                                        {
                                            if saved_tid == &text_id {
                                                style_reset_anchor =
                                                    Some((*p_idx, app.reader.last_scrolled_sub_frac));
                                            }
                                        }
                                    }
                                    if page_flipped_this_frame {
                                        app.reader.scroll_restore_lock_frames = 2;
                                    }
                                    let mut slots: Vec<(usize, usize, usize)> = Vec::new();
                                    let mut para_to_slot: std::collections::HashMap<usize, usize> =
                                        std::collections::HashMap::new();
                                    let mut heights: Vec<f32> = Vec::new();
                                    let approx_cpl = (content_col_w / (font_size * 0.49).max(4.0))
                                        .max(12.0);
                                    for (p_idx, paragraph) in paragraphs.iter().enumerate() {
                                        let tokens = &tokenized[p_idx];
                                        let para_start = para_token_starts[p_idx];
                                        let (lo, hi, visible_by_slice) =
                                            if pdf_segment_range.is_some() {
                                                (0, tokens.len(), true)
                                            } else {
                                                let lo = page_start_token
                                                    .saturating_sub(para_start)
                                                    .min(tokens.len());
                                                let hi = page_end_token
                                                    .saturating_sub(para_start)
                                                    .min(tokens.len());
                                                let visible_len = hi.saturating_sub(lo);
                                                let ok = visible_len > 0
                                                    || (tokens.is_empty()
                                                        && ((para_start >= page_start_token
                                                            && para_start < page_end_token)
                                                            || (page_start_token == page_end_token
                                                                && para_start == page_start_token)));
                                                (lo, hi, ok)
                                            };
                                        let visible_len = hi.saturating_sub(lo);
                                        let para_visible = !(paragraph.chars().count() > 0
                                            && paragraph.chars().all(|c| c == '\u{C}'))
                                            && visible_by_slice
                                            && pdf_segment_range.is_none_or(
                                                |(seg_start, seg_end)| {
                                                    let para_char_start =
                                                        paragraph_char_offsets[p_idx];
                                                    let para_char_end = para_char_start
                                                        + paragraph.chars().count();
                                                    para_char_start < seg_end
                                                        && para_char_end > seg_start
                                                },
                                            );
                                        if !para_visible {
                                            continue;
                                        }
                                        let slot = slots.len();
                                        slots.push((p_idx, lo, hi));
                                        para_to_slot.insert(p_idx, slot);
                                        let est_chars = if visible_len == 0 {
                                            1.0
                                        } else {
                                            tokens[lo..hi]
                                                .iter()
                                                .map(|t| t.display.chars().count())
                                                .sum::<usize>()
                                                .max(1) as f32
                                        };
                                        let est_lines = (est_chars / approx_cpl).ceil().max(1.0);
                                        heights.push(est_lines * font_size * line_height_factor);
                                    }
                                    let n = slots.len();
                                    let mut cache = ParagraphLayoutCache {
                                        layout_key,
                                        paint_key,
                                        slots,
                                        para_to_slot,
                                        heights,
                                        measured: vec![false; n],
                                        y_offsets: vec![0.0; n],
                                        para_gap,
                                        total_height: 0.0,
                                        lru: std::collections::HashMap::new(),
                                        tick: 0,
                                        last_selected_key: selected_key.clone(),
                                        last_nav_ordinal: app.reader.nav_ordinal,
                                        last_phrase_range: phrase_range,
                                        last_playback_ordinal: app.reader.playback_ordinal,
                                    };
                                    cache.rebuild_offsets_from(0);
                                    app.reader.para_layout_cache = Some(cache);
                                    if app.reader.visual_text_id.as_deref() != Some(text_id.as_str())
                                        || app.reader.visual_positions.len() != word_positions.len()
                                    {
                                        app.reader.visual_positions =
                                            vec![None; word_positions.len()];
                                        app.reader.visual_text_id = Some(text_id.clone());
                                    }
                                } else if let Some(cache) = app.reader.para_layout_cache.as_mut() {
                                    // Paint-only changes (vocab_rev, underline style, colors, find):
                                    // refresh cached galleys without resetting heights/offsets or scrolling!
                                    if cache.paint_key != paint_key {
                                        cache.lru.clear();
                                        cache.paint_key = paint_key;
                                        cache.last_selected_key = selected_key.clone();
                                        cache.last_nav_ordinal = app.reader.nav_ordinal;
                                        cache.last_phrase_range = phrase_range;
                                        cache.last_playback_ordinal = app.reader.playback_ordinal;
                                    } else {
                                    // Surgical invalidation: evict ONLY cached paragraphs touching
                                    // old/new selected word, focused ordinal, phrase range, or playback token.
                                    let sel_changed = cache.last_selected_key != selected_key;
                                    let nav_changed =
                                        cache.last_nav_ordinal != app.reader.nav_ordinal;
                                    let phrase_changed = cache.last_phrase_range != phrase_range;
                                    let pb_changed =
                                        cache.last_playback_ordinal != app.reader.playback_ordinal;
                                    if sel_changed || nav_changed || phrase_changed || pb_changed {
                                        let old_sel = cache.last_selected_key.clone();
                                        let new_sel = selected_key.clone();
                                        let old_nav = cache.last_nav_ordinal;
                                        let new_nav = app.reader.nav_ordinal;
                                        let old_phr = cache.last_phrase_range;
                                        let new_phr = phrase_range;
                                        let old_pb = cache.last_playback_ordinal;
                                        let new_pb = app.reader.playback_ordinal;
                                        let mut to_evict: Vec<usize> = Vec::new();
                                        for &slot in cache.lru.keys() {
                                            let (p_idx, lo, hi) = cache.slots[slot];
                                            let slice = &tokenized[p_idx][lo..hi];
                                            let dirty = slice.iter().any(|t| {
                                                if sel_changed {
                                                    if let Some(k) = t.key.as_deref() {
                                                        if old_sel.as_deref() == Some(k)
                                                            || new_sel.as_deref() == Some(k)
                                                        {
                                                            return true;
                                                        }
                                                    }
                                                    if let Some(pk) = t.phrase_key.as_deref() {
                                                        if old_sel.as_deref() == Some(pk)
                                                            || new_sel.as_deref() == Some(pk)
                                                        {
                                                            return true;
                                                        }
                                                    }
                                                }
                                                if let Some(ord) = t.ordinal {
                                                    if nav_changed
                                                        && (old_nav == Some(ord)
                                                            || new_nav == Some(ord))
                                                    {
                                                        return true;
                                                    }
                                                    if phrase_changed {
                                                        if old_phr.is_some_and(|(a, b)| {
                                                            ord >= a && ord <= b
                                                        }) || new_phr.is_some_and(|(a, b)| {
                                                            ord >= a && ord <= b
                                                        }) {
                                                            return true;
                                                        }
                                                    }
                                                    if pb_changed
                                                        && (old_pb == Some(ord)
                                                            || new_pb == Some(ord))
                                                    {
                                                        return true;
                                                    }
                                                }
                                                false
                                            });
                                            if dirty {
                                                to_evict.push(slot);
                                            }
                                        }
                                        for slot in to_evict {
                                            cache.lru.remove(&slot);
                                        }
                                        cache.last_selected_key = new_sel;
                                        cache.last_nav_ordinal = new_nav;
                                        cache.last_phrase_range = new_phr;
                                        cache.last_playback_ordinal = new_pb;
                                    }
                                    }
                                }

                                let video_panel_max_h = (doc_inner_bottom - ui.cursor().min.y).max(160.0);
                                if yt_video_id.is_none() && app.reader.video_last_id.is_some() {
                                    crate::video_player::stop();
                                    app.reader.video_last_id = None;
                                    app.reader.video_last_follow_para = None;
                                    app.reader.video_scrub_draft = None;
                                } else if let (Some(prev), Some(cur)) =
                                    (&app.reader.video_last_id, &yt_video_id)
                                {
                                    if prev != cur {
                                        crate::video_player::stop();
                                        app.reader.video_last_follow_para = None;
                                        app.reader.video_scrub_draft = None;
                                        app.reader.video_last_saved_pos = -1.0;
                                    }
                                }
                                if let Some(vid) = yt_video_id.clone() {
                                    app.reader.video_last_id = Some(vid);
                                }
                                // Poll one-click subtitle recovery worker if running.
                                let sub_fetch_outcome = {
                                    let rx = app.reader.video_sub_fetch_rx.take();
                                    if let Some(rx) = rx {
                                        match rx.try_recv() {
                                            Ok(res) => Some(res),
                                            Err(std::sync::mpsc::TryRecvError::Empty) => {
                                                app.reader.video_sub_fetch_rx = Some(rx);
                                                ui.ctx().request_repaint_after_secs(0.15);
                                                None
                                            }
                                            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                                None
                                            }
                                        }
                                    } else {
                                        None
                                    }
                                };
                                if let Some((target_id, res)) = sub_fetch_outcome {
                                    match res {
                                        Ok(fetched) => {
                                            let cues_saved: Vec<crate::store::PersistedVideoCue> =
                                                fetched
                                                    .cues
                                                    .iter()
                                                    .map(|c| crate::store::PersistedVideoCue {
                                                        start_ms: c.start_ms,
                                                        end_ms: c.end_ms,
                                                    })
                                                    .collect();
                                            if let Some(doc) = app.data.text_mut(&target_id) {
                                                doc.content = fetched.content;
                                                doc.kind = "youtube".to_string();
                                                doc.source = "youtube".to_string();
                                                doc.source_url = fetched.watch_url.clone();
                                                doc.page_url = fetched.watch_url;
                                                if doc.cover_url.trim().is_empty()
                                                    && !fetched.thumbnail_url.trim().is_empty()
                                                {
                                                    doc.cover_url = fetched.thumbnail_url;
                                                }
                                                doc.updated_at = crate::model::now_iso();
                                            }
                                            app.ui_state.video_cues.insert(target_id.clone(), cues_saved);
                                            app.store.save_ui_state(&app.ui_state);
                                            app.save();
                                            if target_id == text_id {
                                                app.reader.clear_selection_and_caches();
                                                app.set_status(reader_tr(
                                                    app,
                                                    "reader.videoSubsUpdated",
                                                    "YouTube subtitles fetched and synced.",
                                                ));
                                                ui.ctx().request_repaint();
                                                return (None, None, header_page, None);
                                            }
                                        }
                                        Err(e) => {
                                            app.set_status(e);
                                        }
                                    }
                                }
                                let mut active_video_para: Option<usize> = None;
                                let mut video_follow_goto_page: Option<usize> = None;
                                let mut video_seek_req: Option<f64> = None;
                                let jump_to_cue_tpl = reader_tr(
                                    app,
                                    "reader.videoJumpToCue",
                                    "Jump video to {time}",
                                );
                                let video_cues_snapshot: Vec<crate::store::PersistedVideoCue> =
                                    if yt_video_id.is_some() {
                                        app.ui_state
                                            .video_cues
                                            .get(&text_id)
                                            .cloned()
                                            .unwrap_or_default()
                                    } else {
                                        Vec::new()
                                    };
                                let non_empty_cue_paras: Vec<usize> =
                                    if !video_cues_snapshot.is_empty() {
                                        paragraphs
                                            .iter()
                                            .enumerate()
                                            .filter_map(|(i, p)| {
                                                if p.trim().is_empty() { None } else { Some(i) }
                                            })
                                            .collect()
                                    } else {
                                        Vec::new()
                                    };
                                if let Some(vid) = yt_video_id.as_deref() {
                                    let saved_pos = app
                                        .ui_state
                                        .video_positions
                                        .get(&text_id)
                                        .copied()
                                        .unwrap_or(0.0);
                                    let thumb_url = app
                                        .data
                                        .text(&text_id)
                                        .map(|d| d.cover_url.trim().to_string())
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or_else(|| {
                                            format!("https://i.ytimg.com/vi/{vid}/hqdefault.jpg")
                                        });
                                    let needs_subs = video_cues_snapshot.is_empty()
                                        || content.chars().count() < 240;
                                    let fallback_dur = video_cues_snapshot
                                        .last()
                                        .map(|c| c.end_ms as f64 / 1000.0)
                                        .unwrap_or(0.0);
                                    let snap = show_embedded_video_panel(
                                        app,
                                        ui,
                                        &theme_tokens,
                                        vid,
                                        &text_id,
                                        &thumb_url,
                                        saved_pos,
                                        fallback_dur,
                                        video_panel_max_h,
                                        needs_subs,
                                        &lang,
                                    );
                                    if snap.playing
                                        || (snap.paused && snap.position_secs > 0.0)
                                    {
                                        if (snap.position_secs - app.reader.video_last_saved_pos)
                                            .abs()
                                            >= 5.0
                                            || (snap.paused
                                                && (snap.position_secs
                                                    - app.reader.video_last_saved_pos)
                                                    .abs()
                                                    >= 0.5)
                                        {
                                            app.ui_state
                                                .video_positions
                                                .insert(text_id.clone(), snap.position_secs);
                                            app.store.save_ui_state(&app.ui_state);
                                            app.reader.video_last_saved_pos = snap.position_secs;
                                        }
                                    }
                                    if !video_cues_snapshot.is_empty() {
                                        let cur_ms = (snap.position_secs * 1000.0).round() as u64;
                                        active_video_para = video_cues_snapshot
                                            .iter()
                                            .rposition(|c| c.start_ms <= cur_ms)
                                            .and_then(|ci| non_empty_cue_paras.get(ci).copied());
                                        if snap.playing
                                            && app.reader.video_auto_follow
                                            && active_video_para
                                                != app.reader.video_last_follow_para
                                        {
                                            if let Some(p) = active_video_para {
                                                let on_page = app
                                                    .reader
                                                    .para_layout_cache
                                                    .as_ref()
                                                    .is_some_and(|c| {
                                                        c.para_to_slot.contains_key(&p)
                                                    });
                                                if on_page {
                                                    app.reader.video_last_follow_para = Some(p);
                                                    nav_scroll_para = Some(p);
                                                } else if !continuous_mode
                                                    && !is_pdf_source
                                                    && total_pages > 1
                                                {
                                                    if let Some(ord) = tokenized
                                                        .get(p)
                                                        .and_then(|toks| {
                                                            toks.iter().find_map(|t| t.ordinal)
                                                        })
                                                    {
                                                        let target_page =
                                                            (ord / wpp_usize.max(1) + 1)
                                                                .clamp(1, total_pages);
                                                        if target_page != current_page {
                                                            video_follow_goto_page =
                                                                Some(target_page);
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    ui.add_space(6.0);
                                }

                                let reserve_footer_h = if continuous_mode { 44.0 } else { 0.0 };
                                let footer_reserve = if reserve_footer_h > 0.0 {
                                    reserve_footer_h + 10.0
                                } else {
                                    4.0
                                };
                                let max_scroll_h =
                                    (doc_inner_bottom - ui.cursor().min.y - footer_reserve)
                                        .max(120.0);

                                // Resolve scroll jump target before creating ScrollArea.
                                let mut jump_scroll_y: Option<f32> =
                                    app.reader.pending_scroll_offset.take();
                                if jump_scroll_y.is_none() {
                                    if let Some((anchor_p, sub_frac)) = style_reset_anchor {
                                        if let Some(cache) = app.reader.para_layout_cache.as_ref() {
                                            if let Some(&slot) = cache.para_to_slot.get(&anchor_p) {
                                                jump_scroll_y = Some(
                                                    cache.y_offsets[slot]
                                                        + cache.heights[slot]
                                                            * sub_frac.clamp(0.0, 0.99),
                                                );
                                                app.reader.scroll_restore_lock_frames = 2;
                                            }
                                        }
                                    }
                                }
                                if let Some(target_p) = restore_paragraph {
                                    if app.reader.scroll_restored_for.as_deref()
                                        != Some(text_id.as_str())
                                    {
                                        if let Some(cache) = app.reader.para_layout_cache.as_ref() {
                                            if let Some(&slot) = cache.para_to_slot.get(&target_p) {
                                                let sub_frac = app
                                                    .ui_state
                                                    .reader_scrolls
                                                    .get(&text_id)
                                                    .filter(|a| a.para_idx == target_p)
                                                    .map(|a| a.sub_para_fraction.clamp(0.0, 0.99))
                                                    .unwrap_or(0.0);
                                                jump_scroll_y = Some(
                                                    cache.y_offsets[slot]
                                                        + cache.heights[slot] * sub_frac,
                                                );
                                            }
                                            app.reader.scroll_restored_for =
                                                Some(text_id.clone());
                                            app.reader.scroll_restore_lock_frames = 2;
                                        }
                                    }
                                }
                                let scroll_top_screen_y = ui.cursor().min.y;
                                let sheet_overlap = if compact_reader {
                                    app.reader.pocket_sheet_rect.map_or(0.0, |sr| {
                                        ((scroll_top_screen_y + max_scroll_h) - sr.min.y).max(0.0)
                                    })
                                } else {
                                    0.0
                                };
                                let visible_h = (max_scroll_h - sheet_overlap).max(96.0);

                                if jump_scroll_y.is_none() {
                                    if let Some(ord) = app.reader.playback_ordinal {
                                        let pointer_down =
                                            ui.ctx().input(|i| i.pointer.any_down());
                                        let pb_changed =
                                            Some(ord) != app.reader.playback_follow_ordinal;
                                        if (pb_changed
                                            || app.reader.playback_follow_refine
                                            || page_flipped_this_frame)
                                            && (!pointer_down || page_flipped_this_frame)
                                        {
                                            let target = word_positions.get(ord).copied().and_then(
                                                |(p_idx, t_idx)| {
                                                    let cache =
                                                        app.reader.para_layout_cache.as_ref()?;
                                                    let &slot = cache.para_to_slot.get(&p_idx)?;
                                                    let (_, s_lo, s_hi) = cache.slots[slot];
                                                    let slot_top = cache.y_offsets[slot];
                                                    let slot_h = cache.heights[slot].max(1.0);
                                                    if cache.measured[slot] {
                                                        if let Some((_, entry)) =
                                                            cache.lru.get(&slot)
                                                        {
                                                            if let Some((rel_top, rel_bot)) =
                                                                word_y_range_in_cached_entry(
                                                                    entry,
                                                                    &tokenized[p_idx],
                                                                    ord,
                                                                )
                                                            {
                                                                return Some((
                                                                    slot_top + rel_top,
                                                                    slot_top + rel_bot,
                                                                    true,
                                                                ));
                                                            }
                                                        }
                                                    }
                                                    let span = s_hi.saturating_sub(s_lo).max(1);
                                                    let frac = (t_idx.saturating_sub(s_lo) as f32
                                                        / span as f32)
                                                        .clamp(0.0, 1.0);
                                                    let est_line_h =
                                                        (font_size * line_height_factor).max(18.0);
                                                    let est_top = slot_top + slot_h * frac;
                                                    Some((est_top, est_top + est_line_h, false))
                                                },
                                            );
                                            if let Some((word_top, word_bot, exact)) = target {
                                                let cur_y = ui.ctx().data(|d| {
                                                    d.get_temp::<f32>(egui::Id::unique(
                                                        "reader-scroll-y",
                                                    ))
                                                    .unwrap_or(0.0)
                                                });
                                                let top_margin = (font_size * line_height_factor)
                                                    .max(20.0)
                                                    .min(visible_h * 0.22);
                                                let bot_margin =
                                                    (font_size * line_height_factor * 1.5)
                                                        .max(32.0)
                                                        .min(visible_h * 0.30);
                                                if page_flipped_this_frame
                                                    || word_top < cur_y + top_margin
                                                    || word_bot > cur_y + visible_h - bot_margin
                                                {
                                                    jump_scroll_y = Some(
                                                        (word_top - visible_h * 0.28).max(0.0),
                                                    );
                                                    app.reader.scroll_restore_lock_frames = 2;
                                                    ui.ctx().request_repaint();
                                                }
                                                app.reader.playback_follow_ordinal = Some(ord);
                                                app.reader.playback_follow_refine = !exact;
                                                if !exact {
                                                    ui.ctx().request_repaint();
                                                }
                                            }
                                        }
                                    }
                                }
                                if jump_scroll_y.is_none() {
                                    if let Some(target_p) = nav_scroll_para {
                                        if let Some(cache) = app.reader.para_layout_cache.as_ref() {
                                            if let Some(&slot) = cache.para_to_slot.get(&target_p) {
                                                let cur_y = ui.ctx().data(|d| {
                                                    d.get_temp::<f32>(egui::Id::unique(
                                                        "reader-scroll-y",
                                                    ))
                                                    .unwrap_or(0.0)
                                                });
                                                let slot_top = cache.y_offsets[slot];
                                                let slot_bot = slot_top + cache.heights[slot];
                                                if slot_top < cur_y + 36.0
                                                    || slot_bot > cur_y + visible_h - 48.0
                                                {
                                                    jump_scroll_y =
                                                        Some((slot_top - visible_h * 0.35).max(0.0));
                                                }
                                                nav_scroll_para = None;
                                            }
                                        }
                                    }
                                }
                                if jump_scroll_y.is_none() && page_flipped_this_frame {
                                    jump_scroll_y = Some(0.0);
                                }
                                let pending_delta = app.reader.pending_scroll_delta;
                                app.reader.pending_scroll_delta = 0.0;
                                let comp_dy = std::mem::take(&mut app.reader.scroll_compensation_dy);

                                let body_horiz_swiping = app
                                    .reader
                                    .reader_body_rect
                                    .is_some_and(|r| {
                                        app.gestures.live_horizontal_drag(r, 1.15).is_some()
                                    })
                                    && app.reader.pocket_sheet_rect.is_none_or(|sr| {
                                        app.gestures
                                            .active()
                                            .is_none_or(|a| !sr.contains(a.start_pos))
                                    });
                                let mut scroll_goto_pdf: Option<u32> = None;
                                let mut scroll_goto_word: Option<usize> = None;
                                let mut scroll_page_focus_pending = if compact_reader {
                                    std::mem::take(&mut app.reader.page_input_focus_pending)
                                } else {
                                    false
                                };
                                let desktop_drag_sel = !cfg!(target_os = "android")
                                    && !compact_reader
                                    && !ui.ctx().input(|i| i.any_touches());
                                let mut scroll_area = egui::ScrollArea::vertical()
                                    .id_salt("reader-text-scroll")
                                    .auto_shrink([false, false])
                                    .max_height(max_scroll_h)
                                    .animated(app.ui_state.animations_enabled());
                                if body_horiz_swiping || desktop_drag_sel {
                                    scroll_area = scroll_area.scroll_source(
                                        egui::scroll_area::ScrollSource {
                                            drag: egui::scroll_area::DragScroll::Never,
                                            ..Default::default()
                                        },
                                    );
                                }
                                app.reader.text_sel_just_finished = false;
                                let (primary_pressed, primary_down, primary_released, ptr_pos) =
                                    if desktop_drag_sel && !reader_modal_open {
                                        ui.ctx().input(|i| {
                                            (
                                                i.pointer.primary_pressed(),
                                                i.pointer.primary_down(),
                                                i.pointer.primary_released(),
                                                i.pointer.interact_pos(),
                                            )
                                        })
                                    } else {
                                        if reader_modal_open {
                                            app.reader.text_sel_dragging = false;
                                            app.reader.text_sel_press_pos = None;
                                            app.reader.text_sel_press_cursor = None;
                                        }
                                        (false, false, false, None)
                                    };
                                let copy_sel_label =
                                    reader_tr(app, "reader.copySelection", "Copy");
                                let copy_menu_label = format!("{copy_sel_label} (Ctrl+C)");
                                let active_drag_sel = if desktop_drag_sel {
                                    normalized_text_selection(&app.reader)
                                } else {
                                    None
                                };
                                let mut drag_best_hit: Option<(f32, TextCursorPos)> = None;
                                let mut drag_sel_pill_pos: Option<egui::Pos2> = None;
                                let mut copy_drag_sel_requested = false;
                                let mut clear_drag_sel_requested = false;
                                let total_delta = pending_delta + comp_dy;
                                if let Some(bench_off) =
                                    crate::profiler::next_bench_scroll_offset(ui.ctx())
                                {
                                    scroll_area = scroll_area.vertical_scroll_offset(bench_off);
                                } else if let Some(target_y) = jump_scroll_y {
                                    scroll_area = scroll_area.vertical_scroll_offset(target_y);
                                } else if total_delta.abs() > 0.1 {
                                    let prev_y = ui.ctx().data(|d| {
                                        d.get_temp::<f32>(egui::Id::unique("reader-scroll-y"))
                                            .unwrap_or(0.0)
                                    });
                                    let max_y = app
                                        .reader
                                        .para_layout_cache
                                        .as_ref()
                                        .map(|c| {
                                            (c.total_height - app.reader.last_viewport_height)
                                                .max(0.0)
                                        })
                                        .unwrap_or(0.0);
                                    let next_y = (prev_y + total_delta).clamp(0.0, max_y);
                                    scroll_area = scroll_area.vertical_scroll_offset(next_y);
                                }

                                let sel_bg = ui.visuals().selection.bg_fill;
                                let mut progress_pct: f32 = 0.0;
                                let mut cur_slot_display: usize = 0;
                                let total_slots_display: usize = app
                                    .reader
                                    .para_layout_cache
                                    .as_ref()
                                    .map(|c| c.slots.len())
                                    .unwrap_or(0);

                                let text_scroll_out = scroll_area.show_viewport(ui, |ui, viewport| {
                                    app.reader.last_viewport_height = viewport.height();
                                    let cache = app.reader.para_layout_cache.as_mut().unwrap();
                                    let n_slots = cache.slots.len();
                                    if n_slots == 0 {
                                        return;
                                    }
                                    let vis_min = (viewport.min.y - PARA_OVERSCAN_PX).max(0.0);
                                    let vis_max = viewport.max.y + PARA_OVERSCAN_PX;
                                    let first_vis = cache.slot_at_y(vis_min);
                                    let last_vis =
                                        cache.slot_at_y(vis_max).min(n_slots.saturating_sub(1));
                                    let top_vis_slot = cache.slot_at_y(viewport.min.y + 8.0);
                                    let top_vis_sub_frac = {
                                        let slot_h = cache.heights[top_vis_slot].max(1.0);
                                        ((viewport.min.y - cache.y_offsets[top_vis_slot]) / slot_h)
                                            .clamp(0.0, 0.99)
                                    };
                                    cur_slot_display = top_vis_slot + 1;
                                    let denom = (cache.total_height - viewport.height()).max(1.0);
                                    progress_pct = if cache.total_height <= viewport.height() {
                                        100.0
                                    } else {
                                        (viewport.min.y / denom * 100.0).clamp(0.0, 100.0)
                                    };

                                    // Lay out ONLY missing paragraphs in [first_vis..=last_vis].
                                    let anchor_slot = top_vis_slot;
                                    let old_anchor_y = cache.y_offsets[anchor_slot];
                                    let mut first_changed_slot: Option<usize> = None;
                                    let mut layout_t0: Option<Instant> = None;
                                    for slot in first_vis..=last_vis {
                                        if cache.lru.contains_key(&slot) {
                                            cache.tick = cache.tick.wrapping_add(1);
                                            let t = cache.tick;
                                            if let Some(entry) = cache.lru.get_mut(&slot) {
                                                entry.0 = t;
                                            }
                                            continue;
                                        }
                                        if layout_t0.is_none() && crate::profiler::enabled() {
                                            layout_t0 = Some(Instant::now());
                                        }
                                        let (p_idx, lo, hi) = cache.slots[slot];
                                        let tokens = &tokenized[p_idx];
                                        let visible_tokens = &tokens[lo..hi];
                                        let mut segs: Vec<CachedParaSegment> = Vec::new();
                                        let mut para_h = 0.0_f32;
                                        let mut seg_start = 0usize;
                                        let mut build_text_seg = |s_lo: usize, s_hi: usize| -> (CachedParaSegment, f32) {
                                            let abs_lo = lo + s_lo;
                                            let abs_hi = lo + s_hi;
                                            let seg_tokens = &tokens[abs_lo..abs_hi];
                                            let seg_start_char = seg_tokens
                                                .first()
                                                .map(|t| t.plain_char_start)
                                                .unwrap_or(0);
                                            let mut job = LayoutJob {
                                                justify: justify_text,
                                                ..Default::default()
                                            };
                                            job.wrap.max_width = content_col_w;
                                            let mut decor_spans: Vec<(usize, usize, egui::Color32)> =
                                                Vec::new();
                                            let mut sel_spans: Vec<(usize, usize, egui::Color32)> =
                                                Vec::new();
                                            if seg_tokens.is_empty() {
                                                job.append(
                                                    " ",
                                                    0.0,
                                                    TextFormat {
                                                        font_id: egui::FontId::new(
                                                            font_size,
                                                            reader_font_family.clone(),
                                                        ),
                                                        color: default_color,
                                                        background: egui::Color32::TRANSPARENT,
                                                        line_height: Some(
                                                            font_size * line_height_factor,
                                                        ),
                                                        ..Default::default()
                                                    },
                                                );
                                            } else {
                                                for token in seg_tokens {
                                                    let in_phrase = phrase_range.is_some_and(
                                                        |(p_lo, p_hi)| {
                                                            token
                                                                .ordinal
                                                                .is_some_and(|o| o >= p_lo && o <= p_hi)
                                                        },
                                                    );
                                                    let is_playback_token = token
                                                        .ordinal
                                                        .is_some()
                                                        && app.reader.playback_ordinal
                                                            == token.ordinal;
                                                    let find_state = match token.ordinal {
                                                        Some(ordinal)
                                                            if Some(ordinal)
                                                                == find_current_ordinal =>
                                                        {
                                                            FindState::Current
                                                        }
                                                        Some(ordinal)
                                                            if find_match_set.contains(&ordinal) =>
                                                        {
                                                            FindState::Match
                                                        }
                                                        _ => FindState::None,
                                                    };
                                                    let is_focused = token.ordinal.is_some()
                                                        && app.reader.nav_ordinal == token.ordinal;
                                                    let is_selected = selected_key
                                                        .as_deref()
                                                        .is_some_and(|sel| {
                                                            token.key.as_deref() == Some(sel)
                                                                || token.phrase_key.as_deref()
                                                                    == Some(sel)
                                                        });
                                                    let playback_hl = is_playback_token
                                                        && app.data.prefs.tts_word_highlight;
                                                    if !playback_hl {
                                                        if let Some(dc) = token_status_decor_color(
                                                            token,
                                                            hide_known_ignored,
                                                            highlight_new,
                                                            highlight_tokens,
                                                            &token_colors,
                                                        ) {
                                                            decor_spans.push((
                                                                token.plain_char_start,
                                                                token.plain_char_end,
                                                                dc,
                                                            ));
                                                        }
                                                    }
                                                    if (is_selected || is_focused)
                                                        && !playback_hl
                                                        && token.kind == TokenKind::Word
                                                    {
                                                        let sc = token_highlight_accent(
                                                            token,
                                                            hide_known_ignored,
                                                            highlight_new,
                                                            highlight_tokens,
                                                            &token_colors,
                                                            &theme_tokens,
                                                        );
                                                        sel_spans.push((
                                                            token.plain_char_start,
                                                            token.plain_char_end,
                                                            sc,
                                                        ));
                                                    }
                                                    let format = token_format(
                                                        token,
                                                        font_size,
                                                        reader_font_family.clone(),
                                                        token.bold,
                                                        token.italic,
                                                        default_color,
                                                        hide_known_ignored,
                                                        highlight_new,
                                                        highlight_tokens,
                                                        selected_key.as_deref(),
                                                        sel_bg,
                                                        in_phrase,
                                                        playback_hl,
                                                        is_focused,
                                                        find_state,
                                                        &theme_tokens,
                                                        &token_colors,
                                                        line_height_factor,
                                                    );
                                                    job.append(&token.display, 0.0, format);
                                                }
                                            }
                                            let galley = ui.ctx().fonts_mut(|f| f.layout_job(job));
                                            let mut decorations: Vec<TokenDecor> = Vec::new();
                                            let mut selected_rects: Vec<(egui::Rect, egui::Color32)> =
                                                Vec::new();
                                            if !decor_spans.is_empty() || !sel_spans.is_empty() {
                                                let mut ci = seg_start_char;
                                                let mut di = 0usize;
                                                let mut si = 0usize;
                                                for placed in &galley.rows {
                                                    let row_top = placed.pos.y;
                                                    let row_bottom = placed.pos.y + placed.size.y;
                                                    let mut cur: Option<(
                                                        usize,
                                                        f32,
                                                        f32,
                                                        f32,
                                                        f32,
                                                        egui::Color32,
                                                    )> = None;
                                                    let mut cur_sel: Option<(
                                                        usize,
                                                        f32,
                                                        f32,
                                                        egui::Color32,
                                                    )> = None;
                                                    for glyph in &placed.row.glyphs {
                                                        let gx0 = placed.pos.x + glyph.pos.x;
                                                        let gx1 = gx0 + glyph.advance_width;
                                                        let baseline_y =
                                                            placed.pos.y + glyph.pos.y;
                                                        let ascent = glyph.font_ascent;
                                                        while di < decor_spans.len()
                                                            && decor_spans[di].1 <= ci
                                                        {
                                                            di += 1;
                                                        }
                                                        if di < decor_spans.len()
                                                            && ci >= decor_spans[di].0
                                                            && ci < decor_spans[di].1
                                                        {
                                                            match &mut cur {
                                                                Some((
                                                                    idx,
                                                                    min_x,
                                                                    max_x,
                                                                    bl,
                                                                    asc,
                                                                    _,
                                                                )) if *idx == di => {
                                                                    *min_x = min_x.min(gx0);
                                                                    *max_x = max_x.max(gx1);
                                                                    *bl = bl.max(baseline_y);
                                                                    *asc = asc.max(ascent);
                                                                }
                                                                _ => {
                                                                    if let Some((
                                                                        _,
                                                                        min_x,
                                                                        max_x,
                                                                        bl,
                                                                        asc,
                                                                        col,
                                                                    )) = cur.take()
                                                                    {
                                                                        if max_x > min_x + 0.5 {
                                                                            decorations.push(
                                                                                TokenDecor {
                                                                                    x0: min_x,
                                                                                    x1: max_x,
                                                                                    baseline_y: bl,
                                                                                    ascent: asc,
                                                                                    row_top,
                                                                                    row_bottom,
                                                                                    color: col,
                                                                                },
                                                                            );
                                                                        }
                                                                    }
                                                                    cur = Some((
                                                                        di,
                                                                        gx0,
                                                                        gx1,
                                                                        baseline_y,
                                                                        ascent,
                                                                        decor_spans[di].2,
                                                                    ));
                                                                }
                                                            }
                                                        } else if let Some((
                                                            _,
                                                            min_x,
                                                            max_x,
                                                            bl,
                                                            asc,
                                                            col,
                                                        )) = cur.take()
                                                        {
                                                            if max_x > min_x + 0.5 {
                                                                decorations.push(TokenDecor {
                                                                    x0: min_x,
                                                                    x1: max_x,
                                                                    baseline_y: bl,
                                                                    ascent: asc,
                                                                    row_top,
                                                                    row_bottom,
                                                                    color: col,
                                                                });
                                                            }
                                                        }
                                                        while si < sel_spans.len()
                                                            && sel_spans[si].1 <= ci
                                                        {
                                                            si += 1;
                                                        }
                                                        if si < sel_spans.len()
                                                            && ci >= sel_spans[si].0
                                                            && ci < sel_spans[si].1
                                                        {
                                                            match &mut cur_sel {
                                                                Some((idx, min_x, max_x, _))
                                                                    if *idx == si =>
                                                                {
                                                                    *min_x = min_x.min(gx0);
                                                                    *max_x = max_x.max(gx1);
                                                                }
                                                                _ => {
                                                                    if let Some((
                                                                        _,
                                                                        min_x,
                                                                        max_x,
                                                                        col,
                                                                    )) = cur_sel.take()
                                                                    {
                                                                        if max_x > min_x + 0.5 {
                                                                            selected_rects.push((
                                                                                egui::Rect::from_min_max(
                                                                                    egui::pos2(min_x, row_top),
                                                                                    egui::pos2(max_x, row_bottom),
                                                                                ),
                                                                                col,
                                                                            ));
                                                                        }
                                                                    }
                                                                    cur_sel = Some((
                                                                        si,
                                                                        gx0,
                                                                        gx1,
                                                                        sel_spans[si].2,
                                                                    ));
                                                                }
                                                            }
                                                        } else if let Some((_, min_x, max_x, col)) =
                                                            cur_sel.take()
                                                        {
                                                            if max_x > min_x + 0.5 {
                                                                selected_rects.push((
                                                                    egui::Rect::from_min_max(
                                                                        egui::pos2(min_x, row_top),
                                                                        egui::pos2(max_x, row_bottom),
                                                                    ),
                                                                    col,
                                                                ));
                                                            }
                                                        }
                                                        ci += 1;
                                                    }
                                                    if let Some((_, min_x, max_x, bl, asc, col)) =
                                                        cur.take()
                                                    {
                                                        if max_x > min_x + 0.5 {
                                                            decorations.push(TokenDecor {
                                                                x0: min_x,
                                                                x1: max_x,
                                                                baseline_y: bl,
                                                                ascent: asc,
                                                                row_top,
                                                                row_bottom,
                                                                color: col,
                                                            });
                                                        }
                                                    }
                                                    if let Some((_, min_x, max_x, col)) =
                                                        cur_sel.take()
                                                    {
                                                        if max_x > min_x + 0.5 {
                                                            selected_rects.push((
                                                                egui::Rect::from_min_max(
                                                                    egui::pos2(min_x, row_top),
                                                                    egui::pos2(max_x, row_bottom),
                                                                ),
                                                                col,
                                                            ));
                                                        }
                                                    }
                                                    if placed.ends_with_newline {
                                                        ci += 1;
                                                    }
                                                }
                                            }
                                            record_visual_positions(
                                                &galley,
                                                seg_tokens,
                                                p_idx,
                                                &mut app.reader.visual_positions,
                                                seg_start_char,
                                            );
                                            let size = galley.size();
                                            (
                                                CachedParaSegment::Text {
                                                    lo: abs_lo,
                                                    hi: abs_hi,
                                                    seg_start_char,
                                                    galley,
                                                    size,
                                                    decorations,
                                                    selected_rects,
                                                },
                                                size.y,
                                            )
                                        };
                                        for (i, t) in visible_tokens.iter().enumerate() {
                                            if t.kind == TokenKind::Image {
                                                if i > seg_start {
                                                    let (seg, h) = build_text_seg(seg_start, i);
                                                    para_h += h;
                                                    segs.push(seg);
                                                }
                                                para_h += 180.0;
                                                segs.push(CachedParaSegment::Image {
                                                    token_idx: lo + i,
                                                    image_name: t.text.clone(),
                                                });
                                                seg_start = i + 1;
                                            }
                                        }
                                        if seg_start < visible_tokens.len() {
                                            let (seg, h) =
                                                build_text_seg(seg_start, visible_tokens.len());
                                            para_h += h;
                                            segs.push(seg);
                                        }
                                        if visible_tokens.is_empty() {
                                            let (seg, h) = build_text_seg(0, 0);
                                            para_h += h;
                                            segs.push(seg);
                                        }
                                        let prev_h = cache.heights[slot];
                                        if !cache.measured[slot] || (para_h - prev_h).abs() > 0.5 {
                                            cache.heights[slot] = para_h;
                                            cache.measured[slot] = true;
                                            first_changed_slot = Some(
                                                first_changed_slot
                                                    .map_or(slot, |cur| cur.min(slot)),
                                            );
                                        }
                                        cache.insert_lru(
                                            slot,
                                            CachedParaEntry {
                                                segments: segs,
                                                height: para_h,
                                            },
                                        );
                                    }
                                    if let Some(t0) = layout_t0 {
                                        crate::profiler::add_layout(t0.elapsed().as_micros() as u64);
                                    }
                                    if let Some(start) = first_changed_slot {
                                        cache.rebuild_offsets_from(start);
                                    }

                                    let anchor_dy = cache.y_offsets[anchor_slot] - old_anchor_y;
                                    let visual_top_spacer = if anchor_dy.abs() > 0.25
                                        && jump_scroll_y.is_none()
                                        && !crate::profiler::bench_scroll_active()
                                    {
                                        app.reader.scroll_compensation_dy += anchor_dy;
                                        ui.ctx().request_repaint();
                                        (cache.y_offsets[first_vis] - anchor_dy).max(0.0)
                                    } else {
                                        cache.y_offsets[first_vis]
                                    };
                                    let last_bottom =
                                        cache.y_offsets[last_vis] + cache.heights[last_vis] + cache.para_gap;
                                    let bottom_spacer = (cache.total_height - last_bottom).max(0.0);
                                    let first_visible_para = Some(cache.slots[top_vis_slot].0);

                                    let mut slot_height_updates: Vec<(usize, f32)> = Vec::new();
                                    ui.horizontal(|ui| {
                                        if side_pad > 0.0 {
                                            ui.add_space(side_pad);
                                        }
                                        ui.vertical(|ui| {
                                            ui.set_width(content_col_w);
                                            ui.spacing_mut().item_spacing.y = 0.0;
                                            if visual_top_spacer > 0.0 {
                                                ui.add_space(visual_top_spacer);
                                            }
                                            for slot in first_vis..=last_vis {
                                                let (p_idx, _, _) = cache.slots[slot];
                                                let Some((_, entry)) = cache.lru.get(&slot) else {
                                                    continue;
                                                };
                                                let paragraph = paragraphs[p_idx];
                                                let tokens = &tokenized[p_idx];
                                                let para_start_y = ui.cursor().min.y;
                                                let para_left_x = ui.cursor().min.x;
                                                let is_active_video_para =
                                                    active_video_para == Some(p_idx);
                                                let cue_for_para = non_empty_cue_paras
                                                    .binary_search(&p_idx)
                                                    .ok()
                                                    .and_then(|ci| video_cues_snapshot.get(ci))
                                                    .copied();
                                                let mut rendered_slot_h = 0.0_f32;
                                                for segment in &entry.segments {
                                                    match segment {
                                                        CachedParaSegment::Image {
                                                            token_idx,
                                                            image_name,
                                                        } => {
                                                            let texture = book_image_texture(
                                                                ui,
                                                                &data_dir,
                                                                app.store.records_dir(),
                                                                &text_id,
                                                                image_name,
                                                            );
                                                            match texture {
                                                                Some(texture) => {
                                                                    let size = texture
                                                                        .resolution_vec2();
                                                                    let avail_w = content_col_w;
                                                                    let scale = (if avail_w > 0.0
                                                                        && size.x > 0.0
                                                                    {
                                                                        avail_w / size.x
                                                                    } else {
                                                                        1.0
                                                                    })
                                                                    .min(if size.y > 0.0 {
                                                                        480.0 / size.y
                                                                    } else {
                                                                        1.0
                                                                    })
                                                                    .min(1.0);
                                                                    let display_size = egui::vec2(
                                                                        size.x * scale,
                                                                        size.y * scale,
                                                                    );
                                                                    ui.vertical_centered(|ui| {
                                                                        ui.add(
                                                                            egui::Image::new(
                                                                                egui::load::SizedTexture::new(
                                                                                    texture.id(),
                                                                                    size,
                                                                                ),
                                                                            )
                                                                            .fit_to_exact_size(
                                                                                display_size,
                                                                            ),
                                                                        );
                                                                    });
                                                                    ui.add_space(6.0);
                                                                    rendered_slot_h += display_size.y + 6.0;
                                                                }
                                                                None => {
                                                                    let image_token =
                                                                        &tokens[*token_idx];
                                                                    let mut job = LayoutJob {
                                                                        justify: justify_text,
                                                                        ..Default::default()
                                                                    };
                                                                    job.append(
                                                                        &image_token.display,
                                                                        0.0,
                                                                        token_format(
                                                                            image_token,
                                                                            font_size,
                                                                            reader_font_family
                                                                                .clone(),
                                                                            image_token.bold,
                                                                            image_token.italic,
                                                                            default_color,
                                                                            hide_known_ignored,
                                                                            highlight_new,
                                                                            highlight_tokens,
                                                                            selected_key.as_deref(),
                                                                            sel_bg,
                                                                            false,
                                                                            false,
                                                                            false,
                                                                            FindState::None,
                                                                            &theme_tokens,
                                                                            &token_colors,
                                                                            line_height_factor,
                                                                        ),
                                                                    );
                                                                    let label =
                                                                        egui::Label::new(job)
                                                                            .selectable(false)
                                                                            .sense(
                                                                                egui::Sense::click(
                                                                                ),
                                                                            )
                                                                            .wrap();
                                                                    let (
                                                                        galley_pos,
                                                                        galley,
                                                                        response,
                                                                    ) = label.layout_in_ui(ui);
                                                                    rendered_slot_h += response.rect.height();
                                                                    if ui.is_rect_visible(
                                                                        response.rect,
                                                                    ) {
                                                                        ui.painter().add(
                                                                            egui::epaint::TextShape::new(
                                                                                galley_pos,
                                                                                galley.clone(),
                                                                                fallback_color,
                                                                            ),
                                                                        );
                                                                    }
                                                                }
                                                            }
                                                        }
                                                        CachedParaSegment::Text {
                                                            lo,
                                                            hi,
                                                            seg_start_char,
                                                            galley,
                                                            size,
                                                            decorations,
                                                            selected_rects,
                                                        } => {
                                                            let _prof_paint_t0 =
                                                                if crate::profiler::enabled() {
                                                                    Some(Instant::now())
                                                                } else {
                                                                    None
                                                                };
                                                            let (rect, response) = ui
                                                                .allocate_exact_size(
                                                                    *size,
                                                                    egui::Sense::click(),
                                                                );
                                                            rendered_slot_h += size.y;
                                                            let galley_pos = rect.min;
                                                            let seg_tokens = &tokens[*lo..*hi];
                                                            if desktop_drag_sel && !reader_modal_open {
                                                                if primary_pressed {
                                                                    if let Some(p) = ptr_pos.filter(|p| rect.contains(*p)) {
                                                                        let cur = galley.cursor_from_pos(p - galley_pos);
                                                                        let cpos = TextCursorPos {
                                                                            para_idx: p_idx,
                                                                            char_idx: usize::from(cur.index) + *seg_start_char,
                                                                        };
                                                                        app.reader.text_sel_press_pos = Some(p);
                                                                        app.reader.text_sel_press_cursor = Some(cpos);
                                                                        app.reader.text_sel_dragging = false;
                                                                    }
                                                                }
                                                                if primary_down {
                                                                    if let (Some(press_p), Some(press_cur), Some(p)) = (
                                                                        app.reader.text_sel_press_pos,
                                                                        app.reader.text_sel_press_cursor,
                                                                        ptr_pos,
                                                                    ) {
                                                                        if !app.reader.text_sel_dragging
                                                                            && p.distance(press_p) >= 5.0
                                                                        {
                                                                            app.reader.text_sel_dragging = true;
                                                                            app.reader.text_sel_anchor = Some(press_cur);
                                                                            app.reader.text_sel_head = Some(press_cur);
                                                                        }
                                                                        if app.reader.text_sel_dragging {
                                                                            let dy = if p.y < rect.min.y {
                                                                                rect.min.y - p.y
                                                                            } else if p.y > rect.max.y {
                                                                                p.y - rect.max.y
                                                                            } else {
                                                                                0.0
                                                                            };
                                                                            if drag_best_hit
                                                                                .is_none_or(|(best_dy, _)| dy < best_dy)
                                                                            {
                                                                                let clamped = egui::pos2(
                                                                                    p.x.clamp(rect.min.x, rect.max.x),
                                                                                    p.y.clamp(rect.min.y, rect.max.y),
                                                                                );
                                                                                let cur = galley.cursor_from_pos(clamped - galley_pos);
                                                                                drag_best_hit = Some((
                                                                                    dy,
                                                                                    TextCursorPos {
                                                                                        para_idx: p_idx,
                                                                                        char_idx: usize::from(cur.index)
                                                                                            + *seg_start_char,
                                                                                    },
                                                                                ));
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                            if !app.reader.long_press_fired
                                                                && !reader_modal_open
                                                                && !ui.ctx().egui_wants_keyboard_input()
                                                            {
                                                                if let Some(lp_pos) = app
                                                                    .gestures
                                                                    .long_press_pos(rect, 0.40, 12.0)
                                                                    .filter(|pos| {
                                                                        ui.clip_rect().contains(*pos)
                                                                            && app
                                                                                .reader
                                                                                .pocket_sheet_rect
                                                                                .is_none_or(|sr| {
                                                                                    !sr.contains(*pos)
                                                                                })
                                                                    })
                                                                {
                                                                    let lcursor = galley
                                                                        .cursor_from_pos(
                                                                            lp_pos - galley_pos,
                                                                        );
                                                                    let lplain: usize =
                                                                        usize::from(lcursor.index)
                                                                            + *seg_start_char;
                                                                    if let Some(ltok) = seg_tokens
                                                                        .iter()
                                                                        .find(|t| {
                                                                            t.kind == TokenKind::Word
                                                                                && t.plain_char_start
                                                                                    <= lplain
                                                                                && lplain
                                                                                    < t.plain_char_end
                                                                        })
                                                                    {
                                                                        if let Some(ord) =
                                                                            ltok.ordinal
                                                                        {
                                                                            long_press_ord =
                                                                                Some(ord);
                                                                            app.reader
                                                                                .long_press_fired =
                                                                                true;
                                                                            app.gestures
                                                                                .suppress_clicks(
                                                                                    0.5,
                                                                                );
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                            if ui.is_rect_visible(rect) {
                                                                let mut hover_rects: Vec<egui::Rect> = Vec::new();
                                                                let mut hover_color = theme_tokens.accent;
                                                                if response.hovered() && !app.reader.text_sel_dragging {
                                                                    if let Some(hpos) = response.hover_pos() {
                                                                        let hcursor = galley.cursor_from_pos(hpos - galley_pos);
                                                                        let hplain: usize = usize::from(hcursor.index) + *seg_start_char;
                                                                        let htok = seg_tokens.iter().find(|t| {
                                                                            t.kind == TokenKind::Word
                                                                                && t.plain_char_start <= hplain
                                                                                && hplain < t.plain_char_end
                                                                        }).or_else(|| {
                                                                            seg_tokens.iter().find(|t| {
                                                                                t.kind == TokenKind::Word
                                                                                    && hplain > 0
                                                                                    && t.plain_char_end == hplain
                                                                            })
                                                                        });
                                                                        if let Some(tok) = htok {
                                                                            let mut ci = *seg_start_char;
                                                                            let mut hits: Vec<egui::Rect> = Vec::new();
                                                                            for placed in &galley.rows {
                                                                                let mut row_min_x = f32::INFINITY;
                                                                                let mut row_max_x = f32::NEG_INFINITY;
                                                                                let mut row_min_y = f32::INFINITY;
                                                                                let mut row_max_y = f32::NEG_INFINITY;
                                                                                for glyph in &placed.row.glyphs {
                                                                                    if ci >= tok.plain_char_start && ci < tok.plain_char_end {
                                                                                        let gx0 = galley_pos.x + placed.pos.x + glyph.pos.x;
                                                                                        let gx1 = gx0 + glyph.advance_width;
                                                                                        let gy0 = galley_pos.y + placed.pos.y;
                                                                                        let gy1 = gy0 + placed.size.y;
                                                                                        row_min_x = row_min_x.min(gx0);
                                                                                        row_max_x = row_max_x.max(gx1);
                                                                                        row_min_y = row_min_y.min(gy0);
                                                                                        row_max_y = row_max_y.max(gy1);
                                                                                    }
                                                                                    ci += 1;
                                                                                }
                                                                                if placed.ends_with_newline {
                                                                                    ci += 1;
                                                                                }
                                                                                if row_min_x.is_finite() {
                                                                                    hits.push(egui::Rect::from_min_max(
                                                                                        egui::pos2(row_min_x, row_min_y),
                                                                                        egui::pos2(row_max_x, row_max_y),
                                                                                    ));
                                                                                }
                                                                                if ci >= tok.plain_char_end {
                                                                                    break;
                                                                                }
                                                                            }
                                                                            if hits.iter().any(|r| r.expand2(egui::vec2(3.0, 2.0)).contains(hpos)) {
                                                                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                                                                hover_rects = hits;
                                                                                hover_color = token_highlight_accent(
                                                                                    tok,
                                                                                    hide_known_ignored,
                                                                                    highlight_new,
                                                                                    highlight_tokens,
                                                                                    &token_colors,
                                                                                    &theme_tokens,
                                                                                );
                                                                                if let Some(ord) = tok.ordinal {
                                                                                    if let Some((_, tip)) = bookmark_ordinals.get(&ord) {
                                                                                        egui::Tooltip::always_open(
                                                                                            ui.ctx().clone(),
                                                                                            ui.layer_id(),
                                                                                            egui::Id::unique("reader-bm-tooltip"),
                                                                                            egui::PopupAnchor::Pointer,
                                                                                        )
                                                                                        .show(|ui| {
                                                                                            ui.label(tip);
                                                                                        });
                                                                                    }
                                                                                }
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                                if matches!(
                                                                    underline_style.as_str(),
                                                                    "boat" | "pill" | "highlight"
                                                                ) {
                                                                    let painter = ui.painter();
                                                                    for d in decorations {
                                                                        paint_underline_decoration(
                                                                            painter,
                                                                            &underline_style,
                                                                            galley_pos.x + d.x0,
                                                                            galley_pos.x + d.x1,
                                                                            galley_pos.y
                                                                                + d.baseline_y,
                                                                            d.ascent,
                                                                            galley_pos.y
                                                                                + d.row_top,
                                                                            galley_pos.y
                                                                                + d.row_bottom,
                                                                            font_size,
                                                                            underline_offset,
                                                                            d.color,
                                                                            true,
                                                                        );
                                                                    }
                                                                }
                                                                for (sr, col) in selected_rects {
                                                                    let r = sr.translate(galley_pos.to_vec2());
                                                                    ui.painter().rect_filled(
                                                                        r.expand2(egui::vec2(2.0, 1.0)),
                                                                        egui::CornerRadius::same(4),
                                                                        col.gamma_multiply(0.18),
                                                                    );
                                                                }
                                                                for hr in &hover_rects {
                                                                    ui.painter().rect_filled(
                                                                        hr.expand2(egui::vec2(2.0, 1.0)),
                                                                        egui::CornerRadius::same(4),
                                                                        hover_color.gamma_multiply(0.14),
                                                                    );
                                                                }
                                                                if let Some((sel_lo, sel_hi)) = active_drag_sel {
                                                                    if p_idx >= sel_lo.para_idx && p_idx <= sel_hi.para_idx {
                                                                        let lo_c = if p_idx == sel_lo.para_idx {
                                                                            sel_lo.char_idx
                                                                        } else {
                                                                            0
                                                                        };
                                                                        let hi_c = if p_idx == sel_hi.para_idx {
                                                                            sel_hi.char_idx
                                                                        } else {
                                                                            usize::MAX
                                                                        };
                                                                        let mut ci = *seg_start_char;
                                                                        let clip = ui.clip_rect();
                                                                        for placed in &galley.rows {
                                                                            let mut r_x0 = f32::INFINITY;
                                                                            let mut r_x1 = f32::NEG_INFINITY;
                                                                            let r_y0 = galley_pos.y + placed.pos.y;
                                                                            let r_y1 = r_y0 + placed.size.y;
                                                                            for glyph in &placed.row.glyphs {
                                                                                if ci >= lo_c && ci < hi_c {
                                                                                    let gx0 = galley_pos.x
                                                                                        + placed.pos.x
                                                                                        + glyph.pos.x;
                                                                                    r_x0 = r_x0.min(gx0);
                                                                                    r_x1 = r_x1.max(gx0 + glyph.advance_width);
                                                                                }
                                                                                ci += 1;
                                                                            }
                                                                            if placed.ends_with_newline {
                                                                                ci += 1;
                                                                            }
                                                                            if r_x0.is_finite() && r_x1 > r_x0 {
                                                                                let sel_r = egui::Rect::from_min_max(
                                                                                    egui::pos2(r_x0, r_y0),
                                                                                    egui::pos2(r_x1, r_y1),
                                                                                );
                                                                                ui.painter().rect_filled(
                                                                                    sel_r,
                                                                                    egui::CornerRadius::same(2),
                                                                                    theme_tokens.accent.gamma_multiply(0.30),
                                                                                );
                                                                                if clip.intersects(sel_r) {
                                                                                    drag_sel_pill_pos = Some(egui::pos2(r_x1, r_y1));
                                                                                }
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                                ui.painter().add(
                                                                    egui::epaint::TextShape::new(
                                                                        galley_pos,
                                                                        galley.clone(),
                                                                        fallback_color,
                                                                    ),
                                                                );
                                                                if !matches!(
                                                                    underline_style.as_str(),
                                                                    "boat" | "pill" | "highlight"
                                                                ) {
                                                                    let painter = ui.painter();
                                                                    for d in decorations {
                                                                        paint_underline_decoration(
                                                                            painter,
                                                                            &underline_style,
                                                                            galley_pos.x + d.x0,
                                                                            galley_pos.x + d.x1,
                                                                            galley_pos.y
                                                                                + d.baseline_y,
                                                                            d.ascent,
                                                                            galley_pos.y
                                                                                + d.row_top,
                                                                            galley_pos.y
                                                                                + d.row_bottom,
                                                                            font_size,
                                                                            underline_offset,
                                                                            d.color,
                                                                            false,
                                                                        );
                                                                    }
                                                                }
                                                                for (sr, col) in selected_rects {
                                                                    let r = sr.translate(galley_pos.to_vec2());
                                                                    ui.painter().rect_stroke(
                                                                        r.expand2(egui::vec2(2.0, 1.0)),
                                                                        egui::CornerRadius::same(4),
                                                                        egui::Stroke::new(2.0, *col),
                                                                        egui::StrokeKind::Outside,
                                                                    );
                                                                }
                                                                for hr in &hover_rects {
                                                                    ui.painter().rect_stroke(
                                                                        hr.expand2(egui::vec2(2.0, 1.0)),
                                                                        egui::CornerRadius::same(4),
                                                                        egui::Stroke::new(1.5, hover_color.gamma_multiply(0.85)),
                                                                        egui::StrokeKind::Outside,
                                                                    );
                                                                }
                                                                if !bookmark_ordinals.is_empty() {
                                                                    let seg_bookmarks: Vec<
                                                                        &TokenInfo,
                                                                    > = seg_tokens
                                                                        .iter()
                                                                        .filter(|t| {
                                                                            t.ordinal.is_some_and(
                                                                                |o| {
                                                                                    bookmark_ordinals
                                                                                        .contains_key(
                                                                                            &o,
                                                                                        )
                                                                                },
                                                                            )
                                                                        })
                                                                        .collect();
                                                                    if !seg_bookmarks.is_empty() {
                                                                        let mut glyph_runs: std::collections::HashMap<
                                                                            usize,
                                                                            (f32, f32, f32, f32),
                                                                        > = std::collections::HashMap::new();
                                                                        let mut ci =
                                                                            *seg_start_char;
                                                                        for placed in &galley.rows {
                                                                            for glyph in &placed
                                                                                .row
                                                                                .glyphs
                                                                            {
                                                                                let gx = galley_pos
                                                                                    .x
                                                                                    + placed.pos.x
                                                                                    + glyph.pos.x;
                                                                                glyph_runs
                                                                                    .entry(ci)
                                                                                    .or_insert((
                                                                                        gx,
                                                                                        gx + glyph
                                                                                            .advance_width,
                                                                                        galley_pos
                                                                                            .y
                                                                                            + placed
                                                                                                .pos
                                                                                                .y
                                                                                            + glyph
                                                                                                .pos
                                                                                                .y,
                                                                                        glyph
                                                                                            .font_ascent,
                                                                                    ));
                                                                                ci += 1;
                                                                            }
                                                                            if placed
                                                                                .ends_with_newline
                                                                            {
                                                                                ci += 1;
                                                                            }
                                                                        }
                                                                        for tok in &seg_bookmarks {
                                                                            let (color, _) =
                                                                                &bookmark_ordinals[&tok
                                                                                    .ordinal
                                                                                    .unwrap()];
                                                                            let color = *color;
                                                                            let Some(&(
                                                                                _gx0,
                                                                                _gx1,
                                                                                baseline,
                                                                                ascent,
                                                                            )) = glyph_runs.get(
                                                                                &tok.plain_char_start,
                                                                            ) else {
                                                                                continue;
                                                                            };
                                                                            let x_end = glyph_runs
                                                                                .get(
                                                                                    &tok.plain_char_end
                                                                                        .saturating_sub(
                                                                                            1,
                                                                                        ),
                                                                                )
                                                                                .map(|g| g.1)
                                                                                .unwrap_or(_gx1);
                                                                            let token_top =
                                                                                baseline - ascent;
                                                                            paint_bookmark_ribbon(
                                                                                ui.painter(),
                                                                                x_end,
                                                                                token_top,
                                                                                font_size,
                                                                                color,
                                                                            );
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                                            if let Some((pulse_off, pulse_started)) = app.reader.arrival_pulse {
                                                                                let elapsed = pulse_started.elapsed().as_secs_f32();
                                                                                if elapsed < 1.4 {
                                                                                    let p_start = paragraph_char_offsets.get(p_idx).copied().unwrap_or(0);
                                                                                    let p_end = paragraph_char_offsets.get(p_idx + 1).copied().unwrap_or(usize::MAX);
                                                                                    if pulse_off >= p_start && pulse_off < p_end {
                                                                                        let fade = (1.0 - elapsed / 1.4).powf(1.5);
                                                                                        let pulse_rect = egui::Rect::from_min_size(
                                                                                            galley_pos - egui::vec2(6.0, 2.0),
                                                                                            galley.size() + egui::vec2(12.0, 4.0),
                                                                                        );
                                                                                        ui.painter().rect_filled(
                                                                                            pulse_rect,
                                                                                            egui::CornerRadius::same(6),
                                                                                            theme_tokens.accent.gamma_multiply(0.24 * fade),
                                                                                        );
                                                                                    }
                                                                                }
                                                                            }
                                                                            if let Some(t0) = _prof_paint_t0 {
                                                                crate::profiler::add_paint(
                                                                    t0.elapsed().as_micros() as u64,
                                                                );
                                                            }

                                                            if !compact_reader && active_drag_sel.is_some() {
                                                                response.context_menu(|ui| {
                                                                    if ui.button(&copy_menu_label).clicked() {
                                                                        copy_drag_sel_requested = true;
                                                                        ui.close();
                                                                    }
                                                                });
                                                            }
                                                            if response.clicked()
                                                                && !app.gestures.clicks_suppressed()
                                                                && !app.reader.text_sel_dragging
                                                                && !app.reader.text_sel_just_finished
                                                            {
                                                                clear_drag_sel_requested = true;
                                                                if let Some(pos) =
                                                                    response.interact_pointer_pos()
                                                                {
                                                                    let cursor = galley
                                                                        .cursor_from_pos(
                                                                            pos - galley_pos,
                                                                        );
                                                                    let char_idx: usize =
                                                                        cursor.index.into();
                                                                    let plain_idx =
                                                                        char_idx + *seg_start_char;
                                                                    let found_token = seg_tokens
                                                                        .iter()
                                                                        .find(|t| {
                                                                            t.kind
                                                                                == TokenKind::Word
                                                                                && t.plain_char_start
                                                                                    <= plain_idx
                                                                                && plain_idx
                                                                                    < t.plain_char_end
                                                                        })
                                                                        .or_else(|| {
                                                                            seg_tokens.iter().find(
                                                                                |t| {
                                                                                    t.kind
                                                                                        == TokenKind::Word
                                                                                        && plain_idx
                                                                                            > 0
                                                                                        && t.plain_char_end
                                                                                            == plain_idx
                                                                                },
                                                                            )
                                                                        });
                                                                    if let Some(token) = found_token
                                                                    {
                                                                        let phrase_mod = ui.input(|i| {
                                                                            i.modifiers.shift
                                                                                || i.modifiers.ctrl
                                                                                || i.modifiers.mac_cmd
                                                                        });
                                                                        let token_pos = tokens
                                                                            .iter()
                                                                            .position(|t| {
                                                                                std::ptr::eq(
                                                                                    t, token,
                                                                                )
                                                                            })
                                                                            .unwrap_or(0);
                                                                        let word_in_para = tokens
                                                                            [..=token_pos]
                                                                            .iter()
                                                                            .filter(|t| {
                                                                                t.kind
                                                                                    == TokenKind::Word
                                                                            })
                                                                            .count()
                                                                            .saturating_sub(1);
                                                                        let ordinal =
                                                                            paragraph_word_offsets
                                                                                [p_idx]
                                                                                + word_in_para;
                                                                        let clicked_word =
                                                                            ClickedWord {
                                                                                token: token
                                                                                    .text
                                                                                    .clone(),
                                                                                paragraph:
                                                                                    (*paragraph)
                                                                                        .to_string(),
                                                                                byte_start: token
                                                                                    .byte_start,
                                                                                byte_end: token
                                                                                    .byte_end,
                                                                                paragraph_char_offset:
                                                                                    paragraph_char_offsets
                                                                                        [p_idx],
                                                                                ordinal: Some(
                                                                                    ordinal,
                                                                                ),
                                                                                phrase_key: token
                                                                                    .phrase_key
                                                                                    .clone(),
                                                                            };
                                                                        #[cfg(not(
                                                                            target_os = "android"
                                                                        ))]
                                                                        if response.double_clicked()
                                                                            && is_pdf_source
                                                                        {
                                                                            dblclicked = Some(
                                                                                clicked_word,
                                                                            );
                                                                        } else {
                                                                            clicked = Some((
                                                                                clicked_word,
                                                                                phrase_mod,
                                                                            ));
                                                                        }
                                                                        #[cfg(
                                                                            target_os = "android"
                                                                        )]
                                                                        {
                                                                            clicked = Some((
                                                                                clicked_word,
                                                                                phrase_mod,
                                                                            ));
                                                                        }
                                                                    } else {
                                                                        // Clicked empty whitespace inside paragraph: clear selection.
                                                                        app.selected_word_key = None;
                                                                        app.reader.nav_ordinal = None;
                                                                        app.reader.phrase_anchor = None;
                app.reader.transient_range = None;
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                                let para_end_y = ui.cursor().min.y;
                                                if is_active_video_para && para_end_y > para_start_y {
                                                    let hl_rect = egui::Rect::from_min_max(
                                                        egui::pos2(para_left_x - 8.0, para_start_y - 2.0),
                                                        egui::pos2(para_left_x + content_col_w + 8.0, para_end_y + 2.0),
                                                    );
                                                    ui.painter().rect_filled(
                                                        hl_rect,
                                                        egui::CornerRadius::same(6),
                                                        theme_tokens.accent.gamma_multiply(0.08),
                                                    );
                                                    ui.painter().rect_filled(
                                                        egui::Rect::from_min_max(
                                                            egui::pos2(para_left_x - 8.0, para_start_y),
                                                            egui::pos2(para_left_x - 5.0, para_end_y),
                                                        ),
                                                        egui::CornerRadius::same(2),
                                                        theme_tokens.accent,
                                                    );
                                                }
                                                if let Some(cue) = cue_for_para {
                                                    let ts_label = format_video_time(
                                                        cue.start_ms as f64 / 1000.0,
                                                    );
                                                    let pill_w = if ts_label.len() > 5 {
                                                        50.0
                                                    } else {
                                                        40.0
                                                    };
                                                    if para_end_y > para_start_y
                                                        && side_pad >= pill_w + 10.0
                                                    {
                                                        let pill_rect = egui::Rect::from_min_size(
                                                            egui::pos2(
                                                                para_left_x - pill_w - 10.0,
                                                                para_start_y + 1.0,
                                                            ),
                                                            egui::vec2(pill_w, 18.0),
                                                        );
                                                        let tip = jump_to_cue_tpl
                                                            .replace("{time}", &ts_label);
                                                        let pill_resp = ui
                                                            .interact(
                                                                pill_rect,
                                                                ui.make_persistent_id((
                                                                    "yt-cue-pill",
                                                                    &text_id,
                                                                    p_idx,
                                                                )),
                                                                egui::Sense::click(),
                                                            )
                                                            .on_hover_cursor(
                                                                egui::CursorIcon::PointingHand,
                                                            )
                                                            .on_hover_text(tip);
                                                        let active_or_hov = is_active_video_para
                                                            || pill_resp.hovered();
                                                        ui.painter().rect(
                                                            pill_rect,
                                                            egui::CornerRadius::same(5),
                                                            if active_or_hov {
                                                                theme_tokens
                                                                    .accent
                                                                    .gamma_multiply(0.22)
                                                            } else {
                                                                theme_tokens.panel_strong
                                                            },
                                                            egui::Stroke::new(
                                                                1.0,
                                                                if active_or_hov {
                                                                    theme_tokens
                                                                        .accent
                                                                        .gamma_multiply(0.7)
                                                                } else {
                                                                    theme_tokens.line
                                                                },
                                                            ),
                                                            egui::StrokeKind::Inside,
                                                        );
                                                        ui.painter().text(
                                                            pill_rect.center(),
                                                            egui::Align2::CENTER_CENTER,
                                                            ts_label,
                                                            egui::FontId::proportional(10.0),
                                                            if active_or_hov {
                                                                theme_tokens.accent
                                                            } else {
                                                                theme_tokens.muted
                                                            },
                                                        );
                                                        if pill_resp.clicked() {
                                                            video_seek_req = Some(
                                                                cue.start_ms as f64 / 1000.0,
                                                            );
                                                        }
                                                    }
                                                }
                                                ui.add_space(cache.para_gap);
                                                if entry
                                                    .segments
                                                    .iter()
                                                    .any(|s| matches!(s, CachedParaSegment::Image { .. }))
                                                    && (rendered_slot_h - cache.heights[slot]).abs()
                                                        > 1.0
                                                {
                                                    slot_height_updates.push((slot, rendered_slot_h));
                                                }
                                            }
                                            if bottom_spacer > 0.0 {
                                                ui.add_space(bottom_spacer);
                                            }
                                            if is_pdf_source && pdf_page_total > 1 {
                                                scroll_goto_pdf = show_pdf_pagination_footer(
                                                    ui,
                                                    current_pdf_page,
                                                    pdf_page_total,
                                                    &theme_tokens,
                                                    &page_prev_tip,
                                                    &page_next_tip,
                                                    &mut scroll_page_focus_pending,
                                                );
                                            } else if !continuous_mode && total_pages > 1 {
                                                scroll_goto_word = show_pdf_pagination_footer(
                                                    ui,
                                                    current_page as u32,
                                                    total_pages as u32,
                                                    &theme_tokens,
                                                    &page_prev_tip,
                                                    &page_next_tip,
                                                    &mut scroll_page_focus_pending,
                                                )
                                                .map(|p| p as usize);
                                            }
                                            if compact_reader {
                                                if let Some(sr) = app.reader.pocket_sheet_rect {
                                                    ui.add_space(sr.height() + 16.0);
                                                }
                                            }
                                        });
                                    });
                                    if let Some((first_slot, _)) = slot_height_updates.first().copied() {
                                        for (slot, h) in slot_height_updates {
                                            cache.heights[slot] = h;
                                        }
                                        cache.rebuild_offsets_from(first_slot);
                                    }
                                    if app.reader.scroll_restored_for.as_deref()
                                        != Some(text_id.as_str())
                                    {
                                        app.reader.scroll_restored_for = Some(text_id.clone());
                                        app.reader.scroll_restore_lock_frames = 2;
                                    }
                                    if app.reader.scroll_restore_lock_frames > 0 {
                                        app.reader.scroll_restore_lock_frames -= 1;
                                    } else if app.reader.scroll_restored_for.as_deref()
                                        == Some(text_id.as_str())
                                        && nav_scroll_para.is_none()
                                        && !crate::profiler::bench_scroll_active()
                                    {
                                        if let Some(p_idx) = first_visible_para {
                                            let prev_same_text = app
                                                .reader
                                                .last_scrolled_para
                                                .as_ref()
                                                .is_some_and(|(id, _)| id == &text_id);
                                            let para_changed = app
                                                .reader
                                                .last_scrolled_para
                                                .as_ref()
                                                != Some(&(text_id.clone(), p_idx));
                                            let sub_changed_mem = (top_vis_sub_frac
                                                - app.reader.last_scrolled_sub_frac)
                                                .abs()
                                                >= 0.005;
                                            let saved_frac = app
                                                .ui_state
                                                .reader_scrolls
                                                .get(&text_id)
                                                .filter(|a| a.para_idx == p_idx)
                                                .map(|a| a.sub_para_fraction)
                                                .unwrap_or(-1.0);
                                            let sub_changed_save =
                                                (top_vis_sub_frac - saved_frac).abs() >= 0.05;
                                            if para_changed || sub_changed_mem {
                                                if prev_same_text
                                                    && (para_changed || sub_changed_save)
                                                {
                                                    let pos = paragraph_char_offsets[p_idx];
                                                    app.reader.position_chars = pos;
                                                    app.data.update_text_position(&text_id, pos);
                                                    app.ui_state.reader_scrolls.insert(
                                                        text_id.clone(),
                                                        crate::store::ReaderScrollAnchor {
                                                            char_offset: pos,
                                                            word_ordinal: app.reader.nav_ordinal,
                                                            para_idx: p_idx,
                                                            sub_para_fraction: top_vis_sub_frac,
                                                            page: app.reader.page,
                                                        },
                                                    );
                                                    app.reader.scroll_save_due = Some(
                                                        Instant::now()
                                                            + std::time::Duration::from_millis(
                                                                1200,
                                                            ),
                                                    );
                                                }
                                                app.reader.last_scrolled_para =
                                                    Some((text_id.clone(), p_idx));
                                                app.reader.last_scrolled_sub_frac =
                                                    top_vis_sub_frac;
                                            }
                                        }
                                    }
                                });
                                ui.ctx().data_mut(|d| {
                                    d.insert_temp(
                                        egui::Id::unique("reader-scroll-y"),
                                        text_scroll_out.state.clamped_offset().y,
                                    );
                                });
                                text_scroll_inner_rect = Some(text_scroll_out.inner_rect);
                                if desktop_drag_sel {
                                    if app.reader.text_sel_dragging {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
                                        if let Some((_, hit_cur)) = drag_best_hit {
                                            app.reader.text_sel_head = Some(hit_cur);
                                        }
                                        if let Some(p) = ptr_pos {
                                            if p.y < scroll_top_screen_y + 28.0 {
                                                app.reader.pending_scroll_delta -= 12.0;
                                                ui.ctx().request_repaint();
                                            } else if p.y > scroll_top_screen_y + max_scroll_h - 28.0 {
                                                app.reader.pending_scroll_delta += 12.0;
                                                ui.ctx().request_repaint();
                                            }
                                        }
                                    }
                                    if primary_released || !primary_down {
                                        if app.reader.text_sel_dragging {
                                            app.reader.text_sel_dragging = false;
                                            app.reader.text_sel_just_finished = true;
                                            if app.reader.text_sel_anchor == app.reader.text_sel_head {
                                                clear_text_selection(&mut app.reader);
                                            }
                                        }
                                        app.reader.text_sel_press_pos = None;
                                        app.reader.text_sel_press_cursor = None;
                                    }
                                    let active_after = normalized_text_selection(&app.reader);
                                    if !app.reader.text_sel_dragging {
                                        if let (Some(_), Some(anchor_pt)) =
                                            (active_after, drag_sel_pill_pos)
                                        {
                                            let inner = text_scroll_out.inner_rect;
                                            let pill_h = 30.0_f32;
                                            let px = (anchor_pt.x - 42.0).clamp(
                                                inner.min.x + 8.0,
                                                (inner.max.x - 140.0).max(inner.min.x + 8.0),
                                            );
                                            let py = if anchor_pt.y + 6.0 + pill_h <= inner.max.y {
                                                anchor_pt.y + 6.0
                                            } else {
                                                (anchor_pt.y - pill_h - 24.0).max(inner.min.y + 6.0)
                                            };
                                            let pill_area = egui::Area::new(egui::Id::unique(
                                                "reader-drag-copy-pill",
                                            ))
                                            .order(egui::Order::Foreground)
                                            .fixed_pos(egui::pos2(px, py))
                                            .movable(false)
                                            .show(ui.ctx(), |ui| {
                                                let frame = crate::app::card_frame(
                                                    &theme_tokens,
                                                    8,
                                                    egui::Margin::symmetric(6, 3),
                                                )
                                                .fill(if theme_tokens.glass {
                                                    theme_tokens.panel_strong
                                                } else {
                                                    theme_tokens.panel
                                                });
                                                let mut do_copy = false;
                                                let mut do_clear = false;
                                                frame.show(ui, |ui| {
                                                    ui.horizontal(|ui| {
                                                        ui.spacing_mut().item_spacing.x = 4.0;
                                                        let lbl_g = ui.painter().layout_no_wrap(
                                                            copy_sel_label.clone(),
                                                            egui::FontId::proportional(12.0),
                                                            theme_tokens.accent_ink,
                                                        );
                                                        let copy_w = lbl_g.size().x + 30.0;
                                                        let copy_btn = ui
                                                            .add(
                                                                egui::Button::new("")
                                                                    .fill(theme_tokens.accent)
                                                                    .corner_radius(
                                                                        egui::CornerRadius::same(6),
                                                                    )
                                                                    .min_size(egui::vec2(
                                                                        copy_w, 22.0,
                                                                    )),
                                                            )
                                                            .on_hover_text(&copy_menu_label);
                                                        crate::svg_assets::paint_icon_at(
                                                            ui.ctx(),
                                                            ui.painter(),
                                                            egui::pos2(
                                                                copy_btn.rect.min.x + 12.0,
                                                                copy_btn.rect.center().y,
                                                            ),
                                                            12.5,
                                                            crate::svg_assets::UiIcon::Copy,
                                                            theme_tokens.accent_ink,
                                                        );
                                                        ui.painter().text(
                                                            egui::pos2(
                                                                copy_btn.rect.min.x + 22.0,
                                                                copy_btn.rect.center().y,
                                                            ),
                                                            egui::Align2::LEFT_CENTER,
                                                            &copy_sel_label,
                                                            egui::FontId::proportional(12.0),
                                                            theme_tokens.accent_ink,
                                                        );
                                                        if copy_btn.clicked() {
                                                            do_copy = true;
                                                        }
                                                        let close_btn = ui
                                                            .add(
                                                                egui::Button::new("")
                                                                    .min_size(egui::vec2(
                                                                        22.0, 22.0,
                                                                    ))
                                                                    .corner_radius(
                                                                        egui::CornerRadius::same(6),
                                                                    ),
                                                            )
                                                            .on_hover_text("Esc");
                                                        crate::svg_assets::paint_icon_at(
                                                            ui.ctx(),
                                                            ui.painter(),
                                                            close_btn.rect.center(),
                                                            11.0,
                                                            crate::svg_assets::UiIcon::X,
                                                            theme_tokens.muted,
                                                        );
                                                        if close_btn.clicked() {
                                                            do_clear = true;
                                                        }
                                                    });
                                                });
                                                (do_copy, do_clear)
                                            });
                                            if pill_area.inner.0 {
                                                copy_drag_sel_requested = true;
                                            } else if pill_area.inner.1 {
                                                clear_drag_sel_requested = true;
                                            }
                                        }
                                    }
                                    if copy_drag_sel_requested {
                                        if let Some((lo, hi)) = active_after {
                                            let text = extract_text_selection(tokenized, lo, hi);
                                            if !text.trim().is_empty() {
                                                ui.ctx().copy_text(text.clone());
                                                app.set_status(format_copied_status(&text));
                                            }
                                        }
                                        clear_text_selection(&mut app.reader);
                                    } else if clear_drag_sel_requested {
                                        clear_text_selection(&mut app.reader);
                                    }
                                }
                                if let Some((_pulse_off, started)) = app.reader.arrival_pulse {
                                    if started.elapsed().as_secs_f32() < 1.4 {
                                        ui.ctx().request_repaint();
                                    } else {
                                        app.reader.arrival_pulse = None;
                                    }
                                }
                                if let Some(target_secs) = video_seek_req {
                                    if let Some(vid) = yt_video_id.as_deref() {
                                        #[cfg(target_os = "android")]
                                        {
                                            let secs = target_secs.floor().max(0.0) as u64;
                                            let url = if secs > 0 {
                                                format!("https://www.youtube.com/watch?v={vid}&t={secs}s")
                                            } else {
                                                crate::import_formats::canonical_youtube_watch_url(vid)
                                            };
                                            open_url(&url);
                                        }
                                        #[cfg(not(target_os = "android"))]
                                        {
                                            crate::video_player::seek(ui.ctx(), vid, target_secs);
                                            app.ui_state
                                                .video_positions
                                                .insert(text_id.clone(), target_secs);
                                            app.store.save_ui_state(&app.ui_state);
                                            app.reader.video_last_saved_pos = target_secs;
                                        }
                                    }
                                }
                                if let Some(target) = scroll_goto_pdf {
                                    switch_pdf_page(
                                        app,
                                        &text_id,
                                        &content,
                                        pdf_page_total,
                                        target,
                                    );
                                } else if let Some(target) =
                                    scroll_goto_word.or(video_follow_goto_page)
                                {
                                    apply_reader_page(
                                        app,
                                        &text_id,
                                        &word_positions,
                                        &tokenized,
                                        &paragraph_char_offsets,
                                        target,
                                    );
                                }
                                if continuous_mode {
                                    ui.add_space(4.0);
                                    ui.separator();
                                    ui.add_space(2.0);
                                    ui.horizontal(|ui| {
                                        let bar_w = (ui.available_width() - 180.0).max(80.0);
                                        let (bar_rect, _) = ui.allocate_exact_size(
                                            egui::vec2(bar_w, 10.0),
                                            egui::Sense::hover(),
                                        );
                                        let track_rect = egui::Rect::from_center_size(
                                            bar_rect.center(),
                                            egui::vec2(bar_rect.width(), 5.0),
                                        );
                                        ui.painter().rect_filled(
                                            track_rect,
                                            egui::CornerRadius::same(3),
                                            theme_tokens.line,
                                        );
                                        let fill_w = track_rect.width() * (progress_pct / 100.0);
                                        if fill_w > 0.5 {
                                            ui.painter().rect_filled(
                                                egui::Rect::from_min_size(
                                                    track_rect.min,
                                                    egui::vec2(fill_w, track_rect.height()),
                                                ),
                                                egui::CornerRadius::same(3),
                                                theme_tokens.accent,
                                            );
                                        }
                                        // Clickable colored bookmark ticks along the progress bar!
                                        let total_chars_f = total_chars.max(1) as f32;
                                        if let Some(bms) = app.data.prefs.reader_bookmarks.get(&text_id).cloned() {
                                            for bm in bms {
                                                let frac = (bm.offset as f32 / total_chars_f).clamp(0.0, 1.0);
                                                let tick_x = track_rect.left() + frac * track_rect.width();
                                                let tick_rect = egui::Rect::from_center_size(
                                                    egui::pos2(tick_x, bar_rect.center().y),
                                                    egui::vec2(5.0, 12.0),
                                                );
                                                let tick_color = bookmark_dot_color(&theme_tokens, &bm.color);
                                                let r = ui.interact(
                                                    tick_rect.expand(3.0),
                                                    ui.scope_id().with(("bm-tick", &bm.id)),
                                                    egui::Sense::click(),
                                                );
                                                ui.painter().rect_filled(
                                                    tick_rect,
                                                    egui::CornerRadius::same(2),
                                                    tick_color,
                                                );
                                                let tip = if bm.label.trim().is_empty() {
                                                    format!("Bookmark (char {})", bm.offset)
                                                } else {
                                                    bm.label.clone()
                                                };
                                                if r.on_hover_text(tip).clicked() {
                                                    bookmark_jump_item.set(Some(bm.clone()));
                                                }
                                            }
                                        }
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{:.0}% · ¶ {}/{}",
                                                progress_pct, cur_slot_display, total_slots_display
                                            ))
                                            .small()
                                            .color(theme_tokens.muted),
                                        );
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new("Top")
                                                        .small()
                                                        .color(theme_tokens.ink),
                                                )
                                                .fill(crate::app::glass_control_fill(
                                                    &theme_tokens,
                                                    false,
                                                    false,
                                                ))
                                                .stroke(crate::app::glass_control_stroke(
                                                    &theme_tokens,
                                                    false,
                                                    false,
                                                ))
                                                .corner_radius(egui::CornerRadius::same(
                                                    if theme_tokens.glass { 8 } else { 4 },
                                                ))
                                                .min_size(egui::vec2(0.0, 22.0)),
                                            )
                                            .clicked()
                                        {
                                            app.reader.pending_scroll_offset = Some(0.0);
                                        }
                                    });
                                }
                                }
                                if let Some(due) = app.reader.scroll_save_due {
                                    let now = Instant::now();
                                    if now >= due {
                                        app.reader.scroll_save_due = None;
                                        app.save_without_vocab_rev();
                                        let _ = app.store.save_ui_state(&app.ui_state);
                                    } else {
                                        ui.ctx().request_repaint_after(due.saturating_duration_since(now));
                                    }
                                }
                                // Only an unconsumed local target wins;
                                // a pagination change may have set a
                                // fresh one on app.reader above.
                                if nav_scroll_para.is_some() {
                                    app.reader.nav_scroll_para = nav_scroll_para;
                                }
                                let body_rect = match (text_scroll_inner_rect, pdf_image_rect) {
                                    (Some(tr), Some(ir)) => tr.union(ir),
                                    (Some(tr), None) => tr,
                                    (None, Some(ir)) => ir,
                                    (None, None) => ui.max_rect(),
                                };
                                app.reader.reader_body_rect = Some(body_rect);
                                if !reader_modal_open
                                    && !ui.ctx().egui_wants_keyboard_input()
                                    && !app.reader.text_sel_dragging
                                    && !app.reader.text_sel_just_finished
                                {
                                    let swipe_origin_ok =
                                        app.gestures.completed().is_some_and(|c| {
                                            body_rect.contains(c.start_pos)
                                                && app
                                                    .reader
                                                    .bookmark_tabs_rect
                                                    .is_none_or(|r| !r.contains(c.start_pos))
                                                && app
                                                    .reader
                                                    .pocket_sheet_rect
                                                    .is_none_or(|r| !r.contains(c.start_pos))
                                        });
                                    if swipe_origin_ok {
                                        if compact_reader
                                            && app.selected_word_key.is_some()
                                            && app.reader.show_word_panel
                                        {
                                            if let Some(dir) = app
                                                .gestures
                                                .horizontal_swipe_dir(body_rect, 44.0, 1.15, 150.0)
                                            {
                                                app.gestures.take_completed();
                                                app.gestures.suppress_clicks(0.35);
                                                nav_step_action.set(Some(dir));
                                            }
                                        } else if !(is_pdf_source
                                            && app.reader.pdf_view_mode != "text"
                                            && app.reader.pdf_zoom > 1.01)
                                        {
                                            if let Some(dir) = app
                                                .gestures
                                                .horizontal_swipe_dir(body_rect, 60.0, 1.25, 130.0)
                                            {
                                                if is_pdf_source {
                                                    let total = pdf_total_pages(&content);
                                                    if total > 1 {
                                                        let cur = self::current_pdf_page(
                                                            app,
                                                            &text_id,
                                                            &content,
                                                            total,
                                                        );
                                                        let target = (cur as i32 + dir)
                                                            .clamp(1, total as i32)
                                                            as u32;
                                                        app.gestures.take_completed();
                                                        app.gestures.suppress_clicks(0.35);
                                                        if target != cur {
                                                            switch_pdf_page(
                                                                app,
                                                                &text_id,
                                                                &content,
                                                                total,
                                                                target,
                                                            );
                                                        }
                                                    }
                                                } else if !continuous_mode && total_pages > 1 {
                                                    let target = (current_page as i32 + dir)
                                                        .clamp(1, total_pages as i32)
                                                        as usize;
                                                    app.gestures.take_completed();
                                                    app.gestures.suppress_clicks(0.35);
                                                    if target != current_page {
                                                        apply_reader_page(
                                                            app,
                                                            &text_id,
                                                            &word_positions,
                                                            &tokenized,
                                                            &paragraph_char_offsets,
                                                            target,
                                                        );
                                                        app.reader.pending_scroll_offset =
                                                            Some(0.0);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                (clicked, dblclicked, header_page, long_press_ord)
                            });
                        crate::app::paint_glass_sheen(
                            ui.painter(),
                            doc_resp.response.rect,
                            10,
                            &theme_tokens,
                        );
                        doc_resp.inner
                    },
                )
                .inner;
            if panel_t > 0.002 && !desktop_overlay_panel {
                // Draggable vertical resizer between reading pane and word panel.
                let (split_rect, split_resp) =
                    ui.allocate_exact_size(egui::vec2(splitter_w, row_height), egui::Sense::drag());
                let split_hovered = split_resp.hovered() || split_resp.dragged();
                if split_hovered {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
                let grip_t = crate::anim::hover_t(
                    ui.ctx(),
                    egui::Id::unique("anim-reader-splitter"),
                    split_hovered,
                );
                let grip_color = crate::anim::lerp_color(
                    theme_tokens.line.gamma_multiply(0.55),
                    theme_tokens.accent,
                    grip_t,
                );
                let grip = egui::Rect::from_center_size(
                    split_rect.center(),
                    egui::vec2(crate::anim::lerp(1.5, 3.5, grip_t), 56.0),
                );
                ui.painter()
                    .rect_filled(grip, egui::CornerRadius::same(2), grip_color);
                if split_resp.dragged() {
                    let next = (app.data.prefs.reader_sidebar_width as f32
                        - split_resp.drag_delta().x)
                        .round() as i64;
                    app.data.prefs.reader_sidebar_width =
                        crate::model::clamp_reader_sidebar_width(next);
                }
                if split_resp.drag_stopped() {
                    app.save();
                }

                // Right column: smoothly sliding rigid word panel + collapsible keyboard shortcuts footer.
                let (col_clip_rect, _) = ui.allocate_exact_size(
                    egui::vec2(effective_panel_w, row_height),
                    egui::Sense::hover(),
                );
                let slide_col_rect = egui::Rect::from_min_size(
                    col_clip_rect.min,
                    egui::vec2(target_panel_w, row_height),
                );
                let mut actual_panel_rect = col_clip_rect;
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(slide_col_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                    |ui| {
                        ui.set_clip_rect(col_clip_rect);
                        ui.multiply_opacity(panel_t.powf(0.55));
                        let has_word_or_phrase =
                            app.selected_word_key.is_some() || app.reader.transient_range.is_some();
                        let shortcuts_open = if has_word_or_phrase {
                            app.reader.shortcuts_expanded
                        } else {
                            !app.reader.shortcuts_collapsed_empty
                        };
                        let sc_t = crate::anim::bool_t(
                            ui.ctx(),
                            egui::Id::unique("anim-reader-shortcuts"),
                            shortcuts_open,
                            crate::anim::MED_DUR,
                        );
                        let show_shortcuts = if has_word_or_phrase {
                            !focus_mode && row_height > 420.0
                        } else {
                            !focus_mode && row_height > 260.0
                        };
                        let shortcuts_card_h = if !show_shortcuts {
                            0.0
                        } else {
                            crate::anim::lerp(38.0, 176.0, sc_t).round()
                        };
                        let gap_h = if shortcuts_card_h > 0.0 { 8.0 } else { 0.0 };
                        let panel_h = (row_height - shortcuts_card_h - gap_h).max(200.0);
                        // Inner margin: 14 top + 14 bottom + 2 border = 30 px.
                        let inner_panel_h = (panel_h - 30.0).max(120.0);
                        let panel_inner_w = (target_panel_w - 30.0).max(220.0);
                        if has_word_or_phrase {
                            ui.allocate_ui_with_layout(
                                egui::vec2(target_panel_w, panel_h),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    let panel_resp = word_panel_frame(false).show(ui, |ui| {
                                        ui.set_width(panel_inner_w);
                                        ui.set_max_width(panel_inner_w);
                                        ui.set_min_height(inner_panel_h);
                                        ui.set_max_height(inner_panel_h);
                                        show_word_panel_with_sticky_header(
                                            app,
                                            ui,
                                            &lang,
                                            &title,
                                            &paragraphs,
                                            word_positions,
                                            tokenized,
                                            inner_panel_h,
                                            "reader-word-panel-scroll-right",
                                            false,
                                            compact_word_mode,
                                        );
                                    });
                                    let panel_rect = panel_resp.response.rect;
                                    actual_panel_rect = panel_rect;
                                    crate::app::paint_glass_sheen(
                                        ui.painter(),
                                        panel_rect,
                                        12,
                                        &theme_tokens,
                                    );
                                    app.reader.desktop_word_panel_rect = Some(panel_rect);
                                    if !reader_modal_open
                                        && !ui.ctx().egui_wants_keyboard_input()
                                        && app.selected_word_key.is_some()
                                    {
                                        if let Some(dir) = app
                                            .gestures
                                            .horizontal_swipe_dir(panel_rect, 56.0, 1.2, 90.0)
                                        {
                                            app.gestures.take_completed();
                                            app.gestures.suppress_clicks(0.35);
                                            nav_step_action.set(Some(dir));
                                        }
                                    }
                                },
                            );
                        } else {
                            let panel_resp = word_panel_frame(false).show(ui, |ui| {
                                ui.set_width(panel_inner_w);
                                ui.set_max_width(panel_inner_w);
                                ui.set_max_height(inner_panel_h);
                                show_word_panel_with_sticky_header(
                                    app,
                                    ui,
                                    &lang,
                                    &title,
                                    &paragraphs,
                                    word_positions,
                                    tokenized,
                                    inner_panel_h,
                                    "reader-word-panel-scroll-right",
                                    false,
                                    compact_word_mode,
                                );
                            });
                            let panel_rect = panel_resp.response.rect;
                            actual_panel_rect = panel_rect;
                            crate::app::paint_glass_sheen(
                                ui.painter(),
                                panel_rect,
                                12,
                                &theme_tokens,
                            );
                            app.reader.desktop_word_panel_rect = Some(panel_rect);
                        }
                        if shortcuts_card_h > 0.0 {
                            ui.add_space(gap_h);
                            if render_shortcuts_card(
                                ui,
                                &theme_tokens,
                                panel_inner_w,
                                shortcuts_open,
                            ) {
                                if has_word_or_phrase {
                                    app.reader.shortcuts_expanded = !app.reader.shortcuts_expanded;
                                } else {
                                    app.reader.shortcuts_collapsed_empty =
                                        !app.reader.shortcuts_collapsed_empty;
                                }
                            }
                        }
                    },
                );
                if !compact_reader {
                    word_panel_handle_info = Some((
                        panel_t,
                        actual_panel_rect.left(),
                        actual_panel_rect.top(),
                        row_right,
                    ));
                }
            } else if panel_t > 0.002 && desktop_overlay_panel {
                // Narrow desktop with left sidebar manually expanded: slide Word Panel
                // over the right edge of the Reader column so it never clips or covers the sidebar.
                let overlay_order = if reader_modal_open {
                    egui::Order::Middle
                } else {
                    egui::Order::Foreground
                };
                let scrim_rect = egui::Rect::from_min_size(
                    row_origin,
                    egui::vec2(total_avail_w, row_height),
                );
                let scrim = egui::Area::new(egui::Id::unique("reader-overlay-word-scrim"))
                    .order(overlay_order)
                    .interactable(!reader_modal_open)
                    .fixed_pos(scrim_rect.min)
                    .movable(false)
                    .constrain(false)
                    .show(ui.ctx(), |ui| {
                        let (sr, resp) =
                            ui.allocate_exact_size(scrim_rect.size(), egui::Sense::click());
                        ui.painter().rect_filled(
                            sr,
                            egui::CornerRadius::ZERO,
                            egui::Color32::from_black_alpha((90.0 * panel_t).round() as u8),
                        );
                        resp.clicked()
                    });
                let overlay_left_x = (row_right - target_panel_w * panel_t)
                    .max(row_origin.x + 12.0);
                let inner_panel_h = (row_height - 30.0).max(120.0);
                let panel_inner_w = (target_panel_w - 30.0).max(220.0);
                let mut actual_panel_rect = egui::Rect::from_min_size(
                    egui::pos2(overlay_left_x, row_origin.y),
                    egui::vec2(target_panel_w, row_height),
                );
                egui::Area::new(egui::Id::unique("reader-overlay-word-panel"))
                    .order(overlay_order)
                    .interactable(!reader_modal_open)
                    .fixed_pos(egui::pos2(overlay_left_x, row_origin.y))
                    .movable(false)
                    .constrain(false)
                    .show(ui.ctx(), |ui| {
                        ui.set_clip_rect(scrim_rect);
                        ui.multiply_opacity(panel_t.powf(0.55));
                        let has_word_or_phrase =
                            app.selected_word_key.is_some() || app.reader.transient_range.is_some();
                        let panel_resp = word_panel_frame(true).show(ui, |ui| {
                            ui.set_width(panel_inner_w);
                            ui.set_max_width(panel_inner_w);
                            if has_word_or_phrase {
                                ui.set_min_height(inner_panel_h);
                            }
                            ui.set_max_height(inner_panel_h);
                            show_word_panel_with_sticky_header(
                                app,
                                ui,
                                &lang,
                                &title,
                                &paragraphs,
                                word_positions,
                                tokenized,
                                inner_panel_h,
                                "reader-word-panel-scroll-overlay",
                                false,
                                compact_word_mode,
                            );
                        });
                        actual_panel_rect = panel_resp.response.rect;
                        crate::app::paint_glass_sheen(
                            ui.painter(),
                            actual_panel_rect,
                            12,
                            &theme_tokens,
                        );
                        app.reader.desktop_word_panel_rect = Some(actual_panel_rect);
                        if !has_word_or_phrase && !focus_mode && row_height > 260.0 {
                            ui.add_space(8.0);
                            if render_shortcuts_card(
                                ui,
                                &theme_tokens,
                                panel_inner_w,
                                !app.reader.shortcuts_collapsed_empty,
                            ) {
                                app.reader.shortcuts_collapsed_empty =
                                    !app.reader.shortcuts_collapsed_empty;
                            }
                        }
                    });
                if scrim.inner && desktop_panel && !reader_modal_open {
                    app.reader.show_word_panel = false;
                    app.data.prefs.reader_word_panel_visible = false;
                    app.save_without_vocab_rev();
                }
                word_panel_handle_info = Some((
                    panel_t,
                    actual_panel_rect.left(),
                    actual_panel_rect.top(),
                    row_right,
                ));
            } else if !compact_reader {
                word_panel_handle_info = Some((0.0, row_right, row_origin.y, row_right));
            }
            (
                clicked.0,
                clicked.1,
                clicked.2,
                clicked.3,
                word_panel_handle_info,
            )
        })
        .inner;

    if !compact_reader {
        if let Some((panel_t, panel_left_x, panel_top_y, row_right)) = word_panel_handle_info {
            let screen_right = ui.ctx().content_rect().right();
            // When open (panel_t == 1.0): fused flush onto the Word Panel's left border
            // (+1px overlap covers the card's left stroke with zero seam or air gap).
            // When collapsed (panel_t == 0.0): flush against window right edge.
            let handle_right_x = if panel_t > 0.002 {
                panel_left_x + 1.0 + (screen_right - row_right - 1.0) * (1.0 - panel_t)
            } else {
                screen_right
            };
            // Anchor below the rounded top-left corner (12px/8px) so the tab sits squarely
            // on the straight vertical edge of the Word Panel card.
            let handle_y = panel_top_y + 24.0;
            let toggle_tip = if desktop_panel {
                app.t("reader.collapseWordPanel")
            } else {
                app.t("reader.expandWordPanel")
            };
            let handle_order = if reader_modal_open {
                egui::Order::Middle
            } else {
                egui::Order::Foreground
            };
            let handle_area = egui::Area::new(egui::Id::unique("desktop-word-panel-toggle"))
                .order(handle_order)
                .interactable(!reader_modal_open)
                .fixed_pos(egui::pos2(handle_right_x - 22.0, handle_y))
                .movable(false)
                .constrain(false)
                .show(ui.ctx(), |ui| {
                    let (hit_rect, resp) = ui.allocate_exact_size(
                        egui::vec2(22.0, 38.0),
                        egui::Sense::click(),
                    );
                    let resp = resp
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(&toggle_tip);
                    let ht = crate::anim::hover_t(
                        ui.ctx(),
                        egui::Id::unique("anim-word-panel-handle-hover"),
                        resp.hovered(),
                    );
                    let tab_w = crate::anim::lerp(16.0, 20.0, ht);
                    let tab_rect = egui::Rect::from_min_max(
                        egui::pos2(hit_rect.max.x - tab_w, hit_rect.min.y),
                        hit_rect.max,
                    );
                    let (base_fill, base_stroke) = if panel_t > 0.002 {
                        (wp_fill, wp_border)
                    } else {
                        (
                            if theme_tokens.glass {
                                egui::Color32::from_rgba_unmultiplied(20, 40, 64, 136)
                            } else {
                                theme_tokens.panel_strong
                            },
                            if theme_tokens.glass {
                                crate::app::glass_control_stroke(&theme_tokens, false, false).color
                            } else {
                                theme_tokens.line
                            },
                        )
                    };
                    let fill = crate::anim::lerp_color(base_fill, theme_tokens.sidebar_active, ht * 0.45);
                    let stroke_c = crate::anim::lerp_color(base_stroke, theme_tokens.accent, ht);
                    crate::app::paint_edge_tab(
                        ui.painter(),
                        tab_rect,
                        7.0,
                        true,
                        fill,
                        egui::Stroke::new(if theme_tokens.glass { 1.25 } else { 1.0 }, stroke_c),
                    );
                    let icon = if desktop_panel {
                        crate::svg_assets::UiIcon::ChevronRight
                    } else {
                        crate::svg_assets::UiIcon::ChevronLeft
                    };
                    let icon_c =
                        crate::anim::lerp_color(theme_tokens.muted, theme_tokens.ink, ht);
                    crate::svg_assets::paint_icon_at(
                        ui.ctx(),
                        ui.painter(),
                        tab_rect.center(),
                        12.5,
                        icon,
                        icon_c,
                    );
                    resp.clicked()
                });
            if handle_area.inner {
                app.reader.show_word_panel = !app.reader.show_word_panel;
                app.data.prefs.reader_word_panel_visible = app.reader.show_word_panel;
                app.save_without_vocab_rev();
            }
        }
    }

    if let Some(bm) = tab_jump_item {
        jump_to_bookmark(
            app,
            &text_id,
            &content,
            is_pdf_source,
            &word_positions,
            &tokenized,
            &paragraph_char_offsets,
            &bm,
        );
    }
    // Drain deferred actions raised after the compact top toolbar
    // (pocket bottom bar, swipe gestures, and desktop inside-card toolbar).
    if let Some(target_id) = text_switch_to.take() {
        switch_reader_text(app, target_id);
        switched_text = true;
        ui.ctx().request_repaint();
    }
    if !switched_text {
        if let Some(dir) = nav_step_action.take() {
            step_word_nav(
                app,
                &text_id,
                &title,
                &lang,
                &paragraphs,
                &paragraph_char_offsets,
                &word_positions,
                &tokenized,
                dir,
                compact_reader,
            );
            ui.ctx().request_repaint();
        }
    }
    if let Some(bm) = bookmark_jump_item.take() {
        jump_to_bookmark(
            app,
            &text_id,
            &content,
            is_pdf_source,
            &word_positions,
            &tokenized,
            &paragraph_char_offsets,
            &bm,
        );
        ui.ctx().request_repaint();
    } else if let Some(offset) = bookmark_jump_offset.take() {
        let dummy = BookmarkItem::new(offset);
        jump_to_bookmark(
            app,
            &text_id,
            &content,
            is_pdf_source,
            &word_positions,
            &tokenized,
            &paragraph_char_offsets,
            &dummy,
        );
        ui.ctx().request_repaint();
    }
    match find_toolbar_action.take() {
        Some(FindAction::Close) => {
            app.reader.find_open = false;
            app.reader.find_matches.clear();
            app.reader.find_current = 0;
            app.reader.find_focus_pending = false;
            if ui.ctx().memory(|m| m.focused()) == Some(find_edit_id()) {
                ui.ctx()
                    .memory_mut(|mem| mem.surrender_focus(find_edit_id()));
            }
            ui.ctx().request_repaint();
        }
        Some(FindAction::Next) => {
            step_find(
                app,
                &text_id,
                &content,
                &paragraph_char_offsets,
                &word_positions,
                &tokenized,
                1,
            );
            ui.ctx().request_repaint();
        }
        Some(FindAction::Prev) => {
            step_find(
                app,
                &text_id,
                &content,
                &paragraph_char_offsets,
                &word_positions,
                &tokenized,
                -1,
            );
            ui.ctx().request_repaint();
        }
        None => {}
    }
    if app.reader.find_open && app.reader.find_query != find_query_after_compact {
        app.reader.find_matches = compute_find_matches(
            &content,
            &tokenized,
            &paragraph_char_offsets,
            &app.reader.find_query,
        );
        app.reader.find_current = 0;
        if let Some(&first) = app.reader.find_matches.first() {
            highlight_find_ordinal(app, &text_id, &word_positions, first);
        }
        ui.ctx().request_repaint();
    }

    if let Some(quick_action) = app.reader.pending_quick_pdf_action.take() {
        if let Some(ctx) = app.reader.pdf_selected_word_ctx.clone() {
            let algo = app.data.prefs.word_detection_algorithm.clone();
            match quick_action {
                QuickPdfWordAction::OpenBoxEditor => {
                    open_ocr_box_editor(
                        app,
                        &ctx.text_id,
                        ctx.page,
                        &content,
                        &lang,
                        &algo,
                        Some(ctx.word_index),
                    );
                    ui.ctx().request_repaint();
                }
                QuickPdfWordAction::MergePrev
                | QuickPdfWordAction::MergeNext
                | QuickPdfWordAction::EditText(_) => {
                    if let Some((_pw, _ph, mut boxes, mut seg)) =
                        load_page_ocr_draft(app, &ctx.text_id, ctx.page, content, &lang, &algo)
                    {
                        let (new_idx, toast_key, toast_fallback) = match quick_action {
                            QuickPdfWordAction::MergePrev => {
                                if ctx.word_index > 0 {
                                    (
                                        ocr_apply_merge_pair(
                                            &mut boxes,
                                            &mut seg,
                                            ctx.word_index - 1,
                                            &lang,
                                            &algo,
                                        ),
                                        "reader.pdfWordsMerged",
                                        "OCR words merged.",
                                    )
                                } else {
                                    (None, "reader.pdfWordsMerged", "OCR words merged.")
                                }
                            }
                            QuickPdfWordAction::MergeNext => (
                                ocr_apply_merge_pair(
                                    &mut boxes,
                                    &mut seg,
                                    ctx.word_index,
                                    &lang,
                                    &algo,
                                ),
                                "reader.pdfWordsMerged",
                                "OCR words merged.",
                            ),
                            QuickPdfWordAction::EditText(ref draft) => (
                                ocr_apply_edit_word(
                                    &mut boxes,
                                    &mut seg,
                                    ctx.word_index,
                                    draft,
                                    &lang,
                                    &algo,
                                ),
                                "reader.pdfWordUpdated",
                                "OCR word updated.",
                            ),
                            QuickPdfWordAction::OpenBoxEditor => unreachable!(),
                        };
                        if persist_pdf_ocr_page_edit(
                            app,
                            &ctx.text_id,
                            ctx.page,
                            boxes,
                            seg,
                            &lang,
                            &algo,
                        ) {
                            app.selected_word_key = None;
                            app.reader.nav_ordinal = None;
                            app.reader.phrase_anchor = None;
                            app.reader.pdf_selected_word_ctx = None;
                            app.reader.pdf_quick_edit_target = None;
                            if let Some(idx) = new_idx {
                                app.reader.pending_select_pdf_word =
                                    Some((ctx.text_id, ctx.page, idx));
                            }
                            let msg = ocr_tr(app, toast_key, toast_fallback);
                            app.set_status(msg);
                            ui.ctx().request_repaint();
                        }
                    }
                }
            }
        }
    }

    if open_bookmarks_requested.get() {
        open_bookmarks_modal(
            app,
            &text_id,
            &lang,
            &content,
            is_pdf_source,
            &word_positions,
            &tokenized,
            &paragraph_char_offsets,
        );
    }
    // OCR overlay word click / double-click (page image).
    let mut overlay_handled = false;
    if !app.gestures.clicks_suppressed() {
        if let Some(word_index) = overlay_word_dblclick {
            let segments: Vec<&str> = content.split('\u{C}').collect();
            let idx = (header_page.saturating_sub(1) as usize).min(segments.len().saturating_sub(1));
            if let Some(segment) = segments.get(idx) {
                let page_char_start: usize = segments[..idx].iter().map(|s| s.chars().count() + 1).sum();
                let targets =
                    ocr_target_words(segment, &lang, &app.data.prefs.word_detection_algorithm);
                if let Some((_, cs)) = targets.get(word_index) {
                    let global_char = page_char_start + *cs;
                    let global_byte = content
                        .char_indices()
                        .nth(global_char)
                        .map(|(i, _)| i)
                        .unwrap_or(content.len());
                    if let Some((page, seg_owned, range)) = pdf_sentence_seed(
                        &content,
                        global_byte,
                        &lang,
                        &app.data.prefs.word_detection_algorithm,
                    ) {
                        let sentence_text = seg_owned[range.0..range.1].to_string();
                        app.reader.ocr_correction_text_id = Some(text_id.clone());
                        app.reader.ocr_correction_page = page;
                        app.reader.ocr_correction_segment = seg_owned;
                        app.reader.ocr_correction_sentence = Some(range);
                        app.reader.ocr_correction_draft = sentence_text.clone();
                        app.reader.ocr_correction_original = sentence_text;
                        app.reader.ocr_correction_focus_pending = true;
                        app.reader.ocr_correction_open = true;
                    }
                }
            }
            overlay_handled = true;
        } else if let Some(word_index) = overlay_word_click {
            overlay_handled = resolve_overlay_word_click(
                app,
                &text_id,
                &title,
                &lang,
                &content,
                header_page,
                word_index,
                &paragraphs,
                &paragraph_char_offsets,
                &word_positions,
                &tokenized,
            );
        }
    }
    if let Some(lp_ord) = long_press_ord {
        if let Some((anchor, _)) = app.reader.transient_range {
            app.reader.transient_range = Some((anchor, lp_ord));
            app.reader.phrase_anchor = Some(anchor);
        } else if let Some(prev) = app.reader.nav_ordinal {
            if prev != lp_ord && app.selected_word_key.is_some() {
                app.reader.transient_range = Some((prev, lp_ord));
                app.reader.phrase_anchor = Some(prev);
            } else {
                app.reader.transient_range = Some((lp_ord, lp_ord));
                app.reader.phrase_anchor = Some(lp_ord);
            }
        } else {
            app.reader.transient_range = Some((lp_ord, lp_ord));
            app.reader.phrase_anchor = Some(lp_ord);
        }
        app.reader.nav_ordinal = Some(lp_ord);
        if cfg!(target_os = "android") || app.data.prefs.reader_word_panel_visible {
            app.reader.show_word_panel = true;
        }
        ui.ctx().request_repaint();
    }
    if !overlay_handled {
        if let Some((click, phrase_mod)) = clicked {
            if phrase_mod {
                if let (Some(anchor), Some(ord)) = (app.reader.nav_ordinal, click.ordinal) {
                    if anchor != ord {
                        app.reader.phrase_anchor = Some(anchor);
                        app.reader.transient_range = Some((anchor, ord));
                        app.reader.nav_ordinal = Some(ord);
                        if cfg!(target_os = "android") || app.data.prefs.reader_word_panel_visible {
                            app.reader.show_word_panel = true;
                        }
                    } else {
                        app.reader.phrase_anchor = None;
                        app.reader.transient_range = None;
                        select_word(app, &text_id, &title, &lang, &click);
                    }
                } else {
                    app.reader.phrase_anchor = None;
                    app.reader.transient_range = None;
                    select_word(app, &text_id, &title, &lang, &click);
                }
            } else {
                app.reader.phrase_anchor = None;
                app.reader.transient_range = None;
                let saved_phrase = click.phrase_key.as_deref().filter(|pk| {
                    app.data
                        .profiles
                        .get(&lang)
                        .is_some_and(|p| p.vocab.contains_key(*pk))
                });
                if let Some(pk) = saved_phrase {
                    let pk_owned = pk.to_string();
                    let prev_key = app.selected_word_key.clone();
                    let prev_ord = app.reader.nav_ordinal;
                    let sel_changed =
                        prev_key.as_deref() != Some(pk_owned.as_str()) || prev_ord != click.ordinal;
                    if prev_key.as_deref() != Some(pk_owned.as_str()) {
                        app.reader.ai_text = None;
                        app.reader.ai_for_key = None;
                        app.reader.ai_for_lang = None;
                        app.reader.context_tx_gen = app.reader.context_tx_gen.wrapping_add(1);
                        app.reader.context_translation = None;
                        app.reader.context_translation_error = None;
                        app.reader.context_translating_for = None;
                        app.reader.context_tx_rx = None;
                    }
                    app.selected_word_key = Some(pk_owned.clone());
                    app.reader.pending_delete_key = None;
                    app.reader.review_revealed_for = None;
                    app.reader.review_completed_for = None;
                    app.reader.ai_note_choice = None;
                    app.reader.position_chars = click.paragraph_char_offset;
                    if let Some(ord) = click.ordinal {
                        app.reader.nav_ordinal = Some(ord);
                    }
                    if cfg!(target_os = "android") || app.data.prefs.reader_word_panel_visible {
                        app.reader.show_word_panel = true;
                    }
                    queue_auto_translate(app, &lang, &pk_owned);
                    if sel_changed && app.data.prefs.auto_tts_on_word_focus {
                        if let Some(headword) = app
                            .data
                            .profiles
                            .get(&lang)
                            .and_then(|p| p.vocab.get(&pk_owned))
                            .map(|e| {
                                crate::views::flashcards::format_headword(&e.word, &e.article)
                            })
                        {
                            #[cfg(not(target_os = "android"))]
                            {
                                stop_tts(app);
                                let tts_cfg = crate::tts::TtsConfig::from_prefs(&app.data.prefs);
                                crate::tts::speak_word_with_config(
                                    headword,
                                    eff_lang.clone(),
                                    tts_cfg,
                                );
                            }
                            #[cfg(target_os = "android")]
                            {
                                stop_tts(app);
                                let _ = crate::tts::speak_android(
                                    &headword,
                                    &eff_lang,
                                    &app.data.prefs.tts_rate,
                                );
                            }
                        }
                    }
                    app.data
                        .update_text_position(&text_id, click.paragraph_char_offset);
                    app.reader.scroll_save_due =
                        Some(Instant::now() + std::time::Duration::from_millis(1200));
                } else {
                    select_word(app, &text_id, &title, &lang, &click);
                }
            }
        }
    }
    if let Some(click) = dblclicked {
        // Sentence correction for the double-clicked PDF word.
        let global_byte = content
            .char_indices()
            .nth(click.paragraph_char_offset)
            .map(|(i, _)| i + click.byte_start)
            .unwrap_or(content.len());
        if let Some((page, segment, range)) = pdf_sentence_seed(
            &content,
            global_byte,
            &lang,
            &app.data.prefs.word_detection_algorithm,
        ) {
            let sentence_text = segment[range.0..range.1].to_string();
            app.reader.ocr_correction_text_id = Some(text_id.clone());
            app.reader.ocr_correction_page = page;
            app.reader.ocr_correction_segment = segment;
            app.reader.ocr_correction_sentence = Some(range);
            app.reader.ocr_correction_draft = sentence_text.clone();
            app.reader.ocr_correction_original = sentence_text;
            app.reader.ocr_correction_focus_pending = true;
            app.reader.ocr_correction_open = true;
        }
    }

    // Modal-style windows last, so a click this frame opens them immediately.
    show_bookmarks_modal(
        app,
        ui,
        &text_id,
        &content,
        is_pdf_source,
        &word_positions,
        &tokenized,
        &paragraph_char_offsets,
    );
    show_reader_edit_word_modal(app, ui);
    show_reader_delete_confirm_modal(
        app,
        ui,
        &text_id,
        &title,
        &lang,
        &paragraphs,
        &paragraph_char_offsets,
        &word_positions,
        &tokenized,
    );
    show_ocr_correction_window(app, ui);
    show_reader_image_picker(app, ui);
}

fn show_no_text_hint(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    ui.vertical_centered(|ui| {
        ui.add_space(48.0);
        ui.heading(app.t("reader.empty"));
        ui.label("Open a text from the library first.");
        if ui.button(app.t("nav.library")).clicked() {
            app.goto(View::Library);
        }
    });
}

fn token_status_decor_color(
    token: &TokenInfo,
    hide_known_ignored: bool,
    highlight_new: bool,
    highlight_tokens: bool,
    colors: &TokenColors,
) -> Option<egui::Color32> {
    if token.kind != TokenKind::Word || !highlight_tokens {
        return None;
    }
    match token.status {
        Some(VocabStatus::Learning) => {
            let c = if colors.dynamic {
                colors.learning_levels[crate::model::get_srs_level(token.repetition) - 1]
            } else {
                colors.learning
            };
            Some(c)
        }
        Some(VocabStatus::Known) if !hide_known_ignored => Some(colors.known),
        Some(VocabStatus::New) | None if highlight_new => Some(colors.new),
        _ => None,
    }
}

fn token_highlight_accent(
    token: &TokenInfo,
    hide_known_ignored: bool,
    highlight_new: bool,
    highlight_tokens: bool,
    colors: &TokenColors,
    tokens: &crate::app::ThemeTokens,
) -> egui::Color32 {
    token_status_decor_color(
        token,
        hide_known_ignored,
        highlight_new,
        highlight_tokens,
        colors,
    )
    .unwrap_or(tokens.accent)
}

fn tr_ul_boat(app: &WordHunterApp) -> String {
    let raw = app.t("settings.underlineStyleBoat");
    if raw == "settings.underlineStyleBoat" {
        "Boat / cradle (classic)".to_string()
    } else {
        raw
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_underline_decoration(
    painter: &egui::Painter,
    style: &str,
    x0: f32,
    x1: f32,
    baseline_y: f32,
    ascent: f32,
    row_top: f32,
    row_bottom: f32,
    font_size: f32,
    underline_offset: f32,
    color: egui::Color32,
    before_text: bool,
) {
    if x1 <= x0 + 0.5 {
        return;
    }
    let offset = crate::model::clamp_reader_underline_offset(underline_offset);
    let max_bot = row_bottom + offset.clamp(0.0, 4.0);
    match style {
        "boat" => {
            if !before_text {
                return;
            }
            let pad_x = (font_size * 0.08).clamp(1.2, 2.5);
            let left = x0 - pad_x;
            let right = x1 + pad_x;
            let width = right - left;
            let h = (font_size * 0.24).clamp(3.4, 6.0);
            let y_bot =
                (baseline_y + font_size * 0.28 + offset).clamp(row_top + h + 0.5, max_bot - 0.5);
            let y_top = y_bot - h;
            let r = (font_size * 0.44).clamp(6.0, 11.0).min(width * 0.48);
            let fill = color.gamma_multiply(0.95);
            if r > h + 0.05 {
                let cx_l = left + r;
                let cx_r = right - r;
                let cy = y_bot - r;
                let theta_top = ((r - h) / r).clamp(0.0, 0.999).asin();
                const SEGMENTS: usize = 8;
                let mut pts = Vec::with_capacity((SEGMENTS + 1) * 2);
                for i in 0..=SEGMENTS {
                    let t = i as f32 / SEGMENTS as f32;
                    let theta = theta_top + (std::f32::consts::FRAC_PI_2 - theta_top) * t;
                    pts.push(egui::pos2(cx_r + r * theta.cos(), cy + r * theta.sin()));
                }
                for i in 0..=SEGMENTS {
                    let t = i as f32 / SEGMENTS as f32;
                    let theta = std::f32::consts::FRAC_PI_2
                        + (std::f32::consts::FRAC_PI_2 - theta_top) * t;
                    pts.push(egui::pos2(cx_l + r * theta.cos(), cy + r * theta.sin()));
                }
                painter.add(egui::Shape::convex_polygon(pts, fill, egui::Stroke::NONE));
            } else {
                let r_u8 = r.round().clamp(1.0, 255.0) as u8;
                let rect = egui::Rect::from_min_max(
                    egui::pos2(left, y_top),
                    egui::pos2(right, y_bot),
                );
                painter.rect_filled(
                    rect,
                    egui::CornerRadius {
                        nw: 0,
                        ne: 0,
                        sw: r_u8,
                        se: r_u8,
                    },
                    fill,
                );
            }
        }
        "highlight" => {
            if !before_text {
                return;
            }
            let top = (baseline_y - ascent - 1.5).max(row_top + 0.5);
            let bot = (baseline_y + font_size * 0.25 + offset).clamp(top + 2.0, max_bot - 0.5);
            if bot <= top + 1.0 {
                return;
            }
            let rect =
                egui::Rect::from_min_max(egui::pos2(x0 - 2.0, top), egui::pos2(x1 + 2.0, bot));
            painter.rect_filled(rect, egui::CornerRadius::same(4), color.gamma_multiply(0.22));
            let accent_rect = egui::Rect::from_min_max(
                egui::pos2(x0, (bot - 1.5).max(top)),
                egui::pos2(x1, bot),
            );
            painter.rect_filled(
                accent_rect,
                egui::CornerRadius::same(1),
                color.gamma_multiply(0.75),
            );
        }
        "thin" => {
            if before_text {
                return;
            }
            let y = (baseline_y + font_size * 0.17 + offset).clamp(row_top + 1.0, max_bot - 1.0);
            painter.line_segment(
                [egui::pos2(x0, y), egui::pos2(x1, y)],
                egui::Stroke::new(1.6, color),
            );
        }
        "thick" => {
            if before_text {
                return;
            }
            let h = (font_size * 0.17).clamp(2.8, 4.2);
            let y_bot =
                (baseline_y + font_size * 0.24 + offset).clamp(row_top + h + 0.5, max_bot - 0.5);
            let rect =
                egui::Rect::from_min_max(egui::pos2(x0, y_bot - h), egui::pos2(x1, y_bot));
            painter.rect_filled(rect, egui::CornerRadius::ZERO, color);
        }
        "dashed" => {
            if before_text {
                return;
            }
            let y = (baseline_y + font_size * 0.17 + offset).clamp(row_top + 1.0, max_bot - 1.0);
            let dash = (font_size * 0.28).clamp(4.0, 7.0);
            let gap = (font_size * 0.17).clamp(2.5, 4.5);
            let mut x = x0;
            while x < x1 {
                let nx = (x + dash).min(x1);
                painter.line_segment(
                    [egui::pos2(x, y), egui::pos2(nx, y)],
                    egui::Stroke::new(2.0, color),
                );
                x += dash + gap;
            }
        }
        "wavy" => {
            if before_text {
                return;
            }
            let amp = (font_size * 0.08).clamp(1.2, 2.2);
            let y_mid = (baseline_y + font_size * 0.18 + offset)
                .clamp(row_top + amp + 1.0, max_bot - amp - 0.5);
            let wl = (font_size * 0.42).clamp(6.0, 10.0);
            let mut pts = Vec::new();
            let mut x = x0;
            while x < x1 {
                let y = y_mid + (((x - x0) / wl) * std::f32::consts::TAU).sin() * amp;
                pts.push(egui::pos2(x, y));
                x += 2.0;
            }
            let y_end = y_mid + (((x1 - x0) / wl) * std::f32::consts::TAU).sin() * amp;
            pts.push(egui::pos2(x1, y_end));
            if pts.len() >= 2 {
                painter.add(egui::Shape::line(pts, egui::Stroke::new(1.8, color)));
            }
        }
        _ => {
            // "pill" (default): thick rounded bottom bar, painted before text so descenders stay crisp.
            if !before_text {
                return;
            }
            let h = (font_size * 0.21).clamp(3.0, 5.5);
            let y_bot =
                (baseline_y + font_size * 0.26 + offset).clamp(row_top + h + 0.5, max_bot - 0.5);
            let y_top = y_bot - h;
            let pad_x = 1.0_f32;
            let rect = egui::Rect::from_min_max(
                egui::pos2(x0 - pad_x, y_top),
                egui::pos2(x1 + pad_x, y_bot),
            );
            let r = ((y_bot - y_top) * 0.5).round().clamp(2.0, 4.0) as u8;
            painter.rect_filled(
                rect,
                egui::CornerRadius::same(r),
                color.gamma_multiply(0.92),
            );
        }
    }
}

fn token_format(
    token: &TokenInfo,
    font_size: f32,
    font_family: egui::FontFamily,
    bold: bool,
    italic: bool,
    default_color: egui::Color32,
    hide_known_ignored: bool,
    _highlight_new: bool,
    highlight_tokens: bool,
    _selected_key: Option<&str>,
    selection_bg: egui::Color32,
    // True when this token is inside the phrase selection.
    highlighted: bool,
    // True when this token is the active TTS read-along word (distinct amber highlight).
    is_playback: bool,
    // True when this token is the keyboard-focused ordinal (even if untracked in vocab).
    _is_focused: bool,
    find_state: FindState,
    tokens: &crate::app::ThemeTokens,
    colors: &TokenColors,
    line_height_factor: f32,
) -> TextFormat {
    // Status underlines for Learning/Known/New/unseen are rendered via cached
    // TokenDecor geometry (`paint_underline_decoration`) according to
    // `prefs.reader_underline_style`. Ignored dimming/strikethrough and
    // selection/focus/playback/find highlights remain here.
    let mut color = default_color;
    let mut background = egui::Color32::TRANSPARENT;
    let mut underline = egui::Stroke::NONE;
    let mut strikethrough = egui::Stroke::NONE;
    if token.kind == TokenKind::Word {
        // highlightTokens off (production CSS class): no status
        // color/underline/dimming; selection & find styling below stay.
        if highlight_tokens
            && !hide_known_ignored
            && matches!(token.status, Some(VocabStatus::Ignored))
        {
            color = colors.ignored;
            strikethrough = egui::Stroke::new(1.0, colors.ignored);
        }
        // Find wash first (amber at 40% alpha — egui 0.38.1 has no
        // Color32::gamma; from_rgba_unmultiplied is the alpha blend the
        // gamma-0.4 intent describes), so phrase/playback/selection
        // backgrounds below still win where they overlap.
        match find_state {
            FindState::Current => background = selection_bg,
            FindState::Match => {
                background = egui::Color32::from_rgba_unmultiplied(
                    tokens.amber.r(),
                    tokens.amber.g(),
                    tokens.amber.b(),
                    102, // 0.4 * 255
                );
            }
            FindState::None => {}
        }
        if highlighted {
            background = selection_bg;
        }
        // Single-word selection and keyboard focus are painted via cached
        // `selected_rects` using each word's real status color (green Known,
        // orange/SRS Learning, red New) so they never turn blue or lose their underline.
        if is_playback {
            background = tokens.amber.gamma_multiply(0.42);
            underline = egui::Stroke::new(2.5, tokens.amber);
        }
        // Guarantee high contrast when a dimmed Known/Ignored word sits on a selection fill.
        if background == selection_bg {
            let lum = 0.299 * selection_bg.r() as f32
                + 0.587 * selection_bg.g() as f32
                + 0.114 * selection_bg.b() as f32;
            color = if lum > 140.0 {
                egui::Color32::from_rgb(9, 19, 29)
            } else {
                egui::Color32::WHITE
            };
        }
    }
    // Format-marker faces: full bold / italic / bold-italic companions across
    // serif, Atkinson Hyperlegible, OpenDyslexic, and UI sans.
    let effective_family = if bold && italic {
        match &font_family {
            egui::FontFamily::Name(name) if &**name == "reader-dyslexia" => {
                egui::FontFamily::Name("reader-dyslexia-bold-italic".into())
            }
            egui::FontFamily::Name(name) if &**name == "reader-atkinson" => {
                egui::FontFamily::Name("reader-atkinson-bold-italic".into())
            }
            egui::FontFamily::Name(name) if &**name == "reader-serif" => {
                egui::FontFamily::Name("reader-serif-bold-italic".into())
            }
            egui::FontFamily::Proportional => egui::FontFamily::Name("inter-bold".into()),
            other => other.clone(),
        }
    } else if bold {
        match &font_family {
            egui::FontFamily::Proportional => egui::FontFamily::Name("inter-bold".into()),
            egui::FontFamily::Name(name) if &**name == "reader-dyslexia" => {
                egui::FontFamily::Name("reader-dyslexia-bold".into())
            }
            egui::FontFamily::Name(name) if &**name == "reader-atkinson" => {
                egui::FontFamily::Name("reader-atkinson-bold".into())
            }
            egui::FontFamily::Name(name) if &**name == "reader-serif" => {
                egui::FontFamily::Name("reader-serif-bold".into())
            }
            other => other.clone(),
        }
    } else if italic {
        match &font_family {
            egui::FontFamily::Name(name) if &**name == "reader-dyslexia" => {
                egui::FontFamily::Name("reader-dyslexia-italic".into())
            }
            egui::FontFamily::Name(name) if &**name == "reader-atkinson" => {
                egui::FontFamily::Name("reader-atkinson-italic".into())
            }
            egui::FontFamily::Name(name) if &**name == "reader-serif" => {
                egui::FontFamily::Name("reader-serif-italic".into())
            }
            other => other.clone(),
        }
    } else {
        font_family.clone()
    };
    TextFormat {
        font_id: egui::FontId::new(font_size, effective_family),
        color,
        background,
        underline,
        strikethrough,
        line_height: Some(font_size * line_height_factor),
        ..Default::default()
    }
}

fn is_sentence_terminator(c: char) -> bool {
    matches!(
        c,
        '.' | '!' | '?' | '\u{2026}' | '\u{3002}' | '\u{ff01}' | '\u{ff1f}'
    )
}

/// Byte range of the sentence containing [`byte_start`, `byte_end`) within
/// its paragraph (terminator inclusive on both ends of the scan).
fn sentence_byte_range(paragraph: &str, byte_start: usize, byte_end: usize) -> (usize, usize) {
    let start = paragraph[..byte_start]
        .char_indices()
        .rev()
        .find(|(_, c)| is_sentence_terminator(*c))
        .map(|(i, c)| i + c.len_utf8())
        .unwrap_or(0);
    let mut end = paragraph.len();
    for (i, c) in paragraph[byte_end..].char_indices() {
        if is_sentence_terminator(c) {
            end = byte_end + i + c.len_utf8();
            break;
        }
    }
    (start, end)
}

fn extract_sentence(paragraph: &str, byte_start: usize, byte_end: usize) -> String {
    let (start, end) = sentence_byte_range(paragraph, byte_start, byte_end);
    let sentence = paragraph[start..end].trim();
    if sentence.is_empty() {
        paragraph.trim().to_string()
    } else {
        sentence.to_string()
    }
}

/// All sentence byte ranges of a paragraph (terminator inclusive; a
/// trailing run without a terminator becomes a final range).
fn sentence_ranges(paragraph: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut start = 0usize;
    for (i, c) in paragraph.char_indices() {
        if is_sentence_terminator(c) {
            ranges.push((start, i + c.len_utf8()));
            start = i + c.len_utf8();
        }
    }
    if start < paragraph.len() {
        ranges.push((start, paragraph.len()));
    }
    ranges
}

/// First..=last global word ordinals of the Word tokens of one paragraph
/// that overlap byte range [`start`, `end`).
fn sentence_ordinal_range(
    tokens: &[TokenInfo],
    start: usize,
    end: usize,
) -> Option<(usize, usize)> {
    let ordinals: Vec<usize> = tokens
        .iter()
        .filter(|t| t.kind == TokenKind::Word && t.byte_start < end && t.byte_end > start)
        .filter_map(|t| t.ordinal)
        .collect();
    match (ordinals.first(), ordinals.last()) {
        (Some(first), Some(last)) => Some((*first, *last)),
        _ => None,
    }
}

/// Record each word token's visual row and x from a laid-out paragraph
/// galley (egui 0.38.1 exposes `Galley.rows: Vec<PlacedRow>`, each with
/// `pos` and `row.glyphs[].pos`; rows split at `ends_with_newline`, whose
/// newline char has no glyph — same accounting as `Galley::cursor_from_pos`).
/// A word's position is its first glyph's x on the row containing its
/// first character.
fn record_visual_positions(
    galley: &egui::text::Galley,
    tokens: &[TokenInfo],
    p_idx: usize,
    out: &mut [Option<VisualPos>],
    start_char: usize,
) {
    let mut words = tokens.iter().filter(|t| t.ordinal.is_some());
    let Some(mut next_word) = words.next() else {
        return;
    };
    // Galley chars are slice-local under pagination; token ranges
    // are compared in stripped-plain coords (the galley is built
    // from plain text), seeded by the segment's plain start.
    let mut char_idx = start_char;
    for (row_idx, placed) in galley.rows.iter().enumerate() {
        for glyph in &placed.row.glyphs {
            while next_word.plain_char_start <= char_idx {
                if let Some(ordinal) = next_word.ordinal {
                    if ordinal < out.len() {
                        out[ordinal] = Some(VisualPos {
                            para: p_idx,
                            row: row_idx,
                            x: placed.pos.x + glyph.pos.x,
                        });
                    }
                }
                match words.next() {
                    Some(word) => next_word = word,
                    None => return,
                }
            }
            char_idx += 1;
        }
        if placed.ends_with_newline {
            char_idx += 1;
        }
    }
}

/// Visual-line ↑/↓ target: the word on the nearest row above/below the
/// current word (same paragraph first; otherwise the first/last word-row
/// of the nearest paragraph in that direction that has words), choosing
/// the closest x. `None` when the layout map is missing/stale, letting
/// the caller fall back to paragraph movement.
fn visual_line_target(
    app: &WordHunterApp,
    text_id: &str,
    word_count: usize,
    current: usize,
    up: bool,
) -> Option<usize> {
    if app.reader.visual_text_id.as_deref() != Some(text_id)
        || app.reader.visual_positions.len() != word_count
    {
        return None;
    }
    let positions = &app.reader.visual_positions;
    let cur = positions.get(current).copied().flatten()?;
    let closest_in_row = |para: usize, row: usize| -> Option<usize> {
        let mut best: Option<(usize, f32)> = None;
        for (ordinal, pos) in positions.iter().enumerate() {
            if let Some(pos) = pos {
                if pos.para == para && pos.row == row {
                    let dx = (pos.x - cur.x).abs();
                    if best.map_or(true, |(_, best_dx)| dx < best_dx) {
                        best = Some((ordinal, dx));
                    }
                }
            }
        }
        best.map(|(ordinal, _)| ordinal)
    };
    // Nearest row in the required direction within the same paragraph.
    let same_para_row = positions
        .iter()
        .filter_map(|p| *p)
        .filter(|p| p.para == cur.para && if up { p.row < cur.row } else { p.row > cur.row })
        .map(|p| p.row)
        .reduce(|a, b| if up { a.max(b) } else { a.min(b) });
    if let Some(row) = same_para_row {
        return closest_in_row(cur.para, row);
    }
    // Nearest paragraph in that direction that has any laid-out words;
    // use its last (↑) or first (↓) row containing a word.
    let mut paras: Vec<usize> = positions
        .iter()
        .filter_map(|p| *p)
        .filter(|p| {
            if up {
                p.para < cur.para
            } else {
                p.para > cur.para
            }
        })
        .map(|p| p.para)
        .collect();
    paras.sort_unstable();
    paras.dedup();
    let para = if up { paras.last() } else { paras.first() }.copied()?;
    let row = positions
        .iter()
        .filter_map(|p| *p)
        .filter(|p| p.para == para)
        .map(|p| p.row)
        .reduce(|a, b| if up { a.max(b) } else { a.min(b) })?;
    closest_in_row(para, row)
}

/// Text for the m/y/Ctrl+C word actions (production
/// `getSelectedReaderActionText`): the phrase-selection token texts when
/// a phrase is active, else the current word token's text.
fn selected_action_text(
    app: &WordHunterApp,
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
) -> Option<String> {
    let current = resolve_current_ordinal(app, word_positions, tokenized)?;
    if let Some(anchor) = app.reader.phrase_anchor {
        let (lo, hi) = (anchor.min(current), anchor.max(current));
        if hi < word_positions.len() {
            let text: Vec<&str> = (lo..=hi)
                .map(|ordinal| {
                    let (p_idx, t_idx) = word_positions[ordinal];
                    tokenized[p_idx][t_idx].text.as_str()
                })
                .collect();
            let text = text.join(" ");
            if !text.trim().is_empty() {
                return Some(text);
            }
        }
    }
    let (p_idx, t_idx) = word_positions[current];
    Some(tokenized[p_idx][t_idx].text.clone())
}

/// YouGlish language names, copied from production youglish.ts
/// (`getYouglishLang`); unknown codes fall back to "english".
fn youglish_lang_name(lang: &str) -> &'static str {
    match lang {
        "en" => "english",
        "de" => "german",
        "es" => "spanish",
        "it" => "italian",
        "fr" => "french",
        "pl" => "polish",
        "ru" => "russian",
        "uk" => "ukrainian",
        "ja" => "japanese",
        "zh" => "chinese",
        "la" => "latin",
        "grc" => "greek",
        _ => "english",
    }
}

/// The ordinal keyboard navigation should continue from: the stored
/// `nav_ordinal` while it still points at the selected word (it can go
/// stale when another text is opened or the selection changes elsewhere),
/// otherwise the selected word's first occurrence.
fn resolve_current_ordinal(
    app: &WordHunterApp,
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
) -> Option<usize> {
    let count = word_positions.len();
    if let Some((_, end)) = app.reader.transient_range {
        if end < count {
            return Some(end);
        }
    }
    let first_selected = app.selected_word_key.as_deref().and_then(|selected| {
        word_positions.iter().position(|&(p_idx, t_idx)| {
            let tok = &tokenized[p_idx][t_idx];
            tok.key.as_deref() == Some(selected) || tok.phrase_key.as_deref() == Some(selected)
        })
    });
    app.reader
        .nav_ordinal
        .filter(|&ordinal| {
            ordinal < count
                && app.selected_word_key.as_deref().map_or(true, |selected| {
                    let (p_idx, t_idx) = word_positions[ordinal];
                    let tok = &tokenized[p_idx][t_idx];
                    tok.key.as_deref() == Some(selected)
                        || tok.phrase_key.as_deref() == Some(selected)
                })
        })
        .or(first_selected)
}

/// Switch the open reader text cleanly, flushing pending scroll saves,
/// stopping Read-Aloud TTS, and clearing selection/find/layout caches.
fn switch_reader_text(app: &mut WordHunterApp, target_id: String) {
    if app.reader.scroll_save_due.take().is_some() {
        app.save_without_vocab_rev();
        let _ = app.store.save_ui_state(&app.ui_state);
    }
    stop_tts(app);
    app.selected_word_key = None;
    app.selected_text_id = Some(target_id);
    app.reader.nav_ordinal = None;
    app.reader.phrase_anchor = None;
    app.reader.find_open = false;
    app.reader.clear_selection_and_caches();
}

/// One-step word navigation (←/→ keys and the toolbar ‹/› buttons):
/// clears any phrase selection and selects the next/previous word token
/// relative to the current one, clamped at both ends.
#[allow(clippy::too_many_arguments)]
fn step_word_nav(
    app: &mut WordHunterApp,
    text_id: &str,
    title: &str,
    lang: &str,
    paragraphs: &[&str],
    paragraph_char_offsets: &[usize],
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
    dir: i32,
    select_target: bool,
) {
    let count = word_positions.len();
    if count == 0 {
        return;
    }
    app.reader.phrase_anchor = None;
    app.reader.transient_range = None;
    let current = resolve_current_ordinal(app, word_positions, tokenized);
    let new_ordinal = if dir > 0 {
        current.map_or(0, |c| (c + 1).min(count - 1))
    } else {
        current.map_or(count - 1, |c| c.saturating_sub(1))
    };
    if select_target {
        select_ordinal(
            app,
            text_id,
            title,
            lang,
            paragraphs,
            paragraph_char_offsets,
            word_positions,
            tokenized,
            new_ordinal,
        );
    } else {
        focus_ordinal(
            app,
            text_id,
            title,
            lang,
            paragraphs,
            paragraph_char_offsets,
            word_positions,
            tokenized,
            new_ordinal,
            true,
        );
    }
}

/// Change the word-pagination page (production `applyReaderPage`):
/// clamps to the valid range, clears the word selection, moves the
/// saved reading position to the page's first word, and scrolls it
/// into view on the next render.
fn apply_reader_page(
    app: &mut WordHunterApp,
    text_id: &str,
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
    paragraph_char_offsets: &[usize],
    next_page: usize,
) {
    let wpp = crate::model::effective_words_per_page(app.data.prefs.words_per_page).max(1) as usize;
    let total_pages = word_positions.len().div_ceil(wpp).max(1);
    let next_page = next_page.clamp(1, total_pages);
    if next_page == app.reader.page && app.reader.page_text_id.as_deref() == Some(text_id) {
        return;
    }
    app.reader.page = next_page;
    app.reader.page_text_id = Some(text_id.to_string());
    app.reader.page_wpp = wpp as i64;
    app.selected_word_key = None;
    app.reader.nav_ordinal = None;
    app.reader.review_revealed_for = None;
    app.reader.review_completed_for = None;
    app.reader.phrase_anchor = None;
    app.reader.transient_range = None;
    let start_word = (next_page - 1) * wpp;
    if let Some(&(p_idx, t_idx)) = word_positions.get(start_word) {
        app.reader.nav_scroll_para = Some(p_idx);
        let pos = paragraph_char_offsets[p_idx] + tokenized[p_idx][t_idx].char_start;
        app.reader.position_chars = pos;
        app.data.update_text_position(text_id, pos);
        app.ui_state.reader_scrolls.insert(
            text_id.to_string(),
            crate::store::ReaderScrollAnchor {
                char_offset: pos,
                word_ordinal: Some(start_word),
                para_idx: p_idx,
                sub_para_fraction: 0.0,
                page: next_page,
            },
        );
        app.reader.last_scrolled_para = Some((text_id.to_string(), p_idx));
        app.reader.last_scrolled_sub_frac = 0.0;
        let _ = app.store.save_ui_state(&app.ui_state);
    }
    app.reader.pending_scroll_offset = Some(0.0);
    app.save();
}

fn select_ordinal(
    app: &mut WordHunterApp,
    text_id: &str,
    title: &str,
    lang: &str,
    paragraphs: &[&str],
    paragraph_char_offsets: &[usize],
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
    ordinal: usize,
) {
    // Keep the pagination page in sync with keyboard/find/bookmark
    // navigation targets (production re-derives the page on jump).
    let wpp = crate::model::effective_words_per_page(app.data.prefs.words_per_page).max(1) as usize;
    app.reader.page = ordinal / wpp + 1;
    app.reader.page_text_id = Some(text_id.to_string());
    app.reader.page_wpp = wpp as i64;
    let (p_idx, t_idx) = word_positions[ordinal];
    let token = &tokenized[p_idx][t_idx];
    let click = ClickedWord {
        token: token.text.clone(),
        paragraph: paragraphs[p_idx].to_string(),
        byte_start: token.byte_start,
        byte_end: token.byte_end,
        paragraph_char_offset: paragraph_char_offsets[p_idx],
        ordinal: Some(ordinal),
        phrase_key: None,
    };
    app.reader.nav_scroll_para = Some(p_idx);
    select_word(app, text_id, title, lang, &click);
}

fn tts_busy(app: &WordHunterApp) -> bool {
    !app.reader.tts_queue.is_empty()
        || app.reader.tts_receiver.is_some()
        || app.reader.playback.is_some()
}

/// Stop all read-aloud activity: audio, pending/in-flight synthesis and
/// highlighting (including any phrase selection).
pub(crate) fn stop_tts(app: &mut WordHunterApp) {
    app.reader.tts_player.stop();
    crate::tts::stop_word_async();
    app.reader.tts_queue.clear();
    app.reader.tts_receiver = None;
    app.reader.playback = None;
    app.reader.playback_ordinal = None;
    app.reader.playback_follow_ordinal = None;
    app.reader.playback_follow_refine = false;
    #[cfg(target_os = "android")]
    if app.reader.tts_android_active_effects {
        app.reader.tts_android_active_effects = false;
        crate::android_jni::set_keep_screen_on(false);
        crate::android_jni::dismiss_tts_notification();
    }
}

/// Compute per-token UTF-16 start offsets inside `text` by scanning forward for
/// whitespace-delimited words, fallback-spacing evenly when counts diverge.
fn compute_token_utf16_starts(text: &str, token_count: usize) -> Vec<usize> {
    if token_count == 0 {
        return Vec::new();
    }
    let mut found: Vec<usize> = Vec::new();
    let mut in_word = false;
    let mut utf16_pos = 0usize;
    for ch in text.chars() {
        let is_ws = ch.is_whitespace();
        if !is_ws && !in_word {
            found.push(utf16_pos);
            in_word = true;
        } else if is_ws {
            in_word = false;
        }
        utf16_pos += ch.len_utf16();
    }
    if found.len() == token_count {
        return found;
    }
    let total = utf16_pos.max(1);
    (0..token_count)
        .map(|i| (i * total) / token_count)
        .collect()
}

/// Queue a one-off utterance (word/phrase/sentence), replacing any current
/// read-aloud playback. Synthesis happens on a worker thread in `pump_tts`.
fn speak_single(
    app: &mut WordHunterApp,
    text: String,
    token_range: (usize, usize),
    para_idx: usize,
    lang: &str,
) {
    stop_tts(app);
    let count = token_range.1.saturating_sub(token_range.0) + 1;
    let token_utf16_starts = compute_token_utf16_starts(&text, count);
    app.reader.tts_queue.push_back(TtsJob {
        text,
        lang: lang.to_string(),
        token_range,
        para_idx,
        token_utf16_starts,
    });
}

/// Split text longer than `max_chars` at whitespace boundaries for Android TTS (4000 limit).
fn split_tts_chunk(text: &str, max_chars: usize) -> Vec<String> {
    if text.chars().count() <= max_chars {
        return vec![text.to_string()];
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_len = 0usize;
    for word in text.split_whitespace() {
        let wlen = word.chars().count();
        if !cur.is_empty() && cur_len + 1 + wlen > max_chars {
            out.push(std::mem::take(&mut cur));
            cur_len = 0;
        }
        if !cur.is_empty() {
            cur.push(' ');
            cur_len += 1;
        }
        cur.push_str(word);
        cur_len += wlen;
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    if out.is_empty() {
        out.push(text.to_string());
    }
    out
}

/// Sentence jobs for read-aloud, starting at `start_para`: every sentence
/// of every remaining paragraph that contains at least one word token.
fn build_read_aloud_queue(
    tokenized: &[Vec<TokenInfo>],
    paragraphs: &[&str],
    lang: &str,
    start_para: usize,
) -> VecDeque<TtsJob> {
    let mut queue = VecDeque::new();
    for p_idx in start_para.min(paragraphs.len())..paragraphs.len() {
        for (start, end) in sentence_ranges(paragraphs[p_idx]) {
            let text = tokenizer::strip_format_markers(paragraphs[p_idx][start..end].trim()).plain;
            if text.is_empty() {
                continue;
            }
            let Some(token_range) = sentence_ordinal_range(&tokenized[p_idx], start, end) else {
                continue;
            };
            let chunks = split_tts_chunk(&text, 3800);
            if chunks.len() == 1 {
                let count = token_range.1.saturating_sub(token_range.0) + 1;
                let token_utf16_starts = compute_token_utf16_starts(&chunks[0], count);
                queue.push_back(TtsJob {
                    text: chunks.into_iter().next().unwrap(),
                    lang: lang.to_string(),
                    token_range,
                    para_idx: p_idx,
                    token_utf16_starts,
                });
            } else {
                let total_chars = chunks.iter().map(|c| c.chars().count().max(1)).sum::<usize>() as f32;
                let total_tokens = token_range.1.saturating_sub(token_range.0) + 1;
                let mut acc_chars = 0usize;
                for (ci, chunk) in chunks.into_iter().enumerate() {
                    let c_chars = chunk.chars().count().max(1);
                    let lo_off = ((acc_chars as f32 / total_chars) * total_tokens as f32).floor() as usize;
                    acc_chars += c_chars;
                    let hi_off = if ci == 0 && total_tokens == 1 {
                        0
                    } else {
                        (((acc_chars as f32 / total_chars) * total_tokens as f32).ceil() as usize)
                            .saturating_sub(1)
                            .max(lo_off)
                            .min(total_tokens.saturating_sub(1))
                    };
                    let sub_range = (
                        (token_range.0 + lo_off).min(token_range.1),
                        (token_range.0 + hi_off).min(token_range.1),
                    );
                    let sub_count = sub_range.1.saturating_sub(sub_range.0) + 1;
                    let token_utf16_starts = compute_token_utf16_starts(&chunk, sub_count);
                    queue.push_back(TtsJob {
                        text: chunk,
                        lang: lang.to_string(),
                        token_range: sub_range,
                        para_idx: p_idx,
                        token_utf16_starts,
                    });
                }
            }
        }
    }
    queue
}

fn sync_page_for_playback_ordinal(app: &mut WordHunterApp, ordinal: usize) {
    if app.data.prefs.reader_continuous_scroll || app.data.prefs.words_per_page >= 999_999 {
        return;
    }
    let wpp = crate::model::effective_words_per_page(app.data.prefs.words_per_page).max(1) as usize;
    let needed_page = ordinal / wpp + 1;
    if needed_page != app.reader.page {
        app.reader.page = needed_page;
        app.reader.playback_follow_refine = true;
    }
}

fn word_y_range_in_cached_entry(
    entry: &CachedParaEntry,
    tokens: &[TokenInfo],
    target_ord: usize,
) -> Option<(f32, f32)> {
    let mut seg_y = 0.0_f32;
    for seg in &entry.segments {
        match seg {
            CachedParaSegment::Image { .. } => {
                seg_y += 180.0;
            }
            CachedParaSegment::Text {
                lo,
                hi,
                seg_start_char,
                galley,
                size,
                ..
            } => {
                if let Some(tok) = tokens
                    .get(*lo..*hi)
                    .and_then(|slice| slice.iter().find(|t| t.ordinal == Some(target_ord)))
                {
                    let mut ci = *seg_start_char;
                    for (idx, placed) in galley.rows.iter().enumerate() {
                        let row_chars =
                            placed.row.glyphs.len() + usize::from(placed.ends_with_newline);
                        let is_last = idx + 1 == galley.rows.len();
                        if tok.plain_char_start < ci + row_chars || is_last {
                            let top = seg_y + placed.pos.y;
                            return Some((top, top + placed.size.y));
                        }
                        ci += row_chars;
                    }
                }
                seg_y += size.y;
            }
        }
    }
    None
}

fn read_aloud_fallback_ordinal(
    app: &WordHunterApp,
    text_id: &str,
    continuous_mode: bool,
    wpp_usize: usize,
    word_count: usize,
    tokenized: &[Vec<TokenInfo>],
    paragraph_char_offsets: &[usize],
) -> usize {
    if word_count == 0 {
        return 0;
    }
    let ord = if continuous_mode {
        app.reader
            .last_scrolled_para
            .as_ref()
            .filter(|(id, _)| id == text_id)
            .and_then(|(_, p_idx)| {
                tokenized
                    .get(*p_idx)
                    .and_then(|para| para.iter().find_map(|t| t.ordinal))
            })
            .or_else(|| {
                ordinal_for_char_offset(tokenized, paragraph_char_offsets, app.reader.position_chars)
            })
            .unwrap_or(0)
    } else {
        app.reader.page.saturating_sub(1) * wpp_usize
    };
    ord.min(word_count - 1)
}

/// Toolbar "Read aloud" / Shift+Space toggle: stop when busy, otherwise
/// queue the text from the current word's (or page's) sentence onward.
fn toggle_read_aloud(
    app: &mut WordHunterApp,
    tokenized: &[Vec<TokenInfo>],
    paragraphs: &[&str],
    lang: &str,
    fallback_ordinal: usize,
) {
    if tts_busy(app) {
        stop_tts(app);
        return;
    }
    let target_ord = app.reader.nav_ordinal.or(Some(fallback_ordinal));
    let start_para = target_ord
        .and_then(|ordinal| {
            tokenized
                .iter()
                .position(|para| para.iter().any(|t| t.ordinal == Some(ordinal)))
        })
        .unwrap_or(0);
    let mut queue = build_read_aloud_queue(tokenized, paragraphs, lang, start_para);
    // Start from the exact sentence containing the selected word rather than
    // the beginning of the paragraph.
    if let Some(ord) = target_ord {
        while queue
            .front()
            .is_some_and(|job| job.para_idx == start_para && job.token_range.1 < ord)
        {
            queue.pop_front();
        }
    }
    if queue.is_empty() {
        app.set_status("No readable sentences found in this text.");
        return;
    }
    app.reader.tts_queue = queue;
    app.reader.playback_follow_ordinal = None;
    app.reader.playback_follow_refine = true;
    #[cfg(target_os = "android")]
    if !app.reader.tts_android_active_effects {
        app.reader.tts_android_active_effects = true;
        crate::android_jni::set_keep_screen_on(true);
        let title = app
            .selected_text_id
            .as_deref()
            .and_then(|id| app.data.text(id))
            .map(|t| t.title.clone())
            .unwrap_or_else(|| "Word Hunter".to_string());
        crate::android_jni::show_tts_notification(&title);
    }
    app.set_status("Reading aloud…");
}

/// Advance read-aloud once per frame: collect finished syntheses, move the
/// read-along highlight across the playing sentence, and start the next
/// synthesis when idle. Synthesis runs on a worker thread; only playback
/// (rodio) touches the UI thread here.
fn pump_tts(app: &mut WordHunterApp, ctx: &egui::Context) {
    #[cfg(target_os = "android")]
    if crate::android_jni::consume_tts_stop_requested() {
        stop_tts(app);
        return;
    }
    if let Some(rx) = app.reader.tts_receiver.take() {
        match rx.try_recv() {
            Ok(Ok(audio)) => {
                let TtsAudio { mp3, job, timings } = audio;
                match app.reader.tts_player.play(mp3) {
                    Ok(duration) => {
                        app.reader.playback_ordinal = Some(job.token_range.0);
                        app.reader.playback_follow_refine = true;
                        sync_page_for_playback_ordinal(app, job.token_range.0);
                        app.reader.playback = Some(Playback {
                            started: Instant::now(),
                            duration,
                            token_range: job.token_range,
                            timings,
                            text_utf16_len: job.text.encode_utf16().count(),
                            token_utf16_starts: job.token_utf16_starts,
                            rate_factor: crate::tts::tts_rate_factor(&app.data.prefs.tts_rate),
                        });
                    }
                    Err(error) => {
                        app.set_status(format!("Text-to-speech failed: {error}"));
                        stop_tts(app);
                        return;
                    }
                }
            }
            Ok(Err(error)) => {
                app.set_status(format!("Text-to-speech failed: {error}"));
                stop_tts(app);
                return;
            }
            Err(mpsc::TryRecvError::Empty) => {
                app.reader.tts_receiver = Some(rx);
            }
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
    }

    // Read-along highlighting. With Edge word timings, the highlighted
    // token is the one whose timing window contains the elapsed time:
    // timings[i] is the i-th spoken word of the sentence, mapped onto
    // the sentence's token ordinal range by word order (clamped when
    // the tokenizer and the TTS segmenter disagree on the count). The
    // last started timing stays current during gaps between words.
    // Without timings (empty vec), keep interpolating elapsed/duration.
    // Finish when the rodio duration elapsed (or, with an unknown
    // duration, when the sink runs empty) — unchanged either way.
    let mut next_ordinal: Option<Option<usize>> = None;
    if let Some(playback) = app.reader.playback.as_ref() {
        let elapsed = playback.started.elapsed();
        let elapsed_secs = elapsed.as_secs_f32();
        let finished = {
            #[cfg(target_os = "android")]
            {
                elapsed_secs > 0.3 && !crate::android_jni::is_tts_speaking_android()
            }
            #[cfg(not(target_os = "android"))]
            {
                let safety_cap = playback.duration.max(4.0) * 3.0 + 10.0;
                (elapsed_secs > 0.15 && !app.reader.tts_player.is_playing())
                    || elapsed_secs > safety_cap
            }
        };
        if finished {
            next_ordinal = Some(None);
        } else {
            let (lo, hi) = playback.token_range;
            let len = (hi - lo + 1).max(1);
            let current = if !playback.timings.is_empty() {
                let index = playback
                    .timings
                    .iter()
                    .rposition(|timing| timing.offset <= elapsed)
                    .unwrap_or(0);
                lo + index.min(len - 1)
            } else {
                #[cfg(target_os = "android")]
                {
                    if let Some((start, _end)) = crate::android_jni::get_tts_range() {
                        if !playback.token_utf16_starts.is_empty() {
                            let idx = playback
                                .token_utf16_starts
                                .partition_point(|&s| s <= start)
                                .saturating_sub(1);
                            lo + idx.min(len - 1)
                        } else if playback.text_utf16_len > 0 {
                            let frac =
                                (start as f32 / playback.text_utf16_len as f32).clamp(0.0, 1.0);
                            lo + ((frac * len as f32) as usize).min(len - 1)
                        } else {
                            lo
                        }
                    } else {
                        let frac = (elapsed_secs * 14.0 * playback.rate_factor
                            / playback.text_utf16_len.max(1) as f32)
                            .clamp(0.0, 1.0);
                        lo + ((frac * len as f32) as usize).min(len - 1)
                    }
                }
                #[cfg(not(target_os = "android"))]
                {
                    let frac = if playback.duration > 0.0 {
                        (elapsed_secs / playback.duration).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    lo + ((frac * len as f32) as usize).min(len - 1)
                }
            };
            next_ordinal = Some(Some(current));
        }
    }
    match next_ordinal {
        Some(None) => {
            app.reader.playback = None;
            app.reader.playback_ordinal = None;
            app.reader.playback_follow_ordinal = None;
            app.reader.playback_follow_refine = false;
        }
        Some(Some(current)) => {
            app.reader.playback_ordinal = Some(current);
            sync_page_for_playback_ordinal(app, current);
        }
        None => {}
    }

    if app.reader.playback.is_none() && app.reader.tts_receiver.is_none() {
        if let Some(job) = app.reader.tts_queue.pop_front() {
            #[cfg(not(target_os = "android"))]
            {
                let tts_cfg = crate::tts::TtsConfig::from_prefs(&app.data.prefs);
                // 1-sentence lookahead prefetch into LRU cache for gapless Read-Aloud transitions.
                if let Some(next_job) = app.reader.tts_queue.front() {
                    crate::tts::prefetch_with_config(
                        next_job.text.clone(),
                        next_job.lang.clone(),
                        tts_cfg.clone(),
                    );
                }
                let (tx, rx) = mpsc::channel();
                app.reader.tts_receiver = Some(rx);
                std::thread::spawn(move || {
                    let text = job.text.clone();
                    let lang = job.lang.clone();
                    let result = crate::tts::synthesize_with_config(&text, &lang, &tts_cfg)
                        .map(|(mp3, timings)| TtsAudio { mp3, job, timings });
                    let _ = tx.send(result);
                });
            }
            #[cfg(target_os = "android")]
            {
                match crate::tts::speak_android(&job.text, &job.lang, &app.data.prefs.tts_rate) {
                    Ok(()) => {
                        app.reader.playback_ordinal = Some(job.token_range.0);
                        app.reader.playback_follow_refine = true;
                        sync_page_for_playback_ordinal(app, job.token_range.0);
                        app.reader.playback = Some(Playback {
                            started: Instant::now(),
                            duration: 0.0,
                            token_range: job.token_range,
                            timings: Vec::new(),
                            text_utf16_len: job.text.encode_utf16().count(),
                            token_utf16_starts: job.token_utf16_starts,
                            rate_factor: crate::tts::tts_rate_factor(&app.data.prefs.tts_rate),
                        });
                    }
                    Err(error) => {
                        app.set_status(format!("Text-to-speech failed: {error}"));
                        stop_tts(app);
                        return;
                    }
                }
            }
        }
    }

    if app.reader.playback.is_none()
        && app.reader.tts_receiver.is_none()
        && app.reader.tts_queue.is_empty()
    {
        #[cfg(target_os = "android")]
        if app.reader.tts_android_active_effects {
            app.reader.tts_android_active_effects = false;
            crate::android_jni::set_keep_screen_on(false);
            crate::android_jni::dismiss_tts_notification();
        }
    }
    if app.reader.tts_receiver.is_some()
        || app.reader.playback.is_some()
        || !app.reader.tts_queue.is_empty()
    {
        ctx.request_repaint_after_secs(0.05);
    }
}

fn select_word(
    app: &mut WordHunterApp,
    text_id: &str,
    text_title: &str,
    lang: &str,
    click: &ClickedWord,
) {
    let key = tokenizer::vocabulary_word_key(&click.token, lang);
    // Capture the previous selection for auto-TTS dedupe (production
    // dedupes by word|wordIndex): re-selecting the same token does
    // not re-speak.
    let prev_key = app.selected_word_key.clone();
    let prev_ordinal = app.reader.nav_ordinal;
    let selection_changed =
        prev_key.as_deref() != Some(key.as_str()) || prev_ordinal != click.ordinal;
    if prev_key.as_deref() != Some(key.as_str()) {
        app.reader.ai_text = None;
        app.reader.ai_for_key = None;
        app.reader.ai_for_lang = None;
        app.reader.context_tx_gen = app.reader.context_tx_gen.wrapping_add(1);
        app.reader.context_translation = None;
        app.reader.context_translation_error = None;
        app.reader.context_translating_for = None;
        app.reader.context_tx_rx = None;
    }
    app.selected_word_key = Some(key.clone());
    // A new selection invalidates any armed two-press `x` confirmation.
    app.reader.pending_delete_key = None;
    // In-text review starts unrevealed for every new selection.
    app.reader.review_revealed_for = None;
    app.reader.review_completed_for = None;
    app.reader.ai_note_choice = None;
    // Respect desktop hidden Word Panel preference (only auto-open on mobile sheet).
    if cfg!(target_os = "android") || app.data.prefs.reader_word_panel_visible {
        app.reader.show_word_panel = true;
    }
    app.reader.position_chars = click.paragraph_char_offset;
    if let Some(ordinal) = click.ordinal {
        app.reader.nav_ordinal = Some(ordinal);
    }

    let extracted_sentence = tokenizer::strip_format_markers(&extract_sentence(
        &click.paragraph,
        click.byte_start,
        click.byte_end,
    ))
    .plain;
    let profile = app
        .data
        .profiles
        .entry(lang.to_string())
        .or_insert_with(|| Profile::new(lang, lang));
    let fresh_entry = !profile.vocab.contains_key(&key);
    let mut context_changed = false;
    if fresh_entry {
        let now = crate::model::now_iso();
        let mut entry = WordEntry {
            word: click.token.clone(),
            status: VocabStatus::New,
            source_title: text_title.to_string(),
            added_at: now.clone(),
            updated_at: now,
            next_date: crate::model::today_iso(),
            ..WordEntry::default()
        };
        entry.record_context(&extracted_sentence);
        profile.vocab.insert(key.clone(), entry);
    } else if let Some(entry) = profile.vocab.get_mut(&key) {
        if entry.record_context(&extracted_sentence) {
            entry.updated_at = crate::model::now_iso();
            context_changed = true;
        }
        if entry.source_title.trim().is_empty() && !text_title.trim().is_empty() {
            entry.source_title = text_title.to_string();
        }
    }
    // autoLearnOnClick (production vocab-actions): a freshly created
    // entry goes straight to Learning so it feeds the review queue.
    if fresh_entry && app.data.prefs.auto_learn_on_click {
        if let Some(entry) = profile.vocab.get_mut(&key) {
            srs::set_entry_status(entry, VocabStatus::Learning);
        }
    }
    // Auto-TTS headword snapshot (taken before queue_auto_translate
    // reborrows `app`): production speaks `formatHeadword(word,
    // article)` on selection change (dedupe by word|wordIndex).
    let auto_tts_headword = if selection_changed && app.data.prefs.auto_tts_on_word_focus {
        Some(
            profile
                .vocab
                .get(&key)
                .map(|entry| crate::views::flashcards::format_headword(&entry.word, &entry.article))
                .unwrap_or_else(|| click.token.clone()),
        )
    } else {
        None
    };
    // Auto-translate a newly created entry (or an existing one whose
    // translation is still empty) when the pref is on; consumed by the
    // `show()` poll on this/next frame.
    queue_auto_translate(app, lang, &key);

    // Auto-TTS on focus via shared cancellable worker (respects privacy gate).
    if let Some(headword) = auto_tts_headword {
        let tts_lang = tts_lang_for_book(lang, &app.data.prefs);
        #[cfg(not(target_os = "android"))]
        {
            stop_tts(app);
            let tts_cfg = crate::tts::TtsConfig::from_prefs(&app.data.prefs);
            crate::tts::speak_word_with_config(headword, tts_lang, tts_cfg);
        }
        #[cfg(target_os = "android")]
        {
            // Android TextToSpeech is local on-device, so keep it active even before online consent.
            stop_tts(app);
            let _ = crate::tts::speak_android(&headword, &tts_lang, &app.data.prefs.tts_rate);
        }
    }

    app.data
        .update_text_position(text_id, click.paragraph_char_offset);
    if fresh_entry || context_changed {
        app.save();
    } else {
        app.reader.scroll_save_due =
            Some(Instant::now() + std::time::Duration::from_millis(1200));
    }
    // Match Tauri: selecting a word updates the panel quietly with no noisy toast.
}

/// Word-panel action-row icons (production uses Lucide; these painter
/// stand-ins keep the same visual weight at 38px button size).
#[derive(Debug, Clone, Copy)]
enum PanelActionIcon {
    Dictionary,
    Speaker,
    YouGlish,
    Copy,
    Edit,
    Delete,
}

fn paint_panel_action_icon(
    painter: &egui::Painter,
    rect: egui::Rect,
    icon: PanelActionIcon,
    color: egui::Color32,
) {
    let svg_icon = match icon {
        PanelActionIcon::Dictionary => crate::svg_assets::UiIcon::Book,
        PanelActionIcon::Speaker => crate::svg_assets::UiIcon::Speaker,
        PanelActionIcon::Delete => crate::svg_assets::UiIcon::Trash,
        PanelActionIcon::YouGlish => crate::svg_assets::UiIcon::Video,
        PanelActionIcon::Copy => crate::svg_assets::UiIcon::Copy,
        PanelActionIcon::Edit => crate::svg_assets::UiIcon::Edit,
    };
    crate::svg_assets::paint_icon_at(painter.ctx(), painter, rect.center(), 17.0, svg_icon, color);
}

#[derive(Debug, Clone, Copy)]
enum ToolbarIcon {
    EyeOff,
    Bookmark,
    Search,
}

fn paint_toolbar_icon(
    painter: &egui::Painter,
    rect: egui::Rect,
    icon: ToolbarIcon,
    color: egui::Color32,
) {
    let svg_icon = match icon {
        ToolbarIcon::EyeOff => crate::svg_assets::UiIcon::EyeOff,
        ToolbarIcon::Bookmark => crate::svg_assets::UiIcon::Bookmark,
        ToolbarIcon::Search => crate::svg_assets::UiIcon::Search,
    };
    crate::svg_assets::paint_icon_at(painter.ctx(), painter, rect.center(), 16.0, svg_icon, color);
}

fn paint_keycap(ui: &mut egui::Ui, tokens: &crate::app::ThemeTokens, label: &str) {
    egui::Frame::new()
        .fill(crate::app::glass_keycap_fill(tokens))
        .stroke(crate::app::glass_card_stroke(tokens))
        .corner_radius(egui::CornerRadius::same(if tokens.glass { 5 } else { 3 }))
        .inner_margin(egui::Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(label).size(10.0).color(tokens.muted));
        });
}

/// One word-panel action button with its painted icon and optional shortcut badge.
fn panel_action_button(
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    icon: PanelActionIcon,
    hover: &str,
    btn_width: f32,
    compact_mode: bool,
) -> egui::Response {
    let kbd = if compact_mode {
        None
    } else {
        match icon {
            PanelActionIcon::Dictionary => Some("M"),
            PanelActionIcon::Speaker => Some("Space"),
            PanelActionIcon::YouGlish => Some("Y"),
            PanelActionIcon::Delete => Some("X"),
            _ => None,
        }
    };
    let btn_h = if compact_mode { 44.0 } else { 38.0 };
    let response = ui
        .add(
            egui::Button::new("")
                .fill(if tokens.glass {
                    crate::app::glass_control_fill(tokens, false, false)
                } else {
                    tokens.panel
                })
                .stroke(if tokens.glass {
                    crate::app::glass_control_stroke(tokens, false, false)
                } else {
                    egui::Stroke::new(1.0, tokens.line)
                })
                .corner_radius(egui::CornerRadius::same(if tokens.glass { 8 } else { 6 }))
                .min_size(egui::vec2(btn_width, btn_h)),
        )
        .on_hover_text(hover);
    let fg = if response.hovered() && matches!(icon, PanelActionIcon::Delete) {
        tokens.red
    } else {
        tokens.ink
    };
    let mut show_kbd_badge = false;
    let mut kbd_galley_w = 0.0_f32;
    if let Some(badge) = kbd {
        let g = ui.painter().layout_no_wrap(
            badge.to_string(),
            egui::FontId::proportional(10.0),
            tokens.muted,
        );
        let bw = g.size().x + 9.0;
        if btn_width >= 30.0 + bw + 12.0 {
            show_kbd_badge = true;
            kbd_galley_w = bw;
        }
    }
    if show_kbd_badge {
        if let Some(badge) = kbd {
            let icon_rect = egui::Rect::from_min_size(
                egui::pos2(response.rect.left() + 6.0, response.rect.top()),
                egui::vec2(24.0, response.rect.height()),
            );
            paint_panel_action_icon(ui.painter(), icon_rect, icon, fg);
            let br = egui::Rect::from_min_max(
                egui::pos2(
                    response.rect.right() - 6.0 - kbd_galley_w,
                    response.rect.center().y - 9.0,
                ),
                egui::pos2(response.rect.right() - 6.0, response.rect.center().y + 9.0),
            );
            ui.painter().rect_filled(
                br,
                egui::CornerRadius::same(4),
                tokens.ink.gamma_multiply(0.10),
            );
            ui.painter().text(
                br.center(),
                egui::Align2::CENTER_CENTER,
                badge,
                egui::FontId::proportional(10.0),
                tokens.muted,
            );
        }
    } else {
        let icon_sz = if compact_mode { 19.0 } else { 17.0 };
        let svg_icon = match icon {
            PanelActionIcon::Dictionary => crate::svg_assets::UiIcon::Book,
            PanelActionIcon::Speaker => crate::svg_assets::UiIcon::Speaker,
            PanelActionIcon::Delete => crate::svg_assets::UiIcon::Trash,
            PanelActionIcon::YouGlish => crate::svg_assets::UiIcon::Video,
            PanelActionIcon::Copy => crate::svg_assets::UiIcon::Copy,
            PanelActionIcon::Edit => crate::svg_assets::UiIcon::Edit,
        };
        crate::svg_assets::paint_icon_at(
            ui.ctx(),
            ui.painter(),
            response.rect.center(),
            icon_sz,
            svg_icon,
            fg,
        );
    }
    response
}

fn show_word_panel_with_sticky_header(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    lang: &str,
    text_title: &str,
    paragraphs: &[&str],
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
    max_total_h: f32,
    scroll_salt: &str,
    disable_drag_scroll: bool,
    compact_mode: bool,
) {
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    let key_changed = app.reader.last_word_panel_key != app.selected_word_key;
    if key_changed {
        app.reader.last_word_panel_key = app.selected_word_key.clone();
    }
    let Some(key) = app.selected_word_key.clone() else {
        show_word_panel(
            app,
            ui,
            lang,
            text_title,
            paragraphs,
            word_positions,
            tokenized,
            compact_mode,
        );
        return;
    };
    let header_snap = app
        .data
        .profiles
        .get(lang)
        .and_then(|p| p.vocab.get(&key))
        .map(|e| {
            let status_key = match e.status {
                VocabStatus::New => "vocab.statusNew",
                VocabStatus::Learning => "vocab.statusLearning",
                VocabStatus::Known => "vocab.statusKnown",
                VocabStatus::Ignored => "vocab.statusIgnored",
            };
            (
                app.t(status_key),
                crate::views::flashcards::format_headword(&e.word, &e.article),
            )
        });
    let mut header_h = 0.0_f32;
    if let Some((status_text, headword)) = header_snap {
        let top_y = ui.cursor().top();
        let mut close_panel_word = false;
        let headword_sz = if compact_mode { 32.0 } else { 28.0 };
        let close_sz = if compact_mode { 36.0 } else { 30.0 };
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(
                    egui::RichText::new(status_text.to_uppercase())
                        .font(crate::app::semibold_font(12.0, &app.data.prefs.theme))
                        .color(tokens.muted),
                );
                ui.label(
                    egui::RichText::new(headword)
                        .font(crate::app::heading_font(headword_sz, &app.data.prefs.theme))
                        .color(tokens.ink),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                let close_resp = ui
                    .add(
                        egui::Button::new("")
                            .corner_radius(egui::CornerRadius::same((close_sz * 0.5) as u8))
                            .min_size(egui::vec2(close_sz, close_sz))
                            .fill(if tokens.glass {
                                crate::app::glass_control_fill(&tokens, false, false)
                            } else {
                                tokens.panel
                            })
                            .stroke(if tokens.glass {
                                crate::app::glass_control_stroke(&tokens, false, false)
                            } else {
                                egui::Stroke::new(1.0, tokens.line)
                            }),
                    )
                    .on_hover_text("Close word panel");
                crate::svg_assets::paint_icon_at(
                    ui.ctx(),
                    ui.painter(),
                    close_resp.rect.center(),
                    if compact_mode { 16.0 } else { 14.0 },
                    crate::svg_assets::UiIcon::X,
                    tokens.ink,
                );
                if close_resp.clicked() {
                    close_panel_word = true;
                }
            });
        });
        if close_panel_word {
            app.selected_word_key = None;
            app.reader.transient_range = None;
            app.reader.phrase_anchor = None;
            return;
        }
        show_pdf_quick_word_bar(app, ui, &tokens, compact_mode);
        ui.add_space(if compact_mode { 12.0 } else { 10.0 });
        header_h = (ui.cursor().top() - top_y).max(0.0);
    }
    let mut body_max_h = (max_total_h - header_h).max(0.0);
    let has_word_or_phrase =
        app.selected_word_key.is_some() || app.reader.transient_range.is_some();
    if !has_word_or_phrase && scroll_salt != "reader-word-panel-scroll" {
        show_word_panel(
            app,
            ui,
            lang,
            text_title,
            paragraphs,
            word_positions,
            tokenized,
            compact_mode,
        );
        return;
    }
    if body_max_h <= 1.0 {
        if ui.ctx().egui_wants_keyboard_input() {
            // Never skip rendering the panel body while a TextEdit inside it
            // holds focus (doing so would drop focus and dismiss Android IME).
            body_max_h = 64.0;
        } else {
            if scroll_salt == "reader-word-panel-scroll" {
                app.reader.pocket_sheet_scroll_y = 0.0;
                app.reader.pocket_sheet_scroll_max_y = 0.0;
            }
            return;
        }
    }
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt(scroll_salt)
        .min_scrolled_height(body_max_h)
        .max_height(body_max_h)
        .auto_shrink([false, false]);
    if disable_drag_scroll {
        scroll = scroll.scroll_source(egui::scroll_area::ScrollSource {
            drag: egui::scroll_area::DragScroll::Never,
            ..Default::default()
        });
    }
    if key_changed {
        scroll = scroll.vertical_scroll_offset(0.0);
    }
    let out = scroll.show(ui, |ui| {
        show_word_panel(
            app,
            ui,
            lang,
            text_title,
            paragraphs,
            word_positions,
            tokenized,
            compact_mode,
        );
        crate::app::scroll_focused_into_view(ui, app.ime_scroll_needed);
    });
    if scroll_salt == "reader-word-panel-scroll" {
        app.reader.pocket_sheet_scroll_y = out.state.clamped_offset().y;
        app.reader.pocket_sheet_scroll_max_y =
            (out.content_size.y - out.inner_rect.height()).max(0.0);
    }
}

fn render_shortcuts_card(
    ui: &mut egui::Ui,
    theme_tokens: &crate::app::ThemeTokens,
    panel_inner_w: f32,
    expanded: bool,
) -> bool {
    let mut toggled = false;
    let sc_resp = crate::app::card_frame(theme_tokens, 8, egui::Margin::symmetric(14, 7))
        .outer_margin(egui::Margin::ZERO)
        .show(ui, |ui| {
            ui.set_width(panel_inner_w);
            ui.set_max_width(panel_inner_w);
            let toggle_resp = ui
                .horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("KEYBOARD SHORTCUTS")
                            .size(10.5)
                            .strong()
                            .color(theme_tokens.muted),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        crate::svg_assets::inline_icon(
                            ui,
                            14.0,
                            if expanded {
                                crate::svg_assets::UiIcon::ChevronDown
                            } else {
                                crate::svg_assets::UiIcon::ChevronRight
                            },
                            theme_tokens.muted,
                        );
                    });
                })
                .response
                .interact(egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if toggle_resp.clicked() {
                toggled = true;
            }
            if expanded {
                ui.add_space(6.0);
                let hint_cell = |ui: &mut egui::Ui, keys: &[&str], desc: &str| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        for (i, k) in keys.iter().enumerate() {
                            if i > 0 {
                                ui.label(
                                    egui::RichText::new("+")
                                        .size(9.0)
                                        .color(theme_tokens.muted),
                                );
                            }
                            paint_keycap(ui, theme_tokens, k);
                        }
                        ui.label(
                            egui::RichText::new(desc)
                                .size(10.5)
                                .color(theme_tokens.muted),
                        );
                    });
                };
                ui.columns(2, |cols| {
                    cols[0].spacing_mut().item_spacing.y = 3.0;
                    cols[1].spacing_mut().item_spacing.y = 3.0;
                    hint_cell(&mut cols[0], &["←/→"], "navigate");
                    hint_cell(&mut cols[1], &["1–4"], "set status");
                    hint_cell(&mut cols[0], &["Space"], "speak word");
                    hint_cell(&mut cols[1], &["Ctrl+Space"], "sentence");
                    hint_cell(&mut cols[0], &["B"], "bookmark");
                    hint_cell(&mut cols[1], &["I"], "add image");
                    hint_cell(&mut cols[0], &["Ctrl+C"], "copy");
                    hint_cell(&mut cols[1], &["F6"], "switch panel");
                });
            }
        });
    crate::app::paint_glass_sheen(ui.painter(), sc_resp.response.rect, 10, theme_tokens);
    toggled
}

fn show_word_panel(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    lang: &str,
    text_title: &str,
    paragraphs: &[&str],
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
    compact_mode: bool,
) {
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    // Consume keyboard focus / AI-explain requests even on the early
    // return below, so they cannot fire stale on a later selection.
    let focus_field = app.reader.focus_field.take();
    let ai_explain_pending = app.reader.ai_explain_pending;
    app.reader.ai_explain_pending = false;
    // Non-polluting transient multi-word phrase banner (Save / Auto-translate / Clear).
    if let Some((ra, rb)) = app.reader.transient_range {
        let lo = ra.min(rb).min(word_positions.len().saturating_sub(1));
        let hi = ra.max(rb).min(word_positions.len().saturating_sub(1));
        if lo < hi && !word_positions.is_empty() {
            let mut phrase_words = Vec::new();
            for ord in lo..=hi {
                let (p_i, t_i) = word_positions[ord];
                if let Some(tok) = tokenized.get(p_i).and_then(|p| p.get(t_i)) {
                    phrase_words.push(tok.text.clone());
                }
            }
            let phrase_text = phrase_words.join(" ");
            let mut save_phrase = false;
            let mut tx_phrase = false;
            let mut clear_phrase = false;
            egui::Frame::new()
                .fill(tokens.accent.gamma_multiply(0.14))
                .stroke(egui::Stroke::new(1.0, tokens.accent.gamma_multiply(0.55)))
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new("Selected phrase (not saved yet)")
                            .small()
                            .strong()
                            .color(tokens.accent),
                    );
                    ui.label(egui::RichText::new(&phrase_text).strong().color(tokens.ink));
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.small_button("Save (Learning)").clicked() {
                            save_phrase = true;
                        }
                        if ui.small_button("Save & Translate").clicked() {
                            save_phrase = true;
                            tx_phrase = true;
                        }
                        if ui.small_button("Clear").clicked() {
                            clear_phrase = true;
                        }
                    });
                });
            ui.add_space(6.0);
            if clear_phrase {
                app.reader.transient_range = None;
                app.reader.phrase_anchor = None;
            } else if save_phrase {
                let p_key = tokenizer::vocabulary_word_key(&phrase_text, lang);
                if !p_key.is_empty() {
                    let extracted_ctx = word_positions.get(lo).and_then(|&(p_i, t_lo)| {
                        let para = paragraphs.get(p_i)?;
                        let tok_lo = tokenized.get(p_i)?.get(t_lo)?;
                        let tok_hi = word_positions
                            .get(hi)
                            .filter(|&&(hp, _)| hp == p_i)
                            .and_then(|&(_, t_hi)| tokenized.get(p_i)?.get(t_hi))
                            .unwrap_or(tok_lo);
                        Some(
                            tokenizer::strip_format_markers(&extract_sentence(
                                para,
                                tok_lo.byte_start,
                                tok_hi.byte_end,
                            ))
                            .plain,
                        )
                    });
                    let entry = app
                        .data
                        .profiles
                        .entry(lang.to_string())
                        .or_insert_with(|| crate::model::Profile::new(lang, lang))
                        .vocab
                        .entry(p_key.clone())
                        .or_insert_with(|| {
                            let mut e = WordEntry::default();
                            e.word = phrase_text.clone();
                            e.added_at = crate::model::now_iso();
                            e.next_date = crate::model::today_iso();
                            e
                        });
                    entry.word = phrase_text.clone();
                    if entry.source_title.trim().is_empty() && !text_title.trim().is_empty() {
                        entry.source_title = text_title.to_string();
                    }
                    if let Some(ctx) = extracted_ctx.as_deref() {
                        entry.record_context(ctx);
                    }
                    srs::set_entry_status(entry, VocabStatus::Learning);
                    entry.updated_at = crate::model::now_iso();
                    app.selected_word_key = Some(p_key.clone());
                    app.reader.transient_range = None;
                    app.reader.phrase_anchor = None;
                    app.save();
                    if app.data.prefs.status_sounds_enabled {
                        crate::tts::play_status_sound(VocabStatus::Learning);
                    }
                    if tx_phrase {
                        spawn_translate(app, lang, &p_key, &phrase_text, true);
                    }
                }
            }
        }
    }
    let Some(key) = app.selected_word_key.clone() else {
        // No selection yet (production placeholder panel).
        ui.label(
            egui::RichText::new("LEARNING")
                .small()
                .strong()
                .color(tokens.muted),
        );
        ui.add(
            egui::Label::new(
                egui::RichText::new(app.t("reader.wordPanelHeading")).color(tokens.muted),
            )
            .wrap(),
        );
        return;
    };

    // Strings and prefs needed while the entry is borrowed mutably
    // (calling `app.t`/`app.save` during that borrow would conflict).
    let translation_label = app.t("reader.translationLabel");
    let translation_placeholder = app.t("reader.translationPlaceholder");
    let auto_translate_label = app.t("settings.autoTranslate");
    let translate_context_label = app.t("reader.translateContext");
    let context_translation_label = app.t("reader.contextTranslationLabel");
    let translating_label = app.t("translator.translating");
    let note_label = app.t("reader.noteLabel");
    let no_context_label = app.t("reader.noContext");
    let status_labels = [
        app.t("vocab.statusNew"),
        app.t("vocab.statusLearning"),
        app.t("vocab.statusKnown"),
        app.t("vocab.statusIgnored"),
    ];
    let dictionary_template = {
        let url = app.data.prefs.dictionary_url.clone();
        if url.is_empty() {
            "https://en.wiktionary.org/wiki/{{word}}".to_string()
        } else {
            url
        }
    };
    let smart_article_button = app.t("reader.smartSuggestArticleBtn");
    let srs_algorithm = app.data.prefs.srs_algorithm.clone();
    let ai_endpoint = app.data.prefs.ai_endpoint.clone();
    let ai_effort = app.data.prefs.ai_explanation_effort.clone();
    let ai_model = app.data.prefs.ai_model.clone();
    let ai_api_key = app.data.prefs.ai_api_key.clone();
    let ai_loading = app.reader.ai_loading;
    let ai_text_snapshot = app.reader.ai_text.clone();
    let translate_loading_snapshot = app.reader.translate_loading;
    let in_review_mode_snapshot = app.data.prefs.in_text_review;
    let review_revealed = app.reader.review_revealed_for.as_deref() == Some(key.as_str());
    let review_completed = app.reader.review_completed_for.as_deref() == Some(key.as_str());
    let in_text_prompt_label = app.t("sm2.inTextPrompt");
    let show_answer_label = app.t("sm2.showAnswer");
    let in_text_rating_label = app.t("sm2.inTextRating");
    let in_text_recorded_label = app.t("sm2.inTextRecorded");
    let grade_labels: [String; 5] = std::array::from_fn(|i| app.t(&format!("sm2.grade{}", i + 1)));
    let review_guesses_snapshot = app.data.prefs.in_text_review_completed_guesses;
    // Selected-word panel item configuration (production
    // `selectedWordPanelItems`) + related labels/prefs, snapshotted
    // before the mutable entry borrow below.
    let panel_items =
        crate::model::normalize_word_panel_items(&app.data.prefs.selected_word_panel_items);
    let ai_auto_trigger_snapshot = app.data.prefs.ai_explanation_auto_trigger;
    let ai_configured_snapshot = app.data.prefs.ai_explanations_configured();
    let ai_note_marker = app.t("reader.aiNoteMarker");
    let ai_explain_label = app.t("reader.aiExplain");
    let article_label = app.t("reader.articleLabel");
    let article_placeholder = app.t("reader.articlePlaceholder");
    let add_image_label = app.t("vocab.addImage");
    let remove_image_label = app.t("reader.removeImage");
    let dictionary_label = app.t("settings.wordPanelItems.dictionary");
    let speech_title = app.t("reader.ttsWordTitle");
    let youglish_title = app.t("reader.youglishWordTitle");
    let copy_label = app.t("settings.wordPanelItems.copy");
    let edit_label = app.t("settings.wordPanelItems.edit");
    let remove_word_label = app.t("reader.removeWord");
    // Smart suggestion (production word-panel suggestion item) computed
    // from an owned snapshot BEFORE the mutable entry borrow below (the
    // separable-verb check scans the vocab, which cannot run while the
    // entry is borrowed mutably).
    let smart_suggestion = selected_smart_suggestion(app, lang);
    let (entry_context_snapshot, entry_title_snapshot) = selected_entry_snapshot(app, lang)
        .map(|entry| (entry.primary_context().to_string(), entry.source_title))
        .unwrap_or_default();
    let ctx_tx_loading = app.reader.context_translating_for.as_deref() == Some(key.as_str());
    let ctx_tx_text = app.reader.context_translation.clone();
    let ctx_tx_err = app.reader.context_translation_error.clone();
    let mut ctx_tx_request: Option<String> = None;

    let mut do_save = false;
    let mut panel_debounce_save = false;
    let mut cancel_ai_clicked = false;
    // Status set by the status buttons this frame (only when it differs
    // from the entry's previous status, like production `setWordStatus`).
    let mut status_sound: Option<VocabStatus> = None;
    let mut grade: Option<i32> = None;
    let mut grade_via_review = false;
    let mut reveal_requested = false;
    let mut translate_request_word: Option<String> = None;
    let mut speak_requested = false;
    let mut delete_requested = false;
    let mut dictionary_url_to_open: Option<String> = None;
    let mut quick_translate_word: Option<String> = None;
    let eff_lang = crate::model::effective_learning_language(&app.data.prefs);
    let offline_tx_active = app.data.prefs.offline_translator
        && app.data.prefs.argos_as_dict
        && matches!(
            app.data.prefs.translation_provider.as_str(),
            "offline" | "argos"
        );
    let mut image_picker_request_word: Option<String> = None;
    let mut apply_suggestion_word: Option<String> = None;
    let mut article_suggestion_to_apply: Option<(String, String)> = None;
    let mut ai_explain_request: Option<(String, String)> = None;
    // Configured action-item outcomes (copy/edit/youglish), applied
    // after the entry borrow ends like the other panel requests.
    let mut copied_word_request: Option<String> = None;
    let mut youglish_url_to_open: Option<String> = None;
    let mut edit_requested = false;

    {
        let profile = app
            .data
            .profiles
            .entry(lang.to_string())
            .or_insert_with(|| Profile::new(lang, lang));
        let Some(entry) = profile.vocab.get_mut(&key) else {
            ui.label("This word is not in the vocabulary yet.");
            return;
        };

        // AI auto-trigger (production `aiExplanationAutoTrigger`):
        // when enabled, opening a word whose note has no AI block yet
        // fetches its explanation once (the triggered-for key guard
        // keeps a failed/cancelled fetch from looping every frame).
        let ai_explained = entry
            .note
            .lines()
            .any(|line| line == format!("{ai_note_marker}:"));
        let auto_ai = ai_auto_trigger_snapshot
            && ai_configured_snapshot
            && !ai_loading
            && !ai_explained
            && app.reader.ai_auto_triggered_for.as_deref() != Some(key.as_str());
        if auto_ai {
            app.reader.ai_auto_triggered_for = Some(key.clone());
        }

        // Configured panel items in order (production
        // `renderConfiguredItems`): consecutive action items share one
        // icon row, flushed before the next content item.
        let mut pending_actions: Vec<&str> = Vec::new();
        macro_rules! flush_panel_actions {
            () => {
                if !pending_actions.is_empty() {
                    let actions: Vec<&str> = pending_actions.drain(..).collect();
                    let weights: Vec<f32> = actions
                        .iter()
                        .map(|a| {
                            if compact_mode {
                                1.0
                            } else {
                                match *a {
                                    "speech" => 1.32,
                                    "copy" | "edit" => 0.72,
                                    _ => 0.92,
                                }
                            }
                        })
                        .collect();
                    let total_w: f32 = weights.iter().sum();
                    let gap = if compact_mode { 8.0_f32 } else { 6.0_f32 };
                    let avail = (ui.available_width()
                        - gap * (actions.len().saturating_sub(1) as f32))
                        .max(120.0);
                    let use_single_row = actions.len() <= 5 || avail >= 320.0;
                    let btn_w = |idx: usize| -> f32 {
                        if use_single_row {
                            (avail * (weights[idx] / total_w.max(0.01))).max(36.0)
                        } else {
                            match actions[idx] {
                                "speech" => 76.0,
                                "copy" | "edit" => 40.0,
                                _ => 58.0,
                            }
                        }
                    };
                    let mut render_one = |ui: &mut egui::Ui, idx: usize, action: &str| {
                        let w = btn_w(idx);
                        match action {
                            "dictionary" => {
                                if panel_action_button(
                                    ui,
                                    &tokens,
                                    PanelActionIcon::Dictionary,
                                    &dictionary_label,
                                    w,
                                    compact_mode,
                                )
                                .clicked()
                                {
                                    if offline_tx_active {
                                        quick_translate_word = Some(entry.word.clone());
                                    } else {
                                        dictionary_url_to_open = Some(
                                            dictionary_template
                                                .replace("{{word}}", &percent_encode(&entry.word)),
                                        );
                                    }
                                }
                            }
                            "speech" => {
                                if panel_action_button(
                                    ui,
                                    &tokens,
                                    PanelActionIcon::Speaker,
                                    &speech_title,
                                    w,
                                    compact_mode,
                                )
                                .clicked()
                                {
                                    speak_requested = true;
                                }
                            }
                            "youglish" => {
                                if panel_action_button(
                                    ui,
                                    &tokens,
                                    PanelActionIcon::YouGlish,
                                    &youglish_title,
                                    w,
                                    compact_mode,
                                )
                                .clicked()
                                {
                                    youglish_url_to_open = Some(format!(
                                        "https://youglish.com/pronounce/{}/{}",
                                        percent_encode(&entry.word),
                                        youglish_lang_name(&eff_lang)
                                    ));
                                }
                            }
                            "copy" => {
                                if panel_action_button(
                                    ui,
                                    &tokens,
                                    PanelActionIcon::Copy,
                                    &copy_label,
                                    w,
                                    compact_mode,
                                )
                                .clicked()
                                {
                                    copied_word_request = Some(entry.word.clone());
                                }
                            }
                            "edit" => {
                                if panel_action_button(
                                    ui,
                                    &tokens,
                                    PanelActionIcon::Edit,
                                    &edit_label,
                                    w,
                                    compact_mode,
                                )
                                .clicked()
                                {
                                    edit_requested = true;
                                }
                            }
                            "remove" => {
                                if panel_action_button(
                                    ui,
                                    &tokens,
                                    PanelActionIcon::Delete,
                                    &remove_word_label,
                                    w,
                                    compact_mode,
                                )
                                .clicked()
                                {
                                    delete_requested = true;
                                }
                            }
                            _ => {}
                        }
                    };
                    if use_single_row {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            for (idx, action) in actions.iter().enumerate() {
                                render_one(ui, idx, action);
                            }
                        });
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
                            for (idx, action) in actions.iter().enumerate() {
                                render_one(ui, idx, action);
                            }
                        });
                    }
                    ui.add_space(10.0);
                }
            };
        }
        for item in &panel_items {
            if !item.visible {
                continue;
            }
            match item.id.as_str() {
                "dictionary" | "speech" | "youglish" | "copy" | "edit" | "remove" => {
                    pending_actions.push(item.id.as_str());
                }
                "status" => {
                    flush_panel_actions!();
                    let btn_h = if compact_mode { 46.0 } else { 38.0 };
                    let status_col_width = ((ui.available_width() - 8.0) / 2.0).max(80.0);
                    egui::Grid::new("word-panel-status-grid")
                        .num_columns(2)
                        .spacing([8.0, 8.0])
                        .min_col_width(status_col_width)
                        .max_col_width(status_col_width)
                        .show(ui, |ui| {
                            for (index, (status, label)) in VocabStatus::all()
                                .iter()
                                .zip(status_labels.iter())
                                .enumerate()
                            {
                                let active = entry.status == *status;
                                let (status_color, active_soft, status_icon) = match status {
                                    VocabStatus::New => (
                                        tokens.amber,
                                        tokens.amber_soft,
                                        crate::svg_assets::UiIcon::Star,
                                    ),
                                    VocabStatus::Learning => (
                                        tokens.blue,
                                        tokens.blue_soft,
                                        crate::svg_assets::UiIcon::Pencil,
                                    ),
                                    VocabStatus::Known => (
                                        tokens.green,
                                        tokens.green_soft,
                                        crate::svg_assets::UiIcon::Check,
                                    ),
                                    VocabStatus::Ignored => (
                                        tokens.muted,
                                        tokens.panel_strong,
                                        crate::svg_assets::UiIcon::EyeOff,
                                    ),
                                };
                                let (fill, stroke_color, stroke_w, text_color) = if active {
                                    if tokens.glass {
                                        let [sr, sg, sb, _] = status_color.to_srgba_unmultiplied();
                                        (
                                            egui::Color32::from_rgba_unmultiplied(sr, sg, sb, 72),
                                            egui::Color32::from_rgba_unmultiplied(sr, sg, sb, 198),
                                            1.25,
                                            status_color,
                                        )
                                    } else {
                                        (
                                            active_soft,
                                            crate::app::blend_color(tokens.line, status_color, 0.45),
                                            1.2,
                                            status_color,
                                        )
                                    }
                                } else if tokens.glass {
                                    let s = crate::app::glass_control_stroke(&tokens, false, false);
                                    (
                                        crate::app::glass_control_fill(&tokens, false, false),
                                        s.color,
                                        s.width,
                                        tokens.ink,
                                    )
                                } else {
                                    (tokens.panel, tokens.line, 1.0, tokens.ink)
                                };
                                let resp = ui.add(
                                    egui::Button::new("")
                                        .fill(fill)
                                        .stroke(egui::Stroke::new(stroke_w, stroke_color))
                                        .corner_radius(egui::CornerRadius::same(
                                            if tokens.glass { 8 } else { 6 },
                                        ))
                                        .min_size(egui::vec2(status_col_width, btn_h)),
                                );
                                let font_sz = if compact_mode { 15.0 } else { 13.5 };
                                let font = if active {
                                    crate::app::heading_font(font_sz, &app.data.prefs.theme)
                                } else {
                                    crate::app::semibold_font(font_sz, &app.data.prefs.theme)
                                };
                                if compact_mode {
                                    let icon_sz = 15.0;
                                    let gap = 7.0;
                                    let galley = ui.painter().layout_no_wrap(
                                        label.clone(),
                                        font.clone(),
                                        text_color,
                                    );
                                    let total_w = icon_sz + gap + galley.size().x;
                                    let start_x = resp.rect.center().x - total_w * 0.5;
                                    crate::svg_assets::paint_icon_at(
                                        ui.ctx(),
                                        ui.painter(),
                                        egui::pos2(start_x + icon_sz * 0.5, resp.rect.center().y),
                                        icon_sz,
                                        status_icon,
                                        if active { status_color } else { tokens.ink },
                                    );
                                    ui.painter().text(
                                        egui::pos2(start_x + icon_sz + gap, resp.rect.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        label.as_str(),
                                        font,
                                        text_color,
                                    );
                                } else {
                                    let galley = ui.painter().layout_no_wrap(
                                        label.clone(),
                                        font.clone(),
                                        text_color,
                                    );
                                    let lw = galley.size().x;
                                    let show_badge = 29.0 + lw + 28.0 <= resp.rect.width();
                                    let text_clip = egui::Rect::from_min_max(
                                        egui::pos2(resp.rect.left() + 26.0, resp.rect.top()),
                                        egui::pos2(
                                            if show_badge {
                                                resp.rect.right() - 28.0
                                            } else {
                                                resp.rect.right() - 6.0
                                            },
                                            resp.rect.bottom(),
                                        ),
                                    );
                                    crate::svg_assets::paint_icon_at(
                                        ui.ctx(),
                                        ui.painter(),
                                        egui::pos2(resp.rect.left() + 15.0, resp.rect.center().y),
                                        14.0,
                                        status_icon,
                                        if active { status_color } else { tokens.muted },
                                    );
                                    let text_painter = ui.painter().with_clip_rect(text_clip);
                                    text_painter.text(
                                        egui::pos2(resp.rect.left() + 28.0, resp.rect.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        label.as_str(),
                                        font,
                                        text_color,
                                    );
                                    if show_badge {
                                        let br = egui::Rect::from_min_max(
                                            egui::pos2(
                                                resp.rect.right() - 25.0,
                                                resp.rect.center().y - 9.0,
                                            ),
                                            egui::pos2(
                                                resp.rect.right() - 7.0,
                                                resp.rect.center().y + 9.0,
                                            ),
                                        );
                                        ui.painter().rect_filled(
                                            br,
                                            egui::CornerRadius::same(4),
                                            if active {
                                                status_color.gamma_multiply(0.18)
                                            } else {
                                                tokens.ink.gamma_multiply(0.10)
                                            },
                                        );
                                        ui.painter().text(
                                            br.center(),
                                            egui::Align2::CENTER_CENTER,
                                            (index + 1).to_string(),
                                            egui::FontId::proportional(10.0),
                                            if active { status_color } else { tokens.muted },
                                        );
                                    }
                                }
                                if resp.clicked() {
                                    if srs::set_entry_status(entry, *status) != *status {
                                        status_sound = Some(*status);
                                    }
                                    do_save = true;
                                }
                                if index % 2 == 1 {
                                    ui.end_row();
                                }
                            }
                        });
                    ui.add_space(10.0);
                }
                "article" => {
                    flush_panel_actions!();
                    ui.label(
                        egui::RichText::new(&article_label)
                            .small()
                            .color(tokens.muted),
                    );
                    let article_response = ui.add(
                        egui::TextEdit::singleline(&mut entry.article)
                            .id(word_panel_edit_id(WordPanelField::Article))
                            .hint_text(article_placeholder.as_str())
                            .desired_width(ui.available_width()),
                    );
                    if article_response.changed() {
                        entry.updated_at = crate::model::now_iso();
                        panel_debounce_save = true;
                    }
                    if article_response.lost_focus() {
                        entry.updated_at = crate::model::now_iso();
                        do_save = true;
                    }
                    let quick_articles: &[&str] = match lang
                        .split(['-', '_'])
                        .next()
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .as_str()
                    {
                        "de" => &["der", "die", "das"],
                        "fr" => &["le", "la", "l'", "les"],
                        "es" => &["el", "la", "los", "las"],
                        "it" => &["il", "la", "lo", "l'"],
                        "pt" => &["o", "a", "os", "as"],
                        _ => &[],
                    };
                    if !quick_articles.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            for &art in quick_articles {
                                let active = entry.article.trim().eq_ignore_ascii_case(art);
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(art).small().color(if active {
                                                tokens.accent_ink
                                            } else {
                                                tokens.ink
                                            }),
                                        )
                                        .fill(if active {
                                            if tokens.glass {
                                                crate::app::glass_control_fill(&tokens, false, true)
                                            } else {
                                                tokens.accent
                                            }
                                        } else {
                                            crate::app::glass_control_fill(&tokens, false, false)
                                        })
                                        .stroke(crate::app::glass_control_stroke(
                                            &tokens, false, active,
                                        ))
                                        .corner_radius(egui::CornerRadius::same(10))
                                        .min_size(egui::vec2(0.0, 22.0)),
                                    )
                                    .clicked()
                                {
                                    entry.article = if active {
                                        String::new()
                                    } else {
                                        art.to_string()
                                    };
                                    entry.updated_at = crate::model::now_iso();
                                    do_save = true;
                                }
                            }
                        });
                    }
                    if let Some(SmartSuggestion::Article { article, word }) = &smart_suggestion {
                        let label = smart_article_button.replace("{article}", article);
                        let btn_text = if compact_mode {
                            label
                        } else {
                            format!("{label} (5)")
                        };
                        if ui.button(btn_text).clicked() {
                            article_suggestion_to_apply = Some((article.clone(), word.clone()));
                        }
                    }
                    ui.add_space(6.0);
                }
                "suggestion" => {
                    flush_panel_actions!();
                    // Separable-verb smart suggestion (the article
                    // kind lives in the article item, like production).
                    if let Some(SmartSuggestion::Separable { word }) = &smart_suggestion {
                        let btn_text = if compact_mode {
                            format!("Use suggested word '{word}'")
                        } else {
                            format!("Use suggested word '{word}' (5)")
                        };
                        if ui.button(btn_text).clicked() {
                            apply_suggestion_word = Some(word.clone());
                        }
                    }
                    ui.add_space(6.0);
                }
                "translation" => {
                    flush_panel_actions!();
                    // In-text review masking (production word-panel.ts
                    // renderInTextReview): review mode on + in-text-due
                    // + not yet revealed replaces the whole translation
                    // item with the prompt + Show answer button.
                    let review_due = is_in_text_review_due(entry);
                    let review_masked = in_review_mode_snapshot && review_due && !review_revealed;
                    if !review_masked {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(&translation_label)
                                    .font(crate::app::semibold_font(14.0, &app.data.prefs.theme))
                                    .color(tokens.muted),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if translate_loading_snapshot {
                                        ui.spinner();
                                    } else {
                                        // Quiet icon-only re-translate button prevents overlap with long
                                        // localized settings.autoTranslate strings (e.g. Polish/German/Russian).
                                        let tx_resp = ui
                                            .add(
                                                egui::Button::new("")
                                                    .fill(egui::Color32::TRANSPARENT)
                                                    .stroke(egui::Stroke::NONE)
                                                    .min_size(egui::vec2(28.0, 26.0)),
                                            )
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .on_hover_text(&auto_translate_label);
                                        crate::svg_assets::paint_icon_at(
                                            ui.ctx(),
                                            ui.painter(),
                                            tx_resp.rect.center(),
                                            14.5,
                                            crate::svg_assets::UiIcon::Reload,
                                            if tx_resp.hovered() {
                                                tokens.accent
                                            } else {
                                                tokens.muted
                                            },
                                        );
                                        if tx_resp.clicked() {
                                            translate_request_word = Some(entry.word.clone());
                                        }
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                    }
                    if review_masked {
                        if review_guesses_snapshot < IN_TEXT_REVIEW_PROMPT_COMPLETION_LIMIT {
                            ui.label(
                                egui::RichText::new(&in_text_prompt_label)
                                    .small()
                                    .color(tokens.muted),
                            );
                            ui.add_space(4.0);
                        }
                        let btn_resp = ui.add(
                            egui::Button::new("")
                                .fill(if tokens.glass {
                                    crate::app::glass_control_fill(&tokens, false, false)
                                } else {
                                    tokens.panel
                                })
                                .stroke(if tokens.glass {
                                    crate::app::glass_control_stroke(&tokens, false, false)
                                } else {
                                    egui::Stroke::new(1.0, tokens.line)
                                })
                                .corner_radius(egui::CornerRadius::same(
                                    if tokens.glass { 8 } else { 6 },
                                ))
                                .min_size(egui::vec2(ui.available_width(), 42.0)),
                        );
                        ui.painter().text(
                            if compact_mode {
                                btn_resp.rect.center()
                            } else {
                                egui::pos2(btn_resp.rect.center().x - 18.0, btn_resp.rect.center().y)
                            },
                            egui::Align2::CENTER_CENTER,
                            &show_answer_label,
                            crate::app::semibold_font(14.0, &app.data.prefs.theme),
                            tokens.ink,
                        );
                        if !compact_mode {
                            let br = egui::Rect::from_center_size(
                                egui::pos2(btn_resp.rect.right() - 28.0, btn_resp.rect.center().y),
                                egui::vec2(42.0, 20.0),
                            );
                            ui.painter().rect_filled(
                                br,
                                egui::CornerRadius::same(4),
                                tokens.ink.gamma_multiply(0.10),
                            );
                            ui.painter().text(
                                br.center(),
                                egui::Align2::CENTER_CENTER,
                                "Enter",
                                egui::FontId::proportional(10.0),
                                tokens.muted,
                            );
                        }
                        if btn_resp.clicked() {
                            reveal_requested = true;
                        }
                    } else if in_review_mode_snapshot
                        && review_due
                        && review_revealed
                        && !entry.translation.trim().is_empty()
                    {
                        ui.label(
                            egui::RichText::new(format!(
                                "{translation_label}: {}",
                                entry.translation
                            ))
                            .font(crate::app::heading_font(15.5, &app.data.prefs.theme))
                            .color(tokens.ink),
                        );
                    } else {
                        let before_translation = entry.translation.clone();
                        let tx_font_sz = if compact_mode { 15.5 } else { 15.0 };
                        let translation_response = egui::Frame::new()
                            .fill(crate::app::glass_input_fill(&tokens))
                            .stroke(if tokens.glass {
                                crate::app::glass_control_stroke(&tokens, false, false)
                            } else {
                                egui::Stroke::new(1.0, tokens.line)
                            })
                            .corner_radius(egui::CornerRadius::same(
                                if tokens.glass { 8 } else { 6 },
                            ))
                            .inner_margin(egui::Margin::symmetric(12, 10))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut entry.translation)
                                        .id(word_panel_edit_id(WordPanelField::Translation))
                                        .frame(egui::Frame::NONE)
                                        .font(crate::app::semibold_font(
                                            tx_font_sz,
                                            &app.data.prefs.theme,
                                        ))
                                        .text_color(tokens.ink)
                                        .hint_text(translation_placeholder.as_str())
                                        .desired_width(ui.available_width()),
                                )
                            })
                            .inner;
                        if translation_response.changed() && entry.translation != before_translation
                        {
                            let cleared_auto = entry.translation.trim().is_empty()
                                && !before_translation.trim().is_empty();
                            entry.translation_source.clear();
                            entry.translation_language.clear();
                            entry.translation_auto_rejected = cleared_auto;
                            entry.updated_at = crate::model::now_iso();
                            panel_debounce_save = true;
                        }
                        if translation_response.lost_focus() {
                            entry.updated_at = crate::model::now_iso();
                            do_save = true;
                        }
                        if focus_field == Some(WordPanelField::Translation) {
                            translation_response.request_focus();
                        }
                    }
                    if review_masked {
                    } else if review_completed {
                        ui.separator();
                        ui.label(
                            egui::RichText::new(&in_text_recorded_label)
                                .small()
                                .color(tokens.muted),
                        );
                    } else if in_review_mode_snapshot && review_due && review_revealed {
                        ui.separator();
                        ui.label(
                            egui::RichText::new(&in_text_rating_label)
                                .small()
                                .color(tokens.muted),
                        );
                        ui.add_space(4.0);
                        let gap = 5.0;
                        let col_w = ((ui.available_width() - 4.0 * gap) / 5.0).max(32.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            for quality in 1..=5 {
                                let g_color = match quality {
                                    1 | 2 => tokens.red,
                                    3 => tokens.amber,
                                    _ => tokens.green,
                                };
                                let resp = ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(quality.to_string())
                                                .strong()
                                                .color(g_color),
                                        )
                                        .fill(g_color.gamma_multiply(0.18))
                                        .stroke(egui::Stroke::new(1.0, g_color.gamma_multiply(0.75)))
                                        .min_size(egui::vec2(col_w, 34.0)),
                                    )
                                    .on_hover_text(grade_labels[(quality - 1) as usize].clone());
                                if resp.clicked() {
                                    grade = Some(quality);
                                    grade_via_review = true;
                                }
                            }
                        });
                        ui.add_space(4.0);
                        for quality in 1..=5 {
                            let raw = &grade_labels[(quality - 1) as usize];
                            let meaning = raw
                                .trim_start_matches(|c: char| c.is_ascii_digit() || c.is_whitespace() || matches!(c, '—' | '–' | '-'))
                                .trim();
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(quality.to_string()).small().strong().color(tokens.ink));
                                ui.label(egui::RichText::new(meaning).small().color(tokens.muted));
                            });
                        }
                    }
                    ui.add_space(6.0);
                }
                "note" => {
                    flush_panel_actions!();
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(&note_label)
                                .font(crate::app::semibold_font(13.5, &app.data.prefs.theme))
                                .color(tokens.muted),
                        );
                        if !compact_mode {
                            paint_keycap(ui, &tokens, "N");
                        }
                    });
                    let note_response = ui.add(
                        egui::TextEdit::multiline(&mut entry.note)
                            .id(word_panel_edit_id(WordPanelField::Note))
                            .desired_rows(3)
                            .desired_width(ui.available_width())
                            .hint_text("Note…"),
                    );
                    if note_response.changed() {
                        entry.updated_at = crate::model::now_iso();
                        panel_debounce_save = true;
                    }
                    if note_response.lost_focus() {
                        entry.updated_at = crate::model::now_iso();
                        do_save = true;
                    }
                    if focus_field == Some(WordPanelField::Note) {
                        note_response.request_focus();
                    }
                    ui.add_space(6.0);
                }
                "image" => {
                    flush_panel_actions!();
                    if !entry.image_url.is_empty() {
                        let image_url = entry.image_url.clone();
                        crate::views::flashcards::show_word_image(ui, &image_url, 320.0);
                        if ui.button(&remove_image_label).clicked() {
                            entry.image_url = String::new();
                            entry.updated_at = crate::model::now_iso();
                            do_save = true;
                        }
                    } else if ui.button(&add_image_label).clicked() {
                        image_picker_request_word = Some(entry.word.clone());
                    }
                    ui.add_space(6.0);
                }
                "context" => {
                    flush_panel_actions!();
                    let primary_ctx = entry.primary_context().to_string();
                    if primary_ctx.is_empty() {
                        ui.label(
                            egui::RichText::new(&no_context_label)
                                .size(13.5)
                                .color(tokens.muted),
                        );
                    } else {
                        let ctx_font_sz = if compact_mode { 15.0 } else { 14.5 };
                        let quote_cr = egui::CornerRadius::same(if tokens.glass { 8 } else { 6 });
                        let quote_response = egui::Frame::new()
                            .fill(crate::app::glass_subpanel_fill(&tokens))
                            .stroke(if tokens.glass {
                                crate::app::glass_card_stroke(&tokens)
                            } else {
                                egui::Stroke::NONE
                            })
                            .corner_radius(quote_cr)
                            .inner_margin(egui::Margin {
                                left: 16,
                                right: 14,
                                top: 12,
                                bottom: 12,
                            })
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    egui::RichText::new(&primary_ctx)
                                        .size(ctx_font_sz)
                                        .color(tokens.ink),
                                );
                                ui.add_space(10.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    let btn_label = if ctx_tx_loading {
                                        translating_label.clone()
                                    } else {
                                        translate_context_label.clone()
                                    };
                                    let g_font = crate::app::semibold_font(
                                        13.5,
                                        &app.data.prefs.theme,
                                    );
                                    let g_tw = ui
                                        .painter()
                                        .layout_no_wrap(btn_label.clone(), g_font.clone(), tokens.ink)
                                        .size()
                                        .x;
                                    let ghost_resp = ui
                                        .add_enabled(
                                            !ctx_tx_loading,
                                            egui::Button::new("")
                                                .fill(egui::Color32::TRANSPARENT)
                                                .stroke(egui::Stroke::NONE)
                                                .min_size(egui::vec2(g_tw + 26.0, 28.0)),
                                        )
                                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                                    let g_color = if ghost_resp.hovered() {
                                        tokens.accent
                                    } else {
                                        tokens.ink
                                    };
                                    crate::svg_assets::paint_icon_at(
                                        ui.ctx(),
                                        ui.painter(),
                                        egui::pos2(
                                            ghost_resp.rect.left() + 8.0,
                                            ghost_resp.rect.center().y,
                                        ),
                                        14.0,
                                        crate::svg_assets::UiIcon::Swap,
                                        g_color,
                                    );
                                    ui.painter().text(
                                        egui::pos2(
                                            ghost_resp.rect.left() + 22.0,
                                            ghost_resp.rect.center().y,
                                        ),
                                        egui::Align2::LEFT_CENTER,
                                        btn_label,
                                        g_font,
                                        g_color,
                                    );
                                    if ghost_resp.clicked() {
                                        ctx_tx_request = Some(primary_ctx.clone());
                                    }
                                    if ctx_tx_loading {
                                        ui.spinner();
                                    }
                                });
                                if let Some(tx) = &ctx_tx_text {
                                    ui.add_space(6.0);
                                    ui.separator();
                                    ui.add_space(6.0);
                                    let mut job = egui::text::LayoutJob::default();
                                    job.append(
                                        &format!("{context_translation_label} "),
                                        0.0,
                                        egui::TextFormat {
                                            font_id: crate::app::semibold_font(
                                                14.0,
                                                &app.data.prefs.theme,
                                            ),
                                            color: tokens.ink,
                                            ..Default::default()
                                        },
                                    );
                                    job.append(
                                        tx,
                                        0.0,
                                        egui::TextFormat {
                                            font_id: egui::FontId::proportional(14.0),
                                            color: tokens.ink,
                                            ..Default::default()
                                        },
                                    );
                                    ui.label(job);
                                } else if let Some(err) = &ctx_tx_err {
                                    ui.add_space(6.0);
                                    ui.label(
                                        egui::RichText::new(err)
                                            .size(13.0)
                                            .color(tokens.red),
                                    );
                                }
                            });
                        let quote_rect = quote_response.response.rect;
                        let stripe_r = if tokens.glass { 8 } else { 6 };
                        ui.painter().rect_filled(
                            egui::Rect::from_min_max(
                                quote_rect.min,
                                egui::pos2(quote_rect.min.x + 4.0, quote_rect.max.y),
                            ),
                            egui::CornerRadius {
                                nw: stripe_r,
                                sw: stripe_r,
                                ne: 0,
                                se: 0,
                            },
                            tokens.green,
                        );
                    }
                    ui.add_space(8.0);
                }
                "ai" => {
                    flush_panel_actions!();
                    let btn_resp = ui.add_enabled(
                        !ai_loading,
                        egui::Button::new("")
                            .fill(if tokens.glass {
                                crate::app::glass_control_fill(&tokens, false, false)
                            } else {
                                tokens.panel
                            })
                            .stroke(if tokens.glass {
                                crate::app::glass_control_stroke(&tokens, false, false)
                            } else {
                                egui::Stroke::new(1.0, tokens.line)
                            })
                            .corner_radius(egui::CornerRadius::same(
                                if tokens.glass { 8 } else { 6 },
                            ))
                            .min_size(egui::vec2(ui.available_width(), if compact_mode { 42.0 } else { 36.0 })),
                    );
                    crate::svg_assets::paint_icon_at(
                        ui.ctx(),
                        ui.painter(),
                        egui::pos2(btn_resp.rect.left() + 18.0, btn_resp.rect.center().y),
                        15.0,
                        crate::svg_assets::UiIcon::Sparkles,
                        if ai_configured_snapshot { tokens.accent } else { tokens.muted },
                    );
                    ui.painter().text(
                        egui::pos2(btn_resp.rect.left() + 33.0, btn_resp.rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        ai_explain_label.clone(),
                        crate::app::semibold_font(13.5, &app.data.prefs.theme),
                        tokens.ink,
                    );
                    if !compact_mode {
                        let br = egui::Rect::from_center_size(
                            egui::pos2(btn_resp.rect.right() - 30.0, btn_resp.rect.center().y),
                            egui::vec2(46.0, 20.0),
                        );
                        ui.painter().rect_filled(
                            br,
                            egui::CornerRadius::same(4),
                            tokens.ink.gamma_multiply(0.10),
                        );
                        ui.painter().text(
                            br.center(),
                            egui::Align2::CENTER_CENTER,
                            "Ctrl+E",
                            egui::FontId::proportional(10.0),
                            tokens.muted,
                        );
                    }
                    if btn_resp.clicked() {
                        ai_explain_request = Some((entry.word.clone(), entry.primary_context().to_string()));
                    }
                    if ai_loading {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Asking AI…");
                            if ui.small_button("Cancel").clicked() {
                                cancel_ai_clicked = true;
                            }
                        });
                    }
                    if let Some(ai_text) = &ai_text_snapshot {
                        ui.add_space(4.0);
                        render_simple_markdown(ui, ai_text, &tokens);
                    }
                    ui.add_space(6.0);
                }
                _ => {}
            }
        }
        flush_panel_actions!();

        if ai_explain_pending || auto_ai {
            ai_explain_request = Some((entry.word.clone(), entry.primary_context().to_string()));
        }
    }

    if cancel_ai_clicked {
        app.reader.ai_receiver = None;
        app.reader.ai_loading = false;
        app.set_status("AI explanation cancelled.");
    }
    if panel_debounce_save {
        app.reader.panel_save_due =
            Some(Instant::now() + std::time::Duration::from_millis(350));
    }
    if let Some(due) = app.reader.panel_save_due {
        let now = Instant::now();
        if now >= due {
            app.reader.panel_save_due = None;
            app.save();
        } else {
            ui.ctx().request_repaint_after(due.saturating_duration_since(now));
        }
    }
    if let Some(sentence) = ctx_tx_request {
        spawn_context_translate(app, lang, &key, &sentence);
        ui.ctx().request_repaint();
    }

    if reveal_requested {
        app.reader.review_revealed_for = Some(key.clone());
    }
    if let Some(quality) = grade {
        let profile = app
            .data
            .profiles
            .entry(lang.to_string())
            .or_insert_with(|| Profile::new(lang, lang));
        let mut applied = false;
        if let Some(entry) = profile.vocab.get_mut(&key) {
            srs::apply_review_with_status(entry, quality, &srs_algorithm);
            entry.updated_at = crate::model::now_iso();
            applied = true;
        }
        srs::record_review_day(profile);
        do_save = true;
        if applied && app.data.prefs.status_sounds_enabled {
            crate::tts::play_review_grade_sound(quality);
        }
        if grade_via_review {
            // Production parity: stay on the word in the recorded state
            // and count the guess toward the prompt limit (cap 3).
            app.reader.review_completed_for = Some(key.clone());
            app.data.prefs.in_text_review_completed_guesses =
                (app.data.prefs.in_text_review_completed_guesses.max(0) + 1)
                    .min(IN_TEXT_REVIEW_PROMPT_COMPLETION_LIMIT);
        }
    }
    if speak_requested {
        if let Some(current) = resolve_current_ordinal(app, word_positions, tokenized) {
            let (p_idx, t_idx) = word_positions[current];
            let headword = app
                .data
                .profiles
                .get(lang)
                .and_then(|p| p.vocab.get(&key))
                .map(|e| crate::views::flashcards::format_headword(&e.word, &e.article))
                .unwrap_or_else(|| tokenized[p_idx][t_idx].text.clone());
            let tts_lang = tts_lang_for_book(lang, &app.data.prefs);
            speak_single(app, headword, (current, current), p_idx, &tts_lang);
        }
    }
    if delete_requested {
        // Icon-row delete: same two-press flow as the `x` key.
        delete_selected_word(app, lang);
    }
    if let Some(word) = copied_word_request {
        // Copy action item (production `copySelectedWordToClipboard`).
        ui.ctx().copy_text(word.clone());
        app.set_status(format!("Copied: {word}"));
    }
    if let Some(url) = youglish_url_to_open {
        // YouGlish action item (same URL shape as the `y` key).
        open_url(&url);
    }
    if edit_requested {
        open_reader_edit_modal(app, lang, &key);
    }
    if let Some((word, context)) = ai_explain_request {
        if !app.data.prefs.ai_explanations_enabled || ai_endpoint.trim().is_empty() {
            let msg = app.t("reader.aiExplainNotConfigured");
            let msg = if msg == "reader.aiExplainNotConfigured" {
                "Configure AI explanations in Settings → AI explanations.".to_string()
            } else {
                msg
            };
            app.set_status(msg);
        } else if !app.reader.ai_loading {
            let reply_lang = effective_translation_target(&app.data.prefs);
            let cache_key =
                ai_explanation_cache_key(&app.data.prefs, lang, &key, &reply_lang, &context);
            if let Some(cached) = app.ui_state.ai_explanation_cache.get(&cache_key).cloned() {
                app.reader.ai_text = Some(cached);
                app.reader.ai_for_key = Some(key.clone());
                app.reader.ai_for_lang = Some(lang.to_string());
                return;
            }
            let model = if ai_model.trim().is_empty() {
                "gpt-4o-mini".to_string()
            } else {
                ai_model.clone()
            };
            // Production explainer prompt (src-tauri ai_explainer.rs
            // `build_user_content` + system prompt), shared with the
            // flashcards review card.
            let system = format!(
                "You are an expert language-learning assistant. Explain the requested \
                 word or phrase exactly as it is used in the given context, in simple \
                 language a learner can understand. Always reply in {reply_lang}. Keep the \
                 explanation under 120 words and never repeat the prompt instructions."
            );
            let prompt = format!(
                "Explain the word or phrase “{word}” as it is used in the context below.\n\
                 Word or phrase: {word}\n\
                 Context sentence: {context}\n\
                 Word language: {eff_lang}\n\
                 Explanation language: {reply_lang}\n\n\
                 Explain what “{word}” means in this exact context, which part of speech \
                 it is, any nuance or idiom it carries here, and give one short example \
                 sentence of your own. Stay focused and learner-friendly."
            );
            let vision_target: Option<(String, String, std::path::PathBuf, Option<std::path::PathBuf>)> = app
                .selected_text_id
                .as_deref()
                .and_then(|tid| app.data.text(tid))
                .and_then(|doc| {
                    let pdf_page = match app.reader.pdf_page_override.as_ref() {
                        Some((id, p)) if id == &doc.id => *p,
                        _ => page_of_position(&doc.content, app.reader.position_chars),
                    }
                    .max(1);
                    let page_idx = (pdf_page as usize).saturating_sub(1);
                    let ocr_page = doc.pdf_ocr_pages.get(page_idx)?;
                    if ocr_page.image_name.trim().is_empty() {
                        return None;
                    }
                    let native_dir = app.store.path().parent()?.to_path_buf();
                    let records_dir = app.store.records_dir().map(std::path::Path::to_path_buf);
                    Some((doc.id.clone(), ocr_page.image_name.clone(), native_dir, records_dir))
                });
            let (tx, rx) = mpsc::channel();
            app.reader.ai_receiver = Some(rx);
            app.reader.ai_loading = true;
            app.reader.ai_text = None;
            app.reader.ai_for_key = Some(key.clone());
            app.reader.ai_for_lang = Some(lang.to_string());
            std::thread::spawn(move || {
                let vision_data_url = vision_target.and_then(|(book_id, img_name, native_dir, records_dir)| {
                    let path = crate::store::book_image_path(&native_dir, &book_id, &img_name)
                        .filter(|p| p.is_file())
                        .or_else(|| {
                            records_dir.and_then(|rdir| {
                                let live_dir = crate::store::live_data_dir_from_records_dir(&rdir);
                                crate::store::book_image_path(&live_dir, &book_id, &img_name)
                                    .filter(|p| p.is_file())
                            })
                        })?;
                    let bytes = std::fs::read(&path).ok()?;
                    let img = image::load_from_memory(&bytes).ok()?;
                    let resized = if img.width() > 1024 || img.height() > 1024 {
                        img.resize(1024, 1024, image::imageops::FilterType::Triangle)
                    } else {
                        img
                    };
                    let mut jpeg = Vec::new();
                    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80);
                    enc.encode_image(&resized.to_rgb8()).ok()?;
                    Some(format!(
                        "data:image/jpeg;base64,{}",
                        crate::import_formats::base64_encode(&jpeg)
                    ))
                });
                crate::app::ai_explain_worker_with_image(
                    &ai_endpoint,
                    &model,
                    &ai_api_key,
                    &ai_effort,
                    &system,
                    &prompt,
                    vision_data_url.as_deref(),
                    &tx,
                );
            });
            ui.ctx().request_repaint();
        }
    }
    if let Some(word) = translate_request_word {
        // Manual Auto-translate button: overwrite any existing translation
        // (the show() poll applies the result marked by spawn_translate).
        spawn_translate(app, lang, &key, &word, true);
        ui.ctx().request_repaint();
    }
    if do_save {
        app.save();
        if let Some(status) = status_sound {
            if app.data.prefs.status_sounds_enabled {
                crate::tts::play_status_sound(status);
            }
        }
        if grade.is_some() {
            app.set_status("Review recorded.");
        } else {
            app.set_status("Word saved.");
        }
    }
    if let Some(suggested) = apply_suggestion_word {
        apply_separable_suggestion(
            app,
            lang,
            &suggested,
            &entry_context_snapshot,
            &entry_title_snapshot,
        );
    }
    if let Some((article, word)) = article_suggestion_to_apply {
        apply_article_suggestion(app, lang, &article, &word, &entry_context_snapshot);
    }
    if let Some(url) = dictionary_url_to_open {
        open_url(&url);
    }
    if let Some(word) = quick_translate_word {
        app.open_quick_translator(Some(word));
    }
    if let Some(word) = image_picker_request_word {
        open_reader_image_picker(app, ui.ctx(), lang, &word);
    }
    // AI-note Append/Replace/Cancel choice (production ai-note-append).
    let mut ai_note_pending = app.reader.ai_note_choice.clone();
    app.show_ai_note_choice_dialog(ui.ctx(), &mut ai_note_pending);
    app.reader.ai_note_choice = ai_note_pending;
}

/// Compute find matches as global word-token ordinals.
///
/// Production matching unit (find.ts `computeMatches`): NOT per-token —
/// it substring-searches the whole marker-free plain text (case-
/// insensitive, non-overlapping occurrences), then maps each occurrence
/// to the word token whose char range contains the match start.
/// Occurrences starting on punctuation/whitespace map to no token and
/// drop out. Native mirrors that over `content` (char offsets instead
/// of production's UTF-16 offsets; both are self-consistent). One entry
/// per occurrence, so a repeated match inside one token repeats its
/// ordinal (production likewise yields two matches on that token).
fn compute_find_matches(
    content: &str,
    tokenized: &[Vec<TokenInfo>],
    _paragraph_char_offsets: &[usize],
    query: &str,
) -> Vec<usize> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    // Search stripped marker-free text per paragraph (matches rendered text & ordinals).
    let mut matches = Vec::new();
    for (p_idx, para) in content.split('\n').enumerate() {
        let Some(tokens) = tokenized.get(p_idx) else {
            break;
        };
        if tokens.is_empty() {
            continue;
        }
        let plain = tokenizer::strip_format_markers(para).plain;
        let haystack = plain.to_lowercase();
        let mut from = 0usize;
        let mut tok_idx = 0usize;
        while from < haystack.len() {
            let Some(found) = haystack[from..].find(&needle) else {
                break;
            };
            let byte_at = from + found;
            let char_at = haystack[..byte_at].chars().count();
            while tok_idx < tokens.len() && tokens[tok_idx].plain_char_end <= char_at {
                tok_idx += 1;
            }
            if tok_idx < tokens.len() {
                let t = &tokens[tok_idx];
                if t.kind == TokenKind::Word
                    && t.plain_char_start <= char_at
                    && char_at < t.plain_char_end
                {
                    if let Some(ord) = t.ordinal {
                        matches.push(ord);
                    }
                }
            }
            from = byte_at + needle.len().max(1);
        }
    }
    matches
}

/// Highlight and scroll to a Find match without inserting the matched word
/// into vocabulary or popping open the Pocket bottom sheet on every keystroke.
fn highlight_find_ordinal(
    app: &mut WordHunterApp,
    text_id: &str,
    word_positions: &[(usize, usize)],
    ordinal: usize,
) {
    if ordinal >= word_positions.len() {
        return;
    }
    let wpp = crate::model::effective_words_per_page(app.data.prefs.words_per_page).max(1) as usize;
    app.reader.page = ordinal / wpp + 1;
    app.reader.page_text_id = Some(text_id.to_string());
    app.reader.page_wpp = wpp as i64;
    if app
        .reader
        .pdf_page_override
        .as_ref()
        .is_some_and(|(id, _)| id == text_id)
    {
        app.reader.pdf_page_override = None;
    }
    let (p_idx, _) = word_positions[ordinal];
    app.reader.nav_ordinal = Some(ordinal);
    app.reader.nav_scroll_para = Some(p_idx);
}

/// Step to the next/previous find match and highlight/scroll to it without
/// polluting vocabulary or opening the Pocket bottom sheet.
#[allow(clippy::too_many_arguments)]
fn step_find(
    app: &mut WordHunterApp,
    text_id: &str,
    content: &str,
    paragraph_char_offsets: &[usize],
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
    dir: i32,
) {
    let fresh = app.reader.find_matches.is_empty();
    if fresh {
        app.reader.find_matches = compute_find_matches(
            content,
            tokenized,
            paragraph_char_offsets,
            &app.reader.find_query,
        );
    }
    if app.reader.find_matches.is_empty() {
        return;
    }
    let len = app.reader.find_matches.len();
    let current = app.reader.find_current.min(len - 1);
    let next = if fresh {
        0
    } else if dir > 0 {
        (current + 1).min(len - 1)
    } else {
        current.saturating_sub(1)
    };
    app.reader.find_current = next;
    let ordinal = app.reader.find_matches[next];
    highlight_find_ordinal(app, text_id, word_positions, ordinal);
}

/// Global word ordinal of the word token containing global char
/// `offset` (bookmark jump target); falls back to the nearest preceding
/// word token (offset on punctuation/space or past the last word
/// start), then to the first word.
fn ordinal_for_char_offset(
    tokenized: &[Vec<TokenInfo>],
    paragraph_char_offsets: &[usize],
    offset: usize,
) -> Option<usize> {
    let mut fallback: Option<usize> = None;
    for (p_idx, tokens) in tokenized.iter().enumerate() {
        for token in tokens {
            if token.kind != TokenKind::Word {
                continue;
            }
            let Some(ordinal) = token.ordinal else {
                continue;
            };
            if fallback.is_none() {
                fallback = Some(ordinal);
            }
            let global_start = paragraph_char_offsets[p_idx] + token.char_start;
            let global_end = paragraph_char_offsets[p_idx] + token.char_end;
            if global_start <= offset && offset < global_end {
                return Some(ordinal);
            }
            if global_start <= offset {
                fallback = Some(ordinal);
            }
        }
    }
    fallback
}

/// Paint a notched bookmark ribbon above a token or OCR box top-right
/// corner (production `.reader-inline-bookmark::before`).
fn paint_bookmark_ribbon(
    painter: &egui::Painter,
    x_right: f32,
    y_top: f32,
    scale: f32,
    color: egui::Color32,
) {
    let rx1 = x_right + 0.16 * scale;
    let rx0 = rx1 - 0.48 * scale;
    let ry0 = y_top - 0.72 * scale;
    let ry1 = ry0 + 0.76 * scale;
    let notch_y = ry0 + 0.74 * 0.76 * scale;
    painter.add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(rx0, ry0),
            egui::pos2(rx1, ry0),
            egui::pos2(rx1, ry1),
            egui::pos2((rx0 + rx1) / 2.0, notch_y),
            egui::pos2(rx0, ry1),
        ],
        color,
        egui::Stroke::NONE,
    ));
}

/// Menu color-dot paint for a stored bookmark color name. Production
/// maps the names to theme CSS vars (`--amber` etc.); the native
/// `ThemeTokens` cover amber/red/green/blue but have no purple token
/// (`app.rs` is out of scope this round), so purple uses a fixed
/// mid-purple constant. Unknown/empty names clean to amber.
fn bookmark_dot_color(tokens: &crate::app::ThemeTokens, color: &str) -> egui::Color32 {
    match clean_bookmark_color(color) {
        "red" => tokens.red,
        "green" => tokens.green,
        "blue" => tokens.blue,
        "purple" => egui::Color32::from_rgb(0x9b, 0x7e, 0xd8),
        _ => tokens.amber,
    }
}

/// One-line bookmark menu label: the text around `offset` (±20 chars),
/// whitespace collapsed, ellipsized where truncated.
fn bookmark_snippet(content: &str, offset: usize) -> String {
    if content.is_empty() {
        return "(empty text)".to_string();
    }
    let start = offset.saturating_sub(20);
    let mut chars_iter = content.chars().skip(start);
    let mut buf = String::with_capacity(64);
    let mut taken = 0usize;
    while taken < 41 {
        let Some(ch) = chars_iter.next() else {
            break;
        };
        buf.push(ch);
        taken += 1;
    }
    let has_more = chars_iter.next().is_some();
    if buf.is_empty() {
        return "(bookmark)".to_string();
    }
    let collapsed = buf.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return "(bookmark)".to_string();
    }
    let mut snippet = if start > 0 {
        format!("…{collapsed}")
    } else {
        collapsed
    };
    if has_more {
        snippet.push('…');
    }
    snippet
}

/// Reset the reader image picker (Cancel / window × / after a pick);
/// dropping the receiver discards a still-in-flight candidates fetch.
fn clear_reader_image_picker(app: &mut WordHunterApp) {
    app.reader.image_picker_open = false;
    app.reader.image_picker_loading = false;
    app.reader.image_picker_error = false;
    app.reader.image_picker_receiver = None;
    #[cfg(target_os = "android")]
    {
        app.reader.image_upload_rx = None;
    }
    app.reader.image_picker_candidates.clear();
    app.reader.image_picker_key = None;
    app.reader.image_picker_lang = None;
    app.reader.image_picker_word.clear();
}

/// Open the 3-thumbnail picker for the selected word (production word
/// panel `search-image` button / `i` key -> `renderImageSearch`): spawns
/// the shared Wikipedia candidates fetch on a worker thread. No-op when
/// no word is selected or a fetch is already in flight.
fn open_reader_image_picker(app: &mut WordHunterApp, ctx: &egui::Context, lang: &str, word: &str) {
    let Some(key) = app.selected_word_key.clone() else {
        return;
    };
    let word = word.trim();
    if word.is_empty() || app.reader.image_picker_loading {
        return;
    }
    app.reader.image_picker_error = false;
    app.reader.image_picker_candidates.clear();
    app.reader.image_picker_key = Some(key);
    app.reader.image_picker_lang = Some(lang.to_string());
    app.reader.image_picker_word = word.to_string();
    app.reader.image_picker_open = true;
    if app.data.prefs.online_auto_allowed() {
        let (tx, rx) = mpsc::channel();
        app.reader.image_picker_receiver = Some(rx);
        app.reader.image_picker_loading = true;
        let pick_word = word.to_string();
        let pick_lang = tts_lang_for_book(lang, &app.data.prefs);
        std::thread::spawn(move || {
            let _ = tx.send(crate::views::flashcards::fetch_wikipedia_image_candidates(
                &pick_word, &pick_lang,
            ));
        });
        ctx.request_repaint_after_secs(0.25);
    } else {
        app.reader.image_picker_receiver = None;
        app.reader.image_picker_loading = false;
        app.set_status(
            "Offline-only mode: Wikipedia image search is disabled. You can still upload a local image.",
        );
    }
}

/// Reader image-picker window: picking a tile stores its 300px
/// `thumbnail.source` into the snapshotted entry (production
/// `setWordImage`), persists, and closes.
fn show_reader_image_picker(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    if !app.reader.image_picker_open {
        return;
    }
    let title = {
        let text = app.t("vocab.addImage");
        if text == "vocab.addImage" {
            "Add image".to_string()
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
    let upload_label = {
        let text = app.t("vocab.uploadOwnImage");
        if text == "vocab.uploadOwnImage" {
            "Upload own image".to_string()
        } else {
            text
        }
    };
    let loading = app.reader.image_picker_loading;
    let error = app.reader.image_picker_error;
    let candidates = app.reader.image_picker_candidates.clone();
    let pick_key = app.reader.image_picker_key.clone();
    let pick_lang = app.reader.image_picker_lang.clone();
    let apply_word_image = |app: &mut WordHunterApp, url: String| {
        clear_reader_image_picker(app);
        let mut applied: Option<String> = None;
        if let (Some(key), Some(pick_lang)) = (&pick_key, &pick_lang) {
            if let Some(entry) = app
                .data
                .profiles
                .get_mut(pick_lang)
                .and_then(|profile| profile.vocab.get_mut(key))
            {
                entry.image_url = url;
                entry.updated_at = crate::model::now_iso();
                applied = Some(if entry.word.is_empty() {
                    key.clone()
                } else {
                    entry.word.clone()
                });
            }
        }
        if let Some(word_display) = applied {
            app.save();
            app.set_status(format!("Image added for {word_display}."));
        }
    };
    #[cfg(target_os = "android")]
    {
        if let Some(rx) = app.reader.image_upload_rx.take() {
            match rx.try_recv() {
                Ok(Ok(url)) => apply_word_image(app, url),
                Ok(Err(e)) => app.set_status(e),
                Err(mpsc::TryRecvError::Empty) => {
                    app.reader.image_upload_rx = Some(rx);
                    ui.ctx().request_repaint_after_secs(0.15);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    app.set_status("Image upload disconnected.");
                }
            }
        }
        if let Some(Ok(uri)) = crate::android_jni::poll_document_picker_for("reader-word-image") {
            app.reader.image_upload_rx = Some(
                crate::views::flashcards::spawn_android_word_image_upload(uri),
            );
            ui.ctx().request_repaint_after_secs(0.15);
        }
    }
    let outcome = crate::views::flashcards::show_image_picker_window(
        ui.ctx(),
        &mut app.reader.image_picker_open,
        &title,
        &cancel_label,
        &upload_label,
        loading,
        error,
        &candidates,
    );
    match outcome {
        crate::views::flashcards::ImagePickerOutcome::Pick(url) => apply_word_image(app, url),
        crate::views::flashcards::ImagePickerOutcome::UploadLocal => {
            #[cfg(not(target_os = "android"))]
            {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Image", &["jpg", "jpeg", "png", "webp", "gif"])
                    .pick_file()
                {
                    match crate::views::flashcards::encode_uploaded_word_image(&path) {
                        Ok(url) => apply_word_image(app, url),
                        Err(e) => app.set_status(e),
                    }
                }
            }
            #[cfg(target_os = "android")]
            {
                if !crate::android_jni::open_document_picker_for("reader-word-image", "image/*") {
                    app.set_status("Could not open the file picker.");
                }
            }
        }
        crate::views::flashcards::ImagePickerOutcome::Cancel => clear_reader_image_picker(app),
        crate::views::flashcards::ImagePickerOutcome::None => {
            if !app.reader.image_picker_open {
                clear_reader_image_picker(app);
            }
        }
    }
}

/// Display word for the i action: the selected entry's word when an
/// entry exists (production uses the selected vocab key), else the
/// current token's text.
fn selected_word_display(
    app: &WordHunterApp,
    lang: &str,
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
) -> Option<String> {
    if let Some(entry) = selected_entry_snapshot(app, lang) {
        if !entry.word.is_empty() {
            return Some(entry.word);
        }
    }
    let current = resolve_current_ordinal(app, word_positions, tokenized)?;
    let (p_idx, t_idx) = word_positions[current];
    Some(tokenized[p_idx][t_idx].text.clone())
}

fn selected_entry_snapshot(app: &WordHunterApp, lang: &str) -> Option<WordEntry> {
    let key = app.selected_word_key.as_ref()?;
    app.data.profiles.get(lang)?.vocab.get(key).cloned()
}

/// Production smart suggestion (smart-suggest.ts `getSmartSuggestion`):
/// an article suggestion (sets the entry's article) or a German
/// separable-verb suggestion (selects `word particle` as one entry).
/// `getSmartSuggestion` returns null for multi-word selections and
/// empty contexts; the article check runs first and shadows the
/// separable one.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SmartSuggestion {
    Article { article: String, word: String },
    Separable { word: String },
}

fn selected_smart_suggestion(app: &WordHunterApp, lang: &str) -> Option<SmartSuggestion> {
    let entry = selected_entry_snapshot(app, lang)?;
    smart_suggestion(app, lang, &entry.word, entry.primary_context())
}

fn smart_suggestion(
    app: &WordHunterApp,
    lang: &str,
    word: &str,
    context: &str,
) -> Option<SmartSuggestion> {
    if context.trim().is_empty() || word.trim().is_empty() || word.contains(' ') {
        return None;
    }
    // Article subset (production `detectArticle`): suggested only when
    // the target entry still has no article; accepted via
    // apply_article_suggestion (sets entry.article). Its presence
    // shadows the separable suggestion, exactly like production.
    if let Some((article, target)) = detect_article_suggestion(context, word, lang) {
        let target_key = tokenizer::vocabulary_word_key(&target, lang);
        let target_has_article = app
            .data
            .profiles
            .get(lang)
            .and_then(|profile| profile.vocab.get(&target_key))
            .map_or(false, |entry| !entry.article.trim().is_empty());
        if !target_has_article {
            return Some(SmartSuggestion::Article {
                article,
                word: target,
            });
        }
    }
    let base = lang
        .to_lowercase()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_string();
    if base == "de" {
        let vocab = &app.data.profiles.get(lang)?.vocab;
        if let Some(suggested) = detect_separable_verb(word, context, vocab) {
            return Some(SmartSuggestion::Separable { word: suggested });
        }
    }
    None
}

/// Port of production `detectArticle` (smart-suggest.ts); the
/// `state.vocab[word]?.article` emptiness checks live in
/// `smart_suggestion`. Boundaries: production uses `\p{L}\p{M}` classes;
/// native approximates with `char::is_alphabetic` (covers letters in
/// the supported languages de/fr/es/it). Matching runs on a
/// whitespace-collapsed lowercase copy of the context, so `\s+` in the
/// production patterns becomes a single space.
fn detect_article_suggestion(context: &str, word: &str, lang: &str) -> Option<(String, String)> {
    let base = lang
        .to_lowercase()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_string();
    // SUGGESTIBLE_ARTICLES: for de only the unambiguous der/die/das
    // (inflected dem/den/… do not identify one dictionary article).
    let articles: &[&str] = match base.as_str() {
        "de" => &["der", "die", "das"],
        "fr" => &["le", "la", "les", "un", "une", "l'"],
        "es" => &["el", "la", "los", "las", "un", "una", "unos", "unas"],
        "it" => &[
            "il", "lo", "la", "i", "gli", "le", "un", "uno", "una", "l'", "un'",
        ],
        _ => return None,
    };
    let ctx = context
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let word_lower = word.to_lowercase();
    let boundary_ok = |start: usize, end: usize| -> bool {
        let before_ok = ctx[..start]
            .chars()
            .next_back()
            .map_or(true, |c| !c.is_alphabetic());
        let after_ok = ctx[end..]
            .chars()
            .next()
            .map_or(true, |c| !c.is_alphabetic());
        before_ok && after_ok
    };
    let find_bounded = |needle: &str| -> bool {
        let mut from = 0usize;
        while let Some(found) = ctx[from..].find(needle) {
            let at = from + found;
            if boundary_ok(at, at + needle.len()) {
                return true;
            }
            from = at + 1;
        }
        false
    };
    let spaced: Vec<&str> = articles
        .iter()
        .filter(|a| !a.ends_with('\''))
        .copied()
        .collect();
    let attached: Vec<&str> = articles
        .iter()
        .filter(|a| a.ends_with('\''))
        .copied()
        .collect();
    for article in &spaced {
        let needle = format!("{article} {word_lower}");
        if find_bounded(&needle) {
            return Some(((*article).to_string(), word.to_string()));
        }
    }
    for article in &attached {
        let head = article.trim_end_matches('\'');
        for quote in ['\'', '\u{2019}'] {
            let needle = format!("{head}{quote}{word_lower}");
            if find_bounded(&needle) {
                return Some((format!("{head}'"), word.to_string()));
            }
        }
    }
    // The selected word IS an article: the next token is its noun.
    if spaced.contains(&word_lower.as_str()) {
        let tokens: Vec<&str> = ctx.split(' ').collect();
        if let Some(pos) = tokens.iter().position(|token| *token == word_lower) {
            if let Some(next) = tokens.get(pos + 1) {
                let target = next.trim_matches(|c: char| !c.is_alphabetic());
                if !target.is_empty() {
                    return Some((word_lower, target.to_string()));
                }
            }
        }
    }
    None
}

fn split_context_words(text: &str) -> Vec<&str> {
    // Production splits on /[\s.,!?;:"'(){}\[\]„”«»\-]+/.
    text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '.' | ','
                    | '!'
                    | '?'
                    | ';'
                    | ':'
                    | '"'
                    | '\''
                    | '('
                    | ')'
                    | '{'
                    | '}'
                    | '['
                    | ']'
                    | '\u{201e}'
                    | '\u{201d}'
                    | '\u{ab}'
                    | '\u{bb}'
                    | '-'
            )
    })
    .filter(|word| !word.is_empty())
    .collect()
}

/// Port of production `checkGermanSeparableVerb` (smart-suggest.ts):
/// if the clause containing the selected verb ends with a separable
/// prefix (and no saved `verb prefix` entry already consumes it),
/// suggest the combined entry word. Lists copied verbatim from
/// production. The vocab scan mirrors its prefix index: entries are
/// multi-word keys ending in the prefix word, status != New, compared
/// in the folded vocabulary key form for German.
fn detect_separable_verb(
    word: &str,
    context: &str,
    vocab: &std::collections::BTreeMap<String, WordEntry>,
) -> Option<String> {
    const DE_PREFIXES: &[&str] = &[
        "ab", "an", "auf", "aus", "bei", "ein", "fest", "her", "herein", "hin", "hinaus", "los",
        "mit", "nach", "vor", "vorbei", "weg", "weiter", "zu", "zurück", "zusammen", "dran",
        "drauf", "raus", "rein", "rüber", "runter",
    ];
    const PRONOUNS: &[&str] = &[
        "ich", "du", "er", "sie", "es", "wir", "ihr", "mich", "dich", "ihn", "uns", "euch",
        "ihnen", "mir", "dir", "ihm",
    ];
    const DE_ARTICLES: &[&str] = &[
        "der", "die", "das", "ein", "eine", "einen", "einem", "einer", "eines", "dem", "den", "des",
    ];
    const DE_PREPOSITIONS: &[&str] = &[
        "um", "in", "auf", "unter", "über", "vor", "nach", "für", "mit", "ohne", "aus", "bei",
        "von", "zu", "durch", "gegen", "wider", "entlang", "bis", "ab", "seit", "wegen", "während",
        "trotz", "statt",
    ];
    const DE_CONJUNCTIONS: &[&str] = &[
        "und", "oder", "aber", "weil", "dass", "wenn", "als", "denn", "ob", "obwohl", "da",
        "damit", "sodass",
    ];
    const DE_ADVERBS: &[&str] = &[
        "nicht",
        "auch",
        "so",
        "nur",
        "noch",
        "schon",
        "sehr",
        "immer",
        "oft",
        "hier",
        "da",
        "dort",
        "heute",
        "morgen",
        "gestern",
        "jetzt",
        "dann",
        "danach",
        "vorher",
        "wieder",
        "gerne",
        "vielleicht",
        "wohl",
        "ja",
        "nein",
        "doch",
        "mal",
        "eben",
        "einfach",
        "halt",
        "ganz",
        "gar",
    ];
    const DE_OTHERS: &[&str] = &[
        "sich", "mein", "dein", "sein", "unser", "euer", "ihr", "meine", "deine", "seine",
        "unsere", "eure", "ihre", "meinen", "deinen", "seinen", "unseren", "euren", "ihren",
        "jeden", "jede", "was", "wer", "wie", "wo", "wann", "warum", "wieso", "weshalb",
        "wohin", "woher", "wem", "wen", "man", "alle", "alles", "viele", "einige", "andere",
        "jedes", "jeder", "kein", "keine", "keinen", "keinem", "keiner", "gut", "viel", "wenig",
        "mehr",
    ];
    let is_non_verb = |candidate: &str| -> bool {
        let candidate = candidate.to_lowercase();
        PRONOUNS.contains(&candidate.as_str())
            || DE_ARTICLES.contains(&candidate.as_str())
            || DE_PREPOSITIONS.contains(&candidate.as_str())
            || DE_CONJUNCTIONS.contains(&candidate.as_str())
            || DE_ADVERBS.contains(&candidate.as_str())
            || DE_OTHERS.contains(&candidate.as_str())
    };

    let words_in_context = split_context_words(context);
    if words_in_context.len() <= 1 {
        return None;
    }
    let word_lower = word.to_lowercase();
    let is_number = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_numeric() || matches!(c, '.' | ','));
    if is_non_verb(word) || is_number {
        return None;
    }
    let word_index = words_in_context
        .iter()
        .position(|candidate| candidate.to_lowercase() == word_lower);
    let original_word = word_index.map_or(word, |index| words_in_context[index]);
    let is_capitalized = original_word
        .chars()
        .next()
        .map_or(false, |c| c.is_uppercase());
    let is_first_word = word_index == Some(0);
    if is_capitalized && !is_first_word {
        // Likely a noun; the prefix-at-clause-end heuristic is for verbs.
        return None;
    }
    // The separable prefix sits at the end of the clause (comma segment)
    // containing the verb, not necessarily at the sentence end.
    let mut clause_words = words_in_context.clone();
    for segment in context.split(',') {
        let segment_words = split_context_words(segment);
        if segment_words
            .iter()
            .any(|candidate| candidate.to_lowercase() == word_lower)
        {
            clause_words = segment_words;
            break;
        }
    }
    if clause_words.len() <= 1 {
        return None;
    }
    let last_word = clause_words[clause_words.len() - 1].to_lowercase();
    if !DE_PREFIXES.contains(&last_word.as_str()) || last_word == word_lower {
        return None;
    }
    // Already consumed? A saved non-New entry "{verb} {prefix}" whose
    // verb part occurs in this context (production compares folded
    // vocabulary forms, so "schließe" matches a saved "schliesse ab").
    let context_folded: std::collections::HashSet<String> = words_in_context
        .iter()
        .map(|candidate| tokenizer::vocabulary_word_key(candidate, "de"))
        .collect();
    for (key, entry) in vocab {
        if entry.status == VocabStatus::New {
            continue;
        }
        let Some((verb_part, tail)) = key.rsplit_once(' ') else {
            continue;
        };
        if tail.to_lowercase() != last_word || verb_part.is_empty() {
            continue;
        }
        if context_folded.contains(&tokenizer::vocabulary_word_key(verb_part, "de")) {
            return None;
        }
    }
    Some(format!("{word} {last_word}"))
}

/// Apply a separable-verb suggestion (production views/reader.ts:
/// `selectWord(suggestedWord, normalizeWord, true, selectedWordIndex)`
/// — select the combined entry, creating it when missing). Native
/// equivalent: create the entry with the current sentence as context
/// and select it. Reading position/nav ordinal are left alone (the
/// combined word has no token of its own; resolve_current_ordinal
/// ignores the stale nav_ordinal because its key no longer matches).
/// Accept an article smart suggestion (production
/// `updateWordField(word, "article", …)`): set the target entry's
/// article when still empty, creating a minimal entry when the target
/// is not in the vocabulary yet; the current selection is unchanged.
fn apply_article_suggestion(
    app: &mut WordHunterApp,
    lang: &str,
    article: &str,
    target: &str,
    context: &str,
) {
    let key = tokenizer::vocabulary_word_key(target, lang);
    let profile = app
        .data
        .profiles
        .entry(lang.to_string())
        .or_insert_with(|| Profile::new(lang, lang));
    let existing = profile
        .vocab
        .get(&key)
        .map(|entry| entry.article.trim().to_string());
    match existing {
        Some(existing) if !existing.is_empty() => {
            app.set_status(format!(
                "Article '{article}' suggested for '{target}' (already '{existing}')."
            ));
        }
        Some(_) => {
            let now = crate::model::now_iso();
            if let Some(entry) = profile.vocab.get_mut(&key) {
                entry.article = article.to_string();
                entry.updated_at = now;
            }
            app.save();
            app.set_status(format!("Article '{article}' set for '{target}'."));
        }
        None => {
            let now = crate::model::now_iso();
            profile.vocab.insert(
                key,
                WordEntry {
                    word: target.to_string(),
                    article: article.to_string(),
                    status: VocabStatus::New,
                    context: context.to_string(),
                    added_at: now.clone(),
                    updated_at: now,
                    next_date: crate::model::today_iso(),
                    ..WordEntry::default()
                },
            );
            app.save();
            app.set_status(format!("Article '{article}' set for '{target}'."));
        }
    }
}

fn apply_separable_suggestion(
    app: &mut WordHunterApp,
    lang: &str,
    suggested: &str,
    context: &str,
    source_title: &str,
) {
    let key = tokenizer::vocabulary_word_key(suggested, lang);
    let profile = app
        .data
        .profiles
        .entry(lang.to_string())
        .or_insert_with(|| Profile::new(lang, lang));
    if !profile.vocab.contains_key(&key) {
        let now = crate::model::now_iso();
        profile.vocab.insert(
            key.clone(),
            WordEntry {
                word: suggested.to_string(),
                status: VocabStatus::New,
                context: context.to_string(),
                source_title: source_title.to_string(),
                added_at: now.clone(),
                updated_at: now,
                next_date: crate::model::today_iso(),
                ..WordEntry::default()
            },
        );
    }
    // New selection: in-text answer starts hidden, auto-translate queued
    // for a still-empty translation (same hooks as select_word).
    queue_auto_translate(app, lang, &key);
    app.selected_word_key = Some(key);
    app.reader.pending_delete_key = None;
    app.reader.review_revealed_for = None;
    app.reader.review_completed_for = None;
    app.reader.ai_note_choice = None;
    app.reader.show_word_panel = true;
    app.data.prefs.reader_word_panel_visible = true;
    app.save();
    app.set_status(format!("Selected suggested word: {suggested}"));
}
