mod common;

use posmos_api::models::{CheckStatus, ScanOutcome, ScanRecord, SettlementRow};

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
        terminal_user: None,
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

macro_rules! both {
    ($name:ident, $backend:ident, $body:block) => {
        #[tokio::test]
        async fn $name() {
            for $backend in common::both_backends().await {
                $body
            }
        }
    };
}

both!(settlement_after_scan_confirms, backend, {
    backend.insert_scan(loaded_scan(true)).await;
    backend.ingest(vec![credit_row()]).await;
    let scan = backend.stored_scan("dedup-demo-1").await;
    assert_eq!(scan.check_status, CheckStatus::Confirmed);
    assert!(scan.confirmed_at.is_some());
    assert!(backend
        .callbacks()
        .await
        .iter()
        .any(|c| c.status.starts_with("confirmed")));
});

both!(scan_after_settlement_confirms, backend, {
    backend.ingest(vec![credit_row()]).await;
    backend.insert_scan(loaded_scan(true)).await;
    let scan = backend.stored_scan("dedup-demo-1").await;
    backend.reconcile_scan(&scan).await;
    let scan = backend.stored_scan("dedup-demo-1").await;
    assert_eq!(scan.check_status, CheckStatus::Confirmed);
});

both!(amount_mismatch_and_debit_do_not_confirm, backend, {
    backend.insert_scan(loaded_scan(true)).await;
    let mut bad = credit_row();
    bad.amount_cents = 100;
    backend.ingest(vec![bad]).await;
    assert_eq!(
        backend.stored_scan("dedup-demo-1").await.check_status,
        CheckStatus::Loaded
    );
    backend.complete_day("2026-11-05", 1, 100).await;
    let failed = backend.stored_scan("dedup-demo-1").await;
    assert_eq!(failed.check_status, CheckStatus::Failed);
    assert_eq!(failed.failure_reason.as_deref(), Some("amount_mismatch"));
    assert_eq!(failed.settled_amount_cents, Some(100));
    let mut debit = credit_row();
    debit.source_row_id = "row-demo-2".into();
    debit.direction = "debit".into();
    backend.ingest(vec![debit]).await;
    assert_eq!(
        backend.stored_scan("dedup-demo-1").await.check_status,
        CheckStatus::Failed
    );
});

both!(wrong_case_rrn_does_not_match, backend, {
    backend.insert_scan(loaded_scan(true)).await;
    let mut row = credit_row();
    row.rrn = "123456789099".into();
    row.auth_code = Some("ZZZZZZ".into());
    row.transaction_time = "2026-11-05T18:00:00".into();
    backend.ingest(vec![row]).await;
    assert_eq!(
        backend.stored_scan("dedup-demo-1").await.check_status,
        CheckStatus::Loaded
    );
});

both!(changed_failure_reason_sends_once, backend, {
    backend.insert_scan(loaded_scan(true)).await;
    let mut bad = credit_row();
    bad.amount_cents = 100;
    backend.ingest(vec![bad.clone()]).await;
    backend.complete_day("2026-11-05", 1, 100).await;
    let after_mismatch = backend.callback_count().await;
    backend.ingest(vec![bad]).await;
    assert_eq!(backend.callback_count().await, after_mismatch);
    let mut corrected = credit_row();
    corrected.source_row_id = "row-demo-correct".into();
    backend.ingest(vec![corrected]).await;
    let scan = backend.stored_scan("dedup-demo-1").await;
    assert_eq!(scan.check_status, CheckStatus::Confirmed);
    assert!(scan.event_seq >= 3);
    assert!(scan.failure_reason.is_none());
    assert!(scan.settled_amount_cents.is_none());
    assert!(scan.duplicate_of.is_none());
});

both!(repeated_import_has_no_further_effect, backend, {
    backend.insert_scan(loaded_scan(true)).await;
    backend.ingest(vec![credit_row()]).await;
    let first = backend.callback_count().await;
    backend.ingest(vec![credit_row()]).await;
    assert_eq!(backend.callback_count().await, first);
});

both!(existing_scan_confirms_without_callbacks, backend, {
    backend.insert_scan(loaded_scan(false)).await;
    backend.ingest(vec![credit_row()]).await;
    let scan = backend.stored_scan("dedup-demo-1").await;
    assert_eq!(scan.check_status, CheckStatus::Confirmed);
    assert_eq!(backend.callback_count().await, 0);
});

both!(debit_after_confirmed_changes_nothing, backend, {
    backend.insert_scan(loaded_scan(true)).await;
    backend.ingest(vec![credit_row()]).await;
    let before = backend.callback_count().await;
    let mut debit = credit_row();
    debit.source_row_id = "row-demo-debit".into();
    debit.direction = "debit".into();
    backend.ingest(vec![debit]).await;
    let scan = backend.stored_scan("dedup-demo-1").await;
    assert_eq!(scan.check_status, CheckStatus::Confirmed);
    assert_eq!(backend.callback_count().await, before);
});

both!(
    unscanned_row_stays_silent_and_does_not_block_complete,
    backend,
    {
        backend.ingest(vec![credit_row()]).await;
        backend.complete_day("2026-11-05", 1, 18750).await;
        assert_eq!(backend.callback_count().await, 0);
        let rows = backend.list_rows("2026-11-05").await;
        assert_eq!(rows.len(), 1);
        assert!(rows[0].matched_internal_id.is_none());
    }
);

both!(later_scan_confirms_against_unused_row, backend, {
    backend.ingest(vec![credit_row()]).await;
    backend.complete_day("2026-11-05", 1, 18750).await;
    backend.insert_scan(loaded_scan(true)).await;
    let scan = backend.stored_scan("dedup-demo-1").await;
    backend.reconcile_scan(&scan).await;
    assert_eq!(
        backend.stored_scan("dedup-demo-1").await.check_status,
        CheckStatus::Confirmed
    );
});

both!(incomplete_day_does_not_fail_payments, backend, {
    backend.insert_scan(loaded_scan(true)).await;
    let mut other = loaded_scan(true);
    other.dedup_key = "dedup-demo-2".into();
    other.internal_id = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
    other.uti = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
    other.rrn = "999999999999".into();
    backend.insert_scan(other).await;
    let scan = backend.stored_scan("dedup-demo-2").await;
    backend.reconcile_scan(&scan).await;
    assert_eq!(
        backend.stored_scan("dedup-demo-2").await.check_status,
        CheckStatus::Loaded
    );
});

both!(
    three_payments_for_one_slip_point_at_the_original,
    backend,
    {
        let mut first = loaded_scan(true);
        first.scanned_at = "2026-11-05T12:00:00Z".into();
        backend.insert_scan(first).await;
        let mut second = loaded_scan(true);
        second.dedup_key = "dedup-demo-b".into();
        second.internal_id = "bbbbbbbb-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
        second.scanned_at = "2026-11-05T12:01:00Z".into();
        backend.insert_scan(second).await;
        let mut third = loaded_scan(true);
        third.dedup_key = "dedup-demo-c".into();
        third.internal_id = "cccccccc-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
        third.scanned_at = "2026-11-05T12:02:00Z".into();
        backend.insert_scan(third).await;
        backend.ingest(vec![credit_row()]).await;
        backend.complete_day("2026-11-05", 1, 18750).await;
        let original = backend.stored_scan("dedup-demo-1").await;
        assert_eq!(original.check_status, CheckStatus::Confirmed);
        for key in ["dedup-demo-b", "dedup-demo-c"] {
            let dup = backend.stored_scan(key).await;
            assert_eq!(dup.check_status, CheckStatus::Failed);
            assert_eq!(dup.failure_reason.as_deref(), Some("duplicate"));
            assert_eq!(
                dup.duplicate_of.as_deref(),
                Some(original.internal_id.as_str())
            );
        }
    }
);

both!(misread_date_can_match_a_nearby_day, backend, {
    let mut scan = loaded_scan(true);
    scan.date_time = "2026-11-06T14:07:36".into();
    scan.receipt_day = "2026-11-06".into();
    backend.insert_scan(scan).await;
    backend.ingest(vec![credit_row()]).await;
    let scan = backend.stored_scan("dedup-demo-1").await;
    backend.reconcile_scan(&scan).await;
    assert_eq!(
        backend.stored_scan("dedup-demo-1").await.check_status,
        CheckStatus::Confirmed
    );
});

both!(scan_after_complete_day_is_decided_immediately, backend, {
    backend.ingest(vec![credit_row()]).await;
    backend.complete_day("2026-11-05", 1, 18750).await;
    let mut late = loaded_scan(true);
    late.dedup_key = "dedup-late".into();
    late.internal_id = "dddddddd-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
    late.uti = "12345678-9012-4aaa-8000-000000000099".into();
    late.rrn = "999999999999".into();
    backend.insert_scan(late).await;
    let scan = backend.stored_scan("dedup-late").await;
    backend.reconcile_scan(&scan).await;
    let failed = backend.stored_scan("dedup-late").await;
    assert_eq!(failed.check_status, CheckStatus::Failed);
    assert_eq!(failed.failure_reason.as_deref(), Some("not_in_settlement"));
});

both!(two_equal_sales_keep_their_own_rows, backend, {
    backend.insert_scan(loaded_scan(true)).await;
    let mut second = loaded_scan(true);
    second.dedup_key = "dedup-demo-2".into();
    second.internal_id = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
    second.uti = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
    second.rrn = "123456789013".into();
    second.auth_code = "Z9Y8X7".into();
    second.date_time = "2026-11-05T14:10:00".into();
    backend.insert_scan(second).await;
    let mut row_b = credit_row();
    row_b.source_row_id = "row-demo-2".into();
    row_b.rrn = "123456789013".into();
    row_b.auth_code = Some("Z9Y8X7".into());
    row_b.transaction_time = "2026-11-05T14:10:00+02:00".into();
    backend.ingest(vec![row_b, credit_row()]).await;
    backend.complete_day("2026-11-05", 2, 37500).await;
    assert_eq!(
        backend.stored_scan("dedup-demo-1").await.check_status,
        CheckStatus::Confirmed
    );
    assert_eq!(
        backend.stored_scan("dedup-demo-2").await.check_status,
        CheckStatus::Confirmed
    );
});

both!(later_exact_scan_of_owned_row_is_duplicate, backend, {
    let mut first = loaded_scan(true);
    first.scanned_at = "2026-11-05T12:00:00Z".into();
    first.rrn = "12345678901Z".into();
    backend.insert_scan(first).await;
    backend.ingest(vec![credit_row()]).await;
    assert_eq!(
        backend.stored_scan("dedup-demo-1").await.check_status,
        CheckStatus::Confirmed
    );
    let mut later = loaded_scan(true);
    later.dedup_key = "dedup-later".into();
    later.internal_id = "eeeeeeee-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
    later.uti = "ffffffff-ffff-4fff-8fff-ffffffffffff".into();
    later.scanned_at = "2026-11-05T12:05:00Z".into();
    backend.insert_scan(later).await;
    backend.complete_day("2026-11-05", 1, 18750).await;
    let dup = backend.stored_scan("dedup-later").await;
    assert_eq!(dup.check_status, CheckStatus::Failed);
    assert_eq!(dup.failure_reason.as_deref(), Some("duplicate"));
    assert_eq!(
        dup.duplicate_of.as_deref(),
        Some("2f67e198-6734-4764-886a-0ef81c3f7bdc")
    );
});

both!(
    inconsistent_complete_mark_does_not_fail_payments,
    backend,
    {
        backend.insert_scan(loaded_scan(true)).await;
        backend.ingest(vec![credit_row()]).await;
        backend.complete_day("2026-11-05", 9, 1).await;
        let mut unmatched = loaded_scan(true);
        unmatched.dedup_key = "dedup-unmatched".into();
        unmatched.internal_id = "99999999-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
        unmatched.uti = "12345678-9012-4aaa-8000-000000000088".into();
        unmatched.rrn = "000000000000".into();
        backend.insert_scan(unmatched).await;
        let scan = backend.stored_scan("dedup-unmatched").await;
        backend.reconcile_scan(&scan).await;
        assert_eq!(
            backend.stored_scan("dedup-unmatched").await.check_status,
            CheckStatus::Loaded
        );
    }
);

both!(review_can_be_settled_as_failed, backend, {
    let mut scan = loaded_scan(true);
    scan.review = true;
    backend.insert_scan(scan).await;
    backend
        .settle_review("2f67e198-6734-4764-886a-0ef81c3f7bdc", false, None)
        .await
        .unwrap();
    let failed = backend.stored_scan("dedup-demo-1").await;
    assert_eq!(failed.check_status, CheckStatus::Failed);
    assert!(!failed.review);
});

both!(claimed_row_is_not_reused_in_later_passes, backend, {
    backend.insert_scan(loaded_scan(true)).await;
    let mut tolerant = loaded_scan(true);
    tolerant.dedup_key = "dedup-tolerant".into();
    tolerant.internal_id = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
    tolerant.uti = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
    tolerant.rrn = "12345678901Z".into();
    tolerant.scanned_at = "2026-11-05T12:10:00Z".into();
    backend.insert_scan(tolerant).await;
    backend.ingest(vec![credit_row()]).await;
    backend.complete_day("2026-11-05", 1, 18750).await;
    let first = backend.stored_scan("dedup-demo-1").await;
    let second = backend.stored_scan("dedup-tolerant").await;
    assert_eq!(first.check_status, CheckStatus::Confirmed);
    assert_ne!(second.check_status, CheckStatus::Confirmed);
    let row = backend.get_row("row-demo-1").await.unwrap();
    assert_eq!(
        row.matched_internal_id.as_deref(),
        Some(first.internal_id.as_str())
    );
});

both!(
    duplicate_updates_straight_after_original_confirms,
    backend,
    {
        let mut first = loaded_scan(true);
        first.scanned_at = "2026-11-05T12:00:00Z".into();
        backend.insert_scan(first).await;
        let mut later = loaded_scan(true);
        later.dedup_key = "dedup-later".into();
        later.internal_id = "eeeeeeee-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
        later.scanned_at = "2026-11-05T12:05:00Z".into();
        backend.insert_scan(later).await;
        backend.ingest(vec![credit_row()]).await;
        let original = backend.stored_scan("dedup-demo-1").await;
        let dup = backend.stored_scan("dedup-later").await;
        assert_eq!(original.check_status, CheckStatus::Confirmed);
        assert_eq!(dup.check_status, CheckStatus::Failed);
        assert_eq!(dup.failure_reason.as_deref(), Some("duplicate"));
        assert_eq!(
            dup.duplicate_of.as_deref(),
            Some(original.internal_id.as_str())
        );
    }
);

both!(failed_then_confirmed_clears_old_fields, backend, {
    backend.insert_scan(loaded_scan(true)).await;
    let mut bad = credit_row();
    bad.amount_cents = 100;
    backend.ingest(vec![bad]).await;
    backend.complete_day("2026-11-05", 1, 100).await;
    let failed = backend.stored_scan("dedup-demo-1").await;
    assert_eq!(failed.check_status, CheckStatus::Failed);
    let mut corrected = credit_row();
    corrected.source_row_id = "row-demo-correct".into();
    backend.ingest(vec![corrected]).await;
    let confirmed = backend.stored_scan("dedup-demo-1").await;
    assert_eq!(confirmed.check_status, CheckStatus::Confirmed);
    assert!(confirmed.failure_reason.is_none());
    assert!(confirmed.settled_amount_cents.is_none());
    assert!(confirmed.duplicate_of.is_none());
});

both!(tolerant_tie_review_confirms_by_row_id, backend, {
    let mut scan = loaded_scan(true);
    scan.review = true;
    scan.rrn = "12345678901Z".into();
    backend.insert_scan(scan).await;
    backend.put_row(credit_row()).await;
    backend
        .settle_review(
            "2f67e198-6734-4764-886a-0ef81c3f7bdc",
            true,
            Some("row-demo-1"),
        )
        .await
        .unwrap();
    let confirmed = backend.stored_scan("dedup-demo-1").await;
    assert_eq!(confirmed.check_status, CheckStatus::Confirmed);
    assert_eq!(confirmed.matched_row_id.as_deref(), Some("row-demo-1"));
});

both!(unknown_row_id_creates_nothing, backend, {
    let mut scan = loaded_scan(true);
    scan.review = true;
    backend.insert_scan(scan).await;
    let err = backend
        .settle_review(
            "2f67e198-6734-4764-886a-0ef81c3f7bdc",
            true,
            Some("row-missing"),
        )
        .await;
    assert!(err.is_err());
    assert!(backend.get_row("row-missing").await.is_err());
    assert_eq!(
        backend.stored_scan("dedup-demo-1").await.check_status,
        CheckStatus::Loaded
    );
});

both!(transient_fail_scan_is_retried, backend, {
    backend.insert_scan(loaded_scan(true)).await;
    let mut other = loaded_scan(true);
    other.dedup_key = "dedup-miss".into();
    other.internal_id = "99999999-bbbb-4ccc-8ddd-eeeeeeeeeeee".into();
    other.uti = "99999999-9999-4999-8999-999999999999".into();
    other.rrn = "000000000001".into();
    backend.insert_scan(other).await;
    backend.ingest(vec![credit_row()]).await;
    backend.fail_next_commits(1).await;
    backend.complete_day("2026-11-05", 1, 18750).await;
    let failed = backend.stored_scan("dedup-miss").await;
    assert_eq!(failed.check_status, CheckStatus::Failed);
    assert_eq!(failed.failure_reason.as_deref(), Some("not_in_settlement"));
});

both!(lost_queue_message_is_swept_again, backend, {
    backend.insert_scan(loaded_scan(true)).await;
    let scan = backend.stored_scan("dedup-demo-1").await;
    let mut delivery = posmos_api::models::DeliveryRecord {
        internal_id: scan.internal_id.clone(),
        method_id: "callback".into(),
        status: "loaded#-#1".into(),
        method_kind: "webhook".into(),
        dedup_key: scan.dedup_key.clone(),
        vendor_id: "vendor-demo-a".into(),
        state: posmos_api::models::DeliveryState::Pending,
        attempts: 0,
        last_http_status: None,
        last_attempt_at: None,
        delivered_at: None,
        external_ref: None,
        next_attempt_at: 1,
        first_attempt_at: None,
        created_at: 1,
        lease_until: 0,
        queued: true,
        queued_until: 1,
    };
    backend.save_delivery(delivery.clone()).await;
    let due = backend.list_due(10).await;
    assert!(due.iter().any(|d| d.internal_id == scan.internal_id));
    delivery.queued_until = 100;
    backend.save_delivery(delivery).await;
    let held = backend.list_due(10).await;
    assert!(!held.iter().any(|d| d.internal_id == scan.internal_id));
});
