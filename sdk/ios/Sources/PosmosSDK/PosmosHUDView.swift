import SwiftUI
import UIKit

struct PosmosHUDView: View {
    let state: ScanFrameState
    let recording: Bool
    var receiptQuad: ReceiptQuad? = nil
    var imageSize: CGSize = CGSize(width: 1080, height: 1920)

    var body: some View {
        ZStack {
            ReceiptCorners(quad: receiptQuad, imageSize: imageSize)
            VStack(spacing: 18) {
                if let hint = hintText {
                    Text(hint)
                        .font(.headline)
                        .foregroundStyle(.white)
                        .padding(.horizontal, 16)
                        .padding(.vertical, 8)
                        .background(PosmosTheme.surface.opacity(0.85))
                        .clipShape(Capsule())
                        .accessibilityAddTraits(.isStaticText)
                }

                Image(systemName: arrowSymbol)
                    .font(.system(size: 54, weight: .semibold))
                    .foregroundStyle(PosmosTheme.sky)
                    .opacity(state.guidance == .locked ? 0.0 : 1.0)

                Text("\(state.lockPercent)%")
                    .font(.system(size: 64, weight: .bold, design: .rounded))
                    .foregroundStyle(.white)

                HStack(spacing: 10) {
                    ForEach(0..<7, id: \.self) { index in
                        Circle()
                            .fill(dotLocked(index) ? PosmosTheme.success : PosmosTheme.indigoSoft.opacity(0.35))
                            .frame(width: 12, height: 12)
                    }
                }
            }

            if recording {
                VStack {
                    HStack {
                        Spacer()
                        HStack(spacing: 6) {
                            Circle()
                                .fill(PosmosTheme.danger)
                                .frame(width: 10, height: 10)
                                .opacity(pulse ? 1 : 0.25)
                            Text("REC")
                                .font(.caption.weight(.bold))
                                .foregroundStyle(PosmosTheme.danger)
                        }
                        .padding(10)
                    }
                    Spacer()
                }
                .padding()
            }
        }
        .onAppear { pulse = true }
        .onChange(of: state.needsMoreLight) { needed in
            if needed {
                UIAccessibility.post(notification: .announcement, argument: "Move to a brighter place")
            }
        }
        .animation(.easeInOut(duration: 0.8).repeatForever(autoreverses: true), value: pulse)
    }

    @State private var pulse = false

    private var hintText: String? {
        if state.needsMoreLight {
            return "Move to a brighter place"
        }
        if state.prompt.isEmpty {
            return nil
        }
        return state.prompt
    }

    private var arrowSymbol: String {
        switch state.guidance {
        case .up: return "arrow.up"
        case .down: return "arrow.down"
        case .left: return "arrow.left"
        case .right: return "arrow.right"
        case .flatten: return "rectangle.compress.vertical"
        case .closer: return "arrow.up.left.and.arrow.down.right"
        case .back: return "arrow.down.right.and.arrow.up.left"
        case .holdSteady: return "viewfinder"
        case .locked: return "checkmark.circle"
        }
    }

    private func dotLocked(_ index: Int) -> Bool {
        switch index {
        case 0: return state.fieldLocks.dateTime
        case 1: return state.fieldLocks.terminalId
        case 2: return state.fieldLocks.uti
        case 3: return state.fieldLocks.rrn
        case 4: return state.fieldLocks.authCode
        case 5: return state.fieldLocks.responseCode
        default: return state.fieldLocks.totalAmountCents
        }
    }
}

/// Blue corners follow the detected receipt. A missing box keeps the centred guide.
struct ReceiptCorners: View {
    let quad: ReceiptQuad?
    let imageSize: CGSize

    var body: some View {
        GeometryReader { proxy in
            let corners = mappedCorners(in: proxy.size)
            Path { path in
                let length: CGFloat = 28
                let pairs = [
                    (corners.topLeft, corners.topRight, corners.bottomLeft),
                    (corners.topRight, corners.topLeft, corners.bottomRight),
                    (corners.bottomRight, corners.bottomLeft, corners.topRight),
                    (corners.bottomLeft, corners.bottomRight, corners.topLeft),
                ]
                for (origin, alongA, alongB) in pairs {
                    path.move(to: point(from: origin, toward: alongA, length: length))
                    path.addLine(to: origin)
                    path.addLine(to: point(from: origin, toward: alongB, length: length))
                }
            }
            .stroke(PosmosTheme.sky, lineWidth: 4)
        }
        .allowsHitTesting(false)
    }

    private func mappedCorners(in size: CGSize) -> (topLeft: CGPoint, topRight: CGPoint, bottomRight: CGPoint, bottomLeft: CGPoint) {
        let source = quad ?? ReceiptQuad.from(bounds: CGRect(x: 0.22, y: 0.18, width: 0.56, height: 0.68))
        func map(_ point: CGPoint) -> CGPoint {
            PreviewMap.aspectFillPoint(normalized: point, imageSize: imageSize, viewSize: size)
        }
        return (map(source.topLeft), map(source.topRight), map(source.bottomRight), map(source.bottomLeft))
    }

    private func point(from origin: CGPoint, toward target: CGPoint, length: CGFloat) -> CGPoint {
        let dx = target.x - origin.x
        let dy = target.y - origin.y
        let distance = max(hypot(dx, dy), 1)
        return CGPoint(x: origin.x + dx / distance * length, y: origin.y + dy / distance * length)
    }
}

struct PosmosCompletionView: View {
    let result: PosmosScanResult
    let canReportFault: Bool
    let onOK: () -> Void
    let onReportFault: () -> Void

    var body: some View {
        VStack(spacing: 24) {
            Text(title)
                .font(.largeTitle.weight(.bold))
                .foregroundStyle(color)
            Button("OK", action: onOK)
                .font(.headline)
                .foregroundStyle(.white)
                .padding(.horizontal, 36)
                .padding(.vertical, 12)
                .background(PosmosTheme.indigo)
                .clipShape(Capsule())
            if canReportFault && result.outcome == .failed {
                Button("Report fault", action: onReportFault)
                    .foregroundStyle(PosmosTheme.amber)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(PosmosTheme.background)
    }

    private var title: String {
        switch result.outcome {
        case .done: return "Done"
        case .duplicate: return "Duplicate"
        case .rejected: return "Rejected"
        case .failed: return "Rejected"
        }
    }

    private var color: Color {
        switch result.outcome {
        case .done: return PosmosTheme.success
        case .duplicate: return PosmosTheme.amber
        case .rejected, .failed: return PosmosTheme.danger
        }
    }
}
