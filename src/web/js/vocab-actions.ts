import { getDurableStateRevision, state, saveState, saveUiState, initialVocabKeys } from "./state.js";
import { STATUS_ORDER } from "./constants.js";
import { showToast } from "./toast.js";
import { t } from "./i18n.js";
import { render, updateReaderSelection } from "./render.js";
import { invalidateVocabListCache } from "./vocabulary/vocab-list.js";
import { getTextById } from "./reader/renderer.js";
import { updateWordStatusInReader } from "./reader/word-panel.js";
import { renderShell } from "./views/shell.js";
import { getOrCreateEntry, renderVocabulary, renderReview, hideReviewAnswer, toggleReviewAnswer } from "./views/vocabulary.js";
import { renderLibrary } from "./views/library.js";
import { speakWord } from "./tts.js";
import { invalidateSuggestIndex } from "./reader/smart-suggest.js";
import { invalidateReviewQueueCache } from "./vocabulary/review-card.js";
import { canUseTranslationProvider, translateWithRetry } from "./translation-provider.js";
import { setEntryStatus } from "./vocabulary/entry-state.js";
import { playStatusSound } from "./status-sounds.js";
import { effectiveLearningLanguage, resolveProfileTranslationPair } from "./translator-preferences.js";
import { formatHeadword } from "./vocabulary/article.js";
import { resolveVocabularyKey } from "./tokenizer_v2.js";
import { getCachedReaderWord, readerPlainText } from "./reader/session.js";
import { getReaderSelectionHeadword } from "./reader/selection.js";

let lastAutoTtsFocusKey = "";
const pendingAutoTranslations = new WeakSet<WhVocabEntry>();
// Per-word cooldown after a failed auto-translation attempt (ms) — prevents
// hammering throttled translation endpoints when the user clicks around.
const AUTO_TRANSLATE_FAILURE_COOLDOWN_MS = 30_000;
const failedAutoTranslations = new Map<string, number>();
let autoTranslateFailureNotified = false;

interface SelectWordOptions {
  forceSpeak?: boolean;
}

function isAutoTranslationRejected(entry: WhVocabEntry): boolean {
  return entry.translationAutoRejected === true;
}

/** An empty translation needs one; so does an automatic one made into another
 *  language (the native language was switched since). Entries saved before the
 *  language was recorded are translated once more. Translations the user typed
 *  or imported carry no translationSource and are never replaced. */
function needsAutoTranslation(entry: WhVocabEntry, toCode: string): boolean {
  if (isAutoTranslationRejected(entry)) return false;
  if (!String(entry.translation || "").trim()) return true;
  return Boolean(entry.translationSource) && entry.translationLanguage !== toCode;
}

export async function maybeAutoTranslateWord(word: string, entry: WhVocabEntry): Promise<boolean> {
  if (state.preferences?.autoTranslateWords !== true) return false;
  if (!canUseTranslationProvider()) return false;
  const pair = resolveProfileTranslationPair(state.preferences);
  if (!entry || !needsAutoTranslation(entry, pair.toCode)) return false;
  const learningLanguage = state.preferences?.learningLanguage;
  const lastFailure = failedAutoTranslations.get(word);
  if (lastFailure && Date.now() - lastFailure < AUTO_TRANSLATE_FAILURE_COOLDOWN_MS) return false;
  if (pendingAutoTranslations.has(entry)) return false;
  pendingAutoTranslations.add(entry);

  try {
    const displayWord = entry.word || word;
    // Retries transient endpoint failures internally (once, after a short delay).
    const data = await translateWithRetry(displayWord, pair.fromCode, pair.toCode);
    if (state.preferences?.learningLanguage !== learningLanguage) return false;
    // A result in the language the user has just switched away from would be
    // saved as if it were current.
    const currentPair = resolveProfileTranslationPair(state.preferences);
    if (currentPair.fromCode !== pair.fromCode || currentPair.toCode !== pair.toCode) return false;
    // The entry object may have been replaced by a state reload while we waited —
    // resolve the CURRENT entry for this word and apply the result only if it
    // still needs a translation (fixes silently dropped translations).
    const currentEntry = state.vocab[word];
    if (!currentEntry || !needsAutoTranslation(currentEntry, pair.toCode)) return false;
    const translated = String(data.translated || "").trim();
    if (translated && translated !== displayWord) {
      failedAutoTranslations.delete(word);
      autoTranslateFailureNotified = false;
      const previousTranslation = String(currentEntry.translation || "").trim();
      currentEntry.translation = translated;
      currentEntry.translationSource = data.engine || "translator";
      currentEntry.translationLanguage = pair.toCode;
      currentEntry.updatedAt = new Date().toISOString();
  invalidateVocabListCache();
      saveState();

      if (state.currentView === "reader" && state.selectedWord === word) {
        const translationField = document.querySelector<HTMLInputElement | HTMLTextAreaElement>(
          `#word-panel [data-word-field="translation"][data-word="${CSS.escape(word)}"]`
        );
        // Leaves alone whatever the user has started typing meanwhile.
        if (translationField && translationField.value.trim() === previousTranslation) {
          translationField.value = translated;
        }
      }
      else if (state.currentView === "vocabulary") renderVocabulary();
      else if (state.currentView === "flashcards") renderReview();

      return true;
    }
  } catch (error) {
    console.warn("Auto translation failed", error);
    failedAutoTranslations.set(word, Date.now());
    if (!autoTranslateFailureNotified) {
      autoTranslateFailureNotified = true;
      showToast(t("toast.autoTranslateUnavailable"), "error");
    }
  } finally {
    pendingAutoTranslations.delete(entry);
  }

  return false;
}

/** The words of a new phrase entry are keyed by the phrase only once the page
 *  is rendered again (until then they carry their own keys, so recoloring by
 *  `data-word` misses them). Keeps the scroll position and refocuses the
 *  selected word. */
function rerenderReaderForNewPhrase(preserveScroll: boolean): void {
  import("./reader/renderer.js").then(({ renderReader }) => {
    const scrollY = preserveScroll ? window.scrollY : 0;
    const readerText = document.getElementById("reader-text");
    const readerScrollTop = preserveScroll ? (readerText?.scrollTop || 0) : 0;
    if (readerText) {
      if (Number.isInteger(state.selectedWordIndex)) readerText.dataset.focusWordIndex = String(state.selectedWordIndex);
      else delete readerText.dataset.focusWordIndex;
      readerText.dataset.focusWord = state.selectedWord || "";
      delete readerText.dataset.focusAfterPageChange;
    }
    renderReader();
    if (preserveScroll) {
      setTimeout(() => {
        window.scrollTo({ top: scrollY, behavior: "instant" });
        const rt = document.getElementById("reader-text");
        if (rt) rt.scrollTop = readerScrollTop;
      }, 0);
    }
  });
}

export function selectWord(
  rawWord: string,
  normalizeFn: (word: string) => string,
  preserveScroll = false,
  wordIndex: number | null = null,
  options: SelectWordOptions = {}
): void {
  const language = effectiveLearningLanguage(state.preferences);
  const displayWord = String(rawWord || "").trim().normalize("NFC");
  const word = resolveVocabularyKey(displayWord || normalizeFn(rawWord), state.vocab, language);
  if (!word) return;
  const current = getTextById(state.currentTextId);
  const isFresh = !Object.hasOwn(state.vocab, word);
  const durableRevision = getDurableStateRevision();
  state.selectedWord = word;
  state.selectedWordIndex = Number.isInteger(wordIndex) && wordIndex >= 0 ? wordIndex : null;
  const algorithm = state.preferences.wordDetectionAlgorithm || "modern";
  const cachedWord = current
    ? getCachedReaderWord(current, language, algorithm, state.selectedWordIndex)
    : null;
  const entry = getOrCreateEntry(
    displayWord || word,
    // The reader's word and character offsets index the marker-free text.
    readerPlainText(current),
    state.selectedWordIndex,
    cachedWord?.characterIndex ?? null,
    cachedWord?.word || ""
  );
  maybeAutoTranslateWord(word, entry).catch((e) => console.warn("auto translate failed", e));
  let statusChanged = false;
  if (isFresh && state.preferences?.autoLearnOnClick) {
    setEntryStatus(entry, "learning");
    playStatusSound("learning");
    statusChanged = true;
    // autoLearnOnClick feeds the review queue (status + nextDate are memo
    // inputs) — invalidate so the new word shows up in the queue.
    invalidateReviewQueueCache();
  }
  if (getDurableStateRevision() !== durableRevision) saveState();
  else saveUiState();
  renderShell();
  updateReaderSelection();
  const spokenHeadword = formatHeadword(entry.word || displayWord || word, entry.article);
  if (options.forceSpeak) speakWord(spokenHeadword);
  else maybeAutoSpeakFocusedWord(word, spokenHeadword);
  
  if (word.includes(" ") && isFresh) {
    rerenderReaderForNewPhrase(preserveScroll);
  } else if (statusChanged) {
    updateWordStatusInReader(word, entry.status);
  }
  
  if (state.currentView === "vocabulary") {
    renderVocabulary();
  }
}

function maybeAutoSpeakFocusedWord(word: string, spokenHeadword = word): void {
  if (state.currentView !== "reader") return;
  if (state.preferences?.autoTtsOnWordFocus !== true) return;

  const focusedElement = document.activeElement;
  const active = focusedElement instanceof HTMLElement && focusedElement.classList.contains("word-token")
    ? focusedElement
    : (window.lastActiveToken && document.body.contains(window.lastActiveToken) ? window.lastActiveToken : null);
  if (!active || active.dataset.word !== word) return;

  const focusKey = `${word}|${active.dataset.wordIndex || ""}`;
  if (focusKey === lastAutoTtsFocusKey) return;
  lastAutoTtsFocusKey = focusKey;
  speakWord(spokenHeadword, { silent: true });
}

function isVocabStatus(status: string): status is WhVocabStatus {
  return STATUS_ORDER.some((candidate) => candidate === status);
}

export function setWordStatus(word: string, status: string): void {
  if (!isVocabStatus(status)) return;
  word = resolveVocabularyKey(word, state.vocab, effectiveLearningLanguage(state.preferences));
  const hadEntry = Object.hasOwn(state.vocab, word);
  // A phrase selected in the reader keeps its own spelling ("L'homme est"),
  // not the key it is saved under ("homme est").
  const selection = word === state.selectedWord ? getReaderSelectionHeadword() : "";
  const entry = getOrCreateEntry(selection || word, readerPlainText(getTextById(state.currentTextId)));
  const previousStatus = entry.status;
  if (hadEntry && previousStatus === status) return;
  maybeAutoTranslateWord(word, entry).catch((e) => console.warn("auto translate failed", e));
  setEntryStatus(entry, status);
  if (previousStatus !== status) playStatusSound(status);
  // The review queue depends on word statuses; the memo must not survive a
  // status change made outside gradeReview/removeFromSrs.
  invalidateReviewQueueCache();
  saveState();
  renderShell();
  updateWordStatusInReader(word, status);
  // A phrase selected as a range ("big red") gets its entry only now; its
  // tokens still carry "big" and "red".
  if (!hadEntry && state.currentView === "reader" && word.includes(" ")) rerenderReaderForNewPhrase(true);
  if (state.currentView === "library") renderLibrary();
  if (state.currentView === "vocabulary") {
    renderVocabulary();
    renderReview();
  }
  if (state.currentView === "flashcards") {
    renderReview();
  }
}

export function updateWordField(word: string, field: string, value: unknown): void {
  word = resolveVocabularyKey(word, state.vocab, effectiveLearningLanguage(state.preferences));
  const hadEntry = Object.hasOwn(state.vocab, word);
  const selection = !hadEntry && word === state.selectedWord ? getReaderSelectionHeadword() : "";
  const entry = getOrCreateEntry(selection || word);
  if (field === "article") {
    const article = typeof value === "string" ? value.trim() : "";
    if (hadEntry && Object.is(entry.article || "", article)) return;
    if (article) entry.article = article;
    else delete entry.article;
  } else {
    if (hadEntry && Object.is(entry[field], value)) return;
    entry[field] = value;
  }
  if (field === "translation") {
    delete entry.translationSource;
    delete entry.translationLanguage;
    if (String(value || "").trim()) {
      delete entry.translationAutoRejected;
    } else {
      entry.translationAutoRejected = true;
    }
  }
  entry.updatedAt = new Date().toISOString();
  invalidateVocabListCache();
  saveState();
  if (state.currentView === "vocabulary" && field !== "translation") {
    renderVocabulary();
  }
}
export function deleteWord(word: string): void {
  word = resolveVocabularyKey(word, state.vocab, effectiveLearningLanguage(state.preferences));
  delete state.vocab[word];
  // In-place mutations keep the vocab reference, so the lazily built suggest
  // index and the review-queue memo would go stale (dead keys / phantoms).
  invalidateSuggestIndex();
  invalidateReviewQueueCache();
  failedAutoTranslations.delete(word);
  initialVocabKeys.delete(word);
  if (state.selectedWord === word) state.selectedWord = null;
  saveState();
  if (state.currentView === "reader") {
    renderShell();
    updateReaderSelection();
    updateWordStatusInReader(word, "new");
  } else if (state.currentView === "vocabulary") {
    renderShell();
    renderVocabulary();
    renderReview();
  } else {
    render();
  }
  showToast(t("toast.wordRemoved"));
}

function hasWordProgress(entry: WhVocabEntry | undefined): boolean {
  return Boolean(entry && (
    (entry.status && entry.status !== "new")
    || String(entry.translation || "").trim()
    || String(entry.note || "").trim()
    || String(entry.article || "").trim()
    || entry.imageUrl
    || entry.examples?.length
    || entry.lastReviewedAt
    || entry.knownAt
    || entry.learningStartedAt
    || Number(entry.repetition) > 0
  ));
}

/**
 * Deletes a word after a danger confirmation: its translation, note, examples,
 * image and SRS schedule are gone for good and there is no undo. Every delete
 * control (Word base trash icon, reader word panel, reader X key) goes through
 * here; an entry with nothing to lose is removed without asking. Resolves true
 * when the word was deleted.
 */
export async function confirmAndDeleteWord(word: string): Promise<boolean> {
  const key = resolveVocabularyKey(word, state.vocab, effectiveLearningLanguage(state.preferences));
  if (hasWordProgress(state.vocab[key])) {
    const { showConfirmDialog } = await import("./dialog-backdrop.js");
    const ok = await showConfirmDialog({
      title: t("dialog.confirmTitle"),
      message: t("vocab.confirmDeleteWord"),
      danger: true
    });
    if (!ok) return false;
  }
  deleteWord(word);
  return true;
}

export function ignoreWord(word: string): void {
  setWordStatus(word, "ignored");
}

export function handleReviewAction(action: string): void {
  if (action === "toggle") toggleReviewAnswer();
  if (action === "next") {
    state.reviewIndex = (state.reviewIndex || 0) + 1;
    hideReviewAnswer();
    void saveUiState();
    renderReview("next");
    return;
  }
  if (action === "prev") {
    state.reviewIndex = Math.max(0, (state.reviewIndex || 0) - 1);
    hideReviewAnswer();
    void saveUiState();
    renderReview("previous");
    return;
  }
  renderReview();
}

export function setWordImage(word: string, imageUrl: unknown): void {
  if (typeof imageUrl !== "string") return;
  word = resolveVocabularyKey(word, state.vocab, effectiveLearningLanguage(state.preferences));
  const hadEntry = Object.hasOwn(state.vocab, word);
  const entry = getOrCreateEntry(word);
  if (hadEntry && Object.is(entry.imageUrl, imageUrl)) return;
  entry.imageUrl = imageUrl;
  entry.updatedAt = new Date().toISOString();
  invalidateVocabListCache();
  invalidateReviewQueueCache();
  saveState();
  if (state.currentView === "reader") updateReaderSelection();
  else if (state.currentView === "vocabulary" || state.currentView === "flashcards") {
    renderVocabulary();
    renderReview();
  }
}

export function removeWordImage(word: string): void {
  word = resolveVocabularyKey(word, state.vocab, effectiveLearningLanguage(state.preferences));
  const hadEntry = Object.hasOwn(state.vocab, word);
  const entry = getOrCreateEntry(word);
  if (hadEntry && !Object.hasOwn(entry, "imageUrl")) return;
  delete entry.imageUrl;
  entry.updatedAt = new Date().toISOString();
  invalidateVocabListCache();
  invalidateReviewQueueCache();
  saveState();
  if (state.currentView === "reader") updateReaderSelection();
  else if (state.currentView === "vocabulary" || state.currentView === "flashcards") {
    renderVocabulary();
    renderReview();
  }
}
