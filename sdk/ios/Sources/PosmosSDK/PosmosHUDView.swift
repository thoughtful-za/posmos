import SwiftUI

struct PosmosHUDView: View {
    let state: ScanFrameState
    let recording: Bool
    var receiptBox: CGRect? = nil

    var body: some View {
        ZStack {
            ReceiptCorners(box: receiptBox)
            VStack(spacing: 18) {
                if !state.prompt.isEmpty {
                    Text(state.prompt)
                        .font(.headline)
                        .foregroundStyle(.white)
                        .padding(.horizontal, 16)
                        .padding(.vertical, 8)
                        .background(PosmosTheme.surface.opacity(0.85))
                        .clipShape(Capsule())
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
        .animation(.easeInOut(duration: 0.8).repeatForever(autoreverses: true), value: pulse)
    }

    @State private var pulse = false

    private var arrowSymbol: String {
        switch state.guidance {
        case .up: return "arrow.up"
        case .down: return "arrow.down"
        case .left: return "arrow.left"
        case .right: return "arrow.right"
        case .flatten: return "rectangle.compress.vertical"
        case .closer: return "arrow.up.left.and.arrow.down.right"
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
    let box: CGRect?

    var body: some View {
        GeometryReader { proxy in
            let rect = mappedRect(in: proxy.size)
            Path { path in
                let length: CGFloat = 28
                let corners = [
                    (CGPoint(x: rect.minX, y: rect.minY), CGPoint(x: 1, y: 0), CGPoint(x: 0, y: 1)),
                    (CGPoint(x: rect.maxX, y: rect.minY), CGPoint(x: -1, y: 0), CGPoint(x: 0, y: 1)),
                    (CGPoint(x: rect.minX, y: rect.maxY), CGPoint(x: 1, y: 0), CGPoint(x: 0, y: -1)),
                    (CGPoint(x: rect.maxX, y: rect.maxY), CGPoint(x: -1, y: 0), CGPoint(x: 0, y: -1)),
                ]
                for (origin, horizontal, vertical) in corners {
                    path.move(to: CGPoint(x: origin.x + horizontal.x * length, y: origin.y + horizontal.y * length))
                    path.addLine(to: origin)
                    path.addLine(to: CGPoint(x: origin.x + vertical.x * length, y: origin.y + vertical.y * length))
                }
            }
            .stroke(PosmosTheme.sky, lineWidth: 4)
        }
        .allowsHitTesting(false)
    }

    private func mappedRect(in size: CGSize) -> CGRect {
        let normalized = box ?? CGRect(x: 0.22, y: 0.18, width: 0.56, height: 0.68)
        return CGRect(
            x: normalized.minX * size.width,
            y: normalized.minY * size.height,
            width: normalized.width * size.width,
            height: normalized.height * size.height
        )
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
