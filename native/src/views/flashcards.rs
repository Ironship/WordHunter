//! Flashcards (review) view.
//!
//! The due queue is recomputed every frame from the current profile
//! (`srs::is_in_review_queue` + `srs::is_due`, sorted by `(next_date, key)`).
//! Session state lives in `FlashcardState` on the app: the current card key,
//! whether the answer is revealed, reverse direction, and an optional
//! shuffled order of queue keys.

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

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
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

    let mut pending_grade: Option<i32> = None;
    let mut shuffle_clicked = false;
    let mut reset_clicked = false;

    // Toolbar.
    ui.horizontal_wrapped(|ui| {
        ui.label(due_label.clone());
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
    });

    if shuffle_clicked {
        app.flashcards.order = shuffled(&queue);
        app.flashcards.current_key = None;
        app.flashcards.revealed = false;
    }
    if reset_clicked {
        app.flashcards.current_key = None;
        app.flashcards.revealed = false;
        app.flashcards.order.clear();
    }

    if queue.is_empty() {
        ui.separator();
        ui.heading(app.t("vocab.reviewEmptyHeading"));
        ui.label(app.t("vocab.reviewEmptyHint"));
        ui.label(format!(
            "{total_vocab} words in vocabulary · {known_count} known"
        ));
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

    // Keyboard: Space reveals, 1/2/3/4 grade Again/Hard/Good/Easy.
    let (space_pressed, digit_grade) = ui.ctx().input(|input| {
        let grade = if input.key_pressed(egui::Key::Num1) {
            Some(1)
        } else if input.key_pressed(egui::Key::Num2) {
            Some(3)
        } else if input.key_pressed(egui::Key::Num3) {
            Some(4)
        } else if input.key_pressed(egui::Key::Num4) {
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

    ui.separator();
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.vertical_centered(|ui| {
            ui.label(egui::RichText::new(front.clone()).size(34.0));

            if !revealed && !entry.example.is_empty() {
                let shown_example = if reverse {
                    mask_headword(&entry.example, &word)
                } else {
                    entry.example.clone()
                };
                ui.label(shown_example);
            }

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
                .small(),
            );

            if !revealed {
                if ui.button(show_answer_label.clone()).clicked() {
                    app.flashcards.revealed = true;
                }
                ui.label(
                    egui::RichText::new("Space — show answer · 1–4 — grade")
                        .weak()
                        .small(),
                );
            } else {
                ui.separator();
                if !back_main.is_empty() {
                    ui.label(egui::RichText::new(back_main.clone()).size(22.0));
                }
                if !entry.note.is_empty() {
                    ui.label(format!("Note: {}", entry.note));
                }
                if !entry.example.is_empty() {
                    ui.label(entry.example.clone());
                }
                // Grade buttons mirror the production rating scale colors:
                // red for 1-2, amber for 3, green for 4-5 (dark panels).
                let tokens = crate::app::tokens_for(&app.data.prefs.theme);
                ui.horizontal(|ui| {
                    let grade_btn = |label: &str, fill: egui::Color32, fg: egui::Color32| {
                        egui::Button::new(egui::RichText::new(label).strong().color(fg))
                            .fill(fill)
                            .min_size(egui::vec2(105.0, 34.0))
                    };
                    if ui
                        .add(grade_btn(
                            "Again · 1",
                            egui::Color32::from_rgb(0x3a, 0x1f, 0x24),
                            tokens.red,
                        ))
                        .clicked()
                    {
                        pending_grade = Some(1);
                    }
                    if ui
                        .add(grade_btn(
                            "Hard · 3",
                            egui::Color32::from_rgb(0x38, 0x2d, 0x1a),
                            tokens.amber,
                        ))
                        .clicked()
                    {
                        pending_grade = Some(3);
                    }
                    if ui
                        .add(grade_btn(
                            "Good · 4",
                            egui::Color32::from_rgb(0x14, 0x33, 0x26),
                            tokens.green,
                        ))
                        .clicked()
                    {
                        pending_grade = Some(4);
                    }
                    if ui
                        .add(grade_btn(
                            "Easy · 5",
                            egui::Color32::from_rgb(0x1d, 0x47, 0x33),
                            tokens.green,
                        ))
                        .clicked()
                    {
                        pending_grade = Some(5);
                    }
                });
            }
        });
    });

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
