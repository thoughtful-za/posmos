import AppKit
import CoreImage
import Foundation
import Vision

// Renders the full synthetic slip into a 1080x1920 frame and runs Vision.
// Row rebuilding uses the shipped OcrRows.rebuild. The shell feeds the text to HudEngine.

let slip = """
EXAMPLE PTY LTD
18-12-2026            23:32:10
Version:          1.02.03
Merchant:   100000001234567
Terminal:          12345678
Merchant Copy
Approved
Operator Id:            N/A
SupervisorId:           N/A
UTI:
11b5b3d2-7c4f-4aed-9461-
95b14c5dac36
RRN:           04AbCd001005
Auth Code:           123456
Response Code:           00
TSN:5               Batch:1
Visa Card
479012******1234
Total:             R 300.00
Purchase           R 300.00
AID:         A0000000031010
"""

@main
struct VisionReceiptTest {
    static func main() {
        let variant = CommandLine.arguments.dropFirst().first ?? "clean-70"
        guard let image = render(variant: variant) else {
            fputs("render failed\n", stderr)
            exit(1)
        }
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = .accurate
        request.usesLanguageCorrection = false
        let handler = VNImageRequestHandler(cgImage: image, options: [:])
        try? handler.perform([request])
        let observations = request.results ?? []
        print(OcrRows.rebuild(observations))
    }
}

func render(variant: String) -> CGImage? {
    let frame = NSSize(width: 1080, height: 1920)
    let fill: CGFloat
    switch variant {
    case "clean-90": fill = 0.90
    case "clean-50", "blur-50": fill = 0.50
    default: fill = 0.70
    }
    let slipHeight = frame.height * fill
    let slipWidth = slipHeight * 0.46
    let image = NSImage(size: frame)
    image.lockFocus()
    NSColor(white: 0.18, alpha: 1).setFill()
    NSRect(origin: .zero, size: frame).fill()

    let origin = NSPoint(x: (frame.width - slipWidth) / 2, y: (frame.height - slipHeight) / 2)
    let paper = NSRect(x: origin.x, y: origin.y, width: slipWidth, height: slipHeight)
    NSColor(white: variant == "contrast" ? 0.78 : 0.96, alpha: 1).setFill()
    paper.fill()

    if variant == "monitor" {
        NSColor(white: 0.08, alpha: 0.35).setStroke()
        var x = paper.minX
        while x < paper.maxX {
            let line = NSBezierPath()
            line.move(to: NSPoint(x: x, y: paper.minY))
            line.line(to: NSPoint(x: x, y: paper.maxY))
            line.lineWidth = 1
            line.stroke()
            x += 3
        }
        NSColor(white: 1, alpha: 0.18).setFill()
        NSRect(x: paper.minX, y: paper.midY, width: paper.width, height: paper.height * 0.18).fill()
    }

    let lines = slip.split(separator: "\n", omittingEmptySubsequences: false)
    let fontSize = max(9, slipHeight / CGFloat(lines.count) * 0.62)
    let style = NSMutableParagraphStyle()
    style.lineSpacing = 0
    let attrs: [NSAttributedString.Key: Any] = [
        .font: NSFont.monospacedSystemFont(ofSize: fontSize, weight: .medium),
        .foregroundColor: NSColor(white: variant == "contrast" ? 0.28 : 0.05, alpha: 1),
        .paragraphStyle: style,
    ]
    let inset = slipWidth * 0.06
    (slip as NSString).draw(
        in: paper.insetBy(dx: inset, dy: inset),
        withAttributes: attrs
    )
    image.unlockFocus()

    guard var cg = image.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return nil }
    if variant == "rotated" || variant == "monitor" {
        cg = rotate(cg, degrees: variant == "monitor" ? 4 : 3) ?? cg
    }
    if variant == "blur" || variant == "blur-50" {
        cg = gaussian(cg, radius: variant == "blur-50" ? 2.4 : 1.2) ?? cg
    }
    return cg
}

func gaussian(_ image: CGImage, radius: Double) -> CGImage? {
    let input = CIImage(cgImage: image)
    guard let filter = CIFilter(name: "CIGaussianBlur") else { return nil }
    filter.setValue(input, forKey: kCIInputImageKey)
    filter.setValue(radius, forKey: kCIInputRadiusKey)
    guard let output = filter.outputImage else { return nil }
    let context = CIContext()
    return context.createCGImage(output, from: input.extent)
}

func rotate(_ image: CGImage, degrees: CGFloat) -> CGImage? {
    let size = NSSize(width: image.width, height: image.height)
    let rotated = NSImage(size: size)
    rotated.lockFocus()
    NSColor(white: 0.18, alpha: 1).setFill()
    NSRect(origin: .zero, size: size).fill()
    let transform = NSAffineTransform()
    transform.translateX(by: size.width / 2, yBy: size.height / 2)
    transform.rotate(byDegrees: degrees)
    transform.translateX(by: -size.width / 2, yBy: -size.height / 2)
    transform.concat()
    NSImage(cgImage: image, size: size).draw(in: NSRect(origin: .zero, size: size))
    rotated.unlockFocus()
    return rotated.cgImage(forProposedRect: nil, context: nil, hints: nil)
}
