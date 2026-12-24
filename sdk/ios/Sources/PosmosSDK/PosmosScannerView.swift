import AVFoundation
import SwiftUI
import UIKit

/// Drop-in SwiftUI scanner. Host apps embed this view; Phase 2 wraps it in a standalone app.
public struct PosmosScannerView: View {
    private let config: PosmosScannerConfig
    private let onFinished: (PosmosScanResult) -> Void

    @StateObject private var model: ScannerModel

    /// `onFinished` receives the scan outcome and the server-issued `internalId`.
    /// The completion UI still shows only Done / Duplicate / Rejected and OK.
    public init(config: PosmosScannerConfig, onFinished: @escaping (PosmosScanResult) -> Void) {
        self.config = config
        self.onFinished = onFinished
        _model = StateObject(wrappedValue: ScannerModel(config: config))
    }

    public var body: some View {
        ZStack {
            PosmosTheme.background.ignoresSafeArea()
            CameraPreview(session: model.camera.captureSession)
                .ignoresSafeArea()
            if let result = model.completion {
                PosmosCompletionView(
                    result: result,
                    canReportFault: model.clientConfig?.faultReportEnabled == true,
                    onOK: {
                        onFinished(result)
                    },
                    onReportFault: {
                        model.beginFaultReport()
                    }
                )
            } else {
                PosmosHUDView(
                    state: model.hudState,
                    recording: model.isRecording,
                    receiptQuad: model.receiptQuad,
                    imageSize: model.imageSize
                )
            }
        }
        .onAppear {
            ScreenWake.begin()
            model.start()
        }
        .onDisappear {
            model.stop()
            ScreenWake.end()
        }
        .onReceive(NotificationCenter.default.publisher(for: UIApplication.didEnterBackgroundNotification)) { _ in
            ScreenWake.enterBackground()
            model.enterBackground()
        }
        .onReceive(NotificationCenter.default.publisher(for: UIApplication.willEnterForegroundNotification)) { _ in
            ScreenWake.enterForeground()
            model.enterForeground()
        }
        .sheet(isPresented: $model.showFaultCamera) {
            FaultPhotoPicker { image in
                model.submitFault(photo: image)
            }
        }
    }
}

/// UIKit wrapper for hosts that are not using SwiftUI.
public final class PosmosScannerViewController: UIViewController {
    private let config: PosmosScannerConfig
    private let onFinished: (PosmosScanResult) -> Void

    /// `onFinished` receives the scan outcome and the server-issued `internalId`.
    /// The completion UI still shows only Done / Duplicate / Rejected and OK.
    public init(config: PosmosScannerConfig, onFinished: @escaping (PosmosScanResult) -> Void) {
        self.config = config
        self.onFinished = onFinished
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    public override func viewDidLoad() {
        super.viewDidLoad()
        let host = UIHostingController(rootView: PosmosScannerView(config: config, onFinished: onFinished))
        addChild(host)
        host.view.frame = view.bounds
        host.view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.addSubview(host.view)
        host.didMove(toParent: self)
    }
}

final class ScannerModel: NSObject, ObservableObject, CameraSessionDelegate {
    @Published var hudState = ScanFrameState(
        lockPercent: 0,
        fieldLocks: FieldLocks(
            dateTime: false, terminalId: false, uti: false, rrn: false,
            authCode: false, responseCode: false, totalAmountCents: false
        ),
        guidance: .closer,
        torchRecommended: false,
        needsMoreLight: false,
        prompt: "Point at till receipt",
        receiptLocked: false,
        parsedReceipt: nil
    )
    @Published var completion: PosmosScanResult?
    @Published var isRecording = false
    @Published var receiptQuad: ReceiptQuad?
    @Published var imageSize = CGSize(width: 1080, height: 1920)
    @Published var showFaultCamera = false
    @Published var clientConfig: PosmosClientConfig?

    let camera = CameraSession()
    private let engine = HudEngine()
    private let client: PosmosClient
    private var recordedVideo: URL?
    private var pendingReceipt: ParsedReceipt?
    private var submitting = false

    init(config: PosmosScannerConfig) {
        self.client = PosmosClient(config: config)
        super.init()
        camera.delegate = self
    }

    func start() {
        AVCaptureDevice.requestAccess(for: .video) { [weak self] granted in
            guard granted, let self else { return }
            do {
                try self.camera.configure()
                // start() begins recording only after the session is running.
                self.camera.start()
            } catch {
                DispatchQueue.main.async {
                    self.camera.setTorch(enabled: false)
                    self.completion = .failed
                }
            }
        }
        Task {
            // A failed config fetch must not hide REC or disable video.
            var config: PosmosClientConfig?
            for _ in 0..<3 where config == nil {
                config = try? await client.fetchConfig()
            }
            self.clientConfig = config
            if config?.videoUploadEnabled == false {
                await MainActor.run {
                    self.camera.stopRecording()
                }
            }
        }
    }

    func stop() {
        camera.setTorch(enabled: false)
        camera.stopRecording()
        camera.stop()
    }

    func enterBackground() {
        camera.setTorch(enabled: false)
    }

    func enterForeground() {
        guard completion == nil, !submitting else { return }
        camera.setTorch(enabled: hudState.torchRecommended)
    }

    func cameraSession(
        _ session: CameraSession,
        didOutput ocrText: String,
        luminance: Float,
        sharpness: Float,
        receiptQuad: ReceiptQuad?,
        imageSize: CGSize,
        ocrLines: [OcrLine]
    ) {
        self.receiptQuad = receiptQuad
        self.imageSize = imageSize
        let box = receiptQuad?.bounds ?? .zero
        let input = ScanFrameInput(
            ocrText: ocrText,
            meanLuminance: luminance,
            receiptLeft: Float(box.minX),
            receiptTop: Float(box.minY),
            receiptRight: Float(box.maxX),
            receiptBottom: Float(box.maxY),
            curlScore: 0.1,
            sharpness: sharpness,
            capturedAtMs: UInt64(CACurrentMediaTime() * 1000),
            ocrLines: ocrLines
        )
        guard let state = try? engine.processFrame(input: input) else {
            return
        }
        hudState = state
        if !state.receiptLocked, !submitting, completion == nil {
            camera.setTorch(enabled: state.torchRecommended)
        }
        #if DEBUG
        if state.lockPercent == 100 {
            print("posmos timing lock_percent=100")
        }
        #endif
        if state.receiptLocked, let receipt = state.parsedReceipt, !submitting {
            camera.setTorch(enabled: false)
            submitting = true
            pendingReceipt = receipt
            // REC is set only after recording really starts. Stop still submits once
            // if the lock arrives before that callback, or if recording never started.
            camera.stopRecording()
            DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { [weak self] in
                self?.submitPendingIfNeeded()
            }
        }
    }

    func cameraSession(_ session: CameraSession, recordingChanged isRecording: Bool) {
        self.isRecording = isRecording
    }

    func cameraSessionDidFinishRecording(_ session: CameraSession, fileURL: URL?) {
        recordedVideo = fileURL
        isRecording = false
        submitPendingIfNeeded()
    }

    private func submitPendingIfNeeded() {
        guard let receipt = pendingReceipt else { return }
        pendingReceipt = nil
        Task { await submit(receipt) }
    }

    func beginFaultReport() {
        showFaultCamera = true
    }

    func submitFault(photo: UIImage) {
        showFaultCamera = false
        guard clientConfig?.faultReportEnabled == true,
              let video = recordedVideo,
              let photoData = photo.jpegData(compressionQuality: 0.82)
        else { return }
        Task {
            do {
                let videoSize = (try? FileManager.default.attributesOfItem(atPath: video.path)[.size] as? NSNumber)?.intValue ?? 0
                let response = try await client.submitFault(videoBytes: videoSize, photoBytes: photoData.count)
                BackgroundUploader.shared.upload(fileURL: video, ticket: response.videoUpload)
                let photoURL = FileManager.default.temporaryDirectory.appendingPathComponent("posmos-fault.jpg")
                try photoData.write(to: photoURL)
                BackgroundUploader.shared.upload(fileURL: photoURL, ticket: response.photoUpload)
            } catch {
                // Fault upload failures stay silent; the operator already saw Rejected.
            }
        }
    }

    private func submit(_ receipt: ParsedReceipt) async {
        let videoSize: Int? = {
            guard let recordedVideo else { return nil }
            return (try? FileManager.default.attributesOfItem(atPath: recordedVideo.path)[.size] as? NSNumber)?.intValue
        }()
        do {
            let response = try await client.submitScan(receipt, videoBytes: videoSize)
            if let ticket = response.videoUpload, let recordedVideo {
                BackgroundUploader.shared.upload(fileURL: recordedVideo, ticket: ticket)
            }
            await MainActor.run {
                camera.setTorch(enabled: false)
                completion = response.scanResult
            }
        } catch {
            await MainActor.run {
                camera.setTorch(enabled: false)
                completion = .failed
            }
        }
    }
}

struct CameraPreview: UIViewRepresentable {
    let session: AVCaptureSession

    func makeUIView(context: Context) -> PreviewView {
        let view = PreviewView()
        view.previewLayer.session = session
        view.previewLayer.videoGravity = .resizeAspectFill
        return view
    }

    func updateUIView(_ uiView: PreviewView, context: Context) {}

    final class PreviewView: UIView {
        override class var layerClass: AnyClass { AVCaptureVideoPreviewLayer.self }
        var previewLayer: AVCaptureVideoPreviewLayer { layer as! AVCaptureVideoPreviewLayer }
    }
}

struct FaultPhotoPicker: UIViewControllerRepresentable {
    let onImage: (UIImage) -> Void

    func makeUIViewController(context: Context) -> UIImagePickerController {
        let picker = UIImagePickerController()
        picker.sourceType = .camera
        picker.cameraCaptureMode = .photo
        picker.delegate = context.coordinator
        return picker
    }

    func updateUIViewController(_ uiViewController: UIImagePickerController, context: Context) {}

    func makeCoordinator() -> Coordinator { Coordinator(onImage: onImage) }

    final class Coordinator: NSObject, UINavigationControllerDelegate, UIImagePickerControllerDelegate {
        let onImage: (UIImage) -> Void
        init(onImage: @escaping (UIImage) -> Void) { self.onImage = onImage }
        func imagePickerController(
            _ picker: UIImagePickerController,
            didFinishPickingMediaWithInfo info: [UIImagePickerController.InfoKey: Any]
        ) {
            if let image = info[.originalImage] as? UIImage {
                onImage(image)
            }
            picker.dismiss(animated: true)
        }
    }
}
