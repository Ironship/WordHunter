//! Flashcards (review) view.
//!
//! The due queue is recomputed every frame from the current profile
//! (`srs::is_in_review_queue` + `srs::is_due`, sorted by `(next_date, key)`).
//! Session state lives in `FlashcardState` on the app: the current card key,
//! whether the answer is revealed, reverse direction, and an optional
//! shuffled order of queue keys.
//!
//! Visual layout mirrors the production review card
//! (`docs/screenshots/pc-flashcards.png`, `vocabulary/review-card.ts`):
//! a centered column (max ~860px), one bordered card, a centered controls
//! row, and 1–5 grade buttons with the production legend labels. Grades
//! are direct qualities 1–5 (`data-sm2-grade` in production), applied
//! through the same `srs::apply_review` path as before.

use crate::app::WordHunterApp;
use crate::model::{now_iso, WordEntry};
use crate::srs;
use eframe::egui;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Default)]
pub struct FlashcardState {
    pub current_key: Option<String>,
    pub revealed: bool,
    pub reverse: bool,
    /// Optional shuffled order of queue keys (empty = queue order).
    pub order: Vec<String>,
}

/// One xorshift64* step; used as a tiny shuffle RNG (no `rand` dependency).
fn next_random(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x.wrapping_mul(0x2545_F491_4F6C_DD1D)
}

fn shuffled(keys: &[String]) -> Vec<String> {
    let mut out: Vec<String> = keys.to_vec();
    if out.len() < 2 {
        return out;
    }
    let mut state = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
        ^ 0x9E37_79B9_7F4A_7C15;
    if state == 0 {
        state = 0x2545_F491_4F6C_DD1D;
    }
    for i in (1..out.len()).rev() {
        let j = (next_random(&mut state) % ((i + 1) as u64)) as usize;
        out.swap(i, j);
    }
    out
}

fn chars_equal_ignore_case(a: char, b: char) -> bool {
    a.to_lowercase().eq(b.to_lowercase())
}

/// Replace case-insensitive occurrences of `word` in `sentence` with `_____`,
/// mirroring `maskWordInSentence` in the web app (word-boundary aware for
/// alphabetic scripts). Deliberately simple: no separable-verb handling.
fn mask_headword(sentence: &str, word: &str) -> String {
    let needle: Vec<char> = word.trim().chars().collect();
    if sentence.is_empty() || needle.is_empty() {
        return sentence.to_string();
    }
    let haystack: Vec<char> = sentence.chars().collect();
    let mut out = String::with_capacity(sentence.len());
    let mut i = 0usize;
    while i < haystack.len() {
        let end = i + needle.len();
        let matches = end <= haystack.len()
            && needle
                .iter()
                .zip(haystack[i..end].iter())
                .all(|(n, h)| chars_equal_ignore_case(*n, *h));
        if matches {
            let before_ok = i == 0 || !haystack[i - 1].is_alphabetic();
            let after_ok = end >= haystack.len() || !haystack[end].is_alphabetic();
            if before_ok && after_ok {
                out.push_str("_____");
                i = end;
                continue;
            }
        }
        out.push(haystack[i]);
        i += 1;
    }
    out
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

/// Strip the leading `"1 — "` style prefix from a production grade label
/// (`sm2.grade*` i18n strings), like the production legend rendering.
fn grade_label_text(full: &str) -> String {
    let mut chars = full.chars().peekable();
    let mut saw_digit = false;
    while let Some(&ch) = chars.peek() {
        if ch.is_ascii_digit() {
            saw_digit = true;
            chars.next();
        } else if saw_digit && (ch == ' ' || ch == '—' || ch == '–' || ch == '-') {
            chars.next();
            // Only treat it as the prefix when a dash follows the number.
            if ch == '—' || ch == '–' {
                break;
            }
            if chars.peek() == Some(&'—') || chars.peek() == Some(&'–') {
                continue;
            }
            if !saw_digit {
                break;
            }
            // Spaces after the number without a dash: keep scanning a bit
            // is overkill; fall through to the remainder below.
            break;
        } else {
            break;
        }
    }
    let rest: String = chars.collect();
    let rest = rest.trim_start_matches(['—', '–', '-', ' ']);
    if rest.is_empty() {
        full.to_string()
    } else {
        rest.to_string()
    }
}

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    // Page title/eyebrow come from the app shell header.

    // Build the due queue snapshot: (next_date, key) sorted ascending.
    let auto_add_learning_only = app.data.prefs.auto_add_learning_only;
    let (mut queue_pairs, total_vocab, known_count) = match app.data.profile() {
        Some(profile) => {
            let total = profile.vocab.len();
            let known = profile
                .vocab
                .values()
                .filter(|e| e.status.as_str() == "known")
                .count();
            let pairs: Vec<(String, String)> = profile
                .vocab
                .iter()
                .filter(|(_, e)| {
                    srs::is_in_review_queue(e, auto_add_learning_only) && srs::is_due(e)
                })
                .map(|(key, e)| (e.next_date.clone(), key.clone()))
                .collect();
            (pairs, total, known)
        }
        None => (Vec::new(), 0, 0),
    };
    queue_pairs.sort();
    let queue: Vec<String> = queue_pairs.into_iter().map(|(_, key)| key).collect();

    let show_answer_label = app.t("sm2.showAnswer");
    let due_label = app
        .t("vocab.cardCount")
        .replace("{count}", &queue.len().to_string());

    // Centered column (production review column is ~780–860px wide).
    let avail_w = ui.available_width();
    let col_w = avail_w.min(860.0);
    let col_margin = ((avail_w - col_w) / 2.0).max(0.0);

    ui.horizontal(|ui| {
        if col_margin > 0.0 {
            ui.add_space(col_margin);
        }
        ui.vertical(|ui| {
            ui.set_width(col_w);
            show_column(
                app,
                ui,
                tokens,
                &queue,
                &due_label,
                &show_answer_label,
                total_vocab,
                known_count,
            );
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn show_column(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    tokens: crate::app::ThemeTokens,
    queue: &[String],
    due_label: &str,
    show_answer_label: &str,
    total_vocab: usize,
    known_count: usize,
) {
    let mut pending_grade: Option<i32> = None;
    let mut shuffle_clicked = false;
    let mut reset_clicked = false;

    ui.vertical_centered(|ui| {
        ui.label(
            egui::RichText::new(due_label.to_string())
                .small()
                .color(tokens.muted),
        );
    });
    ui.add_space(8.0);

    if queue.is_empty() {
        ui.separator();
        ui.heading(app.t("vocab.reviewEmptyHeading"));
        ui.label(app.t("vocab.reviewEmptyHint"));
        ui.label(format!(
            "{total_vocab} words in vocabulary · {known_count} known"
        ));
        // Keep the direction toggle available in the empty state too.
        let reverse_response = ui.checkbox(&mut app.flashcards.reverse, "Reverse");
        if reverse_response.changed() {
            app.flashcards.revealed = false;
        }
        reverse_response.on_hover_text(app.t("vocab.reverseTooltip"));
        return;
    }

    // Determine the current entry: keep the in-progress card if still due,
    // otherwise take the first due key in the shuffled order (if any),
    // else the first due key in queue order.
    let current_key = match &app.flashcards.current_key {
        Some(key) if queue.contains(key) => key.clone(),
        _ => app
            .flashcards
            .order
            .iter()
            .find(|key| queue.contains(*key))
            .cloned()
            .or_else(|| queue.first().cloned())
            .unwrap_or_default(),
    };
    if app.flashcards.current_key.as_deref() != Some(current_key.as_str()) {
        app.flashcards.current_key = Some(current_key.clone());
    }
    let position = queue.iter().position(|k| k == &current_key).unwrap_or(0) + 1;

    // Snapshot of the current entry (no borrow held while rendering).
    let entry: WordEntry = match app.data.profile() {
        Some(profile) => match profile.vocab.get(&current_key) {
            Some(entry) => entry.clone(),
            None => {
                ui.label("This word is no longer in the vocabulary.");
                return;
            }
        },
        None => {
            ui.label("No profile available.");
            return;
        }
    };

    // Keyboard: Space reveals, 1–5 grade with the direct production
    // qualities (`data-sm2-grade`="1".."5" in review-card.ts).
    let (space_pressed, digit_grade) = ui.ctx().input(|input| {
        let grade = if input.key_pressed(egui::Key::Num1) {
            Some(1)
        } else if input.key_pressed(egui::Key::Num2) {
            Some(2)
        } else if input.key_pressed(egui::Key::Num3) {
            Some(3)
        } else if input.key_pressed(egui::Key::Num4) {
            Some(4)
        } else if input.key_pressed(egui::Key::Num5) {
            Some(5)
        } else {
            None
        };
        (input.key_pressed(egui::Key::Space), grade)
    });
    if !app.flashcards.revealed && space_pressed {
        app.flashcards.revealed = true;
    } else if app.flashcards.revealed {
        if let Some(grade) = digit_grade {
            pending_grade = Some(grade);
        }
    }

    let reverse = app.flashcards.reverse;
    let revealed = app.flashcards.revealed;
    let word = if entry.word.is_empty() {
        current_key.clone()
    } else {
        entry.word.clone()
    };
    let front = if reverse {
        if entry.translation.is_empty() {
            word.clone()
        } else {
            entry.translation.clone()
        }
    } else {
        word.clone()
    };
    let back_main = if reverse {
        word.clone()
    } else if entry.translation.is_empty() {
        app.flashcards.current_key.clone().unwrap_or_default()
    } else {
        entry.translation.clone()
    };
    let next_display = if entry.next_date.is_empty() {
        "—"
    } else {
        entry.next_date.as_str()
    };

    // --- Flashcard (single bordered card; production stacks two offset
    // frames behind it, which reads as one bright-blue border at this
    // scale — kept as a single accent-bordered card). ----------------------
    egui::Frame::new()
        .fill(tokens.panel_strong)
        .stroke(egui::Stroke::new(1.5, tokens.accent))
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::same(28))
        .show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.label(
                    egui::RichText::new(front.clone())
                        .size(34.0)
                        .strong().font(crate::app::heading_font(34.0, &app.data.prefs.theme))
                        .color(tokens.ink),
                );

                if !revealed {
                    // Context (else example), masked when reversed, italic.
                    let context_text = if !entry.context.is_empty() {
                        entry.context.clone()
                    } else {
                        entry.example.clone()
                    };
                    if !context_text.is_empty() {
                        let shown = if reverse {
                            mask_headword(&context_text, &word)
                        } else {
                            context_text
                        };
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(truncate_chars(&shown, 160))
                                .italics()
                                .color(tokens.muted),
                        );
                    }
                }

                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new(format!(
                        "{} · rep {} · interval {}d · next {} · EF {:.2} · S {:.1} · D {:.1} · {}/{}",
                        entry.status.as_str(),
                        entry.repetition,
                        entry.interval,
                        next_display,
                        entry.efactor,
                        entry.stability,
                        entry.difficulty,
                        position,
                        queue.len(),
                    ))
                    .weak()
                    .small()
                    .color(tokens.muted),
                );

                if !revealed {
                    ui.add_space(10.0);
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(show_answer_label.to_string())
                                    .color(tokens.ink),
                            )
                            .min_size(egui::vec2(220.0, 36.0))
                            .fill(egui::Color32::TRANSPARENT)
                            .stroke(egui::Stroke::new(1.0, tokens.line)),
                        )
                        .clicked()
                    {
                        app.flashcards.revealed = true;
                    }
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new("Space — show answer · 1–5 — grade")
                            .weak()
                            .small()
                            .color(tokens.muted),
                    );
                } else {
                    ui.add_space(8.0);
                    if !back_main.is_empty() {
                        ui.label(
                            egui::RichText::new(back_main.clone())
                                .size(22.0)
                                .strong().font(crate::app::heading_font(22.0, &app.data.prefs.theme))
                                .color(tokens.ink),
                        );
                    }
                    if !entry.note.is_empty() {
                        ui.label(
                            egui::RichText::new(format!("Note: {}", entry.note))
                                .color(tokens.muted),
                        );
                    }
                    if !entry.example.is_empty() {
                        ui.label(
                            egui::RichText::new(entry.example.clone()).color(tokens.muted),
                        );
                    }
                }
            });
        });
    ui.add_space(10.0);

    // --- Controls row: Prev / Reverse / Shuffle / Reset / Show·Hide / Next -
    let queue_idx = queue.iter().position(|k| k == &current_key).unwrap_or(0);
    let mut prev_clicked = false;
    let mut next_clicked = false;
    let mut toggle_clicked = false;
    ui.vertical_centered(|ui| {
        ui.horizontal_wrapped(|ui| {
            let nav_enabled = queue.len() > 1;
            if ui
                .add_enabled(nav_enabled, egui::Button::new("◀ Prev"))
                .clicked()
            {
                prev_clicked = true;
            }
            let reverse_response = ui.checkbox(&mut app.flashcards.reverse, "Reverse");
            if reverse_response.changed() {
                // Direction flipped: the visible side changes, so hide the answer.
                app.flashcards.revealed = false;
            }
            reverse_response.on_hover_text(app.t("vocab.reverseTooltip"));
            if ui.button("Shuffle").clicked() {
                shuffle_clicked = true;
            }
            if ui.button("Reset session").clicked() {
                reset_clicked = true;
            }
            let toggle_label = if app.flashcards.revealed {
                app.t("vocab.reviewHide")
            } else {
                app.t("vocab.reviewShow")
            };
            if ui
                .add(
                    egui::Button::new(egui::RichText::new(toggle_label).color(tokens.ink))
                        .fill(egui::Color32::TRANSPARENT)
                        .stroke(egui::Stroke::new(1.5, tokens.accent)),
                )
                .clicked()
            {
                toggle_clicked = true;
            }
            if ui
                .add_enabled(nav_enabled, egui::Button::new("Next ▶"))
                .clicked()
            {
                next_clicked = true;
            }
        });
    });

    if prev_clicked && !queue.is_empty() {
        let prev_idx = (queue_idx + queue.len() - 1) % queue.len();
        app.flashcards.current_key = Some(queue[prev_idx].clone());
        app.flashcards.revealed = false;
    }
    if next_clicked && !queue.is_empty() {
        let next_idx = (queue_idx + 1) % queue.len();
        app.flashcards.current_key = Some(queue[next_idx].clone());
        app.flashcards.revealed = false;
    }
    if toggle_clicked {
        app.flashcards.revealed = !app.flashcards.revealed;
        if !app.flashcards.revealed {
            // Hiding again simply returns to the front side; any digit
            // grade collected this frame is discarded with the reveal.
            pending_grade = None;
        }
    }
    if shuffle_clicked {
        app.flashcards.order = shuffled(queue);
        app.flashcards.current_key = None;
        app.flashcards.revealed = false;
    }
    if reset_clicked {
        app.flashcards.current_key = None;
        app.flashcards.revealed = false;
        app.flashcards.order.clear();
    }

    // --- Grades (production 1–5 with legend labels, shown when revealed) --
    if app.flashcards.revealed {
        ui.add_space(10.0);
        ui.label(
            egui::RichText::new(app.t("sm2.prompt"))
                .small()
                .color(tokens.muted),
        );
        ui.add_space(4.0);
        let gap = ui.spacing().item_spacing.x;
        let avail = ui.available_width();
        let btn_w = ((avail - gap * 4.0) / 5.0).max(44.0);
        // (fill, text color) per production grade tint.
        let grades: [(egui::Color32, egui::Color32); 5] = [
            (egui::Color32::from_rgb(0x40, 0x23, 0x2a), tokens.red),
            (egui::Color32::from_rgb(0x46, 0x30, 0x1f), tokens.red),
            (egui::Color32::from_rgb(0x3d, 0x33, 0x1f), tokens.amber),
            (egui::Color32::from_rgb(0x1d, 0x3a, 0x2a), tokens.green),
            (egui::Color32::from_rgb(0x1e, 0x46, 0x34), tokens.green),
        ];
        ui.horizontal(|ui| {
            for (i, (fill, fg)) in grades.iter().enumerate() {
                let quality = (i + 1) as i32;
                let legend = grade_label_text(&app.t(&format!("sm2.grade{quality}")));
                ui.allocate_ui_with_layout(
                    egui::vec2(btn_w, 58.0),
                    egui::Layout::top_down(egui::Align::Center),
                    |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(quality.to_string())
                                        .size(16.0)
                                        .strong()
                                        .font(crate::app::heading_font(16.0, &app.data.prefs.theme))
                                        .color(*fg),
                                )
                                .min_size(egui::vec2(btn_w, 34.0))
                                .fill(*fill),
                            )
                            .clicked()
                        {
                            pending_grade = Some(quality);
                        }
                        ui.add_space(2.0);
                        ui.label(
                            egui::RichText::new(format!("{quality} {legend}"))
                                .small()
                                .color(tokens.muted),
                        );
                    },
                );
            }
        });

        // Stats line under the grades (production schedule meta).
        ui.add_space(6.0);
        let algorithm = app.data.prefs.srs_algorithm.as_str();
        let algo_meta = if algorithm == "fsrs" {
            format!("FSRS S {:.2} D {:.2}", entry.stability, entry.difficulty)
        } else {
            format!("SM-2 EF {:.2}", entry.efactor)
        };
        ui.vertical_centered(|ui| {
            ui.label(
                egui::RichText::new(format!(
                    "{position} / {} · next review: {} · {}",
                    queue.len(),
                    next_display,
                    algo_meta
                ))
                .small()
                .color(tokens.muted),
            );
        });
    }

    // Apply a grade: schedule, record the review day, persist, advance.
    if let Some(quality) = pending_grade {
        let algorithm = app.data.prefs.srs_algorithm.clone();
        let key = current_key.clone();
        let mut next_date = String::new();
        let mut found = false;
        {
            let profile = app.data.profile_mut();
            if let Some(target) = profile.vocab.get_mut(&key) {
                srs::apply_review(target, quality, &algorithm);
                target.updated_at = now_iso();
                next_date = target.next_date.clone();
                found = true;
            }
            if found {
                srs::record_review_day(profile);
            }
        }
        if found {
            app.flashcards.order.retain(|k| k != &key);
            app.flashcards.current_key = None;
            app.flashcards.revealed = false;
            app.save();
            let recorded = app.t("sm2.inTextRecorded");
            let next_due = app.t("sm2.nextDue").replace("{date}", &next_date);
            app.set_status(format!("{recorded} {word} — {next_due}"));
        }
    }
}
