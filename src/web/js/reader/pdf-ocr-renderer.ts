/**
 * PDF-OCR reader rendering: page image + word overlay, layout estimation,
 * per-page text extraction, word-token emission.
 */
import { getVocabularyRevision, state, saveUiState } from "../state.js";
import { els } from "../dom.js";
import { escapeHtml, escapeAttribute, clamp } from "../utils.js";
import { t as rawT, plural as rawPlural } from "../i18n.js";
import { classifyTokenOccurrences, normalizeWord, tokenizeText } from "../tokenizer_v2.js";
import type { TextToken } from "../tokenizer_v2.js";
import { restoreReaderPagePosition } from "./scroll.js";
import { renderWordPanel } from "./word-panel.js";
import { updateReaderSelection } from "./selection.js";
import { applyPendingReaderPageFocus, applyPendingReaderWordFocus } from "./focus.js";
import { cacheTotalPages, paginationHtml } from "./pagination.js";
import { renderTrackingSummary } from "./renderer.js";
import { getLearningColor } from "../reader-colors.js";
import { icon } from "../icons.js";
import { buildPdfDocumentText, effectivePdfPageText, reconcilePdfPageWords } from "./pdf-page-text.js";
import type { PdfOcrLine, PdfOcrPage, PdfOcrWord } from "./pdf-page-text.js";
import { analyzeReaderSession, getReaderSession } from "./session.js";
import type { ReaderSession } from "./session.js";
import { effectiveLearningLanguage } from "../translator-preferences.js";
import { renderInlineBookmarkIndicators } from "./bookmarks.js";

type TranslationVars = Record<string, string | number | boolean | null | undefined>;

interface PdfOcrDocument {
  id: string;
  text?: string;
  pdfOcrPages: PdfOcrPage[];
  pdfOcrEngine?: string;
  [key: string]: unknown;
}

interface PdfOcrZoomOptions {
  commit?: boolean;
  focalClientX?: number;
  focalClientY?: number;
}

interface PdfOcrZoomAnchor {
  xRatio: number;
  yRatio: number;
  viewportX: number;
  viewportY: number;
}

interface PdfOcrRect extends Required<Pick<PdfOcrWord, "x" | "y" | "width" | "height">> {}

interface PdfOcrRun {
  text: string;
  start: number;
  end: number;
}

interface PdfOcrRunSpan {
  text: string;
  startRatio: number;
  widthRatio: number;
}

interface ReaderElements {
  readerText: HTMLElement;
  uniqueSummary: HTMLElement;
}

const readerEls = els as ReaderElements;
const t = rawT as (key: string, vars?: TranslationVars) => string;
const plural = rawPlural as (baseKey: string, count: number, vars?: TranslationVars) => string;

const PDF_OCR_LAYOUT_FONT = `"Times New Roman", Georgia, serif`;
const PDF_TEXT_LAYER_BOUNDS_VERSION = "text-glyph-v2";
const PDF_OCR_ZOOM_MIN = 0.75;
const PDF_OCR_ZOOM_MAX = 3;
const PDF_OCR_ZOOM_STEP = 0.15;
let pdfOcrMeasureContext: CanvasRenderingContext2D | null = null;
const pdfPageOffsets = new WeakMap<PdfOcrPage[], { chars: number[]; words: number[] }>();

function pageOffsets(pages: PdfOcrPage[], session: ReaderSession) {
  const cached = pdfPageOffsets.get(pages);
  if (cached) return cached;
  const chars = new Array<number>(pages.length);
  const words = new Array<number>(pages.length);
  let charOffset = 0;
  let hasText = false;
  for (let index = 0; index < pages.length; index += 1) {
    chars[index] = hasText ? charOffset + 2 : 0;
    const text = effectivePdfPageText(pages[index]);
    if (text) {
      if (hasText) charOffset += 2;
      charOffset += text.length;
      hasText = true;
    }
    let low = 0;
    let high = session.wordTokenIndexes.length;
    while (low < high) {
      const middle = (low + high) >>> 1;
      const tokenIndex = session.wordTokenIndexes[middle];
      if (session.globalCharOffsets[tokenIndex] < chars[index]) low = middle + 1;
      else high = middle;
    }
    words[index] = low;
  }
  const offsets = { chars, words };
  pdfPageOffsets.set(pages, offsets);
  return offsets;
}

export function isPdfOcrText(text: unknown): text is PdfOcrDocument {
  if (!text || typeof text !== "object") return false;
  const candidate = text as { pdfOcrPages?: unknown };
  return Array.isArray(candidate.pdfOcrPages) && candidate.pdfOcrPages.length > 0;
}

export function getPdfOcrZoom() {
  return normalizePdfOcrZoom(state.readerPdfZoom);
}

export function getPdfOcrViewMode() {
  return state.readerPdfViewMode === "text" ? "text" : "overlay";
}

export function setPdfOcrViewMode(value: string, options: PdfOcrZoomOptions = {}): "text" | "overlay" {
  const mode = value === "text" ? "text" : "overlay";
  if (state.readerPdfViewMode !== mode) state.readerPdfViewMode = mode;
  if (options.commit !== false) saveUiState();
  return mode;
}

export function setPdfOcrZoom(value: number, options: PdfOcrZoomOptions = {}): number {
  const zoom = normalizePdfOcrZoom(value);
  const container = readerEls.readerText;
  const page = container.querySelector<HTMLElement>(".pdf-ocr-page");
  const anchor = page ? getPdfOcrZoomAnchor(container, page, options) : null;
  if (state.readerPdfZoom !== zoom) state.readerPdfZoom = zoom;
  applyPdfOcrZoomToDom(zoom);
  if (anchor) restorePdfOcrZoomAnchor(container, page, anchor);
  if (options.commit !== false) saveUiState();
  return zoom;
}

export function adjustPdfOcrZoom(delta: number, options: PdfOcrZoomOptions = {}): number {
  return setPdfOcrZoom(getPdfOcrZoom() + delta, options);
}

export function resetPdfOcrZoom(options: PdfOcrZoomOptions = {}): number {
  return setPdfOcrZoom(1, options);
}

export function pdfOcrZoomStep() {
  return PDF_OCR_ZOOM_STEP;
}

export function renderPdfOcrReader(current: PdfOcrDocument, savedPos: unknown): void {
  const wordAlgorithm = state.preferences.wordDetectionAlgorithm || "modern";
  const language = effectiveLearningLanguage(state.preferences);
  const pages = current.pdfOcrPages;
  const documentText = current.text?.trim()
    ? current.text
    : buildPdfDocumentText(pages);
  const session = analyzeReaderSession(
    getReaderSession({ id: current.id, text: documentText }, language, wordAlgorithm),
    state.vocab,
    language,
    getVocabularyRevision()
  ) as ReaderSession;
  const stats = session.stats!;
  renderTrackingSummary(stats);
  readerEls.uniqueSummary.textContent = plural("reader.uniqueSummary", stats.unique, { n: stats.unique });

  const totalPages = Math.max(1, pages.length);
  cacheTotalPages(current.id, totalPages);
  if (state.readerPages && state.readerPages[current.id]) {
    state.readerPage = state.readerPages[current.id];
  }
  state.readerPage = clamp(Math.round(state.readerPage) || 1, 1, totalPages);
  if (!state.readerPages) state.readerPages = {};
  state.readerPages[current.id] = state.readerPage;
  saveUiState();
  const scrollPerPageKey = `${current.id}-p${state.readerPage}`;

  const pageIndex = state.readerPage - 1;
  const page: PdfOcrPage = pages[pageIndex] || pages[0] || {};
  readerEls.readerText.dataset.ttsText = effectivePdfPageText(page);
  const offsets = pageOffsets(pages, session);
  const pageCharOffset = offsets.chars[pageIndex] || 0;
  const globalOffset = offsets.words[pageIndex] || 0;
  const viewMode = getPdfOcrViewMode();
  const overlayMode = viewMode === "overlay";
  readerEls.readerText.classList.toggle("pdf-ocr-reader", overlayMode);
  readerEls.readerText.classList.toggle("pdf-text-layer-reader", !overlayMode);

  if (!overlayMode) {
    renderPdfOcrTextMode(current, page, globalOffset, pageCharOffset, totalPages, scrollPerPageKey, savedPos);
    return;
  }

  const imageName = page.imageName || "";
  const imageUrl = `/__media?book=${encodeURIComponent(current.id)}&img=${encodeURIComponent(imageName)}`;
  const sourcePageWords = getPdfOcrPageWords(page);
  const pageWords = reconcilePdfPageWords(
    sourcePageWords,
    effectivePdfPageText(page),
    language,
    wordAlgorithm
  );
  const overlayTokens = pageWords.flatMap<TextToken>((word) => {
    const raw = String(word?.text || "");
    const trailing = raw.match(/[^\p{L}\p{N}'’]+$/u)?.[0] || "";
    return [
      { type: "word", value: trailing ? raw.slice(0, -trailing.length) : raw },
      { type: "text", value: trailing || " " }
    ];
  });
  const classifications = classifyTokenOccurrences(overlayTokens, state.vocab, language);
  const overlayWordPositions = mapPdfOverlayWordPositions(
    pageWords,
    effectivePdfPageText(page),
    language,
    wordAlgorithm,
    globalOffset,
    pageCharOffset
  );
  const wordsHtml = pageWords
    .map((word, index) => {
      const position = overlayWordPositions[index];
      const globalIndex = position?.wordIndex ?? null;
      const pageWordIndex = Number.isInteger(globalIndex) ? globalIndex - globalOffset : null;
      return renderPdfOcrWord(
        word,
        page,
        globalIndex,
        current,
        classifications.get(index * 2)?.key,
        pageWordIndex,
        position?.charOffset ?? null
      );
    })
    .join("");
  const zoom = getPdfOcrZoom();
  const { stageWidthPercent, pageWidthPercent } = pdfOcrZoomLayout(zoom);

  readerEls.readerText.innerHTML = `
    ${renderPdfOcrToolbar(zoom, viewMode)}
    <div class="pdf-ocr-stage" style="width:${stageWidthPercent}%;">
      <div class="pdf-ocr-page" style="--pdf-page-width:${Number(page.width) || 1}; --pdf-page-height:${Number(page.height) || 1}; width:${pageWidthPercent}%;">
        <img class="pdf-ocr-page-image" src="${escapeAttribute(imageUrl)}" alt="${escapeAttribute(t("reader.pdfOcrPageAlt", { n: state.readerPage }))}">
        <div class="pdf-ocr-overlay" aria-label="${escapeAttribute(t("reader.pdfOcrOverlayLabel"))}">
          ${wordsHtml}
        </div>
      </div>
    </div>
    ${totalPages > 1 ? paginationHtml(current.id, state.readerPage, totalPages, t) : ""}
  `;

  renderWordPanel(current);
  restoreReaderPagePosition(current.id, scrollPerPageKey, savedPos);
  updateReaderSelection({ keepVisible: false });
  renderInlineBookmarkIndicators(current.id);
  if (!applyPendingReaderWordFocus(readerEls.readerText)) applyPendingReaderPageFocus(readerEls.readerText);
  readerEls.readerText.dataset.rendering = "0";
  readerEls.readerText.removeAttribute("aria-busy");
}

function renderPdfOcrTextMode(
  current: PdfOcrDocument,
  page: PdfOcrPage,
  globalOffset: number,
  pageCharOffset: number,
  totalPages: number,
  scrollPerPageKey: string,
  savedPos: unknown
): void {
  const pageText = effectivePdfPageText(page);
  const wordAlgorithm = state.preferences.wordDetectionAlgorithm || "modern";
  const language = effectiveLearningLanguage(state.preferences);
  const tokens = tokenizeText(pageText, language, wordAlgorithm);
  const textHtml = renderPdfOcrTextTokens(
    tokens,
    globalOffset,
    pageCharOffset,
    classifyTokenOccurrences(tokens, state.vocab, language)
  );
  const emptyHtml = `<p class="muted-copy">${escapeHtml(t("reader.empty"))}</p>`;

  readerEls.readerText.innerHTML = [
    renderPdfOcrToolbar(getPdfOcrZoom(), getPdfOcrViewMode()),
    `<div class="pdf-text-page" aria-label="${escapeAttribute(t("reader.pdfTextPageLabel", { n: state.readerPage }))}">${textHtml || emptyHtml}</div>`,
    totalPages > 1 ? paginationHtml(current.id, state.readerPage, totalPages, t) : ""
  ].join("");

  renderWordPanel(current);
  restoreReaderPagePosition(current.id, scrollPerPageKey, savedPos);
  updateReaderSelection({ keepVisible: false });
  renderInlineBookmarkIndicators(current.id);
  if (!applyPendingReaderWordFocus(readerEls.readerText)) applyPendingReaderPageFocus(readerEls.readerText);
  readerEls.readerText.dataset.rendering = "0";
  readerEls.readerText.removeAttribute("aria-busy");
}

function renderPdfOcrTextTokens(
  tokens: readonly TextToken[],
  globalOffset: number,
  pageCharOffset: number,
  classifications: Map<number, { key: string; status: string }>
): string {
  let html = "";
  let wordCount = 0;
  let charOffset = pageCharOffset;
  for (let tokenIndex = 0; tokenIndex < tokens.length; tokenIndex++) {
    const token = tokens[tokenIndex];
    if (token.type !== "word") {
      html += escapeHtml(token.value || "");
      charOffset += token.type === "image" ? `[IMG:${token.value}]`.length : token.value.length;
      continue;
    }

    const raw = String(token.value || "");
    const word = normalizeWord(raw);
    const dataWord = classifications.get(tokenIndex)?.key || word;
    const entry = state.vocab[dataWord];
    const status = entry ? entry.status : "new";
    const selected = state.selectedWord === dataWord ? "selected" : "";
    const color = status === "learning" ? getLearningColor(entry, state.preferences) : "";
    const style = color ? ` style="--token-learning-bg:${color}"` : "";
    html += `<button class="word-token status-${status} ${selected}" type="button" tabindex="-1" data-word="${escapeAttribute(dataWord)}" data-display-word="${escapeAttribute(raw)}" data-word-index="${globalOffset + wordCount}" data-char-offset="${charOffset}"${style}>${escapeHtml(raw)}</button>`;
    wordCount += 1;
    charOffset += raw.length;
  }
  return html;
}

function normalizePdfOcrZoom(value: number): number {
  const zoom = Number(value);
  return clamp(Number.isFinite(zoom) ? zoom : 1, PDF_OCR_ZOOM_MIN, PDF_OCR_ZOOM_MAX);
}

function pdfOcrZoomLayout(zoom: number) {
  const normalized = normalizePdfOcrZoom(zoom);
  const stageScale = Math.max(1, normalized);
  const pageScale = normalized / stageScale;
  return {
    stageWidthPercent: (stageScale * 100).toFixed(2),
    pageWidthPercent: (pageScale * 100).toFixed(2)
  };
}

function renderPdfOcrToolbar(zoom: number, viewMode: string): string {
  const textMode = viewMode === "text";
  const targetMode = textMode ? "overlay" : "text";
  const targetLabel = textMode ? t("reader.pdfShowBackground") : t("reader.pdfShowText");
  const modeButton = `
    <button type="button" class="icon-button pdf-ocr-mode-button" data-pdf-view-mode="${escapeAttribute(targetMode)}" title="${escapeAttribute(targetLabel)}" aria-label="${escapeAttribute(targetLabel)}">
      ${icon(textMode ? "fileImage" : "fileText", 16)}
    </button>
  `;
  const correctButton = `
    <button type="button" class="icon-button pdf-ocr-correct-button" data-pdf-correct title="${escapeAttribute(t("reader.pdfCorrectText"))}" aria-label="${escapeAttribute(t("reader.pdfCorrectText"))}">
      ${icon("edit", 16)}
    </button>
  `;
  if (textMode) {
    return `<div class="pdf-ocr-toolbar" aria-label="${escapeAttribute(t("reader.pdfViewModeLabel"))}">${correctButton}${modeButton}</div>`;
  }

  const percent = `${Math.round(zoom * 100)}%`;
  const outDisabled = zoom <= PDF_OCR_ZOOM_MIN + 0.001 ? " disabled" : "";
  const inDisabled = zoom >= PDF_OCR_ZOOM_MAX - 0.001 ? " disabled" : "";
  return `
    <div class="pdf-ocr-toolbar" aria-label="${escapeAttribute(t("reader.pdfZoomLabel"))}">
      ${correctButton}
      <button type="button" class="icon-button pdf-ocr-sentence-button" data-pdf-correct-sentence title="${escapeAttribute(t("reader.pdfCorrectSentence"))}" aria-label="${escapeAttribute(t("reader.pdfCorrectSentence"))}" disabled>
        ${icon("sentenceEdit", 16)}
      </button>
      ${modeButton}
      <button type="button" class="icon-button pdf-ocr-zoom-button" data-pdf-zoom="out" title="${escapeAttribute(t("reader.pdfZoomOut"))}" aria-label="${escapeAttribute(t("reader.pdfZoomOut"))}"${outDisabled}>${icon("minus", 16)}</button>
      <button type="button" class="secondary-button pdf-ocr-zoom-reset" data-pdf-zoom="reset" title="${escapeAttribute(t("reader.pdfZoomReset"))}" aria-label="${escapeAttribute(t("reader.pdfZoomReset"))}"><span data-pdf-zoom-value>${escapeHtml(percent)}</span></button>
      <button type="button" class="icon-button pdf-ocr-zoom-button" data-pdf-zoom="in" title="${escapeAttribute(t("reader.pdfZoomIn"))}" aria-label="${escapeAttribute(t("reader.pdfZoomIn"))}"${inDisabled}>${icon("plus", 16)}</button>
    </div>
  `;
}

function applyPdfOcrZoomToDom(zoom: number): void {
  const container = readerEls.readerText;
  const stage = container.querySelector<HTMLElement>(".pdf-ocr-stage");
  const page = container.querySelector<HTMLElement>(".pdf-ocr-page");
  const layout = pdfOcrZoomLayout(zoom);
  if (stage) stage.style.width = `${layout.stageWidthPercent}%`;
  if (page) page.style.width = `${layout.pageWidthPercent}%`;
  const value = container.querySelector<HTMLElement>("[data-pdf-zoom-value]");
  if (value) value.textContent = `${Math.round(zoom * 100)}%`;
  const zoomOut = container.querySelector<HTMLButtonElement>("[data-pdf-zoom='out']");
  if (zoomOut) zoomOut.disabled = zoom <= PDF_OCR_ZOOM_MIN + 0.001;
  const zoomIn = container.querySelector<HTMLButtonElement>("[data-pdf-zoom='in']");
  if (zoomIn) zoomIn.disabled = zoom >= PDF_OCR_ZOOM_MAX - 0.001;
}

function getPdfOcrZoomAnchor(container: HTMLElement, page: HTMLElement, options: PdfOcrZoomOptions): PdfOcrZoomAnchor | null {
  const containerRect = container.getBoundingClientRect();
  const pageRect = page.getBoundingClientRect();
  if (!pageRect.width || !pageRect.height) return null;
  const focalClientX = Number.isFinite(options.focalClientX)
    ? options.focalClientX
    : containerRect.left + containerRect.width / 2;
  const focalClientY = Number.isFinite(options.focalClientY)
    ? options.focalClientY
    : Math.min(containerRect.top + containerRect.height / 2, pageRect.top + pageRect.height / 2);
  return {
    xRatio: clamp((focalClientX - pageRect.left) / pageRect.width, 0, 1),
    yRatio: clamp((focalClientY - pageRect.top) / pageRect.height, 0, 1),
    viewportX: focalClientX - containerRect.left,
    viewportY: focalClientY - containerRect.top
  };
}

function restorePdfOcrZoomAnchor(container: HTMLElement, page: HTMLElement, anchor: PdfOcrZoomAnchor): void {
  container.scrollLeft = Math.max(0, page.offsetLeft + page.offsetWidth * anchor.xRatio - anchor.viewportX);
  container.scrollTop = Math.max(0, page.offsetTop + page.offsetHeight * anchor.yRatio - anchor.viewportY);
}

function getPdfOcrPageWords(page: PdfOcrPage): PdfOcrWord[] {
  const pageWords = Array.isArray(page?.words)
    ? page.words.filter((word) => String(word?.text || "").trim())
    : [];
  if (pageWords.length) return pageWords;

  const lines = Array.isArray(page?.lines) ? page.lines : [];
  const words = lines.flatMap((line) => layoutPdfOcrLineWords(line, page));
  if (words.length) return words;
  return [];
}

export function mapPdfOverlayWordIndexes(
  pageWords: readonly PdfOcrWord[],
  pageText: string,
  lang: string,
  algorithm: string,
  globalOffset = 0
): Array<number | null> {
  return mapPdfOverlayWordPositions(pageWords, pageText, lang, algorithm, globalOffset)
    .map((position) => position?.wordIndex ?? null);
}

interface PdfOverlayWordPosition {
  wordIndex: number;
  charOffset: number;
}

export function mapPdfOverlayWordPositions(
  pageWords: readonly PdfOcrWord[],
  pageText: string,
  lang: string,
  algorithm: string,
  globalOffset = 0,
  pageCharOffset = 0
): Array<PdfOverlayWordPosition | null> {
  const normalizeOverlayWord = (value: unknown) => normalizeWord(value)
    .replace(/^[^\p{L}\p{N}'’]+|[^\p{L}\p{N}'’]+$/gu, "");
  const overlayWords = (pageWords || []).map((word) => normalizeOverlayWord(word?.text || ""));
  let charOffset = pageCharOffset;
  const correctedWords = tokenizeText(pageText, lang, algorithm).flatMap((token) => {
    const start = charOffset;
    charOffset += token.type === "image" ? `[IMG:${token.value}]`.length : token.value.length;
    return token.type === "word" ? [{ value: normalizeOverlayWord(token.value), charOffset: start }] : [];
  });
  const result: Array<PdfOverlayWordPosition | null> = new Array(overlayWords.length).fill(null);
  if (overlayWords.length === correctedWords.length
    && overlayWords.every((word, index) => word && word === correctedWords[index].value)) {
    return correctedWords.map((word, index) => ({
      wordIndex: globalOffset + index,
      charOffset: word.charOffset
    }));
  }
  const columns = correctedWords.length + 1;
  const cells = (overlayWords.length + 1) * columns;
  if (cells > 4_000_000) return result;
  const lengths = new Uint32Array(cells);
  for (let left = overlayWords.length - 1; left >= 0; left -= 1) {
    for (let right = correctedWords.length - 1; right >= 0; right -= 1) {
      const index = left * columns + right;
      lengths[index] = overlayWords[left] && overlayWords[left] === correctedWords[right].value
        ? lengths[(left + 1) * columns + right + 1] + 1
        : Math.max(lengths[(left + 1) * columns + right], lengths[index + 1]);
    }
  }
  let left = 0;
  let right = 0;
  while (left < overlayWords.length && right < correctedWords.length) {
    if (overlayWords[left] && overlayWords[left] === correctedWords[right].value) {
      result[left] = {
        wordIndex: globalOffset + right,
        charOffset: correctedWords[right].charOffset
      };
      left += 1;
      right += 1;
    } else if (lengths[(left + 1) * columns + right] >= lengths[left * columns + right + 1]) {
      left += 1;
    } else {
      right += 1;
    }
  }
  return result;
}

function layoutPdfOcrLineWords(line: PdfOcrLine, page: PdfOcrPage): PdfOcrWord[] {
  const text = String(line?.text || "").trim();
  const runs = splitPdfOcrTextRuns(text);
  if (!runs.length) return [];

  const rect = pdfOcrRect(line, page);
  const spans = measurePdfOcrRuns(text, runs, rect.height) || estimatePdfOcrRuns(text, runs);
  return spans.map((span) => ({
    text: span.text,
    x: rect.x + rect.width * span.startRatio,
    y: rect.y,
    width: Math.max(1, rect.width * span.widthRatio),
    height: rect.height,
    confidence: Number(line?.confidence) || 0
  }));
}

function splitPdfOcrTextRuns(value: string): PdfOcrRun[] {
  const text = String(value || "").trim();
  const runs: PdfOcrRun[] = [];
  const pattern = /\S+/gu;
  let match = pattern.exec(text);
  while (match) {
    runs.push({
      text: match[0],
      start: match.index,
      end: match.index + match[0].length
    });
    match = pattern.exec(text);
  }
  return runs;
}

function measurePdfOcrRuns(text: string, runs: readonly PdfOcrRun[], lineHeight: number): PdfOcrRunSpan[] | null {
  const ctx = getPdfOcrMeasureContext();
  if (!ctx) return null;

  const fontSize = Math.max(6, Math.min(160, Number(lineHeight) || 12));
  ctx.font = `${fontSize.toFixed(2)}px ${PDF_OCR_LAYOUT_FONT}`;
  const total = ctx.measureText(text).width;
  if (!Number.isFinite(total) || total <= 0) return null;

  return runs.map((run) => {
    const start = ctx.measureText(text.slice(0, run.start)).width;
    const end = ctx.measureText(text.slice(0, run.end)).width;
    return pdfOcrRunRatio(run, start, Math.max(0.5, end - start), total);
  });
}

function getPdfOcrMeasureContext(): CanvasRenderingContext2D | null {
  if (pdfOcrMeasureContext) return pdfOcrMeasureContext;
  if (typeof document === "undefined") return null;
  const canvas = document.createElement("canvas");
  pdfOcrMeasureContext = canvas.getContext("2d");
  return pdfOcrMeasureContext;
}

function estimatePdfOcrRuns(text: string, runs: readonly PdfOcrRun[]): PdfOcrRunSpan[] {
  const total = Math.max(1, pdfOcrTextWeight(text));
  return runs.map((run) => {
    const start = pdfOcrTextWeight(text.slice(0, run.start));
    const width = Math.max(0.25, pdfOcrTextWeight(text.slice(run.start, run.end)));
    return pdfOcrRunRatio(run, start, width, total);
  });
}

function pdfOcrRunRatio(run: PdfOcrRun, start: number, width: number, total: number): PdfOcrRunSpan {
  return {
    text: run.text,
    startRatio: clamp(start / total, 0, 1),
    widthRatio: clamp(width / total, 0.001, 1)
  };
}

function pdfOcrTextWeight(text: string): number {
  let total = 0;
  for (const ch of String(text || "")) total += pdfOcrGlyphWeight(ch);
  return total;
}

function pdfOcrGlyphWeight(ch: string): number {
  if (/\s/u.test(ch)) return 0.3;
  if ("ilIj!|'`1".includes(ch)) return 0.45;
  if ("frt.,:;".includes(ch)) return 0.6;
  if ("mwMW@%&".includes(ch)) return 1.35;
  if (/[0-9]/.test(ch)) return 0.9;
  if (/[A-Z]/.test(ch)) return 1.08;
  if (/[\u2E80-\u9FFF]/u.test(ch)) return 1.8;
  if (/[^\p{L}\p{M}]/u.test(ch)) return 0.65;
  return 1;
}

function pdfOcrRect(item: PdfOcrWord, page: PdfOcrPage, current?: PdfOcrDocument) {
  const pageWidth = Math.max(1, Number(page?.width) || 1);
  const pageHeight = Math.max(1, Number(page?.height) || 1);
  const rect = correctLegacyPdfTextLayerRect({
    x: Number(item?.x) || 0,
    y: Number(item?.y) || 0,
    width: Number(item?.width) || 1,
    height: Number(item?.height) || 1
  }, page, current);
  const x = clamp(rect.x, 0, pageWidth);
  const y = clamp(rect.y, 0, pageHeight);
  const width = clamp(rect.width, 1, pageWidth - x || 1);
  const height = clamp(rect.height, 1, pageHeight - y || 1);
  return { pageWidth, pageHeight, x, y, width, height };
}

function correctLegacyPdfTextLayerRect(rect: PdfOcrRect, page: PdfOcrPage, current?: PdfOcrDocument): PdfOcrRect {
  if (!usesLegacyPdfTextLayerBounds(page, current)) return rect;

  const fontHeight = Math.max(1, rect.height / 1.24);
  return {
    ...rect,
    y: rect.y - fontHeight * 0.82,
    height: fontHeight * 1.04
  };
}

function usesLegacyPdfTextLayerBounds(page: PdfOcrPage, current?: PdfOcrDocument): boolean {
  if (String(page?.boundsVersion || "").trim()) return false;
  const engine = String(current?.pdfOcrEngine || "");
  if (!engine.includes("pdf-text-layer") && !engine.includes("pdfium-text-layer")) return false;
  if (
    Array.isArray(current?.pdfOcrPages)
    && current.pdfOcrPages.some((p) => String(p?.boundsVersion || "") === PDF_TEXT_LAYER_BOUNDS_VERSION)
  ) {
    return false;
  }
  if (
    Array.isArray(page?.words)
    && page.words.some((w) => typeof w?.confidence === "number" && Number.isFinite(w.confidence) && w.confidence < 0.9999)
  ) {
    return false;
  }
  return true;
}

function renderPdfOcrWord(
  item: PdfOcrWord,
  page: PdfOcrPage,
  globalIndex: number | null,
  current: PdfOcrDocument,
  matchedWord = "",
  pageWordIndex: number | null = null,
  charOffset: number | null = null
): string {
  const raw = String(item?.text || "").trim();
  if (!raw) return "";
  const { pageWidth, pageHeight, x, y, width, height } = pdfOcrRect(item, page, current);
  const word = matchedWord || normalizeWord(raw);
  const entry = state.vocab[word];
  const status = entry ? entry.status : "new";
  const selected = state.selectedWord === word ? "selected" : "";
  const color = status === "learning" ? getLearningColor(entry, state.preferences) : "";
  const style = [
    `left:${((x / pageWidth) * 100).toFixed(4)}%`,
    `top:${((y / pageHeight) * 100).toFixed(4)}%`,
    `width:${((width / pageWidth) * 100).toFixed(4)}%`,
    `height:${((height / pageHeight) * 100).toFixed(4)}%`,
    color && `--token-learning-bg:${color}`
  ].filter(Boolean).join(";");

  const indexAttribute = Number.isInteger(globalIndex) ? ` data-word-index="${globalIndex}"` : "";
  const pageIndexAttribute = Number.isInteger(pageWordIndex) ? ` data-pdf-page-word-index="${pageWordIndex}"` : "";
  const charOffsetAttribute = Number.isInteger(charOffset) ? ` data-char-offset="${charOffset}"` : "";
  return `<button class="word-token pdf-ocr-word status-${status} ${selected}" type="button" tabindex="-1" data-word="${escapeAttribute(word)}" data-display-word="${escapeAttribute(raw)}"${indexAttribute}${pageIndexAttribute}${charOffsetAttribute} style="${style}" aria-label="${escapeAttribute(raw)}"></button>`;
}
