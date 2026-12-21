//! SRS scheduling: exact port of the pure logic in `src/web/js/sm2.ts`
//! (`calculateSM2` / `calculateFSRS` / `applyReview` / `simulateNextReview`,
//! plus `isDue`, `isInReviewQueue`, `recordReviewDay`+`pruneReviewsByDay`,
//! `scheduleFirstLearningReview` and `ensureSM2Fields`).

use crate::model::{
    add_days_iso, days_since_epoch, days_to_iso, iso_to_days, now_iso, today_iso, Profile,
    VocabStatus, WordEntry,
};

#[derive(Debug, Clone, PartialEq)]
pub struct Schedule {
    pub repetition: i64,
    pub interval: i64,
    pub efactor: Option<f64>,
    pub stability: Option<f64>,
    pub difficulty: Option<f64>,
}

/// Days of history the per-day review counter keeps (about two years).
const REVIEW_DAYS_KEPT: i64 = 730;
const MAX_INTERVAL_DAYS: i64 = 36_500;
const SM2_DEFAULT_EFACTOR: f64 = 2.5;
const FSRS_DEFAULT_DIFFICULTY: f64 = 5.0;
const FSRS_DESIRED_RETENTION: f64 = 0.9;

fn normalize_quality(quality: i32) -> i32 {
    quality.clamp(0, 5)
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn round4(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FsrsRating {
    Again,
    Hard,
    Good,
    Easy,
}

fn fsrs_rating(quality: i32) -> FsrsRating {
    let q = normalize_quality(quality);
    if q < 3 {
        FsrsRating::Again
    } else if q == 3 {
        FsrsRating::Hard
    } else if q == 4 {
        FsrsRating::Good
    } else {
        FsrsRating::Easy
    }
}

/// Whole days between the date part of `last_reviewed_at` and today.
/// Mirrors `elapsedDaysSince` at day granularity (per the native port spec:
/// date part via `iso_to_days` vs `days_since_epoch()`); missing/invalid
/// dates count as 0, future dates clamp to 0.
fn elapsed_days_since_last_review(entry: &WordEntry) -> i64 {
    let date_part = entry.last_reviewed_at.split('T').next().unwrap_or("");
    if date_part.is_empty() {
        return 0;
    }
    match iso_to_days(date_part) {
        Some(then_days) => (days_since_epoch() - then_days).max(0),
        None => 0,
    }
}

/// SM-2 (port of `calculateSM2`). `repetition`/`interval` are typed `i64`
/// in the native model, so the TS finite-checks/defaults only matter for
/// `efactor` (non-finite falls back to 2.5).
pub fn calculate_sm2(quality: i32, prev: &WordEntry) -> Schedule {
    let q = normalize_quality(quality) as f64;
    let repetition = prev.repetition.max(0);
    let interval = prev.interval.max(0);
    let efactor = if prev.efactor.is_finite() {
        prev.efactor
    } else {
        SM2_DEFAULT_EFACTOR
    };

    let (next_interval, next_repetition) = if q >= 3.0 {
        let next_interval = if repetition == 0 {
            1
        } else if repetition == 1 {
            6
        } else {
            ((interval.max(1) as f64) * efactor).round() as i64
        };
        (next_interval.clamp(1, MAX_INTERVAL_DAYS), repetition + 1)
    } else {
        (1, 0)
    };

    let mut next_efactor = efactor + (0.1 - (5.0 - q) * (0.08 + (5.0 - q) * 0.02));
    if next_efactor < 1.3 {
        next_efactor = 1.3;
    }

    Schedule {
        repetition: next_repetition,
        interval: next_interval,
        efactor: Some(round4(next_efactor)),
        stability: None,
        difficulty: None,
    }
}

/// Lightweight FSRS-style scheduler (port of `calculateFSRS`).
pub fn calculate_fsrs(quality: i32, prev: &WordEntry) -> Schedule {
    let rating = fsrs_rating(quality);
    let repetition = prev.repetition;
    let base_stability = if prev.stability.is_finite() && prev.stability > 0.0 {
        prev.stability
    } else {
        (prev.interval as f64).max(0.0)
    };
    let stability = base_stability.max(0.1);
    let difficulty = if prev.difficulty.is_finite() {
        prev.difficulty
    } else {
        FSRS_DEFAULT_DIFFICULTY
    }
    .clamp(1.0, 10.0);
    let elapsed = elapsed_days_since_last_review(prev) as f64;
    let retrievability = (1.0 + elapsed / (9.0 * stability)).powf(-1.0);
    let is_first_review =
        prev.last_reviewed_at.is_empty() && (!prev.stability.is_finite() || prev.stability <= 0.0);

    let mut next_stability;
    if is_first_review {
        next_stability = match rating {
            FsrsRating::Again => 1.0,
            FsrsRating::Hard => 2.0,
            FsrsRating::Good => 4.0,
            FsrsRating::Easy => 7.0,
        };
    } else if rating == FsrsRating::Again {
        next_stability = (stability * (0.45 + 0.2 * retrievability)).max(1.0);
    } else {
        let rating_boost = match rating {
            FsrsRating::Hard => 1.2,
            FsrsRating::Good => 2.25,
            FsrsRating::Easy => 3.4,
            FsrsRating::Again => unreachable!(),
        };
        let difficulty_boost = 1.0 + (10.0 - difficulty) / 12.0;
        let overdue_boost = 1.0 + (1.0 - retrievability) * 1.4;
        next_stability = stability * rating_boost * difficulty_boost * overdue_boost;
        if rating == FsrsRating::Hard {
            next_stability = next_stability.min(stability * 1.6);
        }
    }

    let difficulty_delta = match rating {
        FsrsRating::Again => 1.15,
        FsrsRating::Hard => 0.45,
        FsrsRating::Good => -0.15,
        FsrsRating::Easy => -0.65,
    };
    let next_difficulty = (difficulty + difficulty_delta).clamp(1.0, 10.0);
    next_stability = if next_stability.is_finite() {
        next_stability.clamp(0.1, MAX_INTERVAL_DAYS as f64)
    } else {
        1.0
    };
    let interval = if rating == FsrsRating::Again {
        1
    } else {
        ((next_stability * (FSRS_DESIRED_RETENTION / 0.9)).round() as i64)
            .clamp(1, MAX_INTERVAL_DAYS)
    };

    Schedule {
        repetition: if rating == FsrsRating::Again {
            0
        } else {
            repetition.max(0) + 1
        },
        interval,
        efactor: None,
        stability: Some(round2(next_stability)),
        difficulty: Some(round2(next_difficulty)),
    }
}

/// Resolve the effective algorithm (port of `applyReview`'s mode handling,
/// extended for the native signature): an explicit `"fsrs"`/`"sm2"` argument
/// wins; otherwise (empty/unknown) fall back to the entry's own algorithm,
/// defaulting to SM-2.
fn resolve_mode(algorithm: &str, entry: &WordEntry) -> &'static str {
    if algorithm == "fsrs" {
        "fsrs"
    } else if algorithm == "sm2" {
        "sm2"
    } else if entry.srs_algorithm == "fsrs" {
        "fsrs"
    } else {
        "sm2"
    }
}

/// Apply a review grade (0..=5) to an entry (port of `applyReview` +
/// `applyReviewResult`): an explicit `"fsrs"`/`"sm2"` `algorithm` wins,
/// otherwise the entry's own `srs_algorithm` is used.
pub fn apply_review(entry: &mut WordEntry, quality: i32, algorithm: &str) {
    let mode = resolve_mode(algorithm, entry);
    let next = if mode == "fsrs" {
        calculate_fsrs(quality, entry)
    } else {
        calculate_sm2(quality, entry)
    };
    entry.repetition = next.repetition;
    entry.interval = next.interval;
    if let Some(v) = next.efactor {
        entry.efactor = v;
    }
    if let Some(v) = next.stability {
        entry.stability = v;
    }
    if let Some(v) = next.difficulty {
        entry.difficulty = v;
    }
    // TS `addDaysISO` clamps the day count to >= 0.
    entry.next_date = add_days_iso(next.interval.max(0));
    entry.last_reviewed_at = now_iso();
    entry.srs_algorithm = mode.to_string();
}

/// Pure, non-mutating simulation of one review (port of
/// `simulateNextReview`): returns the projected `(interval, next_date)`
/// without touching the entry. Unlike the TS original, which only consults
/// the entry's own algorithm, an explicit `"fsrs"`/`"sm2"` `algorithm`
/// argument wins here (same resolution as [`apply_review`]); empty/unknown
/// falls back to the entry's algorithm, matching TS.
pub fn simulate_next_review(entry: &WordEntry, quality: i32, algorithm: &str) -> (i64, String) {
    let mode = resolve_mode(algorithm, entry);
    let schedule = if mode == "fsrs" {
        calculate_fsrs(quality, entry)
    } else {
        calculate_sm2(quality, entry)
    };
    let interval = schedule.interval.clamp(0, MAX_INTERVAL_DAYS);
    (interval, add_days_iso(interval))
}

pub fn is_due_on(entry: &WordEntry, today: &str) -> bool {
    let date_part = entry.next_date.split('T').next().unwrap_or("");
    date_part.is_empty() || date_part <= today
}

pub fn is_due(entry: &WordEntry) -> bool {
    is_due_on(entry, &today_iso())
}

pub fn is_in_review_queue(entry: &WordEntry, auto_add_learning_only: bool) -> bool {
    if entry.status == VocabStatus::Ignored || entry.status == VocabStatus::Known {
        return false;
    }
    !(auto_add_learning_only && entry.status == VocabStatus::New)
}

/// Increment today's counter in `reviews_by_day` (port of
/// `recordReviewDay` + `pruneReviewsByDay`): keep only valid `YYYY-MM-DD`
/// keys (checked by re-rendering the parsed day), counts > 0, and days no
/// older than today - 730 days; then count today.
pub fn record_review_day(profile: &mut Profile) {
    let oldest_days = days_since_epoch() - REVIEW_DAYS_KEPT;
    profile.reviews_by_day.retain(|day, count| {
        if *count <= 0 {
            return false;
        }
        match iso_to_days(day) {
            Some(days) => days >= oldest_days && days_to_iso(days) == *day,
            None => false,
        }
    });
    let today = today_iso();
    *profile.reviews_by_day.entry(today).or_insert(0) += 1;
}

pub fn schedule_first_learning_review(entry: &mut WordEntry) {
    entry.next_date = add_days_iso(1);
}

/// Canonical status transition matching classic `setEntryStatus`
/// (`src/web/js/vocabulary/entry-state.ts`).
pub fn set_entry_status(entry: &mut WordEntry, status: VocabStatus) -> VocabStatus {
    let previous = entry.status;
    let now = now_iso();
    entry.status = status;
    if previous != status {
        entry.status_updated_at = now.clone();
    }
    if status == VocabStatus::Learning && previous != VocabStatus::Learning {
        entry.learning_started_at = now.clone();
        schedule_first_learning_review(entry);
    }
    if status == VocabStatus::Known && previous != VocabStatus::Known {
        entry.known_at = now.clone();
    }
    entry.updated_at = now;
    previous
}

/// Apply an SRS review grade AND apply classic status graduation/promotion
/// (`review-card.ts`: graduate `quality >= 4 && interval >= 21` to Known;
/// promote `quality < 3` or `New` to Learning) without clobbering the
/// newly computed `next_date`.
pub fn apply_review_with_status(entry: &mut WordEntry, quality: i32, algorithm: &str) {
    apply_review(entry, quality, algorithm);
    let computed_next_date = entry.next_date.clone();
    if quality >= 4 && entry.interval >= 21 {
        set_entry_status(entry, VocabStatus::Known);
    } else if quality < 3 || entry.status == VocabStatus::New {
        set_entry_status(entry, VocabStatus::Learning);
    }
    entry.next_date = computed_next_date;
}

/// Classic `isInTextReviewDue`: true only for Learning entries that are due
/// today AND started learning strictly before today.
pub fn is_in_text_review_due(entry: &WordEntry) -> bool {
    if entry.status != VocabStatus::Learning || !is_due(entry) {
        return false;
    }
    let today = today_iso();
    let started = entry
        .learning_started_at
        .split('T')
        .next()
        .unwrap_or("")
        .trim();
    if !started.is_empty() {
        return started < today.as_str();
    }
    if entry.repetition > 0 {
        return true;
    }
    let added = entry.added_at.split('T').next().unwrap_or("").trim();
    !added.is_empty() && added < today.as_str()
}

pub fn ensure_srs_fields(entry: &mut WordEntry) {
    // `interval`/`repetition` are typed `i64` natively (always finite, and
    // their serde/default value is already the TS default 0), so only the
    // floating-point fields can be non-finite and need the TS reset.
    if !entry.efactor.is_finite() {
        entry.efactor = SM2_DEFAULT_EFACTOR;
    }
    if !entry.stability.is_finite() {
        entry.stability = 0.0;
    }
    if !entry.difficulty.is_finite() {
        entry.difficulty = FSRS_DEFAULT_DIFFICULTY;
    }
    if entry.srs_algorithm != "fsrs" {
        entry.srs_algorithm = "sm2".to_string();
    }
    if entry.next_date.is_empty() {
        entry.next_date = today_iso();
    }
}
