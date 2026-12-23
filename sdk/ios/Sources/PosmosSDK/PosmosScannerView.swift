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
                PosmosHUDView(state: model.hudState, recording: model.isRecording)
            }
        }
        .onAppear { model.start() }
        .onDisappear { model.stop() }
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
        prompt: "Point at till receipt",
        receiptLocked: false,
        parsedReceipt: nil
    )
    @Published var completion: PosmosScanResult?
    @Published var isRecording = false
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
                DispatchQueue.main.async {
                    self.isRecording = true
                }
            } catch {
                DispatchQueue.main.async { self.completion = .failed }
            }
        }
        Task {
            self.clientConfig = try? await client.fetchConfig()
            if self.clientConfig?.videoUploadEnabled != true {
                await MainActor.run {
                    self.camera.stopRecording()
                    self.isRecording = false
                }
            }
        }
    }

    func stop() {
        camera.stopRecording()
        camera.stop()
    }

    func cameraSession(_ session: CameraSession, didOutput ocrText: String, luminance: Float, sharpness: Float) {
        camera.setTorch(enabled: hudState.torchRecommended)
        let input = ScanFrameInput(
            ocrText: ocrText,
            meanLuminance: luminance,
            receiptLeft: 0.22,
            receiptTop: 0.18,
            receiptRight: 0.78,
            receiptBottom: 0.86,
            curlScore: 0.1,
            sharpness: sharpness
        )
        guard let state = try? engine.processFrame(input: input) else { return }
        hudState = state
        camera.setTorch(enabled: state.torchRecommended)
        if state.receiptLocked, let receipt = state.parsedReceipt, !submitting {
            submitting = true
            pendingReceipt = receipt
            if isRecording {
                camera.stopRecording()
            } else {
                Task { await submit(receipt) }
            }
        }
    }

    func cameraSessionDidFinishRecording(_ session: CameraSession, fileURL: URL?) {
        recordedVideo = fileURL
        isRecording = false
        if let receipt = pendingReceipt {
            pendingReceipt = nil
            Task { await submit(receipt) }
        }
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
            await MainActor.run { completion = response.scanResult }
        } catch {
            await MainActor.run { completion = .failed }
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
