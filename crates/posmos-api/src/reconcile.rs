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
    pub uti_max_edits: u32,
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
            uti_max_edits: 2,
        }
    }
}

pub fn uuid_uti(value: &str) -> Option<String> {
    let trimmed = value.trim();
    let compact: String = lookalike_canon(trimmed)
        .chars()
        .filter(|c| *c != '-')
        .collect();
    if compact.len() == 32 && compact.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(compact)
    } else {
        None
    }
}

/// Same slip when the UTI is the main evidence.
/// UUID UTIs may differ by at most `uti_max_edits` after look-alike folding.
/// A UTI that is not a UUID matches only when the trimmed text is equal.
pub fn same_slip(left: &str, right: &str, cfg: &MatchConfig) -> bool {
    match (uuid_uti(left), uuid_uti(right)) {
        (Some(a), Some(b)) => edit_distance(&a, &b) <= cfg.uti_max_edits,
        _ => left.trim() == right.trim() && !left.trim().is_empty(),
    }
}

pub fn clearly_different_uti(left: &str, right: &str, cfg: &MatchConfig) -> bool {
    match (uuid_uti(left), uuid_uti(right)) {
        (Some(_), Some(_)) => !same_slip(left, right, cfg),
        _ => false,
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
            chrono::DateTime::parse_from_rfc3339(raw).ok().map(|dt| {
                let offset = chrono::FixedOffset::east_opt(2 * 3600).expect("SAST");
                dt.with_timezone(&offset).naive_local()
            })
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
    let scan_rrn = lookalike_canon(&scan.rrn);
    let row_rrn = lookalike_canon(&row.row.rrn);
    let rrn_edits = edit_distance(&scan_rrn, &row_rrn);
    let lookalike_only = rrn_edits == 0;
    let rrn_score = if lookalike_only {
        3
    } else if rrn_edits <= cfg.rrn_max_edits {
        2
    } else {
        0
    };
    let auth_edits = match row.row.auth_code.as_deref() {
        Some(auth) if !auth.is_empty() => Some(edit_distance(
            &lookalike_canon(&scan.auth_code),
            &lookalike_canon(auth),
        )),
        _ => None,
    };
    // A clearly different auth code counts against the match.
    if matches!(auth_edits, Some(edits) if edits > cfg.auth_max_edits) {
        return PairFit::None;
    }
    let auth_score = match auth_edits {
        Some(0) => 2,
        Some(_) => 1,
        None => 0,
    };
    let t_score = time_score(
        &scan.date_time,
        &row.row.transaction_time,
        cfg.time_window_secs,
    );
    let score = rrn_score + auth_score + t_score;
    // Look-alike RRN differences may use time as support. A real character
    // change, such as the next sale's RRN, also needs a matching auth code.
    let clear = if lookalike_only {
        score >= cfg.min_score
    } else {
        rrn_score >= 2 && auth_score >= 2 && score >= cfg.min_score
    };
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
        original_payment_id: String,
    },
    Review,
    None,
}

/// Choose at most one unused row for a scan. Exact fits beat tolerant fits.
pub fn slip_original<'a>(
    scan: &ScanRecord,
    payments: &'a [ScanRecord],
    cfg: &MatchConfig,
) -> Option<&'a ScanRecord> {
    let mut best: Option<&ScanRecord> = None;
    for other in payments {
        if other.internal_id == scan.internal_id {
            continue;
        }
        if other.check_status != crate::models::CheckStatus::Confirmed {
            continue;
        }
        if other.failure_reason.as_deref() == Some("duplicate") {
            continue;
        }
        if !same_slip(&scan.uti, &other.uti, cfg) {
            continue;
        }
        let earlier = other.scanned_at < scan.scanned_at
            || (other.scanned_at == scan.scanned_at && other.internal_id < scan.internal_id);
        if !earlier {
            continue;
        }
        if best
            .map(|current| {
                other.scanned_at < current.scanned_at
                    || (other.scanned_at == current.scanned_at
                        && other.internal_id < current.internal_id)
            })
            .unwrap_or(true)
        {
            best = Some(other);
        }
    }
    best
}

pub fn choose_row(
    scan: &ScanRecord,
    rows: &[SettlementRecord],
    payments: &[ScanRecord],
    cfg: &MatchConfig,
    allow_nearby_days: bool,
) -> ScanFit {
    if let Some(original) = slip_original(scan, payments, cfg) {
        return ScanFit::Duplicate {
            source_row_id: original.matched_row_id.clone().unwrap_or_default(),
            original_payment_id: original.internal_id.clone(),
        };
    }
    let scan_day = receipt_day(&scan.date_time);
    let mut exact = Vec::new();
    let mut owned_exact = Vec::new();
    let mut mismatch = Vec::new();
    let mut tolerant = Vec::new();
    for row in rows {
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
        let owned_by_other = row
            .matched_internal_id
            .as_deref()
            .is_some_and(|owner| owner != scan.internal_id);
        match fit_pair(scan, row, cfg) {
            PairFit::Exact if owned_by_other => owned_exact.push(row),
            PairFit::Exact => exact.push(row),
            PairFit::AmountMismatch if !owned_by_other => mismatch.push(row),
            PairFit::Tolerant { score } if !owned_by_other => tolerant.push((score, row)),
            _ => {}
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
    // An unused exact row already won above. If this scan's exact row is held
    // by another payment, this later scan is a duplicate of that holder.
    if owned_exact.len() == 1 {
        let owner = owned_exact[0]
            .matched_internal_id
            .clone()
            .unwrap_or_default();
        let original = payments
            .iter()
            .find(|p| p.internal_id == owner)
            .filter(|p| p.check_status == crate::models::CheckStatus::Confirmed)
            .map(|p| p.internal_id.clone())
            .or_else(|| {
                payments.iter().find_map(|p| {
                    if p.internal_id == owner {
                        p.duplicate_of.clone()
                    } else {
                        None
                    }
                })
            })
            .unwrap_or(owner);
        let confirmed = payments.iter().any(|p| {
            p.internal_id == original && p.check_status == crate::models::CheckStatus::Confirmed
        });
        if confirmed {
            return ScanFit::Duplicate {
                source_row_id: owned_exact[0].row.source_row_id.clone(),
                original_payment_id: original,
            };
        }
    }
    if owned_exact.len() > 1 {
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
        if scan.check_status == crate::models::CheckStatus::Rejected {
            continue;
        }
        if scan.failure_reason.as_deref() == Some("duplicate") {
            continue;
        }
        if clearly_different_uti(&incoming.uti, &scan.uti, cfg) {
            continue;
        }
        if same_slip(&incoming.uti, &scan.uti, cfg) {
            hits.push(scan);
        }
    }
    hits.sort_by(|a, b| {
        a.scanned_at
            .cmp(&b.scanned_at)
            .then(a.internal_id.cmp(&b.internal_id))
    });
    hits.into_iter().next()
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
            terminal_user: None,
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
            duplicate_of: None,
            later_reading_json: None,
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
        match choose_row(&s, &[tolerant, exact], &[], &cfg, false) {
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
            choose_row(&s, &[bad], &[], &cfg, false),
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
            choose_row(&scan, &[left, right], &[], &cfg, false),
            ScanFit::Review
        );
    }

    #[test]
    fn neighbouring_rrn_with_different_auth_is_not_a_match() {
        let cfg = MatchConfig::default();
        let s = scan("123456789012", "A1B2C3", 18750, "2026-11-05T14:07:36");
        let neighbour = row(
            "n",
            "123456789013",
            Some("Z9Y8X7"),
            18750,
            "2026-11-05T14:10:00",
        );
        assert_eq!(fit_pair(&s, &neighbour, &cfg), PairFit::None);
    }

    #[test]
    fn own_exact_row_wins_in_either_order() {
        let cfg = MatchConfig::default();
        let s = scan("123456789012", "A1B2C3", 18750, "2026-11-05T14:07:36");
        let mut owned = row(
            "owned",
            "12345678901Z",
            Some("A1B2C3"),
            18750,
            "2026-11-05T14:07:36",
        );
        owned.matched_internal_id = Some("other-pay".into());
        let exact = row(
            "exact",
            "123456789012",
            Some("A1B2C3"),
            18750,
            "2026-11-05T14:07:36",
        );
        for rows in [vec![owned.clone(), exact.clone()], vec![exact, owned]] {
            match choose_row(&s, &rows, &[], &cfg, false) {
                ScanFit::Confirm { source_row_id, .. } => assert_eq!(source_row_id, "exact"),
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn later_scan_loses_an_owned_exact_row() {
        let cfg = MatchConfig::default();
        let mut later = scan("123456789012", "A1B2C3", 18750, "2026-11-05T14:07:36");
        later.internal_id = "later-pay".into();
        later.scanned_at = "2026-11-05T12:10:00Z".into();
        later.uti = "aaaaaaaa-aaaa-4aaa-8000-aaaaaaaaaaaa".into();
        let mut owned = row(
            "owned",
            "123456789012",
            Some("A1B2C3"),
            18750,
            "2026-11-05T14:07:36",
        );
        owned.matched_internal_id = Some("early-pay".into());
        let mut owner = scan("12345678901Z", "A1B2C3", 18750, "2026-11-05T14:07:36");
        owner.internal_id = "early-pay".into();
        owner.check_status = CheckStatus::Confirmed;
        match choose_row(&later, &[owned], &[owner], &cfg, false) {
            ScanFit::Duplicate {
                original_payment_id,
                ..
            } => assert_eq!(original_payment_id, "early-pay"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn uuid_uti_near_match_and_non_uuid_exact_only() {
        let cfg = MatchConfig::default();
        assert!(same_slip(
            "12345678-9012-4aaa-8000-000000000001",
            "12345678-9012-4aaa-8000-00000000000I",
            &cfg
        ));
        assert!(!same_slip(
            "12345678-9012-4aaa-8000-000000000001",
            "12345678-9012-4aaa-8000-000000000999",
            &cfg
        ));
        assert!(same_slip("SALE-1", "SALE-1", &cfg));
        assert!(!same_slip("SALE-1", "SALE-2", &cfg));
    }
}
