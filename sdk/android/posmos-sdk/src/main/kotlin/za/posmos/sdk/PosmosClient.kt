package za.posmos.sdk

import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject
import uniffi.posmos_core.ParsedReceipt
import java.util.concurrent.TimeUnit
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

class PosmosClient(
    private val config: PosmosScannerConfig,
    private val http: OkHttpClient = OkHttpClient.Builder()
        .callTimeout(20, TimeUnit.SECONDS)
        .build(),
) {
    fun fetchConfig(): PosmosClientConfig {
        val body = send("GET", "/v1/config", ByteArray(0))
        val json = JSONObject(body)
        return PosmosClientConfig(
            videoUploadEnabled = json.getBoolean("video_upload_enabled"),
            faultReportEnabled = json.getBoolean("fault_report_enabled"),
            maxReceiptAgeHours = json.getInt("max_receipt_age_hours"),
        )
    }

    fun submitScan(receipt: ParsedReceipt, videoBytes: Long?): ScanSubmitResponse {
        val payload = JSONObject()
            .put("date_time", receipt.dateTime)
            .put("terminal_id", receipt.terminalId)
            .put("uti", receipt.uti)
            .put("rrn", receipt.rrn)
            .put("auth_code", receipt.authCode)
            .put("response_code", receipt.responseCode)
            .put("total_amount_cents", receipt.totalAmountCents)
            .put("dedup_key", receipt.dedupKey)
            .put("profile_id", receipt.profileId)
        receipt.maskedPanLast4?.let { payload.put("masked_pan_last4", it) }
        receipt.tsn?.let { payload.put("tsn", it) }
        if (videoBytes != null && videoBytes > 0) {
            payload.put("video_content_type", "video/mp4")
            payload.put("video_content_length", videoBytes)
        }
        val json = JSONObject(send("POST", "/v1/scans", payload.toString().toByteArray()))
        return parseScanSubmitResponse(json)
    }

    fun submitFault(videoBytes: Long, photoBytes: Long): FaultSubmitResponse {
        val payload = JSONObject()
            .put("reason", "scan_failed")
            .put("video_content_type", "video/mp4")
            .put("video_content_length", videoBytes)
            .put("photo_content_type", "image/jpeg")
            .put("photo_content_length", photoBytes)
        val json = JSONObject(send("POST", "/v1/faults", payload.toString().toByteArray()))
        return FaultSubmitResponse(
            faultId = json.getString("fault_id"),
            videoUpload = json.getJSONObject("video_upload").toTicket(),
            photoUpload = json.getJSONObject("photo_upload").toTicket(),
        )
    }

    private fun send(method: String, path: String, body: ByteArray): String {
        val timestamp = (System.currentTimeMillis() / 1000L).toString()
        val builder = Request.Builder()
            .url(config.apiBaseUrl.trimEnd('/') + path)
            .header("Authorization", "Bearer ${config.apiToken}")
            .header("X-Posmos-Timestamp", timestamp)
            .header("X-Posmos-Signature", sign(config.hmacSecret, timestamp, method, path, body))
            .header("Content-Type", "application/json")
        if (method == "GET") {
            builder.get()
        } else {
            builder.method(method, body.toRequestBody("application/json".toMediaType()))
        }
        http.newCall(builder.build()).execute().use { response ->
            val text = response.body?.string().orEmpty()
            if (!response.isSuccessful) {
                throw PosmosClientException("request_failed")
            }
            return text
        }
    }

    companion object {
        fun sign(secret: String, timestamp: String, method: String, path: String, body: ByteArray): String {
            val mac = Mac.getInstance("HmacSHA256")
            mac.init(SecretKeySpec(secret.toByteArray(), "HmacSHA256"))
            mac.update(timestamp.toByteArray())
            mac.update("\n".toByteArray())
            mac.update(method.toByteArray())
            mac.update("\n".toByteArray())
            mac.update(path.toByteArray())
            mac.update("\n".toByteArray())
            mac.update(body)
            return mac.doFinal().joinToString("") { "%02x".format(it) }
        }
    }
}

data class ScanSubmitResponse(
    val outcome: String,
    val internalId: String?,
    val videoUpload: PosmosPresignedPut?,
    val paymentId: String? = null,
    val reason: String? = null,
)

internal fun parseScanSubmitResponse(json: JSONObject): ScanSubmitResponse {
    val rawId = json.opt("internal_id")
    val internalId = when (rawId) {
        null, JSONObject.NULL -> null
        else -> rawId.toString().ifBlank { null }
    }
    val paymentId = json.optString("payment_id").ifBlank { null }
    val reason = json.optString("reason").ifBlank { null }
    return ScanSubmitResponse(
        outcome = json.getString("outcome"),
        internalId = internalId ?: paymentId,
        videoUpload = json.optJSONObject("video_upload")?.toTicket(),
        paymentId = paymentId ?: internalId,
        reason = reason,
    )
}

data class FaultSubmitResponse(
    val faultId: String,
    val videoUpload: PosmosPresignedPut,
    val photoUpload: PosmosPresignedPut,
)

class PosmosClientException(message: String) : Exception(message)

private fun JSONObject.toTicket(): PosmosPresignedPut = PosmosPresignedPut(
    url = getString("url"),
    method = getString("method"),
    contentType = getString("content_type"),
    contentLength = getLong("content_length"),
    maxBytes = getLong("max_bytes"),
    objectKey = getString("object_key"),
)
