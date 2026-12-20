package za.posmos.sdk

/**
 * Runtime configuration supplied by the host app.
 * Terminal allow-lists and webhook secrets are never compiled into the SDK.
 */
data class PosmosScannerConfig(
    val apiBaseUrl: String,
    val apiToken: String,
    val hmacSecret: String,
    val profileId: String = "emv-thermal-v1",
)

data class PosmosClientConfig(
    val videoUploadEnabled: Boolean,
    val faultReportEnabled: Boolean,
    val maxReceiptAgeHours: Int,
)
