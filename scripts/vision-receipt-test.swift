import AppKit
import Foundation
import Vision

// Renders the synthetic slip, runs Vision, rebuilds rows, and prints the text.
// The core assertion happens in the shell wrapper so this file stays host-side.

let receipt = """
EXAMPLE PTY LTD
18-12-2026            23:32:10
Terminal:          12345678
UTI:
11b5b3d2-7c4f-4aed-9461-
95b14c5dac36
RRN:           04AbCd001005
Auth Code:           123456
Response Code:           00
Total:             R 300.00
"""

func render(_ text: String, rotate: CGFloat, blur: Bool, contrast: CGFloat) -> CGImage {
    let size = NSSize(width: 700, height: 980)
    let image = NSImage(size: size)
    image.lockFocus()
    NSColor(white: blur ? 0.82 : 0.95, alpha: 1).setFill()
    NSRect(origin: .zero, size: size).fill()
    let style = NSMutableParagraphStyle()
    style.lineSpacing = 8
    let attrs: [NSAttributedString.Key: Any] = [
        .font: NSFont.monospacedSystemFont(ofSize: 22, weight: .medium),
        .foregroundColor: NSColor(white: contrast, alpha: 1),
        .paragraphStyle: style,
    ]
    let transform = NSAffineTransform()
    transform.translateX(by: size.width / 2, yBy: size.height / 2)
    transform.rotate(byDegrees: rotate)
    transform.translateX(by: -size.width / 2, yBy: -size.height / 2)
    transform.concat()
    (text as NSString).draw(in: NSRect(x: 36, y: 40, width: 630, height: 900), withAttributes: attrs)
    image.unlockFocus()
    var rect = NSRect(origin: .zero, size: size)
    return image.cgImage(forProposedRect: &rect, context: nil, hints: nil)!
}

func recognize(_ image: CGImage) -> String {
    let request = VNRecognizeTextRequest()
    request.recognitionLevel = .accurate
    request.usesLanguageCorrection = false
    let handler = VNImageRequestHandler(cgImage: image, options: [:])
    try? handler.perform([request])
    let observations = (request.results as? [VNRecognizedTextObservation]) ?? []
    let items = observations.compactMap { observation -> (String, CGRect)? in
        guard let text = observation.topCandidates(1).first?.string else { return nil }
        return (text, observation.boundingBox)
    }
    let sorted = items.sorted { lhs, rhs in
        if abs(lhs.1.midY - rhs.1.midY) > 0.02 { return lhs.1.midY > rhs.1.midY }
        return lhs.1.minX < rhs.1.minX
    }
    var rows: [[(String, CGRect)]] = []
    for item in sorted {
        if var last = rows.last, let anchor = last.first, abs(anchor.1.midY - item.1.midY) <= 0.02 {
            last.append(item)
            rows[rows.count - 1] = last.sorted { $0.1.minX < $1.1.minX }
        } else {
            rows.append([item])
        }
    }
    return rows.map { $0.map(\.0).joined(separator: " ") }.joined(separator: "\n")
}

@main
struct VisionReceiptTest {
    static func main() {
        let variant = CommandLine.arguments.dropFirst().first ?? "clean"
        let image: CGImage
        switch variant {
        case "rotated": image = render(receipt, rotate: 4, blur: false, contrast: 0.05)
        case "blur": image = render(receipt, rotate: 0, blur: true, contrast: 0.15)
        case "contrast": image = render(receipt, rotate: 0, blur: false, contrast: 0.35)
        case "monitor": image = render(receipt, rotate: 1.5, blur: false, contrast: 0.08)
        default: image = render(receipt, rotate: 0, blur: false, contrast: 0.02)
        }
        print(recognize(image))
    }
}
