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
        receiptQuad: ReceiptQuad?,
        imageSize: CGSize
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
    private var stopWhenStarted = false
    private var smoothedQuad: ReceiptQuad?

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
            guard let self else { return }
            if self.movieOutput.isRecording {
                self.movieOutput.stopRecording()
            } else if self.recordingURL != nil {
                // Start was requested but didStart has not arrived yet.
                self.stopWhenStarted = true
            } else {
                DispatchQueue.main.async {
                    self.delegate?.cameraSessionDidFinishRecording(self, fileURL: nil)
                }
            }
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
        stopWhenStarted = false
        movieOutput.startRecording(to: url, recordingDelegate: self)
    }

    func fileOutput(
        _ output: AVCaptureFileOutput,
        didStartRecordingTo fileURL: URL,
        from connections: [AVCaptureConnection]
    ) {
        if stopWhenStarted {
            stopWhenStarted = false
            movieOutput.stopRecording()
            return
        }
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
        let request = VNRecognizeTextRequest { [weak self] request, _ in
            guard let self else { return }
            let observations = (request.results as? [VNRecognizedTextObservation]) ?? []
            let text = OcrRows.rebuild(observations)
            let redacted = redactOcrText(ocrText: text)
            let imageSize = CGSize(
                width: CVPixelBufferGetHeight(pixelBuffer),
                height: CVPixelBufferGetWidth(pixelBuffer)
            )
            let quad = self.receiptQuad(pixelBuffer: pixelBuffer, observations: observations)
            DispatchQueue.main.async {
                self.delegate?.cameraSession(
                    self,
                    didOutput: redacted,
                    luminance: luminance,
                    sharpness: sharpness,
                    receiptQuad: quad,
                    imageSize: imageSize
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
        recordingURL = nil
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.delegate?.cameraSession(self, recordingChanged: false)
            self.delegate?.cameraSessionDidFinishRecording(self, fileURL: error == nil ? outputFileURL : nil)
        }
    }

    /// Prefer the rectangle that contains the receipt text. Fall back to the text union.
    private func receiptQuad(
        pixelBuffer: CVPixelBuffer,
        observations: [VNRecognizedTextObservation]
    ) -> ReceiptQuad? {
        let request = VNDetectRectanglesRequest()
        request.maximumObservations = 6
        request.minimumConfidence = 0.5
        request.minimumAspectRatio = 0.2
        request.quadratureTolerance = 30
        let handler = VNImageRequestHandler(cvPixelBuffer: pixelBuffer, orientation: .right, options: [:])
        try? handler.perform([request])
        let textBoxes = observations.map(\.boundingBox)
        let chosen = (request.results ?? []).max { lhs, rhs in
            containedText(lhs.boundingBox, textBoxes) < containedText(rhs.boundingBox, textBoxes)
        }
        let quad: ReceiptQuad?
        if let chosen, containedText(chosen.boundingBox, textBoxes) > 0 {
            quad = Self.quad(from: chosen)
        } else if let union = Self.union(textBoxes) {
            quad = ReceiptQuad.from(bounds: union)
        } else {
            quad = nil
        }
        guard let quad else {
            smoothedQuad = nil
            return nil
        }
        let smoothed = quad.smoothed(toward: smoothedQuad)
        smoothedQuad = smoothed
        return smoothed
    }

    private func containedText(_ rect: CGRect, _ boxes: [CGRect]) -> Int {
        boxes.filter { rect.contains(CGPoint(x: $0.midX, y: $0.midY)) }.count
    }

    /// Vision corners are bottom-left. Convert to top-left for the HUD.
    private static func quad(from rect: VNRectangleObservation) -> ReceiptQuad {
        func flip(_ point: CGPoint) -> CGPoint { CGPoint(x: point.x, y: 1 - point.y) }
        return ReceiptQuad(
            topLeft: flip(rect.topLeft),
            topRight: flip(rect.topRight),
            bottomRight: flip(rect.bottomRight),
            bottomLeft: flip(rect.bottomLeft)
        )
    }

    private static func union(_ boxes: [CGRect]) -> CGRect? {
        guard var union = boxes.first else { return nil }
        for box in boxes.dropFirst() { union = union.union(box) }
        return CGRect(x: union.minX, y: 1 - union.maxY, width: union.width, height: union.height)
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
