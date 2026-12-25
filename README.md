# Posmos

Security-first, high-performance POS till-receipt scanner. Phase 1 ships the
Rust core, reusable iOS and Android SDKs, a serverless AWS API, and CI.
Standalone wrapped apps land in Phase 2 on top of `posmos-sdk`.

<p align="center">
  <img src="assets/brand/posmos-icon.png" alt="Posmos" width="128" />
</p>

## Architecture

```
┌──────────────┐   UniFFI    ┌─────────────────┐
│ posmos-core  │────────────▶│ iOS PosmosSDK   │
│ parser + HUD │────────────▶│ Android posmos  │
└──────────────┘             └────────┬────────┘
                                      │ HTTPS + HMAC
                                      ▼
                             ┌─────────────────┐     SQS      ┌──────────────────────┐
                             │ posmos-api      │─────────────▶│ posmos-callback-worker│
                             │ Lambda arm64    │              │ signed webhooks       │
                             └────────┬────────┘              └──────────────────────┘
                                      │
                         DynamoDB · S3 · private config
```

- **`crates/posmos-core`** — allocation-lean EMV thermal receipt parser, PAN
  redaction, SHA-256 `dedup_key`, and the live `ScanFrameState` HUD engine.
  UniFFI bindings target Swift and Kotlin.
- **`sdk/ios`** — Swift package `PosmosSDK` (`PosmosScannerView`,
  `PosmosScannerConfig`, `PosmosScanResult`, `PosmosClient`).
- **`sdk/android`** — Gradle library `posmos-sdk` with the same contract.
- **`crates/posmos-api`** — `provided.al2023` arm64 Lambda HTTP API.
- **`crates/posmos-callback-worker`** — SQS batch worker that delivers signed
  settlement callbacks.

Bank-specific terminal layouts plug in as additional `ReceiptProfile`s. The
public scan API stays stable.

## Security model

This repository is public. Security is the first priority.

- Full card numbers (PANs) are never stored, logged, or transmitted. Any
  unmasked 13–19 digit sequence is redacted in memory; only a masked last-4
  may be kept.
- Runtime configuration — allowed terminals, webhook URLs, signing secrets,
  video capture, and fault-report enablement — lives **only** in private
  DynamoDB / environment variables. Forks of this repo cannot submit fault
  reports to a hosted backend.
- The SDK never displays extracted receipt fields. After a lock it submits to
  the backend and shows only **Done**, **Duplicate**, or **Rejected**.
- Scan video is video-only. Neither SDK requests microphone permission.
- API requests are authenticated with a bearer token and HMAC. Comparisons
  are constant-time. Bodies are size-bounded. Logs never include PANs or
  request payloads.
- Media uploads use scoped presigned S3 PUT URLs bound to an exact
  content-type and content-length.

Use clearly synthetic fixtures in tests (`TERM-DEMO-001`,
`000000******1234`). Do not commit real merchant data, AWS account IDs, or
webhook URLs.

## Receipt fields

The generic EMV thermal profile extracts and validates:

| Field | Required |
| --- | --- |
| `date_time` | yes |
| `terminal_id` | yes |
| `uti` | yes |
| `rrn` | yes |
| `auth_code` | yes |
| `response_code` | yes (`00` = approved) |
| `total_amount_cents` | yes |
| `masked_pan_last4` | optional |
| `tsn` | optional |

`dedup_key` is a deterministic SHA-256 over the required fields.

## Live HUD

`HudEngine` consumes OCR text plus frame photometrics and emits:

- lock percentage `0..100`
- seven field-lock dots
- guidance: `Up`, `Down`, `Left`, `Right`, `Flatten`, `Closer`, `HoldSteady`, `Locked`
- automatic torch: ignored for the first 800 ms, then on after 400 ms of luminance at or below 0.32, and left on until the scan ends (no manual torch control). A gap over 2 s between frames restarts the darkness count. `HudEngine::reset()` starts a new scan with the torch off.
- `needs_more_light`: after the torch has been asked for and 1.5 s have passed, true when luminance stays at or below 0.32 for 500 ms. It clears after luminance stays at or above 0.44 for 500 ms. It is false once all seven fields are found or the scan ends. Apps that draw their own camera view should show **Move to a brighter place** while this is true.

At 0% the HUD shows **Point at till receipt** above the directional arrow.
The prompt disappears as soon as the first field locks. While more light is needed, **Move to a brighter place** replaces that prompt.

## SDK integration

Host apps inject the API base URL, bearer token, and HMAC secret at runtime.
Do not compile production credentials into the SDK.

### iOS (`PosmosSDK`)

Requires macOS + Xcode 16, iOS 16+.

```bash
./scripts/generate-bindings.sh
./scripts/build-ios.sh   # produces sdk/ios/Frameworks/PosmosCore.xcframework
```

Add the `sdk/ios` package, link `PosmosCore.xcframework`, and add
`NSCameraUsageDescription` to the host app. Do **not** add a microphone usage
string.

```swift
PosmosScannerView(
    config: PosmosScannerConfig(
        apiBaseURL: URL(string: "https://api.example.invalid")!,
        apiToken: tokenFromSecureStore,
        hmacSecret: hmacFromSecureStore
    )
) { result in
    // result.outcome is .done, .duplicate, .rejected, or .failed
    // result.internalId is the server-issued id for Done/Duplicate; otherwise nil
}
```

Video uploads use `URLSessionConfiguration.background` so they continue after
the operator taps **OK** and leaves the app. When the backend enables fault
reporting, a failed scan can collect a still photo and upload both files.

### Android (`posmos-sdk`)

Requires Android Studio / JDK 17, minSdk 26.

```bash
./scripts/generate-bindings.sh
./scripts/build-android-native.sh
cd sdk/android && ./gradlew :posmos-sdk:assembleRelease
```

```kotlin
PosmosScannerView(
    config = PosmosScannerConfig(
        apiBaseUrl = "https://api.example.invalid",
        apiToken = tokenFromSecureStore,
        hmacSecret = hmacFromSecureStore,
    )
) { result ->
    // result.outcome is Done / Duplicate / Rejected / Failed
    // result.internalId is the server-issued id for Done/Duplicate; otherwise null
}
```

Uploads run through WorkManager. CameraX video capture is started without
`withAudioEnabled()`. The library manifest requests `CAMERA` and `INTERNET`
only.

## HTTP API

| Method | Path | Purpose |
| --- | --- | --- |
| `GET` | `/v1/config` | Client-safe flags only |
| `POST` | `/v1/scans` | Validate, idempotent write, optional video PUT URL |
| `POST` | `/v1/faults` | Enabled only when `fault_report_enabled` is true |
| `GET` | `/check/{payment_id}` | Public payment status. No login. |

`POST /v1/scans` returns JSON with:

| Field | Type | Contract |
| --- | --- | --- |
| `outcome` | string | `"Done"`, `"Duplicate"`, or `"Rejected"` |
| `payment_id` | string or null | UUID issued by the server. Present for `Done` and `Duplicate`. `null` for `Rejected`. |
| `internal_id` | string or null | Older name for `payment_id`. Same value. |
| `payment_status` | string | `loaded` or `confirmed` when a payment id is present. |
| `confirmed_at` | string or null | Set when settlement has confirmed the payment. |
| `reason` | string | Optional. For example `terminal_not_allowed` or `receipt_too_old`. |
| `video_upload` | object or null | Optional presigned PUT ticket |

Host apps receive the same `internal_id` from the SDK completion callback
as `PosmosScanResult.internalId` (`String?` on Android, `String?` on iOS).
Client-side transport failures surface as outcome `Failed` with a null id.
The scanner UI never displays `internal_id` or extracted receipt fields.

The callback worker posts signed JSON (`payment_id`, `amount_cents`,
`currency`, `terminal_id`, `scanned_at`, `status`, and `confirmed_at` when
confirmed) to the vendor callback URL. HTTP 200 or 409 completes delivery.
Receivers must treat `payment_id` + `status` as the duplicate key, because
order is not guaranteed.

## Self-hosting

Build Lambda zips (arm64, `provided.al2023`):

```bash
./scripts/build-lambda.sh
```

Deploy two functions and set:

- `CONFIG_TABLE`
- `SCANS_TABLE`
- `FAULTS_TABLE`
- `MEDIA_BUCKET`
- `CALLBACKS_QUEUE_URL`

See [docs/backend-config.md](docs/backend-config.md) for the private DynamoDB
item shapes. `.env.example` lists the variable names only.

## Development

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --workspace
```

Regenerate mobile bindings after changing the UniFFI surface:

```bash
./scripts/generate-bindings.sh
```

Linux CI runs the Rust workspace. iOS builds need Xcode; Android builds need
the Android SDK/NDK. Those platform steps are documented above.

## Brand

Official Phase 2 app icons live at:

- `assets/brand/posmos-icon.svg`
- `assets/brand/posmos-icon.png`

## License

Apache-2.0
