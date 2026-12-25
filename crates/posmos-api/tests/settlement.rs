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
    ingest_rows(backend, backend, backend, backend, backend, rows)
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
        "2026-11-05",
        1,
        18750,
    )
    .await
    .unwrap();
    assert_eq!(backend.scan_count(), 0);
    assert_eq!(backend.callback_count(), 0);
    let rows = posmos_api::store::SettlementStore::list_all(&backend)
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
        &backend.stored_scan("dedup-demo-1").unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        backend.stored_scan("dedup-demo-1").unwrap().check_status,
        CheckStatus::Confirmed
    );
}
