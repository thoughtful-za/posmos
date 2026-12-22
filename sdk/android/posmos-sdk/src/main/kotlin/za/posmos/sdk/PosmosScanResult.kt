package za.posmos.sdk

/** Completion states shown to the operator. Receipt fields are never displayed. */
enum class PosmosScanOutcome {
    Done,
    Duplicate,
    Rejected,
    Failed,
}

/**
 * Result delivered to the host app when the operator taps OK.
 *
 * [internalId] is the server-issued identifier from `POST /v1/scans`
 * (`internal_id`). It is present for [PosmosScanOutcome.Done] and
 * [PosmosScanOutcome.Duplicate], and null for [PosmosScanOutcome.Rejected]
 * and [PosmosScanOutcome.Failed]. The scanner never displays [internalId]
 * or extracted receipt fields.
 */
data class PosmosScanResult(
    val outcome: PosmosScanOutcome,
    val internalId: String?,
) {
    companion object {
        fun failed(): PosmosScanResult = PosmosScanResult(PosmosScanOutcome.Failed, null)
    }
}

internal fun scanResultFromSubmit(response: ScanSubmitResponse): PosmosScanResult {
    val outcome = when (response.outcome) {
        "Done" -> PosmosScanOutcome.Done
        "Duplicate" -> PosmosScanOutcome.Duplicate
        else -> PosmosScanOutcome.Rejected
    }
    return PosmosScanResult(
        outcome = outcome,
        internalId = response.internalId?.takeIf { it.isNotBlank() },
    )
}

data class PosmosPresignedPut(
    val url: String,
    val method: String,
    val contentType: String,
    val contentLength: Long,
    val maxBytes: Long,
    val objectKey: String,
)
