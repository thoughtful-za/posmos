# Backend configuration (private)

This document describes the DynamoDB item shapes. It contains **synthetic**
examples only. Real terminal IDs, webhook URLs, tokens, and signing secrets
must live exclusively in the private AWS account.

## Environment variables

| Name | Purpose |
| --- | --- |
| `CONFIG_TABLE` | Feature flags, auth material, terminal records |
| `SCANS_TABLE` | Idempotent scan records keyed by `dedup_key` |
| `FAULTS_TABLE` | Fault reports |
| `MEDIA_BUCKET` | Video / still uploads via presigned PUT |
| `CALLBACKS_QUEUE_URL` | SQS queue consumed by `posmos-callback-worker` |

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
```

`GET /v1/config` returns only `video_upload_enabled`, `fault_report_enabled`,
and `max_receipt_age_hours`.

`allow_unknown_terminals` (optional, default `false`): when `true`, a
format-valid receipt whose `terminal_id` has no terminal record is accepted
and stored instead of rejected. Such scans are recorded with
`terminal_known = false` and no callback is queued. Terminals that have a
record but are `enabled = false` are always rejected. Callbacks are only
queued for enabled terminals that have a non-empty `webhook_url`.

### Client auth

```
pk = AUTH
sk = CLIENT
token_sha256 = <sha256 hex of the bearer token>
hmac_secret = <request signing secret>
```

### Terminal record

```
pk = TERMINAL#TERM-DEMO-001
sk = META
enabled = true
webhook_url = https://callbacks.example.invalid/posmos
webhook_secret = <per-terminal signing secret>
currency = XXX
```

Terminal lists, webhook URLs, and secrets are never returned to the SDK.

## `SCANS_TABLE`

Partition key `dedup_key`. Writes use `attribute_not_exists(dedup_key)` so the
first accepted scan wins and later submissions return `Duplicate` with the
original `internal_id`.

Each stored scan keeps `internal_id`, `terminal_id`, `terminal_known`,
`amount_cents`, `currency`, `scanned_at`, `outcome`, the parsed receipt fields
(`date_time`, `uti`, `rrn`, `auth_code`, `response_code`, optional
`masked_pan_last4` and `tsn`, `profile_id`), and `video_object_key` when a
video upload was offered.

## Request authentication

Every `/v1/*` call except `/v1/health` requires:

- `Authorization: Bearer <token>`
- `X-Posmos-Timestamp: <unix seconds>`
- `X-Posmos-Signature: hex(HMAC-SHA256(secret, timestamp + "\n" + method + "\n" + path + "\n" + body))`

The API compares the token hash and HMAC in constant time and rejects clock
skew greater than five minutes.
