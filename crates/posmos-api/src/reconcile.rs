//! Pure settlement matching. Amount must always be exact. Terminal must match.
//! Exact terminal+rrn is tried first. Tolerant matching then weighs rrn, auth
//! code and time. Same terminal and amount alone is never enough.

use chrono::{NaiveDateTime, Timelike};

use crate::models::{ScanRecord, SettlementDirection, SettlementRecord};

#[derive(Debug, Clone, Copy)]
pub struct MatchConfig {
    pub rrn_max_edits: u32,
    pub auth_max_edits: u32,
    pub time_window_secs: i64,
    pub min_score: u32,
    pub nearby_days: i64,
}

impl Default for MatchConfig {
    fn default() -> Self {
        Self {
            // Two ordinary OCR errors after look-alike folding.
            rrn_max_edits: 2,
            // Auth codes are short, so only one extra error is allowed.
            auth_max_edits: 1,
            // Receipt clocks and settlement clocks can differ by a few minutes.
            time_window_secs: 15 * 60,
            // Needs a close rrn, or auth plus time. Terminal+amount scores 0.
            min_score: 4,
            // A misread date may land on a neighbouring calendar day.
            nearby_days: 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairFit {
    Exact,
    Tolerant { score: u32 },
    AmountMismatch,
    None,
}

pub fn lookalike_canon(input: &str) -> String {
    input
        .chars()
        .map(|c| match c {
            '0' | 'O' | 'o' | 'Q' | 'D' => '0',
            '1' | 'I' | 'l' | '|' => '1',
            '5' | 'S' | 's' => '5',
            '8' | 'B' => '8',
            '2' | 'Z' | 'z' => '2',
            '6' | 'G' => '6',
            other => other.to_ascii_uppercase(),
        })
        .collect()
}

pub fn edit_distance(a: &str, b: &str) -> u32 {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<u32> = (0..=b.len() as u32).collect();
    let mut cur = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i as u32 + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

fn parse_time(raw: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S")
        .ok()
        .or_else(|| {
            chrono::DateTime::parse_from_rfc3339(raw)
                .ok()
                .map(|dt| dt.naive_local())
        })
        .or_else(|| {
            raw.get(..19)
                .and_then(|s| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S").ok())
        })
}

fn time_score(scan_time: &str, row_time: &str, window: i64) -> u32 {
    let (Some(a), Some(b)) = (parse_time(scan_time), parse_time(row_time)) else {
        return 0;
    };
    let delta = (a - b).num_seconds().abs();
    if delta <= window {
        2
    } else if delta <= window * 2 {
        1
    } else {
        0
    }
}

pub fn days_apart(scan_day: &str, row_day: &str) -> Option<i64> {
    let a = chrono::NaiveDate::parse_from_str(scan_day, "%Y-%m-%d").ok()?;
    let b = chrono::NaiveDate::parse_from_str(row_day, "%Y-%m-%d").ok()?;
    Some((a - b).num_days().abs())
}

pub fn receipt_day(date_time: &str) -> String {
    date_time.get(..10).unwrap_or(date_time).to_string()
}

pub fn fit_pair(scan: &ScanRecord, row: &SettlementRecord, cfg: &MatchConfig) -> PairFit {
    if scan.terminal_id != row.row.terminal_id {
        return PairFit::None;
    }
    if SettlementDirection::parse(&row.row.direction) != Some(SettlementDirection::Credit) {
        return PairFit::None;
    }
    if scan.rrn == row.row.rrn {
        if scan.amount_cents == row.row.amount_cents {
            return PairFit::Exact;
        }
        return PairFit::AmountMismatch;
    }
    if scan.amount_cents != row.row.amount_cents {
        return PairFit::None;
    }
    let rrn_edits = edit_distance(&lookalike_canon(&scan.rrn), &lookalike_canon(&row.row.rrn));
    let rrn_score = if rrn_edits == 0 {
        3
    } else if rrn_edits <= cfg.rrn_max_edits {
        2
    } else {
        0
    };
    let auth_score = match row.row.auth_code.as_deref() {
        Some(auth) if !auth.is_empty() => {
            let edits = edit_distance(&lookalike_canon(&scan.auth_code), &lookalike_canon(auth));
            if edits == 0 {
                2
            } else if edits <= cfg.auth_max_edits {
                1
            } else {
                0
            }
        }
        _ => 0,
    };
    let t_score = time_score(
        &scan.date_time,
        &row.row.transaction_time,
        cfg.time_window_secs,
    );
    let score = rrn_score + auth_score + t_score;
    // A close rrn is required. Auth and time can support that fit, but they
    // cannot replace the rrn.
    let clear = rrn_score >= 2 && score >= cfg.min_score;
    if clear {
        PairFit::Tolerant { score }
    } else {
        PairFit::None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanFit {
    Confirm {
        source_row_id: String,
        tolerant: bool,
    },
    AmountMismatch {
        source_row_id: String,
        settled_amount_cents: i64,
    },
    Duplicate {
        source_row_id: String,
    },
    Review,
    None,
}

/// Choose at most one unused row for a scan. Exact fits beat tolerant fits.
pub fn choose_row(
    scan: &ScanRecord,
    rows: &[SettlementRecord],
    cfg: &MatchConfig,
    allow_nearby_days: bool,
) -> ScanFit {
    let scan_day = receipt_day(&scan.date_time);
    let mut exact = Vec::new();
    let mut mismatch = Vec::new();
    let mut tolerant = Vec::new();
    for row in rows {
        if let Some(owner) = &row.matched_internal_id {
            if owner != &scan.internal_id {
                if matches!(
                    fit_pair(scan, row, cfg),
                    PairFit::Exact | PairFit::Tolerant { .. }
                ) {
                    return ScanFit::Duplicate {
                        source_row_id: row.row.source_row_id.clone(),
                    };
                }
                continue;
            }
        }
        let row_day = if row.row.settlement_date.is_empty() {
            receipt_day(&row.row.transaction_time)
        } else {
            row.row.settlement_date.clone()
        };
        let day_delta = days_apart(&scan_day, &row_day).unwrap_or(99);
        if day_delta > 0 && !allow_nearby_days {
            continue;
        }
        if day_delta > cfg.nearby_days {
            continue;
        }
        match fit_pair(scan, row, cfg) {
            PairFit::Exact => exact.push(row),
            PairFit::AmountMismatch => mismatch.push(row),
            PairFit::Tolerant { score } => tolerant.push((score, row)),
            PairFit::None => {}
        }
    }
    if exact.len() == 1 {
        return ScanFit::Confirm {
            source_row_id: exact[0].row.source_row_id.clone(),
            tolerant: false,
        };
    }
    if exact.len() > 1 {
        return ScanFit::Review;
    }
    if mismatch.len() == 1 && tolerant.is_empty() {
        return ScanFit::AmountMismatch {
            source_row_id: mismatch[0].row.source_row_id.clone(),
            settled_amount_cents: mismatch[0].row.amount_cents,
        };
    }
    if mismatch.len() > 1 {
        return ScanFit::Review;
    }
    tolerant.sort_by_key(|item| std::cmp::Reverse(item.0));
    if tolerant.len() == 1 {
        return ScanFit::Confirm {
            source_row_id: tolerant[0].1.row.source_row_id.clone(),
            tolerant: true,
        };
    }
    if tolerant.len() > 1 {
        if tolerant[0].0 > tolerant[1].0 {
            return ScanFit::Confirm {
                source_row_id: tolerant[0].1.row.source_row_id.clone(),
                tolerant: true,
            };
        }
        return ScanFit::Review;
    }
    ScanFit::None
}

/// Certain near-duplicate at scan time: exactly one existing payment clearly
/// fits, and the fit is exact or a high tolerant score. Never merges two
/// genuine payments when more than one candidate fits.
pub fn certain_existing_payment<'a>(
    incoming: &ScanRecord,
    existing: &'a [ScanRecord],
    cfg: &MatchConfig,
) -> Option<&'a ScanRecord> {
    let mut hits = Vec::new();
    for scan in existing {
        if scan.internal_id == incoming.internal_id {
            continue;
        }
        if scan.terminal_id != incoming.terminal_id || scan.amount_cents != incoming.amount_cents {
            continue;
        }
        if scan.check_status == crate::models::CheckStatus::Rejected {
            continue;
        }
        let fake_row = SettlementRecord {
            row: crate::models::SettlementRow {
                source_row_id: scan.internal_id.clone(),
                terminal_id: scan.terminal_id.clone(),
                rrn: scan.rrn.clone(),
                amount_cents: scan.amount_cents,
                direction: "credit".into(),
                transaction_time: scan.date_time.clone(),
                settlement_date: receipt_day(&scan.date_time),
                auth_code: Some(scan.auth_code.clone()),
            },
            matched_internal_id: None,
            mismatch_reason: None,
        };
        match fit_pair(incoming, &fake_row, cfg) {
            PairFit::Exact => hits.push(scan),
            PairFit::Tolerant { score } if score > cfg.min_score => hits.push(scan),
            _ => {}
        }
    }
    if hits.len() == 1 {
        Some(hits[0])
    } else {
        None
    }
}

pub fn hour_of(date_time: &str) -> u32 {
    parse_time(date_time).map(|t| t.hour()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{CheckStatus, ScanOutcome};

    fn scan(rrn: &str, auth: &str, amount: i64, when: &str) -> ScanRecord {
        ScanRecord {
            dedup_key: format!("d-{rrn}-{amount}"),
            internal_id: "pay-1".into(),
            terminal_id: "TERM-DEMO-001".into(),
            amount_cents: amount,
            currency: "ZAR".into(),
            scanned_at: "2026-11-05T12:00:00Z".into(),
            outcome: ScanOutcome::Done,
            date_time: when.into(),
            uti: "u".into(),
            rrn: rrn.into(),
            auth_code: auth.into(),
            response_code: "00".into(),
            masked_pan_last4: None,
            tsn: None,
            profile_id: "emv-thermal-v1".into(),
            video_object_key: None,
            terminal_known: true,
            check_status: CheckStatus::Loaded,
            vendor_id: Some("vendor-demo-a".into()),
            confirmed_at: None,
            callbacks_eligible: true,
            failure_reason: None,
            settled_amount_cents: None,
            event_seq: 1,
            review: false,
            receipt_day: receipt_day(when),
            matched_row_id: None,
            tolerant_match: false,
            scanned_rrn: rrn.into(),
            scanned_auth_code: auth.into(),
            settlement_rrn: None,
        }
    }

    fn row(id: &str, rrn: &str, auth: Option<&str>, amount: i64, when: &str) -> SettlementRecord {
        SettlementRecord {
            row: crate::models::SettlementRow {
                source_row_id: id.into(),
                terminal_id: "TERM-DEMO-001".into(),
                rrn: rrn.into(),
                amount_cents: amount,
                direction: "credit".into(),
                transaction_time: when.into(),
                settlement_date: receipt_day(when),
                auth_code: auth.map(|s| s.to_string()),
            },
            matched_internal_id: None,
            mismatch_reason: None,
        }
    }

    #[test]
    fn lookalike_pairs_fold_together() {
        for (a, b) in [
            ("0", "O"),
            ("0", "o"),
            ("0", "Q"),
            ("0", "D"),
            ("1", "I"),
            ("1", "l"),
            ("5", "S"),
            ("5", "s"),
            ("8", "B"),
            ("2", "Z"),
            ("2", "z"),
            ("6", "G"),
        ] {
            assert_eq!(lookalike_canon(a), lookalike_canon(b), "{a} vs {b}");
        }
    }

    #[test]
    fn several_misreads_in_one_scan_still_fit() {
        let cfg = MatchConfig::default();
        let s = scan("12O45B", "A1B2C3", 18750, "2026-11-05T14:07:36");
        let r = row("r1", "120458", Some("A1B2C3"), 18750, "2026-11-05T14:08:00");
        assert!(matches!(fit_pair(&s, &r, &cfg), PairFit::Tolerant { .. }));
    }

    #[test]
    fn terminal_and_amount_alone_are_not_enough() {
        let cfg = MatchConfig::default();
        let s = scan("111111111111", "AAAAAA", 18750, "2026-11-05T14:07:36");
        let r = row(
            "r1",
            "999999999999",
            Some("ZZZZZZ"),
            18750,
            "2026-11-05T18:00:00",
        );
        assert_eq!(fit_pair(&s, &r, &cfg), PairFit::None);
    }

    #[test]
    fn exact_beats_tolerant_and_amount_mismatch_is_detected() {
        let cfg = MatchConfig::default();
        let s = scan("123456789012", "A1B2C3", 18750, "2026-11-05T14:07:36");
        let exact = row(
            "exact",
            "123456789012",
            Some("A1B2C3"),
            18750,
            "2026-11-05T14:07:36",
        );
        let tolerant = row(
            "tol",
            "12345678901Z",
            Some("A1B2C3"),
            18750,
            "2026-11-05T14:07:36",
        );
        match choose_row(&s, &[tolerant, exact], &cfg, false) {
            ScanFit::Confirm {
                source_row_id,
                tolerant,
            } => {
                assert_eq!(source_row_id, "exact");
                assert!(!tolerant);
            }
            other => panic!("{other:?}"),
        }
        let bad = row(
            "bad",
            "123456789012",
            Some("A1B2C3"),
            100,
            "2026-11-05T14:07:36",
        );
        assert!(matches!(
            choose_row(&s, &[bad], &cfg, false),
            ScanFit::AmountMismatch { .. }
        ));
    }

    #[test]
    fn two_equal_tolerant_rows_go_to_review() {
        let cfg = MatchConfig::default();
        let left = row(
            "a",
            "123456789013",
            Some("A1B2C3"),
            18750,
            "2026-11-05T14:07:40",
        );
        let right = row(
            "b",
            "123456789014",
            Some("A1B2C3"),
            18750,
            "2026-11-05T14:07:40",
        );
        let scan = scan("12345678901X", "A1B2C3", 18750, "2026-11-05T14:07:36");
        assert_eq!(
            choose_row(&scan, &[left, right], &cfg, false),
            ScanFit::Review
        );
    }
}
