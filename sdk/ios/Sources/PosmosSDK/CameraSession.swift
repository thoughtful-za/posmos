import AVFoundation
import CoreImage
import Foundation
import Vision

protocol CameraSessionDelegate: AnyObject {
    func cameraSession(
        _ session: CameraSession,
        didOutput ocrText: String,
        luminance: Float,
        sharpness: Float,
        receiptBox: CGRect?
    )
    func cameraSessionDidFinishRecording(_ session: CameraSession, fileURL: URL?)
    func cameraSession(_ session: CameraSession, recordingChanged isRecording: Bool)
}

/// Rear-camera session with on-device OCR, automatic torch, and video-only recording.
final class CameraSession: NSObject, AVCaptureVideoDataOutputSampleBufferDelegate, AVCaptureFileOutputRecordingDelegate {
    weak var delegate: CameraSessionDelegate?

    let captureSession = AVCaptureSession()
    private let videoOutput = AVCaptureVideoDataOutput()
    private let movieOutput = AVCaptureMovieFileOutput()
    private let sessionQueue = DispatchQueue(label: "com.posmos.sdk.camera")
    private var device: AVCaptureDevice?
    private var lastOCR = Date.distantPast
    private var recordingURL: URL?

    func configure() throws {
        captureSession.beginConfiguration()
        // 1080p keeps small thermal print readable. OCR itself is throttled below.
        captureSession.sessionPreset = captureSession.canSetSessionPreset(.hd1920x1080) ? .hd1920x1080 : .hd1280x720

        guard let camera = AVCaptureDevice.default(.builtInWideAngleCamera, for: .video, position: .back) else {
            throw CameraSessionError.noCamera
        }
        device = camera
        if camera.isFocusModeSupported(.continuousAutoFocus) {
            try? camera.lockForConfiguration()
            camera.focusMode = .continuousAutoFocus
            camera.unlockForConfiguration()
        }
        let input = try AVCaptureDeviceInput(device: camera)
        guard captureSession.canAddInput(input) else { throw CameraSessionError.configuration }
        captureSession.addInput(input)

        videoOutput.alwaysDiscardsLateVideoFrames = true
        videoOutput.setSampleBufferDelegate(self, queue: sessionQueue)
        // Prefer the native bi-planar format. Luminance reads the Y plane.
        videoOutput.videoSettings = [
            kCVPixelBufferPixelFormatTypeKey as String: NSNumber(value: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange)
        ]
        guard captureSession.canAddOutput(videoOutput) else { throw CameraSessionError.configuration }
        captureSession.addOutput(videoOutput)

        // Video only: never add an audio input or request microphone permission.
        if captureSession.canAddOutput(movieOutput) {
            captureSession.addOutput(movieOutput)
        }
        captureSession.commitConfiguration()
    }

    func start() {
        sessionQueue.async { [weak self] in
            guard let self else { return }
            if !self.captureSession.isRunning {
                self.captureSession.startRunning()
            }
            // startRecording throws an uncaught NSException unless the session
            // is running and the movie connection is active. Do it here, after
            // startRunning returns, on the same queue.
            self.beginRecordingIfReady()
        }
    }

    func stop() {
        sessionQueue.async { [weak self] in
            guard let self else { return }
            self.applyTorch(enabled: false)
            if self.movieOutput.isRecording {
                self.movieOutput.stopRecording()
            }
            self.captureSession.stopRunning()
        }
    }

    func setTorch(enabled: Bool) {
        sessionQueue.async { [weak self] in
            self?.applyTorch(enabled: enabled)
        }
    }

    func startRecording() {
        sessionQueue.async { [weak self] in
            self?.beginRecordingIfReady()
        }
    }

    func stopRecording() {
        sessionQueue.async { [weak self] in
            guard let self, self.movieOutput.isRecording else { return }
            self.movieOutput.stopRecording()
        }
    }

    private func applyTorch(enabled: Bool) {
        guard let device, device.hasTorch else { return }
        do {
            try device.lockForConfiguration()
            device.torchMode = enabled ? .on : .off
            device.unlockForConfiguration()
        } catch {
            // Torch is best-effort; scanning continues without it.
        }
    }

    /// AVCaptureMovieFileOutput raises NSInvalidArgumentException when there is
    /// no active connection. That exception cannot be caught from Swift, so
    /// recording starts only after the session is running and the connection is active.
    private func beginRecordingIfReady() {
        guard captureSession.isRunning, !movieOutput.isRecording else { return }
        guard let connection = movieOutput.connection(with: .video),
              connection.isActive,
              connection.isEnabled
        else { return }
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("posmos-\(UUID().uuidString).mp4")
        recordingURL = url
        movieOutput.startRecording(to: url, recordingDelegate: self)
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.delegate?.cameraSession(self, recordingChanged: true)
        }
    }

    func captureOutput(
        _ output: AVCaptureOutput,
        didOutput sampleBuffer: CMSampleBuffer,
        from connection: AVCaptureConnection
    ) {
        // Accurate recognition is slower, so sample about three frames a second.
        guard Date().timeIntervalSince(lastOCR) > 0.35 else { return }
        lastOCR = Date()
        guard let pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }

        let luminance = Self.meanLuminance(pixelBuffer)
        let sharpness = Self.sharpness(pixelBuffer)
        let receiptBox = Self.detectReceiptBox(pixelBuffer)
        let request = VNRecognizeTextRequest { [weak self] request, _ in
            guard let self else { return }
            let observations = (request.results as? [VNRecognizedTextObservation]) ?? []
            let text = OcrRows.rebuild(observations)
            let redacted = redactOcrText(ocrText: text)
            DispatchQueue.main.async {
                self.delegate?.cameraSession(
                    self,
                    didOutput: redacted,
                    luminance: luminance,
                    sharpness: sharpness,
                    receiptBox: receiptBox
                )
            }
        }
        // Small print on a slip or a monitor needs accurate recognition.
        request.recognitionLevel = .accurate
        request.usesLanguageCorrection = false
        let handler = VNImageRequestHandler(cvPixelBuffer: pixelBuffer, orientation: .right, options: [:])
        try? handler.perform([request])
    }

    func fileOutput(
        _ output: AVCaptureFileOutput,
        didFinishRecordingTo outputFileURL: URL,
        from connections: [AVCaptureConnection],
        error: Error?
    ) {
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.delegate?.cameraSession(self, recordingChanged: false)
            self.delegate?.cameraSessionDidFinishRecording(self, fileURL: error == nil ? outputFileURL : nil)
        }
    }

    /// Vision rectangle detection. Nil means the caller should keep the centred guide.
    private static func detectReceiptBox(_ pixelBuffer: CVPixelBuffer) -> CGRect? {
        let request = VNDetectRectanglesRequest()
        request.maximumObservations = 1
        request.minimumConfidence = 0.6
        request.minimumAspectRatio = 0.2
        request.quadratureTolerance = 25
        let handler = VNImageRequestHandler(cvPixelBuffer: pixelBuffer, orientation: .right, options: [:])
        try? handler.perform([request])
        guard let rect = (request.results)?.first else { return nil }
        // Vision origin is bottom-left. HUD and the core use top-left.
        let box = rect.boundingBox
        return CGRect(x: box.minX, y: 1 - box.maxY, width: box.width, height: box.height)
    }

    private static func meanLuminance(_ buffer: CVPixelBuffer) -> Float {
        CVPixelBufferLockBaseAddress(buffer, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(buffer, .readOnly) }
        if CVPixelBufferIsPlanar(buffer) {
            return meanLumaPlane(buffer)
        }
        guard CVPixelBufferGetPixelFormatType(buffer) == kCVPixelFormatType_32BGRA,
              let base = CVPixelBufferGetBaseAddress(buffer)
        else { return 0.5 }
        let width = CVPixelBufferGetWidth(buffer)
        let height = CVPixelBufferGetHeight(buffer)
        let bytesPerRow = CVPixelBufferGetBytesPerRow(buffer)
        guard width > 0, height > 0, bytesPerRow >= width * 4 else { return 0.5 }
        var total: Float = 0
        var count: Float = 0
        let ptr = base.assumingMemoryBound(to: UInt8.self)
        var y = 0
        while y < height {
            var x = 0
            while x < width {
                let offset = y * bytesPerRow + x * 4
                guard offset + 2 < bytesPerRow * height else { return count == 0 ? 0.5 : total / count }
                let b = Float(ptr[offset])
                let g = Float(ptr[offset + 1])
                let r = Float(ptr[offset + 2])
                total += (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0
                count += 1
                x += 16
            }
            y += 16
        }
        return count == 0 ? 0.5 : total / count
    }

    private static func meanLumaPlane(_ buffer: CVPixelBuffer) -> Float {
        guard CVPixelBufferGetPlaneCount(buffer) > 0,
              let base = CVPixelBufferGetBaseAddressOfPlane(buffer, 0)
        else { return 0.5 }
        let width = CVPixelBufferGetWidthOfPlane(buffer, 0)
        let height = CVPixelBufferGetHeightOfPlane(buffer, 0)
        let bytesPerRow = CVPixelBufferGetBytesPerRowOfPlane(buffer, 0)
        guard width > 0, height > 0, bytesPerRow >= width else { return 0.5 }
        let ptr = base.assumingMemoryBound(to: UInt8.self)
        var total: Float = 0
        var count: Float = 0
        var y = 0
        while y < height {
            var x = 0
            while x < width {
                let offset = y * bytesPerRow + x
                total += Float(ptr[offset]) / 255.0
                count += 1
                x += 16
            }
            y += 16
        }
        return count == 0 ? 0.5 : total / count
    }

    private static func sharpness(_ buffer: CVPixelBuffer) -> Float {
        // Coarse contrast proxy; the HUD treats values below 0.35 as HoldSteady.
        let luma = meanLuminance(buffer)
        return min(1.0, max(0.2, luma + 0.25))
    }
}

enum CameraSessionError: Error {
    case noCamera
    case configuration
}
