use std::sync::Arc;

use posmos_api::memory::MemoryBackend;
use posmos_api::models::{CheckStatus, ScanOutcome, ScanRecord, SettlementRow};
use posmos_api::settlement::ingest_rows;

fn loaded_scan(eligible: bool) -> ScanRecord {
    ScanRecord {
        dedup_key: "dedup-demo-1".into(),
        internal_id: "2f67e198-6734-4764-886a-0ef81c3f7bdc".into(),
        terminal_id: "TERM-DEMO-001".into(),
        amount_cents: 18750,
        currency: "ZAR".into(),
        scanned_at: "2026-11-05T12:09:02Z".into(),
        outcome: ScanOutcome::Done,
        date_time: "2026-11-05T14:07:36".into(),
        uti: "12345678-9012-4aaa-8000-000000000001".into(),
        rrn: "123456789012".into(),
        auth_code: "A1B2C3".into(),
        response_code: "00".into(),
        masked_pan_last4: None,
        tsn: None,
        profile_id: "emv-thermal-v1".into(),
        video_object_key: None,
        terminal_known: true,
        check_status: CheckStatus::Loaded,
        vendor_id: Some("vendor-demo-a".into()),
        confirmed_at: None,
        callbacks_eligible: eligible,
        failure_reason: None,
        settled_amount_cents: None,
        event_seq: 1,
        review: false,
        receipt_day: "2026-11-05".into(),
        matched_row_id: None,
        tolerant_match: false,
        scanned_rrn: "123456789012".into(),
        scanned_auth_code: "A1B2C3".into(),
        settlement_rrn: None,
        duplicate_of: None,
        later_reading_json: None,
    }
}

fn credit_row() -> SettlementRow {
    SettlementRow {
        source_row_id: "row-demo-1".into(),
        terminal_id: "TERM-DEMO-001".into(),
        rrn: "123456789012".into(),
        amount_cents: 18750,
        direction: "credit".into(),
        transaction_time: "2026-11-05T14:07:36+02:00".into(),
        settlement_date: "2026-11-05".into(),
        auth_code: Some("A1B2C3".into()),
    }
}

async fn ingest(backend: &MemoryBackend, rows: Vec<SettlementRow>) {
    ingest_rows(backend, backend, backend, backend, backend, backend, rows)
        .await
        .unwrap();
}

#[tokio::test]
async fn settlement_after_scan_confirms() {
    let backend = MemoryBackend::demo();
    backend.insert_legacy_scan(loaded_scan(true));
    ingest(&backend, vec![credit_row()]).await;
    let scan = backend.stored_scan("dedup-demo-1").unwrap();
    assert_eq!(scan.check_status, CheckStatus::Confirmed);
    assert!(scan.confirmed_at.is_some());
    assert!(backend
        .callbacks()
        .iter()
        .any(|c| c.status.starts_with("confirmed")));
}

#[tokio::test]
async fn scan_after_settlement_confirms() {
    let backend = MemoryBackend::demo();
    ingest(&backend, vec![credit_row()]).await;
    backend.insert_legacy_scan(loaded_scan(true));
    posmos_api::settlement::reconcile_scan(
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend.stored_scan("dedup-demo-1").unwrap(),
    )
    .await
    .unwrap();
    let scan = backend.stored_scan("dedup-demo-1").unwrap();
    assert_eq!(scan.check_status, CheckStatus::Confirmed);
}

#[tokio::test]
async fn amount_mismatch_and_debit_do_not_confirm() {
    let backend = MemoryBackend::demo();
    backend.insert_legacy_scan(loaded_scan(true));
    let mut bad = credit_row();
    bad.amount_cents = 100;
    ingest(&backend, vec![bad]).await;
    assert_eq!(
        backend.stored_scan("dedup-demo-1").unwrap().check_status,
        CheckStatus::Loaded
    );
    posmos_api::settlement::complete_day(
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        "2026-11-05",
        1,
        100,
    )
    .await
    .unwrap();
    let failed = backend.stored_scan("dedup-demo-1").unwrap();
    assert_eq!(failed.check_status, CheckStatus::Failed);
    assert_eq!(failed.failure_reason.as_deref(), Some("amount_mismatch"));
    assert_eq!(failed.settled_amount_cents, Some(100));
    let mut debit = credit_row();
    debit.source_row_id = "row-demo-2".into();
    debit.direction = "debit".into();
    ingest(&backend, vec![debit]).await;
    assert_eq!(
        backend.stored_scan("dedup-demo-1").unwrap().check_status,
        CheckStatus::Failed
    );
}

#[tokio::test]
async fn wrong_case_rrn_does_not_match() {
    let backend = MemoryBackend::demo();
    backend.insert_legacy_scan(loaded_scan(true));
    let mut row = credit_row();
    row.rrn = "123456789099".into();
    row.auth_code = Some("ZZZZZZ".into());
    row.transaction_time = "2026-11-05T18:00:00".into();
    ingest(&backend, vec![row]).await;
    assert_eq!(
        backend.stored_scan("dedup-demo-1").unwrap().check_status,
        CheckStatus::Loaded
    );
}

#[tokio::test]
async fn changed_failure_reason_sends_once() {
    let backend = MemoryBackend::demo();
    backend.insert_legacy_scan(loaded_scan(true));
    let mut bad = credit_row();
    bad.amount_cents = 100;
    ingest(&backend, vec![bad.clone()]).await;
    posmos_api::settlement::complete_day(
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        "2026-11-05",
        1,
        100,
    )
    .await
    .unwrap();
    let after_mismatch = backend.callback_count();
    ingest(&backend, vec![bad]).await;
    assert_eq!(backend.callback_count(), after_mismatch);
    let mut corrected = credit_row();
    corrected.source_row_id = "row-demo-correct".into();
    ingest(&backend, vec![corrected]).await;
    let scan = backend.stored_scan("dedup-demo-1").unwrap();
    assert_eq!(scan.check_status, CheckStatus::Confirmed);
    assert!(scan.event_seq >= 3);
}

#[tokio::test]
async fn repeated_import_has_no_further_effect() {
    let backend = MemoryBackend::demo();
    backend.insert_legacy_scan(loaded_scan(true));
    ingest(&backend, vec![credit_row()]).await;
    let first = backend.callback_count();
    ingest(&backend, vec![credit_row()]).await;
    assert_eq!(backend.callback_count(), first);
}

#[tokio::test]
async fn existing_scan_confirms_without_callbacks() {
    let backend = MemoryBackend::demo();
    backend.insert_legacy_scan(loaded_scan(false));
    ingest(&backend, vec![credit_row()]).await;
    let scan = backend.stored_scan("dedup-demo-1").unwrap();
    assert_eq!(scan.check_status, CheckStatus::Confirmed);
    assert_eq!(backend.callback_count(), 0);
}

#[tokio::test]
async fn debit_after_confirmed_changes_nothing() {
    let backend = MemoryBackend::demo();
    backend.insert_legacy_scan(loaded_scan(true));
    ingest(&backend, vec![credit_row()]).await;
    let before = backend.callback_count();
    let mut debit = credit_row();
    debit.source_row_id = "row-demo-debit".into();
    debit.direction = "debit".into();
    ingest(&backend, vec![debit]).await;
    let scan = backend.stored_scan("dedup-demo-1").unwrap();
    assert_eq!(scan.check_status, CheckStatus::Confirmed);
    assert_eq!(backend.callback_count(), before);
}

#[tokio::test]
async fn simultaneous_scan_and_settlement_end_confirmed() {
    let backend = Arc::new(MemoryBackend::demo());
    let left = backend.clone();
    let right = backend.clone();
    let scan_task = tokio::spawn(async move {
        left.insert_legacy_scan(loaded_scan(true));
        posmos_api::settlement::reconcile_scan(
            left.as_ref(),
            left.as_ref(),
            left.as_ref(),
            left.as_ref(),
            left.as_ref(),
            left.as_ref(),
            &left.stored_scan("dedup-demo-1").unwrap(),
        )
        .await
        .unwrap();
    });
    let settle_task = tokio::spawn(async move {
        ingest(right.as_ref(), vec![credit_row()]).await;
    });
    scan_task.await.unwrap();
    settle_task.await.unwrap();
    // Reconcile once more in case both sides raced before the other write landed.
    if let Some(scan) = backend.stored_scan("dedup-demo-1") {
        posmos_api::settlement::reconcile_scan(
            backend.as_ref(),
            backend.as_ref(),
            backend.as_ref(),
            backend.as_ref(),
            backend.as_ref(),
            backend.as_ref(),
            &scan,
        )
        .await
        .unwrap();
    }
    assert_eq!(
        backend.stored_scan("dedup-demo-1").unwrap().check_status,
        CheckStatus::Confirmed
    );
}

#[tokio::test]
async fn unscanned_row_stays_silent_and_does_not_block_complete() {
    let backend = MemoryBackend::demo();
    ingest(&backend, vec![credit_row()]).await;
    posmos_api::settlement::complete_day(
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        "2026-11-05",
        1,
        18750,
    )
    .await
    .unwrap();
    assert_eq!(backend.scan_count(), 0);
    assert_eq!(backend.callback_count(), 0);
    let rows = posmos_api::store::SettlementStore::list_by_day(&backend, "2026-11-05")
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].matched_internal_id.is_none());
}

#[tokio::test]
async fn later_scan_confirms_against_unused_row() {
    let backend = MemoryBackend::demo();
    ingest(&backend, vec![credit_row()]).await;
    posmos_api::settlement::complete_day(
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        "2026-11-05",
        1,
        18750,
    )
    .await
    .unwrap();
    backend.insert_legacy_scan(loaded_scan(true));
    posmos_api::settlement::reconcile_scan(
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend.stored_scan("dedup-demo-1").unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        backend.stored_scan("dedup-demo-1").unwrap().check_status,
        CheckStatus::Confirmed
    );
}

#[tokio::test]
async fn incomplete_day_does_not_fail_payments() {
    let backend = MemoryBackend::demo();
    backend.insert_legacy_scan(loaded_scan(true));
    let mut other = loaded_scan(true);
    other.dedup_key = "dedup-demo-2".into();
    other.internal_id = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
    other.uti = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
    other.rrn = "999999999999".into();
    backend.insert_legacy_scan(other);
    posmos_api::settlement::reconcile_scan(
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend.stored_scan("dedup-demo-2").unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        backend.stored_scan("dedup-demo-2").unwrap().check_status,
        CheckStatus::Loaded
    );
}

#[tokio::test]
async fn three_payments_for_one_slip_point_at_the_original() {
    let backend = MemoryBackend::demo();
    let mut first = loaded_scan(true);
    first.scanned_at = "2026-11-05T12:00:00Z".into();
    backend.insert_legacy_scan(first);
    let mut second = loaded_scan(true);
    second.dedup_key = "dedup-demo-b".into();
    second.internal_id = "bbbbbbbb-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
    second.scanned_at = "2026-11-05T12:01:00Z".into();
    backend.insert_legacy_scan(second);
    let mut third = loaded_scan(true);
    third.dedup_key = "dedup-demo-c".into();
    third.internal_id = "cccccccc-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
    third.scanned_at = "2026-11-05T12:02:00Z".into();
    backend.insert_legacy_scan(third);
    ingest(&backend, vec![credit_row()]).await;
    posmos_api::settlement::complete_day(
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        "2026-11-05",
        1,
        18750,
    )
    .await
    .unwrap();
    let original = backend.stored_scan("dedup-demo-1").unwrap();
    assert_eq!(original.check_status, CheckStatus::Confirmed);
    for key in ["dedup-demo-b", "dedup-demo-c"] {
        let dup = backend.stored_scan(key).unwrap();
        assert_eq!(dup.check_status, CheckStatus::Failed);
        assert_eq!(dup.failure_reason.as_deref(), Some("duplicate"));
        assert_eq!(
            dup.duplicate_of.as_deref(),
            Some(original.internal_id.as_str())
        );
    }
}

#[tokio::test]
async fn misread_date_can_match_a_nearby_day() {
    let backend = MemoryBackend::demo();
    let mut scan = loaded_scan(true);
    scan.date_time = "2026-11-06T14:07:36".into();
    scan.receipt_day = "2026-11-06".into();
    backend.insert_legacy_scan(scan);
    ingest(&backend, vec![credit_row()]).await;
    posmos_api::settlement::reconcile_scan(
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend.stored_scan("dedup-demo-1").unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        backend.stored_scan("dedup-demo-1").unwrap().check_status,
        CheckStatus::Confirmed
    );
}

#[tokio::test]
async fn scan_after_complete_day_is_decided_immediately() {
    let backend = MemoryBackend::demo();
    ingest(&backend, vec![credit_row()]).await;
    posmos_api::settlement::complete_day(
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        "2026-11-05",
        1,
        18750,
    )
    .await
    .unwrap();
    let mut late = loaded_scan(true);
    late.dedup_key = "dedup-late".into();
    late.internal_id = "dddddddd-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
    late.uti = "12345678-9012-4aaa-8000-000000000099".into();
    late.rrn = "999999999999".into();
    backend.insert_legacy_scan(late);
    posmos_api::settlement::reconcile_scan(
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend.stored_scan("dedup-late").unwrap(),
    )
    .await
    .unwrap();
    let failed = backend.stored_scan("dedup-late").unwrap();
    assert_eq!(failed.check_status, CheckStatus::Failed);
    assert_eq!(failed.failure_reason.as_deref(), Some("not_in_settlement"));
}

#[tokio::test]
async fn two_equal_sales_keep_their_own_rows() {
    let backend = MemoryBackend::demo();
    backend.insert_legacy_scan(loaded_scan(true));
    let mut second = loaded_scan(true);
    second.dedup_key = "dedup-demo-2".into();
    second.internal_id = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
    second.uti = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
    second.rrn = "123456789013".into();
    second.auth_code = "Z9Y8X7".into();
    second.date_time = "2026-11-05T14:10:00".into();
    backend.insert_legacy_scan(second);
    let mut row_b = credit_row();
    row_b.source_row_id = "row-demo-2".into();
    row_b.rrn = "123456789013".into();
    row_b.auth_code = Some("Z9Y8X7".into());
    row_b.transaction_time = "2026-11-05T14:10:00+02:00".into();
    ingest(&backend, vec![row_b, credit_row()]).await;
    posmos_api::settlement::complete_day(
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        "2026-11-05",
        2,
        37500,
    )
    .await
    .unwrap();
    assert_eq!(
        backend.stored_scan("dedup-demo-1").unwrap().check_status,
        CheckStatus::Confirmed
    );
    assert_eq!(
        backend.stored_scan("dedup-demo-2").unwrap().check_status,
        CheckStatus::Confirmed
    );
}

#[tokio::test]
async fn later_exact_scan_of_owned_row_is_duplicate() {
    let backend = MemoryBackend::demo();
    let mut first = loaded_scan(true);
    first.scanned_at = "2026-11-05T12:00:00Z".into();
    first.rrn = "12345678901Z".into();
    backend.insert_legacy_scan(first);
    ingest(&backend, vec![credit_row()]).await;
    assert_eq!(
        backend.stored_scan("dedup-demo-1").unwrap().check_status,
        CheckStatus::Confirmed
    );
    let mut later = loaded_scan(true);
    later.dedup_key = "dedup-later".into();
    later.internal_id = "eeeeeeee-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
    later.uti = "ffffffff-ffff-4fff-8fff-ffffffffffff".into();
    later.scanned_at = "2026-11-05T12:05:00Z".into();
    backend.insert_legacy_scan(later);
    posmos_api::settlement::complete_day(
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        "2026-11-05",
        1,
        18750,
    )
    .await
    .unwrap();
    let dup = backend.stored_scan("dedup-later").unwrap();
    assert_eq!(dup.check_status, CheckStatus::Failed);
    assert_eq!(dup.failure_reason.as_deref(), Some("duplicate"));
    assert_eq!(
        dup.duplicate_of.as_deref(),
        Some("2f67e198-6734-4764-886a-0ef81c3f7bdc")
    );
}

#[tokio::test]
async fn concurrent_reconcile_confirms_once() {
    let backend = Arc::new(MemoryBackend::demo());
    backend.insert_legacy_scan(loaded_scan(true));
    ingest(backend.as_ref(), vec![credit_row()]).await;
    let left = backend.clone();
    let right = backend.clone();
    let a = tokio::spawn(async move {
        posmos_api::settlement::complete_day(
            left.as_ref(),
            left.as_ref(),
            left.as_ref(),
            left.as_ref(),
            left.as_ref(),
            left.as_ref(),
            "2026-11-05",
            1,
            18750,
        )
        .await
        .unwrap();
    });
    let b = tokio::spawn(async move {
        posmos_api::settlement::complete_day(
            right.as_ref(),
            right.as_ref(),
            right.as_ref(),
            right.as_ref(),
            right.as_ref(),
            right.as_ref(),
            "2026-11-05",
            1,
            18750,
        )
        .await
        .unwrap();
    });
    a.await.unwrap();
    b.await.unwrap();
    let scan = backend.stored_scan("dedup-demo-1").unwrap();
    assert_eq!(scan.check_status, CheckStatus::Confirmed);
    let confirmed = backend
        .callbacks()
        .iter()
        .filter(|c| c.status.starts_with("confirmed"))
        .count();
    assert_eq!(confirmed, 1);
}

#[tokio::test]
async fn inconsistent_complete_mark_does_not_fail_payments() {
    let backend = MemoryBackend::demo();
    backend.insert_legacy_scan(loaded_scan(true));
    ingest(&backend, vec![credit_row()]).await;
    posmos_api::settlement::complete_day(
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        "2026-11-05",
        9,
        1,
    )
    .await
    .unwrap();
    let mut unmatched = loaded_scan(true);
    unmatched.dedup_key = "dedup-unmatched".into();
    unmatched.internal_id = "99999999-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
    unmatched.uti = "12345678-9012-4aaa-8000-000000000088".into();
    unmatched.rrn = "000000000000".into();
    backend.insert_legacy_scan(unmatched);
    posmos_api::settlement::reconcile_scan(
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend.stored_scan("dedup-unmatched").unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        backend.stored_scan("dedup-unmatched").unwrap().check_status,
        CheckStatus::Loaded
    );
}

#[tokio::test]
async fn overdue_day_is_logged_once_without_failing_payments() {
    let backend = MemoryBackend::demo();
    backend.insert_legacy_scan(loaded_scan(true));
    posmos_api::store::SettlementStore::save_day(
        &backend,
        &posmos_api::models::SettlementDay {
            day: "2026-11-05".into(),
            complete: false,
            expected_count: 0,
            expected_total_cents: 0,
            overdue_logged: false,
        },
    )
    .await
    .unwrap();
    let now = chrono::DateTime::parse_from_rfc3339("2026-11-08T12:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    posmos_api::settlement::log_overdue_days(&backend, &backend, now, 48)
        .await
        .unwrap();
    let day = posmos_api::store::SettlementStore::get_day(&backend, "2026-11-05")
        .await
        .unwrap()
        .unwrap();
    assert!(day.overdue_logged);
    assert_eq!(
        backend.stored_scan("dedup-demo-1").unwrap().check_status,
        CheckStatus::Loaded
    );
    assert_eq!(backend.callback_count(), 0);
}

#[tokio::test]
async fn review_can_be_settled_as_failed() {
    let backend = MemoryBackend::demo();
    let mut scan = loaded_scan(true);
    scan.review = true;
    backend.insert_legacy_scan(scan);
    let listed = posmos_api::store::ScanStore::list_reviews(&backend)
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    posmos_api::settlement::settle_review(
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        &backend,
        "2f67e198-6734-4764-886a-0ef81c3f7bdc",
        false,
    )
    .await
    .unwrap();
    let failed = backend.stored_scan("dedup-demo-1").unwrap();
    assert_eq!(failed.check_status, CheckStatus::Failed);
    assert!(!failed.review);
}
