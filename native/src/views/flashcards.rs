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
//! one outer panel (header row + centered ~760px card, controls, grades,
//! footer). Grades are direct qualities 1–5 (`data-sm2-grade` in
//! production), applied through the same `srs::apply_review` path.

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

/// Speaker: box + cone trapezoid and two sound arcs (as in vocab.rs).
fn paint_speaker_icon(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let c = rect.center();
    let s = egui::Stroke::new(1.5, color);
    painter.rect_filled(
        egui::Rect::from_min_max(c + egui::vec2(-9.0, -3.0), c + egui::vec2(-4.0, 3.0)),
        egui::CornerRadius::ZERO,
        color,
    );
    painter.add(egui::epaint::Shape::convex_polygon(
        vec![
            c + egui::vec2(-4.0, -3.0),
            c + egui::vec2(3.0, -8.0),
            c + egui::vec2(3.0, 8.0),
            c + egui::vec2(-4.0, 3.0),
        ],
        color,
        egui::Stroke::NONE,
    ));
    let line = |a: egui::Vec2, b: egui::Vec2| {
        painter.line_segment([c + a, c + b], s);
    };
    line(egui::vec2(5.0, -6.0), egui::vec2(8.0, -3.0));
    line(egui::vec2(8.0, -3.0), egui::vec2(8.0, 3.0));
    line(egui::vec2(8.0, 3.0), egui::vec2(5.0, 6.0));
}

/// Small muted kbd chip next to a control button (production parity).
fn kbd_chip(ui: &mut egui::Ui, tokens: crate::app::ThemeTokens, text: &str) {
    egui::Frame::new()
        .fill(tokens.panel_strong)
        .stroke(egui::Stroke::new(1.0, tokens.line))
        .corner_radius(egui::CornerRadius::same(4))
        .inner_margin(egui::Margin {
            left: 6,
            right: 6,
            top: 2,
            bottom: 2,
        })
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(text)
                    .small()
                    .strong()
                    .color(tokens.muted),
            );
        });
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

    // One outer panel card containing the whole view (production parity;
    // same frame pattern as the library/vocab cards).
    egui::Frame::new()
        .fill(tokens.panel)
        .stroke(egui::Stroke::new(1.0, tokens.line))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(20))
        .show(ui, |ui| {
            show_column(app, ui, tokens, &queue, total_vocab, known_count);
        });
}

fn show_column(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    tokens: crate::app::ThemeTokens,
    queue: &[String],
    total_vocab: usize,
    known_count: usize,
) {
    let mut pending_grade: Option<i32> = None;
    let mut shuffle_clicked = false;
    let mut reset_clicked = false;
    let mut prev_clicked = false;
    let mut next_clicked = false;
    let mut toggle_clicked = false;
    let mut speak_request: Option<(String, String)> = None;

    // Header row: eyebrow + title left; shuffle + direction right.
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(
                egui::RichText::new("REVIEW")
                    .small()
                    .strong()
                    .color(tokens.muted),
            );
            ui.label(
                egui::RichText::new("Flashcard")
                    .size(20.0)
                    .strong()
                    .font(crate::app::heading_font(20.0, &app.data.prefs.theme))
                    .color(tokens.ink),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let direction_label = if app.flashcards.reverse {
                "Native → Foreign"
            } else {
                "Foreign → Native"
            };
            let direction_resp = ui
                .button(direction_label)
                .on_hover_text(app.t("vocab.reverseTooltip"));
            if direction_resp.clicked() {
                app.flashcards.reverse = !app.flashcards.reverse;
                // Direction flipped: the visible side changes, so hide.
                app.flashcards.revealed = false;
            }
            if ui.button("Shuffle").on_hover_text("Shuffle").clicked() {
                shuffle_clicked = true;
            }
        });
    });
    ui.separator();
    ui.add_space(8.0);

    if queue.is_empty() {
        ui.vertical_centered(|ui| {
            ui.label(egui::RichText::new(app.t("vocab.reviewEmptyHeading")).color(tokens.muted));
            ui.label(
                egui::RichText::new(app.t("vocab.reviewEmptyHint"))
                    .small()
                    .color(tokens.muted),
            );
            ui.label(
                egui::RichText::new(format!(
                    "{total_vocab} words in vocabulary · {known_count} known"
                ))
                .small()
                .color(tokens.muted),
            );
        });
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

    // Keyboard: Space reveals, Enter toggles, arrows navigate, 1–5 grade
    // with the direct production qualities (`data-sm2-grade`="1".."5").
    let (space_pressed, enter_pressed, left_pressed, right_pressed, digit_grade) =
        ui.ctx().input(|input| {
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
            (
                input.key_pressed(egui::Key::Space),
                input.key_pressed(egui::Key::Enter),
                input.key_pressed(egui::Key::ArrowLeft),
                input.key_pressed(egui::Key::ArrowRight),
                grade,
            )
        });
    if !app.flashcards.revealed && space_pressed {
        app.flashcards.revealed = true;
    } else if app.flashcards.revealed {
        if let Some(grade) = digit_grade {
            pending_grade = Some(grade);
        }
    }
    if enter_pressed {
        toggle_clicked = true;
    }
    if queue.len() > 1 {
        if left_pressed {
            prev_clicked = true;
        }
        if right_pressed {
            next_clicked = true;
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

    // Centered column (~760px) holding card + controls + grades + footer.
    // (Single accent-bordered card; the production stacked offset frames
    // are skipped — painting them needs the card rect before layout.)
    let avail_w = ui.available_width();
    let col_w = avail_w.min(760.0);
    let pad = ((avail_w - col_w) / 2.0).max(0.0);
    ui.horizontal(|ui| {
        if pad > 0.0 {
            ui.add_space(pad);
        }
        ui.allocate_ui_with_layout(
            egui::vec2(col_w, ui.available_height()),
            egui::Layout::left_to_right(egui::Align::Min),
            |ui| {
                ui.vertical(|ui| {
                    ui.set_width(col_w);

                    // --- Flashcard -------------------------------------
                    ui.vertical_centered(|ui| {
                        egui::Frame::new()
                            .fill(tokens.panel_strong)
                            .stroke(egui::Stroke::new(1.5, tokens.accent))
                            .corner_radius(egui::CornerRadius::same(10))
                            .inner_margin(egui::Margin::same(28))
                            .show(ui, |ui| {
                                ui.vertical_centered(|ui| {
                                    // Word + small circular speaker button,
                                    // centered as a row (a bare horizontal row
                                    // spans the full card width and would hug
                                    // the left edge inside vertical_centered).
                                    ui.horizontal(|ui| {
                                        let word_w = ui
                                            .painter()
                                            .layout_no_wrap(
                                                front.clone(),
                                                crate::app::heading_font(
                                                    34.0,
                                                    &app.data.prefs.theme,
                                                ),
                                                tokens.ink,
                                            )
                                            .size()
                                            .x;
                                        let row_w = word_w + ui.spacing().item_spacing.x + 30.0;
                                        let lead = ((ui.available_width() - row_w) / 2.0).max(0.0);
                                        ui.add_space(lead);
                                        ui.label(
                                            egui::RichText::new(front.clone())
                                                .size(34.0)
                                                .strong()
                                                .font(crate::app::heading_font(
                                                    34.0,
                                                    &app.data.prefs.theme,
                                                ))
                                                .color(tokens.ink),
                                        );
                                        let resp = ui.add(
                                            egui::Button::new("")
                                                .min_size(egui::vec2(30.0, 30.0))
                                                .corner_radius(egui::CornerRadius::same(15))
                                                .fill(tokens.panel_strong)
                                                .stroke(egui::Stroke::new(1.0, tokens.line)),
                                        );
                                        paint_speaker_icon(ui.painter(), resp.rect, tokens.muted);
                                        if resp.on_hover_text("Speak").clicked() {
                                            speak_request =
                                                Some((word.clone(), app.current_lang()));
                                        }
                                    });

                                    // Context (else example), masked when
                                    // reversed, italic + wrapped.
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
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(truncate_chars(&shown, 160))
                                                    .italics()
                                                    .color(tokens.muted),
                                            )
                                            .wrap(),
                                        );
                                    }

                                    // Reveal lives in the controls row below
                                    // (production parity: no in-card button).
                                    if revealed {
                                        ui.add_space(10.0);
                                        if !back_main.is_empty() {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(back_main.clone())
                                                        .size(20.0)
                                                        .strong()
                                                        .font(crate::app::heading_font(
                                                            20.0,
                                                            &app.data.prefs.theme,
                                                        ))
                                                        .color(tokens.ink),
                                                )
                                                .wrap(),
                                            );
                                        }
                                        if !entry.note.is_empty() {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(format!(
                                                        "Note: {}",
                                                        entry.note
                                                    ))
                                                    .color(tokens.muted),
                                                )
                                                .wrap(),
                                            );
                                        }
                                    }
                                });
                            });
                    });
                    ui.add_space(10.0);

                    // --- Controls row: Previous / Show·Hide / Next / Reset (centered).
                    // Reverse direction and Shuffle live in the header row above.
                    ui.vertical_centered(|ui| {
                        ui.horizontal_wrapped(|ui| {
                            let nav_enabled = queue.len() > 1;
                            if ui
                                .add_enabled(nav_enabled, egui::Button::new("◀ Previous"))
                                .clicked()
                            {
                                prev_clicked = true;
                            }
                            kbd_chip(ui, tokens, "←");
                            let toggle_label = if app.flashcards.revealed {
                                app.t("vocab.reviewHide")
                            } else {
                                app.t("vocab.reviewShow")
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(toggle_label).color(tokens.ink),
                                    )
                                    .fill(egui::Color32::TRANSPARENT)
                                    .stroke(egui::Stroke::new(1.5, tokens.accent)),
                                )
                                .clicked()
                            {
                                toggle_clicked = true;
                            }
                            kbd_chip(ui, tokens, "Enter");
                            if ui
                                .add_enabled(nav_enabled, egui::Button::new("Next ▶"))
                                .clicked()
                            {
                                next_clicked = true;
                            }
                            kbd_chip(ui, tokens, "→");
                            if ui.button("Reset session").clicked() {
                                reset_clicked = true;
                            }
                        });
                    });

                    let queue_idx = queue.iter().position(|k| k == &current_key).unwrap_or(0);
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
                                .strong()
                                .color(tokens.muted),
                        );
                        ui.add_space(4.0);
                        let gap = ui.spacing().item_spacing.x;
                        let avail = ui.available_width();
                        let btn_w = ((avail - gap * 4.0) / 5.0).max(44.0);
                        // (fill, text color) per production grade tint.
                        let grades: [(egui::Color32, egui::Color32); 5] = [
                            (tokens.red.gamma_multiply(0.22), tokens.red),
                            (tokens.red.gamma_multiply(0.22), tokens.red),
                            (tokens.amber.gamma_multiply(0.22), tokens.amber),
                            (tokens.green.gamma_multiply(0.20), tokens.green),
                            (tokens.green.gamma_multiply(0.20), tokens.green),
                        ];
                        ui.columns(5, |cols| {
                            for (i, col) in cols.iter_mut().enumerate() {
                                let quality = (i + 1) as i32;
                                let (fill, fg) = grades[i];
                                let legend =
                                    grade_label_text(&app.t(&format!("sm2.grade{quality}")));
                                col.vertical_centered(|col| {
                                    if col
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new(quality.to_string())
                                                    .size(16.0)
                                                    .strong()
                                                    .font(crate::app::heading_font(
                                                        16.0,
                                                        &app.data.prefs.theme,
                                                    ))
                                                    .color(fg),
                                            )
                                            .min_size(egui::vec2(btn_w, 40.0))
                                            .fill(fill),
                                        )
                                        .clicked()
                                    {
                                        pending_grade = Some(quality);
                                    }
                                    col.add_space(2.0);
                                    col.add(
                                        egui::Label::new(
                                            egui::RichText::new(format!("{quality} {legend}"))
                                                .small()
                                                .color(tokens.muted),
                                        )
                                        .wrap(),
                                    );
                                });
                            }
                        });
                    }

                    // Footer line under the grades: position · next review · algorithm.
                    ui.add_space(6.0);
                    let algorithm = app.data.prefs.srs_algorithm.as_str();
                    let algo_meta = if algorithm == "fsrs" {
                        format!(
                            "FSRS · S {:.2} · D {:.2}",
                            entry.stability, entry.difficulty
                        )
                    } else {
                        format!("SM-2 · EF {:.2}", entry.efactor)
                    };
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
            },
        );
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
            if app.data.prefs.status_sounds_enabled {
                crate::tts::play_review_grade_sound(quality);
            }
            let recorded = app.t("sm2.inTextRecorded");
            let next_due = app.t("sm2.nextDue").replace("{date}", &next_date);
            app.set_status(format!("{recorded} {word} — {next_due}"));
        }
    }

    // Speaker button: same desktop TTS thread pattern as vocab.rs.
    if let Some((word, speak_lang)) = speak_request {
        #[cfg(not(target_os = "android"))]
        {
            std::thread::spawn(move || {
                if let Ok(bytes) = crate::tts::synthesize(&word, &speak_lang) {
                    let mut player = crate::tts::TtsPlayer::new();
                    if let Ok(duration) = player.play(bytes) {
                        std::thread::sleep(std::time::Duration::from_secs_f32(duration + 1.0));
                    }
                }
            });
        }
        #[cfg(target_os = "android")]
        {
            let _ = (word, speak_lang);
            app.set_status("TTS is desktop-only");
        }
    }
}
