package za.posmos.sdk

import android.Manifest
import android.content.pm.PackageManager
import android.util.Size
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.camera.core.Camera
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageCapture
import androidx.camera.core.ImageCaptureException
import androidx.camera.core.ImageProxy
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.video.FileOutputOptions
import androidx.camera.video.Quality
import androidx.camera.video.QualitySelector
import androidx.camera.video.Recorder
import androidx.camera.video.Recording
import androidx.camera.video.VideoCapture
import androidx.camera.video.VideoRecordEvent
import androidx.camera.view.PreviewView
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLifecycleOwner
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import com.google.mlkit.vision.common.InputImage
import com.google.mlkit.vision.text.TextRecognition
import com.google.mlkit.vision.text.latin.TextRecognizerOptions
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.posmos_core.HudEngine
import uniffi.posmos_core.ScanFrameInput
import uniffi.posmos_core.ScanFrameState
import uniffi.posmos_core.redactOcrText
import java.io.File
import java.util.concurrent.Executors

/**
 * Drop-in Compose scanner. Video is recorded without audio; there is no
 * microphone permission and no on-screen torch control.
 *
 * [onFinished] is invoked after the operator taps OK with the scan
 * [PosmosScanResult], including the server-issued [PosmosScanResult.internalId]
 * when the backend returned one. The completion screen never displays that id.
 */
@Composable
fun PosmosScannerView(
    config: PosmosScannerConfig,
    onFinished: (PosmosScanResult) -> Unit,
) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val scope = rememberCoroutineScope()
    val client = remember { PosmosClient(config) }
    val engine = remember { HudEngine() }
    val recognizer = remember { TextRecognition.getClient(TextRecognizerOptions.DEFAULT_OPTIONS) }
    val analysisExecutor = remember { Executors.newSingleThreadExecutor() }

    var hud by remember {
        mutableStateOf(
            ScanFrameState(
                lockPercent = 0.toUByte(),
                fieldLocks = uniffi.posmos_core.FieldLocks(
                    dateTime = false,
                    terminalId = false,
                    uti = false,
                    rrn = false,
                    authCode = false,
                    responseCode = false,
                    totalAmountCents = false,
                ),
                guidance = uniffi.posmos_core.GuidanceArrow.CLOSER,
                torchRecommended = false,
                needsMoreLight = false,
                prompt = "Point at till receipt",
                receiptLocked = false,
                parsedReceipt = null,
            ),
        )
    }
    var completion by remember { mutableStateOf<PosmosScanResult?>(null) }
    var recording by remember { mutableStateOf(false) }
    var clientConfig by remember { mutableStateOf<PosmosClientConfig?>(null) }
    var camera by remember { mutableStateOf<Camera?>(null) }
    var torchApplied by remember { mutableStateOf(false) }
    var torchRequest by remember { mutableStateOf(0) }
    var lastTorchAttempt by remember { mutableStateOf(0L) }
    var lastTorchWanted by remember { mutableStateOf<Boolean?>(null) }
    fun setTorch(wanted: Boolean) {
        val bound = camera
        if (bound == null) {
            if (!wanted) {
                torchRequest += 1
                torchApplied = false
            }
            return
        }
        if (!bound.cameraInfo.hasFlashUnit()) return
        if (torchApplied == wanted) return
        val now = android.os.SystemClock.elapsedRealtime()
        val elapsed = if (lastTorchAttempt == 0L) Long.MAX_VALUE else now - lastTorchAttempt
        if (TorchSwitch.shouldDelay(wanted, lastTorchWanted, elapsed)) return
        if (wanted) {
            lastTorchAttempt = now
            lastTorchWanted = true
        } else {
            lastTorchWanted = false
        }
        torchRequest += 1
        val request = torchRequest
        val future = bound.cameraControl.enableTorch(wanted)
        future.addListener(
            {
                if (!TorchSwitch.isCurrent(request, torchRequest)) return@addListener
                val ok = runCatching { future.get() }.isSuccess
                if (ok) {
                    torchApplied = wanted
                } else {
                    val stillBound = camera
                    val torchOn = stillBound?.cameraInfo?.torchState?.value == androidx.camera.core.TorchState.ON
                    torchApplied = TorchSwitch.stateAfterFailure(stillBound != null, torchOn)
                }
            },
            ContextCompat.getMainExecutor(context),
        )
    }
    var videoFile by remember { mutableStateOf<File?>(null) }
    var activeRecording by remember { mutableStateOf<Recording?>(null) }
    var submitting by remember { mutableStateOf(false) }
    var imageCapture by remember { mutableStateOf<ImageCapture?>(null) }
    var receiptBox by remember { mutableStateOf<FloatArray?>(null) }
    var uprightWidth by remember { mutableStateOf(720f) }
    var uprightHeight by remember { mutableStateOf(1280f) }
    val activity = ScreenWake.findActivity(context)
    var wakeChanged by remember { mutableStateOf(false) }
    val lifecycleOwnerForWake = LocalLifecycleOwner.current

    val permission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { }

    LaunchedEffect(Unit) {
        if (ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA)
            != PackageManager.PERMISSION_GRANTED
        ) {
            permission.launch(Manifest.permission.CAMERA)
        }
        clientConfig = withContext(Dispatchers.IO) { runCatching { client.fetchConfig() }.getOrNull() }
    }

    DisposableEffect(lifecycleOwnerForWake) {
        val observer = androidx.lifecycle.LifecycleEventObserver { _, event ->
            val host = activity ?: return@LifecycleEventObserver
            if (event == androidx.lifecycle.Lifecycle.Event.ON_RESUME) {
                wakeChanged = ScreenWake.rememberChange(wakeChanged, ScreenWake.begin(host))
                if (completion == null && !submitting) {
                    setTorch(hud.torchRecommended)
                }
            } else if (event == androidx.lifecycle.Lifecycle.Event.ON_PAUSE) {
                ScreenWake.end(host, wakeChanged)
                wakeChanged = false
                setTorch(false)
            }
        }
        lifecycleOwnerForWake.lifecycle.addObserver(observer)
        activity?.let { wakeChanged = ScreenWake.rememberChange(wakeChanged, ScreenWake.begin(it)) }
        onDispose {
            lifecycleOwnerForWake.lifecycle.removeObserver(observer)
            activity?.let { ScreenWake.end(it, wakeChanged) }
            setTorch(false)
            activeRecording?.stop()
            engine.close()
            analysisExecutor.shutdown()
            recognizer.close()
        }
    }

    Box(
        Modifier
            .fillMaxSize()
            .background(PosmosTheme.Background),
    ) {
        AndroidView(
            modifier = Modifier.fillMaxSize(),
            factory = { ctx ->
                val previewView = PreviewView(ctx)
                val providerFuture = ProcessCameraProvider.getInstance(ctx)
                providerFuture.addListener({
                    val provider = providerFuture.get()
                    val preview = Preview.Builder().build().also {
                        it.setSurfaceProvider(previewView.surfaceProvider)
                    }
                    val analysis = ImageAnalysis.Builder()
                        .setTargetResolution(Size(1280, 720))
                        .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
                        .build()
                    val capture = ImageCapture.Builder().build()
                    imageCapture = capture

                    val recorder = Recorder.Builder()
                        .setQualitySelector(QualitySelector.from(Quality.HD))
                        .build()
                    // Video only: do not call withAudioEnabled().
                    val videoCapture = VideoCapture.withOutput(recorder)

                    var lastOcrAt = 0L
                    analysis.setAnalyzer(analysisExecutor) { image ->
                        val now = android.os.SystemClock.elapsedRealtime()
                        if (now - lastOcrAt < 120L) {
                            image.close()
                            return@setAnalyzer
                        }
                        lastOcrAt = now
                        processFrame(
                            image = image,
                            engine = engine,
                            recognizer = recognizer,
                            callbackExecutor = analysisExecutor,
                            onState = { state, box, imageW, imageH ->
                                previewView.post {
                                    hud = state
                                    receiptBox = smoothBox(receiptBox, box)
                                    uprightWidth = imageW
                                    uprightHeight = imageH
                                    if (state.receiptLocked) {
                                        setTorch(false)
                                    } else if (completion == null && !submitting) {
                                        setTorch(state.torchRecommended)
                                    }
                                    if (state.receiptLocked && state.parsedReceipt != null && !submitting) {
                                        submitting = true
                                        activeRecording?.stop()
                                        val receipt = state.parsedReceipt!!
                                        scope.launch {
                                            completion = submitLockedScan(
                                                client = client,
                                                receipt = receipt,
                                                videoFile = videoFile,
                                                context = ctx,
                                            )
                                        }
                                    }
                                }
                            },
                        )
                    }

                    provider.unbindAll()
                    camera = provider.bindToLifecycle(
                        lifecycleOwner,
                        CameraSelector.DEFAULT_BACK_CAMERA,
                        preview,
                        analysis,
                        capture,
                        videoCapture,
                    )

                    if (clientConfig?.videoUploadEnabled != false) {
                        val file = File(ctx.cacheDir, "posmos-${System.currentTimeMillis()}.mp4")
                        videoFile = file
                        activeRecording = videoCapture.output
                            .prepareRecording(ctx, FileOutputOptions.Builder(file).build())
                            .start(ContextCompat.getMainExecutor(ctx)) { event ->
                                recording = event is VideoRecordEvent.Start
                                if (event is VideoRecordEvent.Finalize) {
                                    recording = false
                                }
                            }
                    }
                }, ContextCompat.getMainExecutor(ctx))
                previewView
            },
        )

        val result = completion
        if (result != null) {
            setTorch(false)
            PosmosCompletion(
                result = result,
                canReportFault = clientConfig?.faultReportEnabled == true,
                onOk = { onFinished(result) },
                onReportFault = {
                    val capture = imageCapture ?: return@PosmosCompletion
                    val photo = File(context.cacheDir, "posmos-fault.jpg")
                    capture.takePicture(
                        ImageCapture.OutputFileOptions.Builder(photo).build(),
                        ContextCompat.getMainExecutor(context),
                        object : ImageCapture.OnImageSavedCallback {
                            override fun onImageSaved(outputFileResults: ImageCapture.OutputFileResults) {
                                scope.launch(Dispatchers.IO) {
                                    val video = videoFile ?: return@launch
                                    runCatching {
                                        val response = client.submitFault(video.length(), photo.length())
                                        ScanUploadWorker.enqueue(context, video, response.videoUpload)
                                        ScanUploadWorker.enqueue(context, photo, response.photoUpload)
                                    }
                                }
                            }

                            override fun onError(exception: ImageCaptureException) = Unit
                        },
                    )
                },
            )
        } else {
            PosmosHud(
                state = hud,
                recording = recording,
                receiptBox = receiptBox,
                imageWidth = uprightWidth,
                imageHeight = uprightHeight,
            )
        }
    }
}

private fun processFrame(
    image: ImageProxy,
    engine: HudEngine,
    recognizer: com.google.mlkit.vision.text.TextRecognizer,
    callbackExecutor: java.util.concurrent.Executor,
    onState: (ScanFrameState, FloatArray?, Float, Float) -> Unit,
) {
    val media = image.image
    if (media == null) {
        image.close()
        return
    }
    val sharpness = blurScore(image)
    if (sharpness < 0.18f) {
        image.close()
        return
    }
    val input = InputImage.fromMediaImage(media, image.imageInfo.rotationDegrees)
    val luminance = meanLuminance(image)
    val closed = java.util.concurrent.atomic.AtomicBoolean(false)
    fun closeOnce() {
        val close = Runnable {
            if (closed.compareAndSet(false, true)) {
                image.close()
            }
        }
        try {
            callbackExecutor.execute(close)
        } catch (_: Exception) {
            close.run()
        }
    }
    try {
        recognizer.process(input)
        .addOnSuccessListener(callbackExecutor) { text ->
            val fragments = text.textBlocks.flatMap { block ->
                block.lines.mapNotNull { line ->
                    val box = line.boundingBox ?: return@mapNotNull null
                    val upright = uprightSize(image.width, image.height, image.imageInfo.rotationDegrees)
                    val width = upright.first.coerceAtLeast(1).toFloat()
                    val height = upright.second.coerceAtLeast(1).toFloat()
                    OcrFragment(
                        text = line.text,
                        left = box.left / width,
                        top = box.top / height,
                        right = box.right / width,
                        bottom = box.bottom / height,
                    )
                }
            }
            val rebuilt = if (fragments.isEmpty()) text.text else rebuildRows(fragments)
            val redacted = redactOcrText(rebuilt)
            val upright = uprightSize(image.width, image.height, image.imageInfo.rotationDegrees)
            val box = chooseReceiptBox(brightReceiptBox(image), textUnion(fragments))
            val lines = fragments.map { fragment ->
                uniffi.posmos_core.OcrLine(
                    text = fragment.text.replace(Regex("[0-9]"), ""),
                    top = fragment.top,
                    bottom = fragment.bottom,
                    left = fragment.left,
                    right = fragment.right,
                )
            }
            val state = runCatching {
                engine.processFrame(
                    ScanFrameInput(
                        ocrText = redacted,
                        meanLuminance = luminance,
                        receiptLeft = box?.get(0) ?: 0f,
                        receiptTop = box?.get(1) ?: 0f,
                        receiptRight = box?.get(2) ?: 0f,
                        receiptBottom = box?.get(3) ?: 0f,
                        curlScore = 0.1f,
                        sharpness = sharpness,
                        capturedAtMs = android.os.SystemClock.elapsedRealtime().toULong(),
                        ocrLines = lines,
                    ),
                )
            }.getOrNull()
            if (state != null) {
                onState(state, box, upright.first.toFloat(), upright.second.toFloat())
            }
            closeOnce()
        }
        .addOnFailureListener(callbackExecutor) { closeOnce() }
        .addOnCompleteListener(callbackExecutor) { closeOnce() }
    } catch (_: Exception) {
        closeOnce()
    }
}

/** Bright slip against a darker surround. Null when no compact region is found. */
private fun brightReceiptBox(image: ImageProxy): FloatArray? {
    val plane = image.planes.firstOrNull() ?: return null
    val buffer = plane.buffer
    val width = image.width
    val height = image.height
    val rotation = image.imageInfo.rotationDegrees
    val upright = uprightSize(width, height, rotation)
    val rowStride = plane.rowStride
    var minX = upright.first
    var minY = upright.second
    var maxX = 0
    var maxY = 0
    var hits = 0
    var y = 0
    while (y < height) {
        var x = 0
        while (x < width) {
            val value = buffer.get(y * rowStride + x).toInt() and 0xFF
            if (value > 170) {
                val point = uprightPoint(x.toFloat(), y.toFloat(), width, height, rotation)
                val ux = point.first.toInt()
                val uy = point.second.toInt()
                if (ux < minX) minX = ux
                if (uy < minY) minY = uy
                if (ux > maxX) maxX = ux
                if (uy > maxY) maxY = uy
                hits++
            }
            x += 8
        }
        y += 8
    }
    if (hits < 30 || maxX <= minX || maxY <= minY) return null
    return floatArrayOf(
        minX / upright.first.toFloat(),
        minY / upright.second.toFloat(),
        maxX / upright.first.toFloat(),
        maxY / upright.second.toFloat(),
    )
}

private fun textUnion(fragments: List<OcrFragment>): FloatArray? {
    if (fragments.isEmpty()) return null
    return floatArrayOf(
        fragments.minOf { it.left },
        fragments.minOf { it.top },
        fragments.maxOf { it.right },
        fragments.maxOf { it.bottom },
    )
}

private fun blurScore(image: ImageProxy): Float {
    val plane = image.planes.firstOrNull() ?: return 0.5f
    val buffer = plane.buffer
    val width = image.width
    val height = image.height
    val stride = plane.rowStride
    if (width < 5 || height < 5) return 0.5f
    var sum = 0.0
    var sumSq = 0.0
    var count = 0
    var y = 2
    while (y < height - 2) {
        var x = 2
        while (x < width - 2) {
            val center = buffer.get(y * stride + x).toInt() and 0xFF
            val lap = (buffer.get((y - 1) * stride + x).toInt() and 0xFF) +
                (buffer.get((y + 1) * stride + x).toInt() and 0xFF) +
                (buffer.get(y * stride + x - 1).toInt() and 0xFF) +
                (buffer.get(y * stride + x + 1).toInt() and 0xFF) -
                4 * center
            sum += lap
            sumSq += lap.toDouble() * lap
            count++
            x += 4
        }
        y += 4
    }
    if (count == 0) return 0.5f
    val mean = sum / count
    val variance = (sumSq / count - mean * mean).coerceAtLeast(0.0)
    return (variance / 180.0).coerceIn(0.0, 1.0).toFloat()
}

private fun meanLuminance(image: ImageProxy): Float {
    val plane = image.planes.firstOrNull() ?: return 0.5f
    val buffer = plane.buffer
    var total = 0L
    var count = 0
    val step = 16
    var i = 0
    while (i < buffer.remaining()) {
        total += buffer.get(i).toInt() and 0xFF
        count++
        i += step
    }
    return if (count == 0) 0.5f else (total.toFloat() / count) / 255f
}

private suspend fun submitLockedScan(
    client: PosmosClient,
    receipt: uniffi.posmos_core.ParsedReceipt,
    videoFile: File?,
    context: android.content.Context,
): PosmosScanResult = withContext(Dispatchers.IO) {
    try {
        val response = client.submitScan(receipt, videoFile?.length())
        if (response.videoUpload != null && videoFile != null) {
            ScanUploadWorker.enqueue(context, videoFile, response.videoUpload)
        }
        scanResultFromSubmit(response)
    } catch (_: Exception) {
        PosmosScanResult.failed()
    }
}
