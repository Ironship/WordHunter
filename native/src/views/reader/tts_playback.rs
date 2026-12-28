//! Read-aloud TTS queue building, playback pumping, and karaoke highlight sync.

use super::*;

pub(super) fn tts_busy(app: &WordHunterApp) -> bool {
    !app.reader.tts_queue.is_empty()
        || app.reader.tts_receiver.is_some()
        || app.reader.playback.is_some()
        || app.reader.android_tts_queue_gen.is_some()
}

/// Stop all read-aloud activity: audio, pending/in-flight synthesis and
/// highlighting (including any phrase selection).
pub(crate) fn stop_tts(app: &mut WordHunterApp) {
    app.reader.tts_player.stop();
    crate::tts::stop_word_async();
    app.reader.tts_queue.clear();
    app.reader.tts_receiver = None;
    app.reader.playback = None;
    app.reader.playback_ordinal = None;
    app.reader.playback_follow_ordinal = None;
    app.reader.playback_follow_refine = false;
    app.reader.android_tts_queue_gen = None;
    #[cfg(target_os = "android")]
    {
        app.reader.android_tts_batch.clear();
        app.reader.android_tts_batch_idx = None;
        app.reader.android_tts_batch_started = None;
        if app.reader.tts_android_active_effects {
            app.reader.tts_android_active_effects = false;
            crate::android_jni::set_keep_screen_on(false);
            crate::android_jni::dismiss_tts_notification();
        }
    }
}

#[cfg(target_os = "android")]
pub(super) fn dispatch_android_tts_batch(app: &mut WordHunterApp) -> bool {
    const ANDROID_TTS_BATCH_LIMIT: usize = 256;
    let Some(first_lang) = app.reader.tts_queue.front().map(|j| j.lang.clone()) else {
        return false;
    };
    let mut batch: Vec<TtsJob> = Vec::new();
    while batch.len() < ANDROID_TTS_BATCH_LIMIT {
        if app
            .reader
            .tts_queue
            .front()
            .is_some_and(|j| j.lang == first_lang)
        {
            if let Some(job) = app.reader.tts_queue.pop_front() {
                batch.push(job);
            }
        } else {
            break;
        }
    }
    if batch.is_empty() {
        return false;
    }
    let sentences: Vec<String> = batch.iter().map(|j| j.text.clone()).collect();
    let voice = crate::tts::android_voice_for_prefs(&app.data.prefs, &first_lang);
    match crate::tts::speak_android_queue(
        &sentences,
        0,
        &first_lang,
        &app.data.prefs.tts_rate,
        &voice,
    ) {
        Ok(()) => {
            let (cur_idx, queue_gen) = crate::android_jni::get_tts_queue_state_android();
            app.reader.android_tts_queue_gen = Some(queue_gen);
            let (initial_idx, seen_active) = if cur_idx >= 0 {
                ((cur_idx as usize).min(batch.len() - 1), true)
            } else {
                (0, false)
            };
            let job = &batch[initial_idx];
            app.reader.playback_ordinal = Some(job.token_range.0);
            app.reader.playback_follow_refine = true;
            sync_page_for_playback_ordinal(app, job.token_range.0);
            app.reader.playback = Some(Playback {
                started: Instant::now(),
                duration: 0.0,
                token_range: job.token_range,
                timings: Vec::new(),
                text_utf16_len: job.text.encode_utf16().count(),
                token_utf16_starts: job.token_utf16_starts.clone(),
                rate_factor: crate::tts::tts_rate_factor(&app.data.prefs.tts_rate),
            });
            app.reader.android_tts_batch = batch;
            app.reader.android_tts_batch_idx = if seen_active { Some(initial_idx) } else { None };
            app.reader.android_tts_batch_started = Some(Instant::now());
            if app.reader.tts_android_active_effects {
                let title = app
                    .selected_text_id
                    .as_deref()
                    .and_then(|id| app.data.text(id))
                    .map(|t| t.title.clone())
                    .unwrap_or_else(|| "Word Hunter".to_string());
                crate::android_jni::show_tts_notification(&title);
            }
            true
        }
        Err(error) => {
            app.set_status(format!("Text-to-speech failed: {error}"));
            stop_tts(app);
            false
        }
    }
}

/// Compute per-token UTF-16 start offsets inside `text` by scanning forward for
/// whitespace-delimited words, fallback-spacing evenly when counts diverge.
pub(super) fn compute_token_utf16_starts(text: &str, token_count: usize) -> Vec<usize> {
    if token_count == 0 {
        return Vec::new();
    }
    let mut found: Vec<usize> = Vec::new();
    let mut in_word = false;
    let mut utf16_pos = 0usize;
    for ch in text.chars() {
        let is_ws = ch.is_whitespace();
        if !is_ws && !in_word {
            found.push(utf16_pos);
            in_word = true;
        } else if is_ws {
            in_word = false;
        }
        utf16_pos += ch.len_utf16();
    }
    if found.len() == token_count {
        return found;
    }
    let total = utf16_pos.max(1);
    (0..token_count)
        .map(|i| (i * total) / token_count)
        .collect()
}

/// Queue a one-off utterance (word/phrase/sentence), replacing any current
/// read-aloud playback. Synthesis happens on a worker thread in `pump_tts`.
pub(super) fn speak_single(
    app: &mut WordHunterApp,
    text: String,
    token_range: (usize, usize),
    para_idx: usize,
    lang: &str,
) {
    stop_tts(app);
    let count = token_range.1.saturating_sub(token_range.0) + 1;
    let token_utf16_starts = compute_token_utf16_starts(&text, count);
    app.reader.tts_queue.push_back(TtsJob {
        text,
        lang: lang.to_string(),
        token_range,
        para_idx,
        token_utf16_starts,
    });
    #[cfg(target_os = "android")]
    {
        let _ = dispatch_android_tts_batch(app);
    }
}

/// Split text longer than `max_chars` at whitespace boundaries for Android TTS (4000 limit).
pub(super) fn split_tts_chunk(text: &str, max_chars: usize) -> Vec<String> {
    if text.chars().count() <= max_chars {
        return vec![text.to_string()];
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_len = 0usize;
    for word in text.split_whitespace() {
        let wlen = word.chars().count();
        if !cur.is_empty() && cur_len + 1 + wlen > max_chars {
            out.push(std::mem::take(&mut cur));
            cur_len = 0;
        }
        if !cur.is_empty() {
            cur.push(' ');
            cur_len += 1;
        }
        cur.push_str(word);
        cur_len += wlen;
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    if out.is_empty() {
        out.push(text.to_string());
    }
    out
}

/// Sentence jobs for read-aloud, starting at `start_para`: every sentence
/// of every remaining paragraph that contains at least one word token.
pub(super) fn build_read_aloud_queue(
    tokenized: &[Vec<TokenInfo>],
    paragraphs: &[&str],
    lang: &str,
    start_para: usize,
) -> VecDeque<TtsJob> {
    let mut queue = VecDeque::new();
    for p_idx in start_para.min(paragraphs.len())..paragraphs.len() {
        for (start, end) in sentence_ranges(paragraphs[p_idx]) {
            let text = tokenizer::strip_format_markers(paragraphs[p_idx][start..end].trim()).plain;
            if text.is_empty() {
                continue;
            }
            let Some(token_range) = sentence_ordinal_range(&tokenized[p_idx], start, end) else {
                continue;
            };
            let chunks = split_tts_chunk(&text, 3800);
            if chunks.len() == 1 {
                let count = token_range.1.saturating_sub(token_range.0) + 1;
                let token_utf16_starts = compute_token_utf16_starts(&chunks[0], count);
                queue.push_back(TtsJob {
                    text: chunks.into_iter().next().unwrap(),
                    lang: lang.to_string(),
                    token_range,
                    para_idx: p_idx,
                    token_utf16_starts,
                });
            } else {
                let total_chars = chunks.iter().map(|c| c.chars().count().max(1)).sum::<usize>() as f32;
                let total_tokens = token_range.1.saturating_sub(token_range.0) + 1;
                let mut acc_chars = 0usize;
                for (ci, chunk) in chunks.into_iter().enumerate() {
                    let c_chars = chunk.chars().count().max(1);
                    let lo_off = ((acc_chars as f32 / total_chars) * total_tokens as f32).floor() as usize;
                    acc_chars += c_chars;
                    let hi_off = if ci == 0 && total_tokens == 1 {
                        0
                    } else {
                        (((acc_chars as f32 / total_chars) * total_tokens as f32).ceil() as usize)
                            .saturating_sub(1)
                            .max(lo_off)
                            .min(total_tokens.saturating_sub(1))
                    };
                    let sub_range = (
                        (token_range.0 + lo_off).min(token_range.1),
                        (token_range.0 + hi_off).min(token_range.1),
                    );
                    let sub_count = sub_range.1.saturating_sub(sub_range.0) + 1;
                    let token_utf16_starts = compute_token_utf16_starts(&chunk, sub_count);
                    queue.push_back(TtsJob {
                        text: chunk,
                        lang: lang.to_string(),
                        token_range: sub_range,
                        para_idx: p_idx,
                        token_utf16_starts,
                    });
                }
            }
        }
    }
    queue
}

pub(super) fn sync_page_for_playback_ordinal(app: &mut WordHunterApp, ordinal: usize) {
    if app.data.prefs.reader_continuous_scroll || app.data.prefs.words_per_page >= 999_999 {
        return;
    }
    let wpp = crate::model::effective_words_per_page(app.data.prefs.words_per_page).max(1) as usize;
    let needed_page = ordinal / wpp + 1;
    if needed_page != app.reader.page {
        app.reader.page = needed_page;
        app.reader.playback_follow_refine = true;
    }
}

pub(super) fn word_y_range_in_cached_entry(
    entry: &CachedParaEntry,
    tokens: &[TokenInfo],
    target_ord: usize,
) -> Option<(f32, f32)> {
    let mut seg_y = 0.0_f32;
    for seg in &entry.segments {
        match seg {
            CachedParaSegment::Image { .. } => {
                seg_y += 180.0;
            }
            CachedParaSegment::Text {
                lo,
                hi,
                seg_start_char,
                galley,
                size,
                ..
            } => {
                if let Some(tok) = tokens
                    .get(*lo..*hi)
                    .and_then(|slice| slice.iter().find(|t| t.ordinal == Some(target_ord)))
                {
                    let mut ci = *seg_start_char;
                    for (idx, placed) in galley.rows.iter().enumerate() {
                        let row_chars =
                            placed.row.glyphs.len() + usize::from(placed.ends_with_newline);
                        let is_last = idx + 1 == galley.rows.len();
                        if tok.plain_char_start < ci + row_chars || is_last {
                            let top = seg_y + placed.pos.y;
                            return Some((top, top + placed.size.y));
                        }
                        ci += row_chars;
                    }
                }
                seg_y += size.y;
            }
        }
    }
    None
}

pub(super) fn read_aloud_fallback_ordinal(
    app: &WordHunterApp,
    text_id: &str,
    continuous_mode: bool,
    wpp_usize: usize,
    word_count: usize,
    tokenized: &[Vec<TokenInfo>],
    paragraph_char_offsets: &[usize],
) -> usize {
    if word_count == 0 {
        return 0;
    }
    let ord = if continuous_mode {
        app.reader
            .last_scrolled_para
            .as_ref()
            .filter(|(id, _)| id == text_id)
            .and_then(|(_, p_idx)| {
                tokenized
                    .get(*p_idx)
                    .and_then(|para| para.iter().find_map(|t| t.ordinal))
            })
            .or_else(|| {
                ordinal_for_char_offset(tokenized, paragraph_char_offsets, app.reader.position_chars)
            })
            .unwrap_or(0)
    } else {
        app.reader.page.saturating_sub(1) * wpp_usize
    };
    ord.min(word_count - 1)
}

/// Toolbar "Read aloud" / Shift+Space toggle: stop when busy, otherwise
/// queue the text from the current word's (or page's) sentence onward.
pub(super) fn toggle_read_aloud(
    app: &mut WordHunterApp,
    tokenized: &[Vec<TokenInfo>],
    paragraphs: &[&str],
    lang: &str,
    fallback_ordinal: usize,
) {
    if tts_busy(app) {
        stop_tts(app);
        return;
    }
    let target_ord = app.reader.nav_ordinal.or(Some(fallback_ordinal));
    let start_para = target_ord
        .and_then(|ordinal| {
            tokenized
                .iter()
                .position(|para| para.iter().any(|t| t.ordinal == Some(ordinal)))
        })
        .unwrap_or(0);
    let mut queue = build_read_aloud_queue(tokenized, paragraphs, lang, start_para);
    // Start from the exact sentence containing the selected word rather than
    // the beginning of the paragraph.
    if let Some(ord) = target_ord {
        while queue
            .front()
            .is_some_and(|job| job.para_idx == start_para && job.token_range.1 < ord)
        {
            queue.pop_front();
        }
    }
    if queue.is_empty() {
        app.set_status("No readable sentences found in this text.");
        return;
    }
    app.reader.tts_queue = queue;
    app.reader.playback_follow_ordinal = None;
    app.reader.playback_follow_refine = true;
    #[cfg(target_os = "android")]
    {
        let _ = crate::android_jni::consume_tts_stop_requested();
        if !app.reader.tts_android_active_effects {
            app.reader.tts_android_active_effects = true;
            crate::android_jni::set_keep_screen_on(true);
        }
        if !dispatch_android_tts_batch(app) {
            return;
        }
    }
    app.set_status("Reading aloud…");
}

/// Advance read-aloud once per frame: collect finished syntheses, move the
/// read-along highlight across the playing sentence, and start the next
/// synthesis when idle. Synthesis runs on a worker thread; only playback
/// (rodio) touches the UI thread here.
pub(super) fn pump_tts(app: &mut WordHunterApp, ctx: &egui::Context) {
    #[cfg(target_os = "android")]
    {
        if crate::android_jni::consume_tts_stop_requested() {
            stop_tts(app);
            return;
        }
        if let Some(expected_gen) = app.reader.android_tts_queue_gen {
            let (cur_idx, active_gen) = crate::android_jni::get_tts_queue_state_android();
            if active_gen == expected_gen && cur_idx >= 0 {
                let idx = cur_idx as usize;
                if idx < app.reader.android_tts_batch.len() {
                    let sentence_changed = app.reader.android_tts_batch_idx != Some(idx);
                    if sentence_changed && !(app.reader.android_tts_batch_idx.is_none() && idx == 0 && app.reader.playback.is_some()) {
                        let (token_range, text_utf16_len, token_utf16_starts) = {
                            let job = &app.reader.android_tts_batch[idx];
                            (
                                job.token_range,
                                job.text.encode_utf16().count(),
                                job.token_utf16_starts.clone(),
                            )
                        };
                        app.reader.playback_ordinal = Some(token_range.0);
                        app.reader.playback_follow_refine = true;
                        sync_page_for_playback_ordinal(app, token_range.0);
                        app.reader.playback = Some(Playback {
                            started: Instant::now(),
                            duration: 0.0,
                            token_range,
                            timings: Vec::new(),
                            text_utf16_len,
                            token_utf16_starts,
                            rate_factor: crate::tts::tts_rate_factor(&app.data.prefs.tts_rate),
                        });
                    }
                    app.reader.android_tts_batch_idx = Some(idx);
                    if let Some(playback) = app.reader.playback.as_ref() {
                        let (lo, hi) = playback.token_range;
                        let len = (hi - lo + 1).max(1);
                        let current =
                            if let Some((start, _end)) = crate::android_jni::get_tts_range() {
                                if !playback.token_utf16_starts.is_empty() {
                                    let tok_i = playback
                                        .token_utf16_starts
                                        .partition_point(|&s| s <= start)
                                        .saturating_sub(1);
                                    lo + tok_i.min(len - 1)
                                } else if playback.text_utf16_len > 0 {
                                    let frac = (start as f32 / playback.text_utf16_len as f32)
                                        .clamp(0.0, 1.0);
                                    lo + ((frac * len as f32) as usize).min(len - 1)
                                } else {
                                    lo
                                }
                            } else {
                                let elapsed_secs = playback.started.elapsed().as_secs_f32();
                                let frac = (elapsed_secs * 14.0 * playback.rate_factor
                                    / playback.text_utf16_len.max(1) as f32)
                                    .clamp(0.0, 1.0);
                                lo + ((frac * len as f32) as usize).min(len - 1)
                            };
                        app.reader.playback_ordinal = Some(current);
                        sync_page_for_playback_ordinal(app, current);
                    }
                } else {
                    app.reader.android_tts_queue_gen = None;
                    app.reader.android_tts_batch.clear();
                    app.reader.android_tts_batch_idx = None;
                    app.reader.android_tts_batch_started = None;
                    app.reader.playback = None;
                    app.reader.playback_ordinal = None;
                    app.reader.playback_follow_ordinal = None;
                    app.reader.playback_follow_refine = false;
                }
            } else {
                let superseded = active_gen != expected_gen;
                let seen_active = app.reader.android_tts_batch_idx.is_some();
                let elapsed = app
                    .reader
                    .android_tts_batch_started
                    .map_or(1.0, |t| t.elapsed().as_secs_f32());
                if superseded || seen_active || elapsed > 0.40 {
                    app.reader.android_tts_queue_gen = None;
                    app.reader.android_tts_batch.clear();
                    app.reader.android_tts_batch_idx = None;
                    app.reader.android_tts_batch_started = None;
                    app.reader.playback = None;
                    app.reader.playback_ordinal = None;
                    app.reader.playback_follow_ordinal = None;
                    app.reader.playback_follow_refine = false;
                    if superseded {
                        app.reader.tts_queue.clear();
                    }
                }
            }
        }
        if app.reader.android_tts_queue_gen.is_none()
            && app.reader.playback.is_none()
            && !app.reader.tts_queue.is_empty()
        {
            let _ = dispatch_android_tts_batch(app);
        }
        if app.reader.android_tts_queue_gen.is_none()
            && app.reader.playback.is_none()
            && app.reader.tts_queue.is_empty()
            && app.reader.tts_android_active_effects
        {
            app.reader.tts_android_active_effects = false;
            crate::android_jni::set_keep_screen_on(false);
            crate::android_jni::dismiss_tts_notification();
        }
        if app.reader.android_tts_queue_gen.is_some()
            || app.reader.playback.is_some()
            || !app.reader.tts_queue.is_empty()
        {
            ctx.request_repaint_after_secs(0.05);
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        if let Some(rx) = app.reader.tts_receiver.take() {
            match rx.try_recv() {
                Ok(Ok(audio)) => {
                    let TtsAudio { mp3, job, timings } = audio;
                    match app.reader.tts_player.play(mp3) {
                        Ok(duration) => {
                            app.reader.playback_ordinal = Some(job.token_range.0);
                            app.reader.playback_follow_refine = true;
                            sync_page_for_playback_ordinal(app, job.token_range.0);
                            app.reader.playback = Some(Playback {
                                started: Instant::now(),
                                duration,
                                token_range: job.token_range,
                                timings,
                                text_utf16_len: job.text.encode_utf16().count(),
                                token_utf16_starts: job.token_utf16_starts,
                                rate_factor: crate::tts::tts_rate_factor(&app.data.prefs.tts_rate),
                            });
                        }
                        Err(error) => {
                            app.set_status(format!("Text-to-speech failed: {error}"));
                            stop_tts(app);
                            return;
                        }
                    }
                }
                Ok(Err(error)) => {
                    app.set_status(format!("Text-to-speech failed: {error}"));
                    stop_tts(app);
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    app.reader.tts_receiver = Some(rx);
                }
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
        }

        // Read-along highlighting. With Edge word timings, the highlighted
        // token is the one whose timing window contains the elapsed time:
        // timings[i] is the i-th spoken word of the sentence, mapped onto
        // the sentence's token ordinal range by word order (clamped when
        // the tokenizer and the TTS segmenter disagree on the count). The
        // last started timing stays current during gaps between words.
        // Without timings (empty vec), keep interpolating elapsed/duration.
        // Finish when the rodio duration elapsed (or, with an unknown
        // duration, when the sink runs empty) — unchanged either way.
        let mut next_ordinal: Option<Option<usize>> = None;
        if let Some(playback) = app.reader.playback.as_ref() {
            let elapsed = playback.started.elapsed();
            let elapsed_secs = elapsed.as_secs_f32();
            let safety_cap = playback.duration.max(4.0) * 3.0 + 10.0;
            let finished = (elapsed_secs > 0.15 && !app.reader.tts_player.is_playing())
                || elapsed_secs > safety_cap;
            if finished {
                next_ordinal = Some(None);
            } else {
                let (lo, hi) = playback.token_range;
                let len = (hi - lo + 1).max(1);
                let current = if !playback.timings.is_empty() {
                    let index = playback
                        .timings
                        .iter()
                        .rposition(|timing| timing.offset <= elapsed)
                        .unwrap_or(0);
                    lo + index.min(len - 1)
                } else {
                    let frac = if playback.duration > 0.0 {
                        (elapsed_secs / playback.duration).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    lo + ((frac * len as f32) as usize).min(len - 1)
                };
                next_ordinal = Some(Some(current));
            }
        }
        match next_ordinal {
            Some(None) => {
                app.reader.playback = None;
                app.reader.playback_ordinal = None;
                app.reader.playback_follow_ordinal = None;
                app.reader.playback_follow_refine = false;
            }
            Some(Some(current)) => {
                app.reader.playback_ordinal = Some(current);
                sync_page_for_playback_ordinal(app, current);
            }
            None => {}
        }

        if app.reader.playback.is_none() && app.reader.tts_receiver.is_none() {
            if let Some(job) = app.reader.tts_queue.pop_front() {
                let tts_cfg = crate::tts::TtsConfig::from_prefs(&app.data.prefs);
                // 1-sentence lookahead prefetch into LRU cache for gapless Read-Aloud transitions.
                if let Some(next_job) = app.reader.tts_queue.front() {
                    crate::tts::prefetch_with_config(
                        next_job.text.clone(),
                        next_job.lang.clone(),
                        tts_cfg.clone(),
                    );
                }
                let (tx, rx) = mpsc::channel();
                app.reader.tts_receiver = Some(rx);
                std::thread::spawn(move || {
                    let text = job.text.clone();
                    let lang = job.lang.clone();
                    let result = crate::tts::synthesize_with_config(&text, &lang, &tts_cfg)
                        .map(|(mp3, timings)| TtsAudio { mp3, job, timings });
                    let _ = tx.send(result);
                });
            }
        }

        if app.reader.tts_receiver.is_some()
            || app.reader.playback.is_some()
            || !app.reader.tts_queue.is_empty()
        {
            ctx.request_repaint_after_secs(0.05);
        }
    }
}
