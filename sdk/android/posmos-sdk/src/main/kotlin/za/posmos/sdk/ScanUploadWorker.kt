package za.posmos.sdk

import android.content.Context
import androidx.work.CoroutineWorker
import androidx.work.Data
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.asRequestBody
import java.io.File
import java.util.concurrent.TimeUnit

/**
 * Background PUT of scan / fault media. Survives the operator tapping OK
 * and leaving the app. Video is captured without audio.
 */
class ScanUploadWorker(
    context: Context,
    params: WorkerParameters,
) : CoroutineWorker(context, params) {
    override suspend fun doWork(): Result {
        val path = inputData.getString(KEY_PATH) ?: return Result.failure()
        val url = inputData.getString(KEY_URL) ?: return Result.failure()
        val contentType = inputData.getString(KEY_TYPE) ?: return Result.failure()
        val file = File(path)
        if (!file.exists()) return Result.failure()

        val client = OkHttpClient.Builder()
            .callTimeout(5, TimeUnit.MINUTES)
            .build()
        val request = Request.Builder()
            .url(url)
            .put(file.asRequestBody(contentType.toMediaType()))
            .header("Content-Type", contentType)
            .build()
        return try {
            client.newCall(request).execute().use { response ->
                if (response.isSuccessful) Result.success() else Result.retry()
            }
        } catch (_: Exception) {
            Result.retry()
        }
    }

    companion object {
        const val KEY_PATH = "path"
        const val KEY_URL = "url"
        const val KEY_TYPE = "content_type"

        fun enqueue(context: Context, file: File, ticket: PosmosPresignedPut) {
            val data = Data.Builder()
                .putString(KEY_PATH, file.absolutePath)
                .putString(KEY_URL, ticket.url)
                .putString(KEY_TYPE, ticket.contentType)
                .build()
            val request = OneTimeWorkRequestBuilder<ScanUploadWorker>()
                .setInputData(data)
                .build()
            WorkManager.getInstance(context).enqueue(request)
        }
    }
}
