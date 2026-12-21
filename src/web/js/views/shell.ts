// Status bar and view switcher renderer. UI only, no state mutation.
import { state, initialVocabKeys, getVocabularyRevision } from "../state.js";
import { STATUS_ORDER } from "../constants.js";
import { els } from "../dom.js";
import { t } from "../i18n.js";

type StatusTotals = Record<WhVocabStatus | "total" | "session", number>;

/**
 * Incremental countByStatus cache (perf): the totals only change when a vocab
 * mutation happens, and every such mutation bumps the vocabulary revision —
 * so renderShell (run on every view switch) is O(1) instead of O(n) over the
 * whole vocabulary unless something actually changed.
 */
let cachedPillTotals: { revision: number; totals: StatusTotals } | null = null;

export function renderShell(): void {
  document.documentElement.dataset.view = state.currentView;
  const hasSelectedReaderWord = state.currentView === "reader" && Boolean(state.selectedWord);
  document.documentElement.classList.toggle("has-selected-word", hasSelectedReaderWord);
  if (!hasSelectedReaderWord) document.documentElement.classList.remove("pocket-word-panel-open");
  els.navItems.forEach((button) => {
    const isActive = button.dataset.view === state.currentView;
    button.classList.toggle("active", isActive);
    // A11y (Wave 1B): announce which view is current to assistive tech.
    if (isActive) button.setAttribute("aria-current", "page");
    else button.removeAttribute("aria-current");
  });
  els.views.forEach((view) => view.classList.toggle("active", view.id === `${state.currentView}-view`));
  const activeView = els.views.find((view) => view.id === `${state.currentView}-view`);
  const titleKey = activeView?.dataset.titleKey;
  els.pageTitle.textContent = titleKey ? t(titleKey) : t("app.title");
  // Context eyebrow follows the active view (was a static "Reading" label on
  // every page, including Settings, Graphs and Flashcards).
  if (els.pageEyebrow) {
    const sectionKeys: Record<string, string> = {
      library: "topbar.sectionLibrary",
      reader: "topbar.sectionReader",
      translator: "topbar.sectionTranslator",
      discover: "topbar.sectionDiscover",
      vocabulary: "topbar.sectionVocabulary",
      flashcards: "topbar.sectionFlashcards",
      graphs: "topbar.sectionGraphs",
      export: "topbar.sectionExport",
      settings: "topbar.sectionSettings",
      help: "topbar.sectionHelp"
    };
    els.pageEyebrow.textContent = t(sectionKeys[state.currentView] || "app.section");
  }

  const totals = countByStatus();
  els.overallCount.textContent = t("topbar.total", { n: totals.total });
  els.pillKnown.textContent = t("topbar.known", { n: totals.known });
  els.pillLearning.textContent = t("topbar.learning", { n: totals.learning });
  els.pillNew.textContent = t("topbar.new", { n: totals.session });
}

function countByStatus(): StatusTotals {
  const revision = getVocabularyRevision();
  if (cachedPillTotals && cachedPillTotals.revision === revision) {
    return cachedPillTotals.totals;
  }
  const totals: StatusTotals = { total: 0, new: 0, learning: 0, known: 0, ignored: 0, session: 0 };
  Object.entries(state.vocab).forEach(([word, entry]) => {
    const status = STATUS_ORDER.includes(entry.status) ? entry.status : "new";
    if (status !== "ignored") totals.total += 1;
    totals[status] += 1;
    if (!initialVocabKeys.has(word)) {
      totals.session += 1;
    }
  });
  cachedPillTotals = { revision, totals };
  return totals;
}
