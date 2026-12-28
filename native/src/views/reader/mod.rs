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
//! Reader submodules handle translation, bookmarks, PDF/OCR viewing and box editing,
//! embedded video sync, TTS read-aloud, modals, the word panel, and smart suggestions.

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

mod bookmarks;
mod modals;
mod pdf_ocr;
mod suggestions;
mod translate;
mod tts_playback;
mod video;
mod word_panel;

pub use bookmarks::remap_reader_bookmarks_for_algorithm;
pub use pdf_ocr::{PDF_ZOOM_MAX, PDF_ZOOM_MIN};
pub use translate::{open_url, translate_text};
pub(crate) use translate::{effective_translation_target, render_simple_markdown};
pub(crate) use tts_playback::stop_tts;

use bookmarks::{
    bookmark_dot_color, bookmark_snippet, jump_to_bookmark, open_bookmarks_modal,
    paint_bookmark_ribbon, show_bookmarks_modal,
};
use modals::{
    clear_reader_image_picker, open_reader_edit_modal, open_reader_image_picker,
    show_pocket_options_sheet, show_reader_delete_confirm_modal, show_reader_edit_word_modal,
    show_reader_image_picker,
};
use pdf_ocr::*;
use suggestions::*;
use translate::{
    ai_explanation_cache_key, needs_auto_translation, percent_encode, poll_context_translate,
    queue_auto_translate, spawn_context_translate, spawn_translate,
};
use tts_playback::{
    pump_tts, read_aloud_fallback_ordinal, speak_single, toggle_read_aloud, tts_busy,
    word_y_range_in_cached_entry,
};
use video::{show_embedded_video_panel, yt_cue_pill_layout};
use word_panel::{paint_keycap, render_shortcuts_card, show_word_panel_with_sticky_header};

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
    /// Active Android native TTS queue generation (background-resilient Read-Aloud).
    pub android_tts_queue_gen: Option<i32>,
    #[cfg(target_os = "android")]
    android_tts_batch: Vec<TtsJob>,
    #[cfg(target_os = "android")]
    android_tts_batch_idx: Option<usize>,
    #[cfg(target_os = "android")]
    android_tts_batch_started: Option<Instant>,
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
    /// True when the pending AI request should bypass the local cache and
    /// regenerate a fresh response from the AI endpoint.
    pub ai_force_regenerate: bool,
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
    /// Pocket Reader Options (`···`) sheet open state.
    pub pocket_options_open: bool,
    /// Pocket Reader Focus / Hide Chrome mode (hides top and bottom bars).
    pub pocket_chrome_hidden: bool,
    /// Draft text for Pocket Reader page jump input inside Options sheet.
    pub pocket_page_jump_input: String,
    /// Pending pinch/trackpad PDF zoom change waiting to persist on gesture release.
    pdf_pinch_zoom_dirty: bool,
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
        self.pocket_options_open = false;
        self.pocket_page_jump_input.clear();
        self.pdf_pinch_zoom_dirty = false;
        self.android_tts_queue_gen = None;
        #[cfg(target_os = "android")]
        {
            self.android_tts_batch.clear();
            self.android_tts_batch_idx = None;
            self.android_tts_batch_started = None;
        }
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
    Pan,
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
            android_tts_queue_gen: None,
            #[cfg(target_os = "android")]
            android_tts_batch: Vec::new(),
            #[cfg(target_os = "android")]
            android_tts_batch_idx: None,
            #[cfg(target_os = "android")]
            android_tts_batch_started: None,
            playback_ordinal: None,
            playback_follow_ordinal: None,
            playback_follow_refine: false,
            focus_field: None,
            ai_explain_pending: false,
            ai_force_regenerate: false,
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
            pocket_options_open: false,
            pocket_chrome_hidden: false,
            pocket_page_jump_input: String::new(),
            pdf_pinch_zoom_dirty: false,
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
    inline_cue_mode: u8,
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
#[cfg_attr(target_os = "android", allow(dead_code))]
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
    #[cfg_attr(target_os = "android", allow(dead_code))]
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
                let voice = crate::tts::android_voice_for_prefs(&app.data.prefs, &eff_lang);
                let _ = crate::tts::speak_android_with_voice(
                    &headword,
                    &eff_lang,
                    &app.data.prefs.tts_rate,
                    &voice,
                );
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

fn reader_tr(app: &WordHunterApp, key: &str, fallback: &str) -> String {
    let s = app.t(key);
    if s == key {
        fallback.to_string()
    } else {
        s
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
        if app.reader.show_word_panel
            && (app.selected_word_key.is_some() || app.reader.nav_ordinal.is_some())
        {
            if app.selected_word_key.is_none() {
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
            }
            if app.selected_word_key.is_some() {
                app.reader.ai_explain_pending = true;
                if app.reader.ai_text.is_some() {
                    app.reader.ai_force_regenerate = true;
                }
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
            || app.ocr_regen.open
            || app.update_available.is_some()
            || app.reader.ocr_correction_open
            || app.reader.ocr_box_editor.is_some()
            || app.reader.bookmarks_modal_open
            || app.reader.pocket_options_open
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
            } else if app.reader.pocket_options_open {
                app.reader.pocket_options_open = false;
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
            || app.reader.pocket_options_open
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
            || app.ocr_regen.open
            || app.reader.ocr_box_editor.is_some()
            || app.reader.bookmarks_modal_open
            || app.reader.pocket_options_open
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
            if app.reader.ai_text.is_some() {
                app.reader.ai_force_regenerate = true;
            }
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
    if !compact_reader {
        app.reader.pocket_options_open = false;
        app.reader.pocket_chrome_hidden = false;
    }
    let pocket_page_info: Option<(u32, u32)> = if is_pdf_source {
        let tot = pdf_total_pages(&content);
        if tot > 1 {
            Some((current_pdf_page(app, &text_id, &content, tot), tot))
        } else {
            None
        }
    } else if !continuous_mode && total_pages > 1 {
        Some((current_page as u32, total_pages as u32))
    } else {
        None
    };

    // Compact mobile (< 700px): calm Tauri Pocket header (book dropdown, optional page badge,
    // circular find & options `···`) and compact stats + hairline progress bar.
    // Hidden in Pocket Focus / Hide Chrome mode (`pocket_chrome_hidden`).
    if compact_reader && !app.reader.pocket_chrome_hidden {
        let find_tip = {
            let s = app.t("reader.findPlaceholder");
            if s == "reader.findPlaceholder" {
                "Find in book".to_string()
            } else {
                s
            }
        };
        let options_tip = reader_tr(app, "reader.optionsTitle", "Reader options");
        let page_jump_tip = reader_tr(app, "reader.pageJumpLabel", "Go to page");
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
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let find_btn_sz = 36.0;
                        let opt_btn_sz = 36.0;
                        let page_badge_label =
                            pocket_page_info.map(|(cur_p, tot_p)| format!("{cur_p}/{tot_p}"));
                        let page_badge_w = page_badge_label.as_ref().map_or(0.0, |lbl| {
                            let tw = ui
                                .painter()
                                .layout_no_wrap(
                                    lbl.clone(),
                                    egui::FontId::proportional(11.5),
                                    theme_tokens.ink,
                                )
                                .size()
                                .x;
                            (tw + 14.0).clamp(44.0, 82.0)
                        });
                        let right_needed = find_btn_sz
                            + opt_btn_sz
                            + 14.0
                            + if page_badge_w > 0.0 {
                                page_badge_w + 6.0
                            } else {
                                0.0
                            };
                        let combo_w = (ui.available_width() - right_needed).max(96.0);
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
                        if let (Some((cur_p, _)), Some(lbl)) =
                            (pocket_page_info, page_badge_label.as_ref())
                        {
                            let pg_btn = ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(lbl)
                                            .size(11.5)
                                            .strong()
                                            .color(theme_tokens.ink),
                                    )
                                    .min_size(egui::vec2(page_badge_w, find_btn_sz))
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
                                    .corner_radius(egui::CornerRadius::same(18)),
                                )
                                .on_hover_text(&page_jump_tip);
                            if pg_btn.clicked() {
                                app.reader.pocket_page_jump_input = cur_p.to_string();
                                app.reader.pocket_options_open = true;
                            }
                        }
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
                                    .corner_radius(egui::CornerRadius::same(18)),
                            )
                            .on_hover_text(find_tip);
                        crate::svg_assets::paint_icon_at(
                            ui.ctx(),
                            ui.painter(),
                            find_btn.rect.center(),
                            16.5,
                            crate::svg_assets::UiIcon::Search,
                            theme_tokens.sidebar_ink,
                        );
                        if find_btn.clicked() {
                            app.reader.find_open = !app.reader.find_open;
                            if app.reader.find_open {
                                app.reader.find_focus_pending = true;
                            }
                        }
                        let opt_btn = ui
                            .add(
                                egui::Button::new("")
                                    .min_size(egui::vec2(opt_btn_sz, opt_btn_sz))
                                    .fill(if app.reader.pocket_options_open {
                                        theme_tokens.sidebar_active
                                    } else {
                                        theme_tokens.sidebar_bg
                                    })
                                    .stroke(egui::Stroke::new(
                                        1.0,
                                        egui::Color32::from_white_alpha(36),
                                    ))
                                    .corner_radius(egui::CornerRadius::same(18)),
                            )
                            .on_hover_text(&options_tip);
                        crate::svg_assets::paint_icon_at(
                            ui.ctx(),
                            ui.painter(),
                            opt_btn.rect.center(),
                            17.5,
                            crate::svg_assets::UiIcon::MoreHorizontal,
                            theme_tokens.sidebar_ink,
                        );
                        if opt_btn.clicked() {
                            app.reader.pocket_options_open = !app.reader.pocket_options_open;
                            if app.reader.pocket_options_open {
                                if let Some((cur_p, _)) = pocket_page_info {
                                    app.reader.pocket_page_jump_input = cur_p.to_string();
                                }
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
                            ui.spacing_mut().item_spacing.x = 5.0;
                            let focus_pending = app.reader.find_focus_pending;
                            app.reader.find_focus_pending = false;
                            let input_w = (ui.available_width() - 176.0).max(80.0);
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
                            let find_nav_btn = |ui: &mut egui::Ui, label: &str| {
                                ui.add(
                                    egui::Button::new(
                                        egui::RichText::new(label)
                                            .size(15.0)
                                            .strong()
                                            .color(theme_tokens.ink),
                                    )
                                    .min_size(egui::vec2(34.0, 32.0))
                                    .corner_radius(egui::CornerRadius::same(6))
                                    .fill(crate::app::glass_control_fill(
                                        &theme_tokens,
                                        false,
                                        false,
                                    ))
                                    .stroke(crate::app::glass_control_stroke(
                                        &theme_tokens,
                                        false,
                                        false,
                                    )),
                                )
                            };
                            if find_nav_btn(ui, "‹").clicked() {
                                find_toolbar_action.set(Some(FindAction::Prev));
                            }
                            if find_nav_btn(ui, "›").clicked() {
                                find_toolbar_action.set(Some(FindAction::Next));
                            }
                            if find_nav_btn(ui, "×").clicked() {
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
    let reader_modal_open = app.any_modal_open()
        || app.sidebar_open
        || app.reader.pocket_options_open
        || app.reader.ocr_box_editor.is_some();
    let mut pocket_restore_layer: Option<egui::LayerId> = None;
    let mut pocket_bar_layer: Option<egui::LayerId> = None;
    let mut pocket_sheet_layer: Option<egui::LayerId> = None;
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
        let show_pocket_bar = !ime_open && !app.reader.pocket_chrome_hidden;
        if app.reader.pocket_chrome_hidden {
            let restore_tip = reader_tr(app, "reader.showBars", "Show reader bars");
            let restore_area = egui::Area::new(egui::Id::unique("pocket-restore-chrome-pill"))
                .order(egui::Order::Middle)
                .interactable(!reader_modal_open)
                .fixed_pos(egui::pos2(
                    (safe_rect.max.x - 46.0).max(safe_rect.min.x + 8.0),
                    safe_rect.min.y + 8.0,
                ))
                .movable(false)
                .constrain(false)
                .show(ui.ctx(), |ui| {
                    let [pr, pg, pb, _] = theme_tokens.sidebar_bg.to_srgba_unmultiplied();
                    let btn = ui
                        .add(
                            egui::Button::new("")
                                .min_size(egui::vec2(38.0, 38.0))
                                .fill(egui::Color32::from_rgba_unmultiplied(pr, pg, pb, 168))
                                .stroke(egui::Stroke::new(
                                    1.0,
                                    egui::Color32::from_white_alpha(64),
                                ))
                                .corner_radius(egui::CornerRadius::same(19)),
                        )
                        .on_hover_text(&restore_tip);
                    crate::svg_assets::paint_icon_at(
                        ui.ctx(),
                        ui.painter(),
                        btn.rect.center(),
                        18.0,
                        crate::svg_assets::UiIcon::MoreHorizontal,
                        theme_tokens.sidebar_ink,
                    );
                    if btn.clicked() {
                        app.reader.pocket_chrome_hidden = false;
                    }
                });
            pocket_restore_layer = Some(restore_area.response.layer_id);
        }
        if show_pocket_bar {
        // Pocket calm deep-navy bottom bar (android-pocket.css:675):
        // Menu | Highlight eye | Play/Stop | Prev | Next | Bookmarks.
        let bar_area = egui::Area::new(egui::Id::unique("pocket-reader-bar"))
            .order(egui::Order::Middle)
            .interactable(!reader_modal_open)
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
                            let tts_tip = if busy {
                                reader_tr(app, "reader.stopReading", "Stop reading")
                            } else {
                                reader_tr(app, "reader.readAloud", "Read aloud")
                            };
                            let tts_r = bar_slot(ui, &tts_tip);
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
                            let prev_tip = reader_tr(app, "reader.previousWord", "Previous word");
                            let prev_r = bar_slot(ui, &prev_tip);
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
                            let next_tip = reader_tr(app, "reader.nextWord", "Next word");
                            let next_r = bar_slot(ui, &next_tip);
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
                            let bm_tip = reader_tr(app, "reader.bookmarks", "Bookmarks");
                            let bm_r = bar_slot(ui, &bm_tip);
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
        pocket_bar_layer = Some(bar_area.response.layer_id);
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
                .order(egui::Order::Middle)
                .interactable(!reader_modal_open)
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
                                is_pdf_source,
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
            pocket_sheet_layer = Some(sheet_area.response.layer_id);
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
    let start_word = if continuous_mode {
        0
    } else {
        (current_page - 1) * wpp_usize
    };
    let page_start_token = if continuous_mode || start_word == 0 {
        0
    } else {
        word_token_global
            .get(start_word)
            .copied()
            .unwrap_or(total_tokens)
    };
    let page_end_token = if continuous_mode {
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
    let bottom_bar_h = if compact_reader && !app.reader.pocket_chrome_hidden {
        58.0
    } else {
        0.0
    };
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
                                #[cfg_attr(target_os = "android", allow(unused_mut))]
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
                                                let prev_lbl =
                                                    reader_tr(app, "vocab.reviewPrev", "Prev");
                                                let next_lbl =
                                                    reader_tr(app, "vocab.reviewNext", "Next");
                                                ui.label(format!("{shown}/{total}"));
                                                if ui.small_button(&prev_lbl).clicked() {
                                                    find_toolbar_action.set(Some(FindAction::Prev));
                                                }
                                                if ui.small_button(&next_lbl).clicked() {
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
                                        if !focus_mode && !cfg!(target_os = "android") {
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
                                                            .on_hover_text(reader_tr(
                                                                app,
                                                                "reader.decreaseFontTip",
                                                                "Decrease font size (Ctrl+-)",
                                                            ));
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
                                                            .on_hover_text(reader_tr(
                                                                app,
                                                                "reader.increaseFontTip",
                                                                "Increase font size (Ctrl++)",
                                                            ));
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
                                            let toolbar_tts_lang =
                                                tts_lang_for_book(&lang, &app.data.prefs);
                                            toggle_read_aloud(
                                                app,
                                                &tokenized,
                                                &paragraphs,
                                                &toolbar_tts_lang,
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
                                            &reader_tr(
                                                app,
                                                "reader.findInTextTip",
                                                "Find in text (Ctrl+F)",
                                            ),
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
                                            &reader_tr(
                                                app,
                                                "reader.optionsTitle",
                                                "Reader options",
                                            ),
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
                                            let itr_lbl = if cfg!(target_os = "android") {
                                                app.t("settings.inTextReview")
                                            } else {
                                                format!("{} (r)", app.t("settings.inTextReview"))
                                            };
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
                                            let prev_lbl =
                                                reader_tr(app, "vocab.reviewPrev", "Prev");
                                            let next_lbl =
                                                reader_tr(app, "vocab.reviewNext", "Next");
                                            ui.label(format!("{shown}/{total}"));
                                            if ui.small_button(&prev_lbl).clicked() {
                                                find_toolbar_action.set(Some(FindAction::Prev));
                                            }
                                            if ui.small_button(&next_lbl).clicked() {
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
                                    let regen_ocr_label =
                                        ocr_tr(app, "ocrRegen.title", "Regenerate OCR");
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
                                            pan_tool: ocr_tr(app, "reader.pdfPanTool", "Pan"),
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
                                        let touch_ocr_mode =
                                            cfg!(target_os = "android") || compact_reader;
                                        let mut bar_action: Option<OcrBoxBarAction> = None;
                                        if let Some(ed) = app.reader.ocr_box_editor.as_mut() {
                                            bar_action = show_ocr_box_edit_bar(
                                                ui,
                                                ed,
                                                &lang,
                                                &algo_snap,
                                                touch_ocr_mode,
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
                                        let (
                                            img_rect,
                                            tb_action,
                                            playback_followed,
                                            pdf_footer_goto,
                                            persist_pinch_zoom,
                                        ) = show_pdf_ocr_viewer(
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
                                            &regen_ocr_label,
                                            ocr_overlay_data.as_ref(),
                                            app.reader.ocr_box_editor.as_mut(),
                                            &lang,
                                            &algo_snap,
                                            &mut overlay_word_click,
                                            &mut overlay_word_dblclick,
                                            &theme_tokens,
                                            &token_colors,
                                            &mut app.reader.pdf_zoom,
                                            &mut app.reader.pdf_pinch_zoom_dirty,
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
                                            touch_ocr_mode,
                                        );
                                        if persist_pinch_zoom {
                                            app.ui_state.pdf_zoom = app.reader.pdf_zoom;
                                            app.store.save_ui_state(&app.ui_state);
                                        }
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
                                            Some(PdfToolbarAction::RegenerateOcr) => {
                                                app.open_ocr_regen_modal(
                                                    &text_id,
                                                    Some(current_pdf_page),
                                                );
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
                                                        crate::svg_assets::UiIcon::Reload,
                                                        &regen_ocr_label,
                                                        true,
                                                        &theme_tokens,
                                                    )
                                                    .clicked()
                                                    {
                                                        app.open_ocr_regen_modal(
                                                            &text_id,
                                                            Some(current_pdf_page),
                                                        );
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
                                let has_video_cues = yt_video_id.is_some()
                                    && app
                                        .ui_state
                                        .video_cues
                                        .get(&text_id)
                                        .is_some_and(|cues| !cues.is_empty());
                                let inline_cue_mode: u8 = if !has_video_cues {
                                    0
                                } else if side_pad < 50.0 {
                                    1
                                } else if side_pad < 60.0 {
                                    2
                                } else if side_pad < 70.0 {
                                    3
                                } else {
                                    4
                                };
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
                                    inline_cue_mode,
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
                                        if let Some(cue) = non_empty_cue_paras
                                            .binary_search(&p_idx)
                                            .ok()
                                            .and_then(|ci| video_cues_snapshot.get(ci))
                                            .copied()
                                        {
                                            let (_, _, is_inline) =
                                                yt_cue_pill_layout(cue, side_pad);
                                            if is_inline {
                                                para_h += 28.0;
                                            }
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
                                                let inline_cue_pill = cue_for_para.and_then(|cue| {
                                                    let (ts_label, _, is_inline) =
                                                        yt_cue_pill_layout(cue, side_pad);
                                                    is_inline.then_some((cue, ts_label))
                                                });
                                                if let Some((cue, ref ts_label)) = inline_cue_pill {
                                                    let tip = jump_to_cue_tpl
                                                        .replace("{time}", ts_label);
                                                    let label_font =
                                                        egui::FontId::proportional(11.5);
                                                    let ts_w = ui
                                                        .painter()
                                                        .layout_no_wrap(
                                                            ts_label.clone(),
                                                            label_font.clone(),
                                                            theme_tokens.ink,
                                                        )
                                                        .size()
                                                        .x;
                                                    let pill_w = (ts_w + 30.0).max(58.0);
                                                    let pill_h = 24.0_f32;
                                                    ui.horizontal(|ui| {
                                                        let (pill_rect, pill_resp) = ui
                                                            .allocate_exact_size(
                                                                egui::vec2(pill_w, pill_h),
                                                                egui::Sense::click(),
                                                            );
                                                        let pill_resp = pill_resp
                                                            .on_hover_cursor(
                                                                egui::CursorIcon::PointingHand,
                                                            )
                                                            .on_hover_text(tip);
                                                        let active_or_hov = is_active_video_para
                                                            || pill_resp.hovered();
                                                        ui.painter().rect(
                                                            pill_rect,
                                                            egui::CornerRadius::same(12),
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
                                                                        .gamma_multiply(0.75)
                                                                } else {
                                                                    theme_tokens.line
                                                                },
                                                            ),
                                                            egui::StrokeKind::Inside,
                                                        );
                                                        let fg = if active_or_hov {
                                                            theme_tokens.accent
                                                        } else {
                                                            theme_tokens.muted
                                                        };
                                                        crate::svg_assets::paint_icon_at(
                                                            ui.ctx(),
                                                            ui.painter(),
                                                            egui::pos2(
                                                                pill_rect.left() + 12.0,
                                                                pill_rect.center().y,
                                                            ),
                                                            11.0,
                                                            crate::svg_assets::UiIcon::Play,
                                                            fg,
                                                        );
                                                        ui.painter().text(
                                                            egui::pos2(
                                                                pill_rect.left() + 22.0,
                                                                pill_rect.center().y,
                                                            ),
                                                            egui::Align2::LEFT_CENTER,
                                                            ts_label,
                                                            label_font,
                                                            fg,
                                                        );
                                                        if pill_resp.clicked()
                                                            && !app.gestures.clicks_suppressed()
                                                        {
                                                            video_seek_req = Some(
                                                                cue.start_ms as f64 / 1000.0,
                                                            );
                                                        }
                                                    });
                                                    ui.add_space(4.0);
                                                    rendered_slot_h += pill_h + 4.0;
                                                }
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
                                                    let (ts_label, pill_w, is_inline) =
                                                        yt_cue_pill_layout(cue, side_pad);
                                                    if para_end_y > para_start_y && !is_inline {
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
                                                if (rendered_slot_h - cache.heights[slot]).abs()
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
                                    if !app.reader.text_sel_dragging && !reader_modal_open {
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
                                            .order(egui::Order::Middle)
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
                                        let top_lbl =
                                            reader_tr(app, "reader.scrollTop", "Top");
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new(&top_lbl)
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
                        let show_shortcuts = if cfg!(target_os = "android") {
                            false
                        } else if has_word_or_phrase {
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
                                            is_pdf_source,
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
                                    is_pdf_source,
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
                let overlay_panel_resp =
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
                                is_pdf_source,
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
                        if !cfg!(target_os = "android")
                            && !has_word_or_phrase
                            && !focus_mode
                            && row_height > 260.0
                        {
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
                if !reader_modal_open && !egui::Popup::is_any_open(ui.ctx()) {
                    ui.ctx().move_to_top(overlay_panel_resp.response.layer_id);
                }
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
            if word_positions.get(anchor).map(|x| x.0) == word_positions.get(lp_ord).map(|x| x.0) {
                app.reader.transient_range = Some((anchor, lp_ord));
                app.reader.phrase_anchor = Some(anchor);
            } else {
                app.reader.transient_range = Some((lp_ord, lp_ord));
                app.reader.phrase_anchor = Some(lp_ord);
            }
        } else if let Some(prev) = app.reader.nav_ordinal {
            let same_para = word_positions.get(prev).map(|x| x.0)
                == word_positions.get(lp_ord).map(|x| x.0);
            if prev != lp_ord
                && app.selected_word_key.is_some()
                && same_para
                && prev.abs_diff(lp_ord) <= 12
            {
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
                                let voice =
                                    crate::tts::android_voice_for_prefs(&app.data.prefs, &eff_lang);
                                let _ = crate::tts::speak_android_with_voice(
                                    &headword,
                                    &eff_lang,
                                    &app.data.prefs.tts_rate,
                                    &voice,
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

    // Raise Pocket chrome & word sheet above page-level Middle overlays (such as
    // pdf-ocr-floating-toolbar and reader-drag-copy-pill) when no modal/sheet is
    // open; options sheet and modals below still stack strictly on top.
    if !reader_modal_open {
        if let Some(layer) = pocket_restore_layer {
            ui.ctx().move_to_top(layer);
        }
        if let Some(layer) = pocket_bar_layer {
            ui.ctx().move_to_top(layer);
        }
        if let Some(layer) = pocket_sheet_layer {
            ui.ctx().move_to_top(layer);
        }
    }

    // Pocket options sheet before modal windows so opening a modal (e.g. OCR regen,
    // bookmarks, edit word) from the sheet immediately renders above it on Frame 0.
    let pdf_has_img_for_opts = stored_pdf_image_name.is_some()
        || (!source_path.trim().is_empty() && std::path::Path::new(&source_path).is_file());
    show_pocket_options_sheet(
        app,
        ui,
        &text_id,
        content,
        is_pdf_source,
        pdf_has_img_for_opts,
        continuous_mode,
        current_page,
        total_pages,
        word_positions,
        tokenized,
        paragraph_char_offsets,
    );

    // Modal-style windows last, so a click this frame opens them immediately on top.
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
            let voice = crate::tts::android_voice_for_prefs(&app.data.prefs, &tts_lang);
            let _ = crate::tts::speak_android_with_voice(
                &headword,
                &tts_lang,
                &app.data.prefs.tts_rate,
                &voice,
            );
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

