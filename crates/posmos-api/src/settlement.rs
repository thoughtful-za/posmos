#![allow(clippy::too_many_arguments)]

use chrono::Utc;

use crate::models::{CheckStatus, PaymentStatus, ScanRecord, SettlementDay, SettlementRow};
use crate::reconcile::{choose_row, receipt_day, MatchConfig, ScanFit};
use crate::store::{
    CallbackQueue, ConfigStore, DeliveryStore, ScanStore, SettlementInsert, SettlementStore,
    StoreError,
};

pub async fn ingest_rows<S, T, C, D, Q>(
    scans: &S,
    settlements: &T,
    config: &C,
    deliveries: &D,
    queue: &Q,
    rows: Vec<SettlementRow>,
) -> Result<usize, StoreError>
where
    S: ScanStore,
    T: SettlementStore,
    C: ConfigStore,
    D: DeliveryStore,
    Q: CallbackQueue,
{
    let mut accepted = 0usize;
    let mut days = Vec::new();
    for mut row in rows {
        if crate::models::SettlementDirection::parse(&row.direction).is_none()
            || row.source_row_id.trim().is_empty()
            || row.terminal_id.trim().is_empty()
            || row.rrn.is_empty()
        {
            continue;
        }
        if row.settlement_date.is_empty() {
            row.settlement_date = receipt_day(&row.transaction_time);
        }
        match settlements.put_if_absent(row.clone()).await? {
            SettlementInsert::Duplicate(_) => continue,
            SettlementInsert::Created(_) => accepted += 1,
        }
        if !days.contains(&row.settlement_date) {
            days.push(row.settlement_date.clone());
        }
    }
    let flags = config
        .flags()
        .await
        .unwrap_or_else(|_| crate::models::RuntimeFlags::defaults_for_tests());
    for day in &days {
        ensure_day(settlements, day).await?;
    }
    for day in days {
        reconcile_day(
            scans,
            settlements,
            config,
            deliveries,
            queue,
            &day,
            &flags.match_config(),
        )
        .await?;
    }
    Ok(accepted)
}

pub async fn complete_day<S, T, C, D, Q>(
    scans: &S,
    settlements: &T,
    config: &C,
    deliveries: &D,
    queue: &Q,
    day: &str,
    expected_count: u32,
    expected_total_cents: i64,
) -> Result<(), StoreError>
where
    S: ScanStore,
    T: SettlementStore,
    C: ConfigStore,
    D: DeliveryStore,
    Q: CallbackQueue,
{
    settlements
        .save_day(&SettlementDay {
            day: day.to_string(),
            complete: true,
            expected_count,
            expected_total_cents,
            overdue_logged: false,
        })
        .await?;
    let flags = config
        .flags()
        .await
        .unwrap_or_else(|_| crate::models::RuntimeFlags::defaults_for_tests());
    reconcile_day(
        scans,
        settlements,
        config,
        deliveries,
        queue,
        day,
        &flags.match_config(),
    )
    .await
}

pub async fn reconcile_scan<S, T, C, D, Q>(
    scans: &S,
    settlements: &T,
    config: &C,
    deliveries: &D,
    queue: &Q,
    scan: &ScanRecord,
) -> Result<(), StoreError>
where
    S: ScanStore,
    T: SettlementStore,
    C: ConfigStore,
    D: DeliveryStore,
    Q: CallbackQueue,
{
    let flags = config
        .flags()
        .await
        .unwrap_or_else(|_| crate::models::RuntimeFlags::defaults_for_tests());
    ensure_day(settlements, &scan.receipt_day).await?;
    reconcile_day(
        scans,
        settlements,
        config,
        deliveries,
        queue,
        &scan.receipt_day,
        &flags.match_config(),
    )
    .await
}

async fn ensure_day<T: SettlementStore>(settlements: &T, day: &str) -> Result<(), StoreError> {
    if settlements.get_day(day).await?.is_some() {
        return Ok(());
    }
    settlements
        .save_day(&SettlementDay {
            day: day.to_string(),
            complete: false,
            expected_count: 0,
            expected_total_cents: 0,
            overdue_logged: false,
        })
        .await
}

pub async fn reconcile_day<S, T, C, D, Q>(
    scans: &S,
    settlements: &T,
    config: &C,
    deliveries: &D,
    queue: &Q,
    day: &str,
    cfg: &MatchConfig,
) -> Result<(), StoreError>
where
    S: ScanStore,
    T: SettlementStore,
    C: ConfigStore,
    D: DeliveryStore,
    Q: CallbackQueue,
{
    let day_state = settlements.get_day(day).await?;
    let day_rows = settlements.list_by_day(day).await?;
    let mut rows = day_rows.clone();
    if let Ok(date) = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d") {
        for delta in 1..=cfg.nearby_days {
            if let Some(prev) = date.checked_sub_days(chrono::Days::new(delta as u64)) {
                rows.extend(settlements.list_by_day(&prev.to_string()).await?);
            }
            if let Some(next) = date.checked_add_days(chrono::Days::new(delta as u64)) {
                rows.extend(settlements.list_by_day(&next.to_string()).await?);
            }
        }
    }
    let stored_count = day_rows.len() as u32;
    let stored_total: i64 = day_rows
        .iter()
        .filter(|r| r.row.direction == "credit")
        .map(|r| r.row.amount_cents)
        .sum();
    let complete = day_state
        .as_ref()
        .map(|d| d.consistent(stored_count, stored_total))
        .unwrap_or(false);

    let mut payments = scans.list_by_day(day).await?;
    payments.sort_by(|a, b| {
        a.scanned_at
            .cmp(&b.scanned_at)
            .then(a.internal_id.cmp(&b.internal_id))
    });

    // Exact matches first so a tolerant match cannot take a row that belongs
    // exactly to another payment.
    apply_pass(
        scans,
        settlements,
        config,
        deliveries,
        queue,
        &payments,
        cfg,
        true,
        false,
        false,
        &rows,
    )
    .await?;
    apply_pass(
        scans,
        settlements,
        config,
        deliveries,
        queue,
        &payments,
        cfg,
        false,
        true,
        false,
        &rows,
    )
    .await?;

    if complete {
        let latest = scans.list_by_day(day).await?;
        for scan in latest {
            if scan.check_status == CheckStatus::Confirmed
                || scan.check_status == CheckStatus::Rejected
            {
                continue;
            }
            match choose_row(&scan, &rows, &payments, cfg, true) {
                ScanFit::Confirm { .. }
                | ScanFit::AmountMismatch { .. }
                | ScanFit::Duplicate { .. } => {
                    apply_fit(
                        scans,
                        settlements,
                        config,
                        deliveries,
                        queue,
                        &scan,
                        cfg,
                        true,
                        true,
                        &rows,
                        &payments,
                    )
                    .await?;
                }
                ScanFit::Review => {
                    mark_review(scans, &scan).await?;
                }
                ScanFit::None => {
                    fail_scan(
                        scans,
                        config,
                        deliveries,
                        queue,
                        &scan,
                        "not_in_settlement",
                        None,
                    )
                    .await?;
                }
            }
        }
    }
    Ok(())
}

async fn apply_pass<S, T, C, D, Q>(
    scans: &S,
    settlements: &T,
    config: &C,
    deliveries: &D,
    queue: &Q,
    payments: &[ScanRecord],
    cfg: &MatchConfig,
    exact_only: bool,
    allow_nearby: bool,
    allow_fail: bool,
    rows: &[crate::models::SettlementRecord],
) -> Result<(), StoreError>
where
    S: ScanStore,
    T: SettlementStore,
    C: ConfigStore,
    D: DeliveryStore,
    Q: CallbackQueue,
{
    for scan in payments {
        let current = scans.get_by_dedup(&scan.dedup_key).await?;
        if current.check_status == CheckStatus::Confirmed
            || current.check_status == CheckStatus::Rejected
        {
            continue;
        }
        let fit = choose_row(&current, rows, payments, cfg, allow_nearby);
        match fit {
            ScanFit::Confirm { tolerant, .. } if exact_only && tolerant => {}
            ScanFit::Duplicate { .. } | ScanFit::AmountMismatch { .. } if !allow_fail => {}
            ScanFit::Confirm { .. }
            | ScanFit::Duplicate { .. }
            | ScanFit::AmountMismatch { .. } => {
                if exact_only
                    && !matches!(
                        fit,
                        ScanFit::Confirm {
                            tolerant: false,
                            ..
                        }
                    )
                {
                    continue;
                }
                apply_fit(
                    scans,
                    settlements,
                    config,
                    deliveries,
                    queue,
                    &current,
                    cfg,
                    allow_nearby,
                    allow_fail,
                    rows,
                    payments,
                )
                .await?;
            }
            ScanFit::Review if !exact_only => mark_review(scans, &current).await?,
            _ => {}
        }
    }
    Ok(())
}

async fn apply_fit<S, T, C, D, Q>(
    scans: &S,
    settlements: &T,
    config: &C,
    deliveries: &D,
    queue: &Q,
    scan: &ScanRecord,
    cfg: &MatchConfig,
    allow_nearby: bool,
    allow_fail: bool,
    rows: &[crate::models::SettlementRecord],
    payments: &[ScanRecord],
) -> Result<(), StoreError>
where
    S: ScanStore,
    T: SettlementStore,
    C: ConfigStore,
    D: DeliveryStore,
    Q: CallbackQueue,
{
    match choose_row(scan, rows, payments, cfg, allow_nearby) {
        ScanFit::Confirm {
            source_row_id,
            tolerant,
        } => {
            if !settlements
                .claim_row(&source_row_id, &scan.internal_id)
                .await?
            {
                if !allow_fail {
                    return Ok(());
                }
                let owner = rows
                    .iter()
                    .find(|r| r.row.source_row_id == source_row_id)
                    .and_then(|r| r.matched_internal_id.clone());
                return fail_duplicate(scans, config, deliveries, queue, scan, owner).await;
            }
            let row = rows.iter().find(|r| r.row.source_row_id == source_row_id);
            let mut next = scan.clone();
            if next.check_status == CheckStatus::Confirmed {
                return Ok(());
            }
            next.check_status = CheckStatus::Confirmed;
            next.confirmed_at = Some(Utc::now().to_rfc3339());
            next.failure_reason = None;
            next.settled_amount_cents = None;
            next.review = false;
            next.event_seq = next.event_seq.saturating_add(1);
            next.matched_row_id = Some(source_row_id);
            next.tolerant_match = tolerant;
            next.settlement_rrn = row.map(|r| r.row.rrn.clone());
            scans.save_scan(&next).await?;
            enqueue_status(
                config,
                deliveries,
                queue,
                &next,
                PaymentStatus::Confirmed,
                None,
            )
            .await?;
        }
        ScanFit::AmountMismatch {
            settled_amount_cents,
            ..
        } if allow_fail => {
            fail_scan(
                scans,
                config,
                deliveries,
                queue,
                scan,
                "amount_mismatch",
                Some(settled_amount_cents),
            )
            .await?;
        }
        ScanFit::Duplicate {
            original_payment_id,
            ..
        } if allow_fail => {
            fail_duplicate(
                scans,
                config,
                deliveries,
                queue,
                scan,
                Some(original_payment_id),
            )
            .await?;
        }
        ScanFit::AmountMismatch { .. } | ScanFit::Duplicate { .. } => {}
        ScanFit::Review => mark_review(scans, scan).await?,
        ScanFit::None => {}
    }
    Ok(())
}

async fn fail_scan<S, C, D, Q>(
    scans: &S,
    config: &C,
    deliveries: &D,
    queue: &Q,
    scan: &ScanRecord,
    reason: &str,
    settled_amount_cents: Option<i64>,
) -> Result<(), StoreError>
where
    S: ScanStore,
    C: ConfigStore,
    D: DeliveryStore,
    Q: CallbackQueue,
{
    if scan.check_status == CheckStatus::Confirmed || scan.check_status == CheckStatus::Rejected {
        return Ok(());
    }
    if scan.check_status == CheckStatus::Failed && scan.failure_reason.as_deref() == Some(reason) {
        return Ok(());
    }
    let mut next = scan.clone();
    next.check_status = CheckStatus::Failed;
    next.failure_reason = Some(reason.to_string());
    next.settled_amount_cents = settled_amount_cents;
    next.review = false;
    next.event_seq = next.event_seq.saturating_add(1);
    scans.save_scan(&next).await?;
    enqueue_status(
        config,
        deliveries,
        queue,
        &next,
        PaymentStatus::Failed,
        Some(reason),
    )
    .await
}

async fn fail_duplicate<S, C, D, Q>(
    scans: &S,
    config: &C,
    deliveries: &D,
    queue: &Q,
    scan: &ScanRecord,
    original: Option<String>,
) -> Result<(), StoreError>
where
    S: ScanStore,
    C: ConfigStore,
    D: DeliveryStore,
    Q: CallbackQueue,
{
    if scan.check_status == CheckStatus::Confirmed || scan.check_status == CheckStatus::Rejected {
        return Ok(());
    }
    let original = original.filter(|id| !id.is_empty());
    if scan.check_status == CheckStatus::Failed
        && scan.failure_reason.as_deref() == Some("duplicate")
        && scan.duplicate_of == original
    {
        return Ok(());
    }
    let mut next = scan.clone();
    next.check_status = CheckStatus::Failed;
    next.failure_reason = Some("duplicate".into());
    next.duplicate_of = original;
    next.review = false;
    next.event_seq = next.event_seq.saturating_add(1);
    scans.save_scan(&next).await?;
    enqueue_status(
        config,
        deliveries,
        queue,
        &next,
        PaymentStatus::Failed,
        Some("duplicate"),
    )
    .await
}

async fn mark_review<S: ScanStore>(scans: &S, scan: &ScanRecord) -> Result<(), StoreError> {
    if scan.review {
        return Ok(());
    }
    let mut next = scan.clone();
    next.review = true;
    scans.save_scan(&next).await?;
    tracing::info!(payment_id = %scan.internal_id, reason = "needs_review", "settlement held for review");
    Ok(())
}

async fn enqueue_status<C, D, Q>(
    config: &C,
    deliveries: &D,
    queue: &Q,
    scan: &ScanRecord,
    status: PaymentStatus,
    failure_reason: Option<&str>,
) -> Result<(), StoreError>
where
    C: ConfigStore,
    D: DeliveryStore,
    Q: CallbackQueue,
{
    if !scan.callbacks_eligible {
        return Ok(());
    }
    let Some(vendor_id) = scan.vendor_id.as_deref() else {
        return Ok(());
    };
    // A disabled vendor still gets pending delivery records. The worker holds
    // sending until the vendor is enabled again, without using the retry window.
    let methods = config.methods(vendor_id).await.unwrap_or_default();
    let now = Utc::now().timestamp();
    let reason_key = failure_reason.unwrap_or("-");
    let mut records = Vec::new();
    for method in methods {
        if !method.enabled
            || method.kind != crate::models::MethodKind::Webhook
            || !method.wants(status)
        {
            continue;
        }
        records.push(crate::models::DeliveryRecord {
            internal_id: scan.internal_id.clone(),
            method_id: method.method_id,
            status: format!("{}#{}#{}", status.as_str(), reason_key, scan.event_seq),
            method_kind: "webhook".into(),
            dedup_key: scan.dedup_key.clone(),
            vendor_id: vendor_id.to_string(),
            state: crate::models::DeliveryState::Pending,
            attempts: 0,
            last_http_status: None,
            last_attempt_at: None,
            delivered_at: None,
            external_ref: None,
            next_attempt_at: now,
            first_attempt_at: None,
            created_at: now,
            lease_until: 0,
            queued: false,
        });
    }
    if records.is_empty() {
        return Ok(());
    }
    deliveries.put_pending(&records).await?;
    for record in records {
        if queue
            .enqueue(&crate::models::CallbackMessage {
                internal_id: record.internal_id.clone(),
                method_id: record.method_id.clone(),
                status: record.status.clone(),
            })
            .await
            .is_ok()
        {
            let _ = deliveries
                .mark_queued(&record.internal_id, &record.method_id, &record.status)
                .await;
        }
    }
    Ok(())
}

pub async fn settle_review<S, C, D, Q>(
    scans: &S,
    config: &C,
    deliveries: &D,
    queue: &Q,
    payment_id: &str,
    confirm: bool,
) -> Result<(), StoreError>
where
    S: ScanStore,
    C: ConfigStore,
    D: DeliveryStore,
    Q: CallbackQueue,
{
    let scan = scans.get_by_internal_id(payment_id).await?;
    if !scan.review {
        return Err(StoreError::Conflict);
    }
    if confirm {
        let mut next = scan.clone();
        next.check_status = CheckStatus::Confirmed;
        next.confirmed_at = Some(Utc::now().to_rfc3339());
        next.review = false;
        next.event_seq = next.event_seq.saturating_add(1);
        scans.save_scan(&next).await?;
        enqueue_status(
            config,
            deliveries,
            queue,
            &next,
            PaymentStatus::Confirmed,
            None,
        )
        .await
    } else {
        fail_scan(
            scans,
            config,
            deliveries,
            queue,
            &scan,
            "not_in_settlement",
            None,
        )
        .await
    }
}

pub async fn log_overdue_days<S, T>(
    scans: &S,
    settlements: &T,
    now: chrono::DateTime<Utc>,
    overdue_hours: i64,
) -> Result<(), StoreError>
where
    S: ScanStore,
    T: SettlementStore,
{
    for mut day in settlements.list_days().await? {
        if day.complete || day.overdue_logged {
            continue;
        }
        let Ok(date) = chrono::NaiveDate::parse_from_str(&day.day, "%Y-%m-%d") else {
            continue;
        };
        let end = date
            .succ_opt()
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .map(|dt| dt - chrono::Duration::hours(2));
        let Some(end) = end else { continue };
        if now.naive_utc() < end + chrono::Duration::hours(overdue_hours) {
            continue;
        }
        let loaded = scans
            .list_by_day(&day.day)
            .await?
            .into_iter()
            .any(|s| s.check_status == CheckStatus::Loaded);
        if loaded {
            tracing::error!(day = %day.day, reason = "settlement_overdue", "settlement day is overdue");
            day.overdue_logged = true;
            settlements.save_day(&day).await?;
        }
    }
    Ok(())
}
