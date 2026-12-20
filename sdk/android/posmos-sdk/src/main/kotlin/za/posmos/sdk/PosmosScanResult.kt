package za.posmos.sdk

/** Completion states shown to the operator. Receipt fields are never displayed. */
enum class PosmosScanResult {
    Done,
    Duplicate,
    Rejected,
    Failed,
}

data class PosmosPresignedPut(
    val url: String,
    val method: String,
    val contentType: String,
    val contentLength: Long,
    val maxBytes: Long,
    val objectKey: String,
)
