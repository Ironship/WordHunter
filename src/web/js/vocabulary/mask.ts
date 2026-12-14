// Sentence masking helpers used by reverse flashcards (split out of
// review-card.ts during the D13 modularization pass).
import { GERMAN_SEPARABLE_PREFIXES } from "../tokenizer_v2.js";
import { formatHeadword } from "./article.js";

export function maskWordInSentence(sentence: string, word: string): string {
  if (!sentence || !word) return sentence;
  const escapedWord = word
    .replace(/[-\/\\^$*+?.()|[\]{}]/g, "\\$&")
    .replace(/['’]/g, "['’]");
  try {
    let regex: RegExp;
    if (/[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\uFAFF\uFF66-\uFF9F]/.test(word)) {
      regex = new RegExp(escapedWord, "gi");
    } else {
      regex = new RegExp(`(?<!\\p{L})${escapedWord}(?!\\p{L})`, "gui");
    }
    return sentence.replace(regex, "_____");
  } catch {
    return sentence.replace(new RegExp(escapedWord, "gi"), "_____");
  }
}

// German separable verbs ("anrufen" → "ruf … an") are stored as the clicked
// two-part form ("rief an") while the example sentence contains both parts
// separated by the rest of the clause. The contiguous mask never matches, so
// the verb stayed visible on reverse cards (issue #278). Mask the whole
// stem→prefix span instead; bounded gap keeps unrelated sentences untouched.
export function maskSeparableVerbInSentence(sentence: string, word: string): string {
  if (!sentence || !word) return sentence;
  const parts = word.trim().split(/\s+/);
  if (parts.length !== 2) return sentence;
  const [stem, prefix] = parts;
  if (!GERMAN_SEPARABLE_PREFIXES.has(prefix.toLowerCase())) return sentence;
  const escapePart = (value: string) => value
    .replace(/[-\/\\^$*+?.()|[\]{}]/g, "\\$&")
    .replace(/['’]/g, "['’]");
  try {
    const regex = new RegExp(
      `(?<!\\p{L})${escapePart(stem)}[\\p{L}\\p{M}]*[\\s\\S]{0,80}?\\s${escapePart(prefix)}(?!\\p{L})`,
      "giu"
    );
    // Blank only the two verb parts and keep the words between them visible.
    return sentence.replace(regex, (match: string) => {
      const stemRegex = new RegExp(`(?<!\\p{L})${escapePart(stem)}[\\p{L}\\p{M}]*`, "iu");
      const prefixRegex = new RegExp(`\\s${escapePart(prefix)}(?!\\p{L})`, "iu");
      return match.replace(stemRegex, "_____").replace(prefixRegex, " _____");
    });
  } catch {
    return sentence;
  }
}

export function maskHeadwordInSentence(sentence: string, word: string, article: unknown): string {
  const maskedWord = maskWordInSentence(
    maskWordInSentence(sentence, formatHeadword(word, article)),
    word
  );
  const maskedArticle = maskWordInSentence(maskedWord, typeof article === "string" ? article.trim() : "");
  return maskSeparableVerbInSentence(maskedArticle, typeof word === "string" ? word : "");
}
