# Backend configuration (private)

This document describes the DynamoDB item shapes. It contains **synthetic**
examples only. Real terminal IDs, callback URLs, tokens, and signing secrets
must live exclusively in the private AWS account.

A credential inside a mobile app can be extracted. A vendor key limits which
terminals that caller may submit, but it does not prove a payment. Settlement
data does that. For apps in public stores, keep the vendor credential on your
own server and have that server call `POST /v1/scans`.

## Environment variables

| Name | Purpose |
| --- | --- |
| `CONFIG_TABLE` | Flags, auth material, vendors, terminals |
| `SCANS_TABLE` | Scan records keyed by `dedup_key` |
| `FAULTS_TABLE` | Fault reports |
| `MEDIA_BUCKET` | Video / still uploads via presigned PUT |
| `CALLBACKS_QUEUE_URL` | SQS queue consumed by `posmos-callback-worker` |
| `DELIVERIES_TABLE` | Per-scan, per-method, per-status delivery records |
| `SETTLEMENT_TABLE` | Normalised settlement rows |
| `CHECK_LIMITS_TABLE` | `/check` miss counters and blocks |
| `POSMOS_ORIGIN_VERIFY_SECRET` | Optional. When set, `/check` trusts `CloudFront-Viewer-Address` only if `X-Origin-Verify` matches this value. Unset or blank ignores the CloudFront header. |

The API Lambda needs `CONFIG_TABLE`, `SCANS_TABLE`, `FAULTS_TABLE`,
`MEDIA_BUCKET`, `CALLBACKS_QUEUE_URL`, `DELIVERIES_TABLE`,
`SETTLEMENT_TABLE`, and `CHECK_LIMITS_TABLE`.

The callback worker needs `CONFIG_TABLE`, `SCANS_TABLE`,
`DELIVERIES_TABLE`, and `CALLBACKS_QUEUE_URL`.

`posmos-maintenance` needs `CONFIG_TABLE`, `SCANS_TABLE`,
`SETTLEMENT_TABLE`, `DELIVERIES_TABLE`, and `CALLBACKS_QUEUE_URL`.

## `CONFIG_TABLE`

Partition key `pk`, sort key `sk`.

### Global flags

```
pk = GLOBAL
sk = FLAGS
video_upload_enabled = true
fault_report_enabled = false
max_receipt_age_hours = 24
video_max_bytes = 26214400
photo_max_bytes = 8388608
allow_unknown_terminals = false
check_miss_limit = 10
check_miss_window_secs = 600
check_block_secs = 600
allow_list_max_age_secs = 3600
dns_ttl_floor_secs = 30
allow_list_urls = ["https://allowlists.example.invalid/office.json"]
```

`GET /v1/config` returns only `video_upload_enabled`, `fault_report_enabled`,
and `max_receipt_age_hours`.

`allow_unknown_terminals` applies only to the open client. A vendor key never
uses it.

### Open client (published apps)

```
pk = AUTH
sk = CLIENT
token_sha256 = <sha256 hex of the bearer token>
hmac_secret = <request signing secret>
```

This record is unchanged. It is the open client, not a vendor. Published SDKs
keep sending the same bearer token and HMAC headers.

### Check hashing secret

```
pk = AUTH
sk = CHECK
check_ip_hmac_secret = <secret used to hash /check client addresses>
```

### Vendor

```
pk = VENDOR#vendor-demo-a
sk = META
vendor_id = vendor-demo-a
display_name = Demo Vendor A
enabled = true
max_receipt_age_hours = 24
receipt_age_until_end_of_day = false
callback_url = https://callbacks.example.invalid/posmos
callback_secret = <callback signing secret>
callback_statuses = loaded, confirmed, failed
```

`receipt_age_until_end_of_day` is optional and defaults to `false` when the
attribute is absent. With the default, a vendor uses the same flat-hour SAST
window as `max_receipt_age_hours`. When it is `true`, a receipt stays valid
through `23:59:59+02:00` on the SAST calendar day that is
`max_receipt_age_hours` after the slip time. A 72 hour limit therefore keeps
a Monday receipt valid through Thursday `23:59:59` SAST and rejects it from
Friday `00:00:00` SAST. Receipts more than two hours in the future are still
rejected.

Set or clear the flag with `posmos-vendor set-max-age`. `--until-end-of-day`
stores `true`. `--exact-hours` removes the attribute so the vendor returns to
flat-hour aging. `--clear` removes both `max_receipt_age_hours` and
`receipt_age_until_end_of_day`. `show` prints both values.

`callback_url` is optional. With no URL the vendor can still submit scans and
read `/check`. Deliveries are `not_required`. Adding a URL later affects new
scans only.

The API key HMAC secret and the callback secret must be different. A callback
URL without a signing secret, or a non-HTTPS URL, is invalid. Scans are still
saved and the problem is logged without the URL or secret.

A disabled vendor cannot submit. Its callbacks are held and resume if it is
enabled again. Holding does not use up the 24 hour retry window. An open
client scanning a disabled vendor's terminal is saved only.

### Vendor API key

A vendor may have two active keys at once so a key can be replaced without
downtime.

```
pk = VENDOR#vendor-demo-a
sk = KEY#key-1
key_id = key-1
vendor_id = vendor-demo-a
token_sha256 = <sha256 hex of the bearer token>
hmac_secret = <request signing secret>
enabled = true
```

The same key is indexed for authentication:

```
pk = AUTH
sk = VENDORKEY#key-1-vendor-demo-a
```

Requests still identify the caller by bearer token. Every stored hash is
compared, and a dummy HMAC is always computed, so a missing token and a bad
signature look the same.

### Terminal record

```
pk = TERMINAL#TERM-DEMO-001
sk = META
enabled = true
vendor_id = vendor-demo-a
currency = XXX
terminal_user = till-demo-1
```

Lookup by terminal id is a direct read. A terminal belongs to at most one
vendor. `terminal_user` is optional. Absent or empty means none, so existing
terminal records keep working. Set it with `add-terminal --terminal-user`,
`move-terminal --terminal-user`, or `set-terminal-user --user`. Clear it with
`set-terminal-user --clear` or an empty `--terminal-user` / `--user` value.
Whitespace is trimmed. Terminal lists, callback URLs, and secrets are never
returned to the SDK.

## Vendor setup

Use the operator tool with AWS credentials. It is not a public endpoint.

```
CONFIG_TABLE=posmos-config-demo cargo run -p posmos-api --bin posmos-vendor -- \
  create --id vendor-demo-a --name "Demo Vendor A" --secret-file /tmp/vendor-demo-a.key

CONFIG_TABLE=posmos-config-demo cargo run -p posmos-api --bin posmos-vendor -- \
  rotate-callback-secret --id vendor-demo-a --secret-file /tmp/vendor-demo-a.callback

CONFIG_TABLE=posmos-config-demo cargo run -p posmos-api --bin posmos-vendor -- \
  set-callback --id vendor-demo-a --url https://callbacks.example.invalid/posmos

CONFIG_TABLE=posmos-config-demo cargo run -p posmos-api --bin posmos-vendor -- \
  add-terminal --id vendor-demo-a --terminal TERM-DEMO-001 --currency XXX \
  --terminal-user till-demo-1

CONFIG_TABLE=posmos-config-demo cargo run -p posmos-api --bin posmos-vendor -- \
  set-terminal-user --terminal TERM-DEMO-001 --user till-demo-1

CONFIG_TABLE=posmos-config-demo cargo run -p posmos-api --bin posmos-vendor -- \
  set-terminal-user --terminal TERM-DEMO-001 --clear

CONFIG_TABLE=posmos-config-demo cargo run -p posmos-api --bin posmos-vendor -- \
  set-name --id vendor-demo-a --name "vendor-a.example.invalid"

CONFIG_TABLE=posmos-config-demo cargo run -p posmos-api --bin posmos-vendor -- \
  set-max-age --id vendor-demo-a --hours 72 --until-end-of-day

CONFIG_TABLE=posmos-config-demo cargo run -p posmos-api --bin posmos-vendor -- \
  show --id vendor-demo-a
```

The tool writes new secrets to a file with owner-only permissions and does not
print them. `show` hides secrets and lists the vendor's terminals, including
`terminal_user`. `set-name` updates `display_name` without changing
`vendor_id` or rotating keys. Moving a terminal owned by another vendor
requires `--force`.

Payments held for internal review stay `loaded` in public responses. List and
settle them with:

```
SCANS_TABLE=posmos-scans-demo cargo run -p posmos-api --bin posmos-vendor -- \
  list-review

CONFIG_TABLE=posmos-config-demo SCANS_TABLE=posmos-scans-demo \
DELIVERIES_TABLE=posmos-deliveries-demo CALLBACKS_QUEUE_URL=https://sqs.example.invalid/callbacks \
cargo run -p posmos-api --bin posmos-vendor -- \
  settle-review --payment-id 2f67e198-6734-4764-886a-0ef81c3f7bdc --as failed

Confirming a review requires `--row-id` of an unclaimed credit row on the
same terminal with the exact amount. A tolerant-tie review uses that row id.
```

Give the vendor key to the partner server, not to a public store app.

## `SCANS_TABLE`

Partition key `dedup_key`. The stored payment identifier remains the attribute
`internal_id`. Public JSON uses `payment_id`. Both names in the scan response
carry the same UUID v4 value.

Existing scans stay findable after these indexes are created. DynamoDB
backfills a new GSI from attributes already on each item:

1. Create GSI `internal_id-index` with partition key `internal_id`.
2. Create GSI `terminal_rrn-index` with partition key `terminal_id` and sort
   key `rrn`.
3. Create GSI `receipt_day-index` with partition key `receipt_day`.
4. Create GSI `uti-index` with partition key `uti`.
5. Project every attribute on each scans index.
6. Wait until the indexes are `ACTIVE`.

Settlement day records use `source_row_id = DAY#<day>`, `day_bucket = DAY`
and `day = <day>`, with GSI `day-record-index` (`day_bucket`, `day`).

No item rewrite is required. Existing scans count as `loaded` when
`check_status` is absent. They can be confirmed later and must not trigger
callbacks (`callbacks_eligible` is treated as false when absent). New scans
store `vendor_id` and, when the terminal has one, `terminal_user`. Older
scans that only have `terminal_id` still resolve `vendor` and
`terminal_user` on `/check` from the current terminal and vendor records.

## Deliveries

```
pk = internal_id
sk = callback#loaded#-#1
state = pending | delivered | failed | skipped | review
attempts, last_http_status, last_attempt_at, delivered_at
queued, queued_until
external_ref optional
```

`queued_until` is a unix time. After it passes, the sweep queues the delivery
again if the earlier message was lost.

200 and 409 mean delivered. Other results retry with increasing gaps for about
24 hours, then the delivery is marked failed and logged.

Operator resend is an IAM-only Lambda invoke of `posmos-callback-worker`:

```
{"posmos_job":"resend","payment_id":"2f67e198-6734-4764-886a-0ef81c3f7bdc","method_id":"callback","status":"loaded#-#1"}
```

## Settlement input

The settlement importer invokes `posmos-maintenance` with IAM credentials.
There is no public route. Reading bank report files stays outside this repo.

```
{
  "posmos_job": "settlement",
  "rows": [
    {
      "source_row_id": "row-demo-1",
      "terminal_id": "TERM-DEMO-001",
      "rrn": "123456789012",
      "amount_cents": 18750,
      "direction": "credit",
      "transaction_time": "2026-11-05T14:07:36+02:00",
      "settlement_date": "2026-11-06"
    }
  ]
}
```

After the rows for a calendar day are stored, mark that day complete:

```
{
  "posmos_job": "settlement_complete",
  "day": "2026-11-05",
  "expected_count": 1,
  "expected_total_cents": 18750
}
```

Nothing becomes `failed` unless the day is marked complete and the stored rows
agree with those expected values. `expected_count` is the number of stored
rows for that calendar day, credit and debit. `expected_total_cents` is the
sum of `amount_cents` on those same rows. Exact terminal id,
RRN and amount are tried first. Tolerant matching then allows look-alike
characters and a small number of other misreads, but the amount must still be
exact and a clearly different auth code rejects the pair. Confirmed is final.
A later debit that relates to a confirmed payment is logged with the payment
ID and a reason code only. `reversed` is reserved for a possible future status
and is not implemented.

## `/check`

`GET /check/{payment_id}` needs no login. The body contains only
`payment_id`, `status`, `amount`, `currency`, `terminal_id`, `vendor`,
`paid_at`, `scanned_at`, `confirmed_at`, `failure_reason` when failed,
`event_seq`, `delivery`, and `terminal_user` when set. `vendor` is the
vendor `display_name` when that value is non-empty (for example
`vendor-a.example.invalid`), otherwise the `vendor_id`. It is `null` only
when the scan has no vendor. `terminal_user` is omitted when unset. Existing
scans that stored only `terminal_id` / `vendor_id` resolve both fields from
the terminal and vendor records. Status is `loaded`, `confirmed`, or
`failed`. Rejected scans return 404 on `/check`.
`settled_amount_cents` and `duplicate_of` are never returned here. Card
digits, RRN, auth code, UTI, and video keys are never returned here.

Successful `/check` responses set `Cache-Control`. A `loaded` payment uses
`public, max-age=60`. A `confirmed` or `failed` payment uses
`public, max-age=3600`. `404`, `429`, and other `/check` errors use
`Cache-Control: no-store`. Other API endpoints also use `no-store`.

When CloudFront sits in front of `/check/*`, set `POSMOS_ORIGIN_VERIFY_SECRET`
on the API Lambda and configure CloudFront to send the same value as
`X-Origin-Verify`. Only then does `/check` use `CloudFront-Viewer-Address`
(`<ipv4>:<port>`, `<ipv6>:<port>`, or `[<ipv6>]:<port>`) for 404 blocking and
allow lists. If the secret is unset or blank, or the header is missing or
wrong, the API ignores `CloudFront-Viewer-Address` and uses API Gateway
`sourceIp`. `X-Forwarded-For` is ignored. Do not commit the secret.

If the miss counter store is unavailable, `/check` returns 503 and does not
skip the block. Scanning is unaffected.

Allow lists are refreshed by a schedule that invokes `posmos-maintenance`.
A list file is a JSON array of strings. Whitespace and one trailing semicolon
after the array are accepted. Any other trailing text is malformed and keeps
the last good list. List URLs are checked about every 5 minutes with a
conditional GET. Hostnames
follow DNS TTL, with a floor so a zero TTL cannot query DNS on every request.
Lookups read the compiled snapshot and do not fetch lists or DNS.

## Callbacks

Receivers get callbacks for `loaded`, `confirmed` and `failed`. Every callback
includes `paid_at`, the slip date and time as RFC 3339 with `+02:00`, the same
value `/check` returns. `scanned_at` can fall on a later day. When the scan
or its terminal has `terminal_user`, the callback includes that field.
Callbacks omit `terminal_user` when it is unset, so existing receivers stay
compatible. A failed callback includes `failure_reason`. If that reason later
changes, a new failed callback is sent once for the new reason. The same
reason is not sent twice. For `amount_mismatch`, the signed callback and the
authenticated scan response include `settled_amount_cents`. `/check` does not.

Every callback includes `event_seq`, which increases when the payment status
or failure reason changes. Order is not guaranteed. Treat
`payment_id` + `event_seq` as the duplicate key, and keep the
event with the highest `event_seq`. If a queued callback has been overtaken
by a newer status or reason, the worker skips sending it. The receiver can
still end on the current state from the later callback or from the
authenticated scan response.

Matching thresholds are config values on `GLOBAL`/`FLAGS`:
`match_rrn_max_edits` (default 2), `match_auth_max_edits` (default 1),
`match_time_window_secs` (default 900), `match_min_score` (default 4),
`match_nearby_days` (default 2), and `settlement_overdue_hours` (default 48).
A close rrn is required. Terminal and amount alone never confirm a payment.

The UTI is the main scan-time evidence that two readings are the same slip.
A UUID UTI may differ by at most `uti_max_edits` (default 2) after look-alike
folding. A UTI that is not a UUID matches only when the text is equal.
Clearly different UUID UTIs are different payments.

A slip can still receive a second `payment_id` when both readings have UTIs
that differ by more than `uti_max_edits`, when a non-UUID UTI is misread, or
when two scans of the same slip are stored at the same moment before either
is visible. After the day is complete, the earliest scan keeps the settlement
row and the later payment becomes `failed` with reason `duplicate`.
`duplicate_of` names the confirmed original when both terminals belong to the
vendor receiving the callback or scan response. `/check` never returns it.

A settlement row that no scan matches is stored and left unused. It creates
no payment, sends no callback, raises no alarm, and does not enter review. A
later scan can still confirm against it. Unmatched rows do not stop a day
from being marked complete.

The signature is `x-posmos-signature = "sha256=" + hex HMAC-SHA256` of the
raw body, using the callback secret.

## Request authentication

Every `/v1/*` call except `/v1/health` requires:

- `Authorization: Bearer <token>`
- `X-Posmos-Timestamp: <unix seconds>`
- `X-Posmos-Signature: hex(HMAC-SHA256(secret, timestamp + "\n" + method + "\n" + path + "\n" + body))`

## AWS changes, in order

1. Create `DELIVERIES_TABLE` (`internal_id`, `method_status`) with GSI
   `due-index` (`state`, `next_attempt_at`).
2. Create `SETTLEMENT_TABLE` (`source_row_id`) with GSI `terminal_rrn-index`
   (`terminal_id`, `rrn`), GSI `settlement_day-index` (`settlement_date`),
   and GSI `day-record-index` (`day_bucket`, `day`).
3. Create `CHECK_LIMITS_TABLE` (`client_key`) with TTL on `ttl`.
4. Add GSI `internal_id-index`, `terminal_rrn-index`, `receipt_day-index` and
   `uti-index` on `SCANS_TABLE`.
5. Add API Gateway route `GET /check/{payment_id}` with no authorizer.
   CloudFront may sit in front of `/check/*`. Set
   `POSMOS_ORIGIN_VERIFY_SECRET` and have CloudFront send `X-Origin-Verify`
   plus `CloudFront-Viewer-Address` so 404 blocking and allow lists see the
   viewer IP.
6. Grant the API Lambda read/write on the new tables and query on the new
   indexes.
7. Grant the callback worker read/write on scans, deliveries, and vendors,
   and send on the callbacks queue.
8. Deploy `posmos-maintenance` and allow IAM invoke from the settlement
   importer for `settlement` and `settlement_complete`. Schedule it every
   minute for allow-list refresh, DNS refresh, and overdue-day logging.
9. Schedule the callback worker every minute with `{"posmos_job":"sweep"}`.
   The worker HTTP timeout is 20 seconds. Lambda timeout is 30 seconds, SQS
   batch size is 1, the delivery lease is 45 seconds, and the queue visibility
   timeout is 60 seconds. A slow receiver cannot be called twice at once.
10. Create vendor records with `posmos-vendor`. Leave `AUTH`/`CLIENT` in
    place. Store the `/check` hashing secret on `AUTH`/`CHECK`.

## Rollback

Redeploy the previous API and worker zips. Leave the new tables and indexes
in place; the old code ignores them. Remove the `/check` route if it must not
stay public. Do not delete scan items.
