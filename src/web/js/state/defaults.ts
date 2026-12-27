// @ts-check

import { DEFAULT_SELECTED_WORD_PANEL_ITEMS, STATE_SCHEMA_VERSION, UI_SCALE } from "../constants.js";
import { VOCAB_STATUS_FILTERS } from "../events/vocab-status.js";
import { DEFAULT_LEARNING_COLORS } from "../reader-colors.js";
import { DEFAULT_THEME } from "../theme.js";

export function normalizeVocabStatusFilters(value: unknown): WhVocabStatus[] {
  const statuses = VOCAB_STATUS_FILTERS as WhVocabStatus[];
  if (Array.isArray(value)) return value.filter((status): status is WhVocabStatus => statuses.includes(status));
  return [...statuses];
}

export function normalizeAnkiExportStatuses(value: unknown): WhVocabStatus[] {
  const allowedStatuses = VOCAB_STATUS_FILTERS as WhVocabStatus[];
  if (!Array.isArray(value)) return ["learning"];
  const statuses = value.filter((status): status is WhVocabStatus => allowedStatuses.includes(status));
  return statuses.length ? statuses : ["learning"];
}

export function getDefaultDictionaryUrl(lang: string): string {
  // Language-appropriate dictionaries instead of Polish diki.pl links for
  // every profile (D8). Wiktionary targets the learning language directly.
  const urls: Record<string, string> = {
    en: "https://en.wiktionary.org/wiki/{{word}}",
    de: "https://de.wiktionary.org/wiki/{{word}}",
    es: "https://es.wiktionary.org/wiki/{{word}}",
    it: "https://it.wiktionary.org/wiki/{{word}}",
    fr: "https://fr.wiktionary.org/wiki/{{word}}",
    pl: "https://pl.wiktionary.org/wiki/{{word}}",
    uk: "https://uk.wiktionary.org/wiki/{{word}}",
    ru: "https://ru.wiktionary.org/wiki/{{word}}",
    ja: "https://jisho.org/search/{{word}}",
    zh: "https://www.mdbg.net/chinese/dictionary?page=worddict&wdrst=0&wdqb={{word}}",
    la: "https://logeion.uchicago.edu/{{word}}",
    grc: "https://logeion.uchicago.edu/{{word}}",
    other: "https://en.wiktionary.org/wiki/{{word}}"
  };
  return urls[lang] || urls.en;
}

export function createDefaultPreferences(): WhPreferences {
  return {
      theme: DEFAULT_THEME,
      locale: "en",
      languageOnboardingDone: false,
      readerFont: "serif",
      readerFontSize: 18,
      readerLineHeight: "normal",
      highlightTokens: true,
      hideKnownIgnored: true,
      // D5: "new" tokens stay unmarked until the reader opts in.
      highlightNewTokens: false,
      inTextReview: true,
      inTextReviewCompletedGuesses: 0,
      dynamicLearningColors: true,
      learningColors: [...DEFAULT_LEARNING_COLORS],
      autoLearnOnClick: false,
      autoAddLearningOnly: true,
      showCardStats: true,
      cardStatsMode: "percentages",
      showCovers: true,
      learningLanguage: "de",
      dictionaryUrl: getDefaultDictionaryUrl("de"),
      dictionaryMode: "internal",
      readerTextAlign: "left",
      readerMaxWidth: "wide",
      readerFocusMode: false,
      readerWordPanelVisible: true,
      selectedWordPanelItems: DEFAULT_SELECTED_WORD_PANEL_ITEMS.map((item) => ({ ...item })),
      touchControls: false,
      readerSidebarWidth: 380,
      librarySidebarWidth: 360,
      ttsRate: "normal",
      autoTtsOnWordFocus: true,
      autoTtsOnFlashcardOpen: true,
      ttsWordHighlight: true,
      ttsWordHighlightDefaultVersion: 1,
      statusSoundsEnabled: true,
      statusSoundVolume: 0.55,
      reviewReverse: false,
      // Collapsed by default: the due rows follow the card order and would
      // reveal the next cards (issue #282).
      reviewUpcomingVisible: false,
      srsAlgorithm: "fsrs",
      removalBehavior: "ignored",
      useEdgeTts: true,
      autoTranslateWords: true,
      translationProvider: "google",
      translationSourceLanguage: "",
      translationTargetLanguage: "",
      deeplApiKey: "",
      lmStudioEndpoint: "http://127.0.0.1:1234/v1/chat/completions",
      lmStudioModel: "",
      aiExplanationsEnabled: false,
      aiExplanationEndpoint: "https://opencode.ai/zen/go/v1/chat/completions",
      aiExplanationApiKey: "",
      aiExplanationModel: "deepseek-v4-flash",
      aiExplanationModelsCache: null,
      aiExplanationEffort: "minimal",
      aiExplanationAutoTrigger: false,
      ankiExportStatuses: ["learning"],
      wordDetectionAlgorithm: "modern",
      uiScale: UI_SCALE.DEFAULT,
      lastReadTextIds: {},
      skippedVersion: "",
      disableUpdateCheck: false,
      // D4: explicit first-run network choice (privacy banner) gates startup
      // egress until the user decides offline-only or online features.
      privacyChoiceMade: false,
      wordsPerPage: 1000,
      argosAsDict: false,
      offlineTranslator: false,
      colorNew: "#ff6b6b",
      colorLearning: "#ffb84d",
      colorKnown: "#8ce99a",
      colorIgnored: "#ced4da",
      reviewGraphType: "heatmap",
      graphRange: "recent",
      readerBookmarks: {}
  };
}

export function createDefaultState(): WhAppState {
  const defaultProfile: WhProfile = {
    vocab: {},
    customTexts: [],
    userBooks: [],
    hiddenBuiltInBooks: [],
    archivedBookIds: [],
    preferences: { dictionaryUrl: getDefaultDictionaryUrl("de"), dictionaryMode: "internal" }
  };
  return {
    schemaVersion: STATE_SCHEMA_VERSION,
    currentView: "library",
    currentTextId: null,
    selectedWord: null,
    selectedWordIndex: null,
    readerSelectionRange: null,
    customTexts: defaultProfile.customTexts,
    userBooks: defaultProfile.userBooks,
    hiddenBuiltInBooks: defaultProfile.hiddenBuiltInBooks,
    archivedBookIds: defaultProfile.archivedBookIds,
    vocab: defaultProfile.vocab,
    profiles: { de: defaultProfile },
    reviewIndex: 0,
    readerFontSize: 18,
    readerPdfZoom: 1,
    readerPdfViewMode: "overlay",
    readerPage: 1,
    readerPages: {},
    readerScrolls: {},
    readerScrollsPerPage: {},
    dataDirectory: "",
    recoveryStatus: null,
    filters: {
      libraryQuery: "",
      libraryLevel: "all",
      librarySort: "title",
      librarySortReverse: false,
      libraryArchive: "active",
      vocabQuery: "",
      vocabStatuses: ["new", "learning", "known", "ignored"],
      vocabTextId: "all"
    },
    discover: { query: "", source: "gutenberg", sort: "popular", level: "", page: 1 },
    preferences: createDefaultPreferences(),
  };
}
