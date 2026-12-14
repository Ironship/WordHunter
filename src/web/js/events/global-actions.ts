import { registerFrontendStateFlusher, state } from "../state.js";
import { clearReaderSelection } from "../reader/selection.js";
import { gradeReview, loadMoreVocab, removeFromSrs } from "../views/vocabulary.js";
import {
  confirmAndDeleteWord,
  handleReviewAction,
  ignoreWord,
  removeWordImage,
  setWordImage,
  setWordStatus,
  updateWordField
} from "../vocab-actions.js";
import { exportVocabularySelection } from "../sync-actions.js";
import { setReaderFontSize, syncSettingsControls, updatePreferenceValue } from "../preferences.js";
import { openYouGlish } from "../youglish.js";
import { speakText, speakWord, stopSpeaking } from "../tts.js";
import { copySelectedWordToClipboard, getSelectedReaderActionText, openDictionary } from "./shared.js";
import { renderImageSearch } from "./image-search.js";
import { formatHeadword } from "../vocabulary/article.js";
import { getTextFromWordIndex } from "../tokenizer_v2.js";
import { effectiveLearningLanguage } from "../translator-preferences.js";

interface ReaderTtsStart {
  tokenIndex: number;
  textWordIndex: number;
}

function readerTtsStartAt(tokens: HTMLElement[], tokenIndex: number): ReaderTtsStart | null {
  const token = tokens[tokenIndex];
  if (!token) return null;
  const pdfPageWordIndex = Number(token.dataset.pdfPageWordIndex);
  return {
    tokenIndex,
    textWordIndex: Number.isInteger(pdfPageWordIndex) && pdfPageWordIndex >= 0
      ? pdfPageWordIndex
      : tokenIndex
  };
}

function getReaderTtsStart(readerTextEl: HTMLElement | null): ReaderTtsStart | null {
  if (!readerTextEl) return null;
  const tokens = Array.from(readerTextEl.querySelectorAll<HTMLElement>(".word-token"));
  if (!tokens.length) return null;

  const anchor = Number(state.readerSelectionRange?.anchor);
  const focus = Number(state.readerSelectionRange?.focus);
  if (Number.isInteger(anchor) && Number.isInteger(focus)) {
    const rangeStart = Math.min(anchor, focus);
    if (rangeStart >= 0 && rangeStart < tokens.length) return readerTtsStartAt(tokens, rangeStart);
  }

  if (Number.isInteger(state.selectedWordIndex)) {
    const exactIndex = tokens.findIndex((token) => Number(token.dataset.wordIndex) === state.selectedWordIndex);
    if (exactIndex >= 0) return readerTtsStartAt(tokens, exactIndex);
  }

  const activeToken = window.lastActiveToken;
  if (activeToken instanceof HTMLElement && readerTextEl.contains(activeToken)) {
    const activeIndex = tokens.indexOf(activeToken);
    if (activeIndex >= 0) return readerTtsStartAt(tokens, activeIndex);
  }

  return readerTtsStartAt(tokens, tokens.findIndex((token) => token.classList.contains("selected")));
}

function playReaderText(playTextBtn: HTMLElement): void {
  const readerTextEl = document.getElementById("reader-text");
  let currentText = getReaderTextForTts(readerTextEl);
  const start = getReaderTtsStart(readerTextEl);
  const indexedText = start && currentText
    ? getTextFromWordIndex(
        currentText,
        start.textWordIndex,
        effectiveLearningLanguage(state.preferences),
        state.preferences.wordDetectionAlgorithm || "modern"
      )
    : null;
  if (indexedText) {
    currentText = indexedText;
  } else if (state.selectedWord && currentText) {
    const wordIndex = currentText.toLowerCase().indexOf(state.selectedWord.toLowerCase());
    if (wordIndex >= 0) currentText = currentText.slice(wordIndex);
  }
  const stopBtn = document.getElementById("tts-stop-text");
  if (playTextBtn && stopBtn) { playTextBtn.hidden = true; stopBtn.hidden = false; }
  speakText(currentText, readerTextEl, () => {
    if (playTextBtn && stopBtn) { playTextBtn.hidden = false; stopBtn.hidden = true; }
  }, { startTokenIndex: indexedText ? start?.tokenIndex : undefined });
}

function getReaderTextForTts(readerTextEl: HTMLElement | null): string {
  if (!readerTextEl) return "";
  const ttsText = readerTextEl.dataset.ttsText || "";
  if (ttsText.trim()) return ttsText;
  return readerTextEl.innerText || readerTextEl.textContent || "";
}

function handleReviewButton(reviewButton: HTMLElement): void {
  if (reviewButton.dataset.reviewAction === "search-image") {
    const word = reviewButton.dataset.word;
    const container = document.getElementById(`review-image-search-results-${word}`);
    if (container) renderImageSearch(container, word);
  } else if (reviewButton.dataset.reviewAction === "ai-explain") {
    void import("../vocabulary/review-ai.js").then(({ runReviewCardAiExplain }) =>
      runReviewCardAiExplain(reviewButton as HTMLButtonElement, reviewButton.dataset.word || "")
    );
  } else if (reviewButton.dataset.reviewAction === "practice-ahead") {
    // Lazy import keeps the global-actions dependency surface unchanged for
    // harnesses that mock views/vocabulary.js.
    void import("../vocabulary/review-card.js").then(({ startPracticeAhead }) => startPracticeAhead());
  } else {
    handleReviewAction(reviewButton.dataset.reviewAction);
  }
}

const UPLOAD_IMAGE_MAX_DIMENSION = 1024;
const UPLOAD_IMAGE_JPEG_QUALITY = 0.85;
// Keep uploads at-or-below ~300 KB binary (~400 KB base64) untouched so small
// PNGs keep transparency; anything bigger is downscaled + re-encoded as JPEG.
const UPLOAD_IMAGE_PASSTHROUGH_DATAURL_CHARS = 400 * 1024;

function compressImageDataUrl(dataUrl: string): Promise<string> {
  return new Promise((resolve) => {
    const image = new Image();
    image.onload = () => {
      try {
        const sourceWidth = image.naturalWidth || image.width || 1;
        const sourceHeight = image.naturalHeight || image.height || 1;
        const scale = Math.min(1, UPLOAD_IMAGE_MAX_DIMENSION / Math.max(sourceWidth, sourceHeight));
        const width = Math.max(1, Math.round(sourceWidth * scale));
        const height = Math.max(1, Math.round(sourceHeight * scale));
        const canvas = document.createElement("canvas");
        canvas.width = width;
        canvas.height = height;
        const context = canvas.getContext("2d");
        if (!context) {
          resolve(dataUrl);
          return;
        }
        context.drawImage(image, 0, 0, width, height);
        resolve(canvas.toDataURL("image/jpeg", UPLOAD_IMAGE_JPEG_QUALITY));
      } catch {
        resolve(dataUrl);
      }
    };
    image.onerror = () => resolve(dataUrl);
    image.src = dataUrl;
  });
}

function handleUploadImageInput(uploadFileInput: HTMLInputElement): void {
  if (!uploadFileInput.files?.[0]) return;
  const word = uploadFileInput.dataset.uploadImage;
  const file = uploadFileInput.files[0];
  const reader = new FileReader();
  reader.onload = (event: ProgressEvent<FileReader>) => {
    const raw = event.target?.result;
    if (typeof raw !== "string") return;
    if (raw.length <= UPLOAD_IMAGE_PASSTHROUGH_DATAURL_CHARS) {
      setWordImage(word, raw);
      return;
    }
    void compressImageDataUrl(raw).then((compressed) => setWordImage(word, compressed));
  };
  reader.readAsDataURL(file);
  uploadFileInput.value = "";
}

function eventElement(target: EventTarget | null): Element | null {
  return target && typeof (target as Element).closest === "function" ? target as Element : null;
}

function handleGlobalClick(event: MouseEvent): void {
  const target = eventElement(event.target);
  if (!target) return;
  const closeWordPanelBtn = target.closest<HTMLElement>("[data-close-word-panel]");
  if (closeWordPanelBtn) {
    document.documentElement.classList.remove("pocket-word-panel-open");
    clearReaderSelection(true);
    return;
  }

  const ttsWordBtn = target.closest<HTMLElement>("[data-tts-word]");
  if (ttsWordBtn) speakWord((state.currentView === "reader" && getSelectedReaderActionText(true)) || ttsWordBtn.dataset.ttsWord);

  const youglishBtn = target.closest<HTMLElement>("[data-youglish-word]");
  if (youglishBtn) openYouGlish((state.currentView === "reader" && getSelectedReaderActionText()) || youglishBtn.dataset.youglishWord);

  const dictBtn = target.closest<HTMLElement>("[data-dict-word]");
  if (dictBtn) openDictionary((state.currentView === "reader" && getSelectedReaderActionText()) || dictBtn.dataset.dictWord);

  const copyWordBtn = target.closest<HTMLElement>("[data-copy-word]");
  if (copyWordBtn) copySelectedWordToClipboard();

  const clickPath = event.composedPath?.() || [];
  const clickedReaderSurface = target.closest("#reader-text, #word-panel, #reader-view .reader-toolbar, dialog")
    || clickPath.some((node: EventTarget) => (node as Element)?.id === "reader-text" || (node as Element)?.id === "word-panel");
  if (state.currentView === "reader"
    && !document.documentElement.classList.contains("pocket-mode")
    && !clickedReaderSurface) {
    clearReaderSelection(true);
  }

  const playTextBtn = target.closest<HTMLElement>("#tts-play-text");
  if (playTextBtn) playReaderText(playTextBtn);

  const stopTextBtn = target.closest("#tts-stop-text");
  if (stopTextBtn) stopSpeaking();

  const readerHighlightToggleBtn = target.closest("#reader-highlight-toggle");
  if (readerHighlightToggleBtn) {
    updatePreferenceValue("highlightTokens", state.preferences.highlightTokens === false);
    syncSettingsControls();
  }

  const readerWordPanelToggleBtn = target.closest("#reader-word-panel-toggle");
  if (readerWordPanelToggleBtn) {
    updatePreferenceValue("readerWordPanelVisible", state.preferences.readerWordPanelVisible === false);
    syncSettingsControls();
  }

  const reviewUpcomingToggleBtn = target.closest("#review-upcoming-toggle");
  if (reviewUpcomingToggleBtn) {
    updatePreferenceValue("reviewUpcomingVisible", state.preferences.reviewUpcomingVisible !== true);
    syncSettingsControls();
    // A pointer click would leave focus on the toggle, and the flashcard
    // Enter/Space shortcuts would then keep toggling the list instead of
    // revealing or speaking the card. Keyboard activation (detail 0) keeps it.
    if (event.detail > 0 && reviewUpcomingToggleBtn instanceof HTMLElement) reviewUpcomingToggleBtn.blur();
  }

  const exportVocabTxtBtn = target.closest("#export-vocab-txt");
  if (exportVocabTxtBtn) exportVocabularySelection("txt");

  const exportVocabAnkiBtn = target.closest("#export-vocab-anki");
  if (exportVocabAnkiBtn) exportVocabularySelection("anki");

  const statusButton = target.closest<HTMLElement>("[data-set-status]");
  if (statusButton) setWordStatus(statusButton.dataset.word, statusButton.dataset.setStatus);

  const deleteButton = target.closest<HTMLElement>("[data-delete-word]");
  if (deleteButton) void confirmAndDeleteWord(deleteButton.dataset.deleteWord);

  const ignoreButton = target.closest<HTMLElement>("[data-ignore-word]");
  if (ignoreButton) ignoreWord(ignoreButton.dataset.ignoreWord);

  const reviewButton = target.closest<HTMLElement>("[data-review-action]");
  if (reviewButton) handleReviewButton(reviewButton);

  const uploadImageBtn = target.closest<HTMLElement>("[data-action='upload-image']");
  if (uploadImageBtn) {
    const fileInput = uploadImageBtn.querySelector<HTMLInputElement>('input[type="file"]');
    if (fileInput && target !== fileInput) fileInput.click();
  }

  const searchImageBtn = target.closest<HTMLElement>("[data-action='search-image']");
  if (searchImageBtn) {
    const word = searchImageBtn.dataset.word;
    const container = document.getElementById(`image-search-results-${word}`);
    if (container) renderImageSearch(container, word);
  }

  const saveImageBtn = target.closest<HTMLElement>("[data-action='save-image']");
  if (saveImageBtn) setWordImage(saveImageBtn.dataset.word, saveImageBtn.dataset.imgUrl);

  const removeImageBtn = target.closest<HTMLElement>("[data-action='remove-image']");
  if (removeImageBtn) removeWordImage(removeImageBtn.dataset.word);

  const sm2Button = target.closest<HTMLElement>("[data-sm2-grade]");
  if (sm2Button) gradeReview(sm2Button.dataset.word, Number(sm2Button.dataset.sm2Grade));

  const srsRemove = target.closest<HTMLElement>("[data-srs-remove]");
  if (srsRemove) removeFromSrs(srsRemove.dataset.srsRemove);

  const fontButton = target.closest<HTMLElement>("[data-font]");
  if (fontButton) {
    const delta = fontButton.dataset.font === "up" ? 1 : -1;
    setReaderFontSize((state.readerFontSize || 18) + delta);
    import("../preferences.js").then(m => m.syncSettingsControls());
  }

  const loadMoreVocabBtn = target.closest("#load-more-vocab");
  if (loadMoreVocabBtn) loadMoreVocab();
}

function handleGlobalActionKeydown(event: KeyboardEvent): void {
  if (event.key !== "Enter" && event.key !== " ") return;
  const action = eventElement(event.target)?.closest<HTMLElement>('[role="button"][data-action]');
  if (!action) return;
  event.preventDefault();
  action.click();
}

export function handleGlobalChange(event: Event): void {
  const uploadFileInput = eventElement(event.target)?.closest<HTMLInputElement>("[data-upload-image]");
  if (uploadFileInput) handleUploadImageInput(uploadFileInput);
}

let _wordFieldSaveTimer: number | null = null;
let _pendingWordField: { word: string; field: string; value: string } | null = null;
let wordFieldFlusherRegistered = false;

function scheduleWordFieldSave(word: string, field: string, value: string): void {
  _pendingWordField = { word, field, value };
  clearTimeout(_wordFieldSaveTimer);
  _wordFieldSaveTimer = window.setTimeout(() => {
    _wordFieldSaveTimer = null;
    flushWordFieldSave();
  }, 300);
}

function flushWordFieldSave(): void {
  clearTimeout(_wordFieldSaveTimer);
  _wordFieldSaveTimer = null;
  if (_pendingWordField) {
    const { word, field, value } = _pendingWordField;
    _pendingWordField = null;
    updateWordField(word, field, value);
  }
}
(window as Window & { flushWordFieldSave?: typeof flushWordFieldSave }).flushWordFieldSave = flushWordFieldSave;
(window as Window & { scheduleWordFieldSave?: typeof scheduleWordFieldSave }).scheduleWordFieldSave = scheduleWordFieldSave;

function handleWordFieldInput(event: Event): void {
  const field = eventElement(event.target)?.closest<HTMLInputElement | HTMLTextAreaElement>("[data-word-field]");
  if (!field) return;
  if (field.classList.contains("vocab-translation-input")) {
    field.classList.toggle("empty", !field.value.trim());
  }
  if (field.dataset.wordField === "article" && field.dataset.word) {
    const title = document.querySelector<HTMLElement>(
      `#word-panel [data-headword-word="${CSS.escape(field.dataset.word)}"]`
    );
    if (title) title.textContent = formatHeadword(field.dataset.word, field.value);
    const suggestion = field
      .closest<HTMLElement>("[data-word-article-editor]")
      ?.querySelector<HTMLElement>("[data-suggest-article]");
    suggestion?.toggleAttribute("hidden", Boolean(field.value.trim()));
  }
  scheduleWordFieldSave(field.dataset.word, field.dataset.wordField, field.value);
}

function handleWordFieldBlur(event: FocusEvent): void {
  const field = eventElement(event.target)?.closest<HTMLInputElement | HTMLTextAreaElement>("[data-word-field]");
  if (!field) return;
  flushWordFieldSave();
}

export function bindGlobalActionEvents(): void {
  if (!wordFieldFlusherRegistered) {
    wordFieldFlusherRegistered = true;
    registerFrontendStateFlusher(flushWordFieldSave);
  }
  document.addEventListener("click", handleGlobalClick);
  document.addEventListener("change", handleGlobalChange);
  document.addEventListener("input", handleWordFieldInput);
  document.addEventListener("focusout", handleWordFieldBlur);
  document.addEventListener("keydown", handleGlobalActionKeydown);
}
