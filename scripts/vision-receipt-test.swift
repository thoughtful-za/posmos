import AppKit
import CoreImage
import Foundation
import Vision

// Renders a synthetic slip of about 38 lines into a 1080x1920 frame.
// Each line is drawn separately so a long line cannot wrap or clip.
// Row rebuilding uses the shipped OcrRows.rebuild.

let slipLines = [
    "EXAMPLE PTY LTD",
    "12 SAMPLE STREET",
    "CAPE TOWN",
    "TEL 021 000 0000",
    "18-12-2026        23:32:10",
    "Version: 1.02.03",
    "App Version: 2.4.1",
    "Merchant: 100000001234567",
    "Terminal: 12345678",
    "Merchant Copy",
    "Approved",
    "Operator Id: N/A",
    "SupervisorId: N/A",
    "UTI:",
    "11b5b3d2-7c4f-4aed-9461-",
    "95b14c5dac36",
    "RRN: 04AbCd001005",
    "Auth Code: 123456",
    "Response Code: 00",
    "Application: VISA CREDIT",
    "AID: A0000000031010",
    "TVR: 0000008000",
    "TSI: E800",
    "CVM: PIN VERIFIED",
    "TSN: 5",
    "Batch: 1",
    "Visa Card",
    "479012******1234",
    "Total: R 300.00",
    "Purchase R 300.00",
    "SIGNATURE",
    "----------------",
    "CUSTOMER COPY",
    "PLEASE RETAIN",
    "THANK YOU",
    "HAVE A NICE DAY",
    "----------------",
    "END OF SLIP",
]

@main
struct VisionReceiptTest {
    static func main() {
        let variant = CommandLine.arguments.dropFirst().first ?? "clean-70"
        guard slipLines.count >= 36 else {
            fputs("slip has \(slipLines.count) lines\n", stderr)
            exit(2)
        }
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
    case "clean-90", "blur-90": fill = 0.90
    case "clean-50", "blur-50": fill = 0.50
    default: fill = 0.70
    }
    let slipHeight = frame.height * fill
    let lineCount = CGFloat(slipLines.count)
    let lineHeight = slipHeight / lineCount
    var fontSize = lineHeight * 0.62
    let longest = slipLines.map(\.count).max() ?? 1
    // Monospaced advance is a little over half the point size. Shrink until the
    // longest line fits, and refuse the render if it still cannot fit.
    while fontSize > 6 {
        let font = NSFont.monospacedSystemFont(ofSize: fontSize, weight: .medium)
        let width = CGFloat(longest) * font.maximumAdvancement.width
        if width <= frame.width * 0.86 {
            break
        }
        fontSize -= 0.5
    }
    let font = NSFont.monospacedSystemFont(ofSize: fontSize, weight: .medium)
    let textWidth = CGFloat(longest) * font.maximumAdvancement.width
    let slipWidth = min(frame.width * 0.92, textWidth + lineHeight)
    if textWidth > slipWidth - 8 {
        fputs("line wider than paper\n", stderr)
        exit(2)
    }
    if lineHeight * lineCount > slipHeight + 0.5 {
        fputs("slip clipped vertically\n", stderr)
        exit(2)
    }

    let image = NSImage(size: frame)
    image.lockFocus()
    NSColor(white: 0.18, alpha: 1).setFill()
    NSRect(origin: .zero, size: frame).fill()

    let origin = NSPoint(x: (frame.width - slipWidth) / 2, y: (frame.height - slipHeight) / 2)
    let paper = NSRect(x: origin.x, y: origin.y, width: slipWidth, height: slipHeight)
    NSColor(white: variant == "contrast" ? 0.78 : 0.96, alpha: 1).setFill()
    paper.fill()

    let attrs: [NSAttributedString.Key: Any] = [
        .font: font,
        .foregroundColor: NSColor(white: variant == "contrast" ? 0.28 : 0.05, alpha: 1),
    ]
    for (index, line) in slipLines.enumerated() {
        // AppKit origin is bottom-left. Draw the first slip line at the top.
        let y = paper.maxY - CGFloat(index + 1) * lineHeight + (lineHeight - fontSize) / 2
        let point = NSPoint(x: paper.minX + 8, y: y)
        (line as NSString).draw(at: point, withAttributes: attrs)
        let drawn = (line as NSString).size(withAttributes: attrs)
        if point.x + drawn.width > paper.maxX - 2 || y < paper.minY || y + drawn.height > paper.maxY + 1 {
            fputs("clipped line: \(line)\n", stderr)
            exit(2)
        }
    }

    if variant == "monitor" {
        NSColor(white: 0.05, alpha: 0.45).setStroke()
        var x = paper.minX
        while x < paper.maxX {
            let line = NSBezierPath()
            line.move(to: NSPoint(x: x, y: paper.minY))
            line.line(to: NSPoint(x: x, y: paper.maxY))
            line.lineWidth = 1
            line.stroke()
            x += 4
        }
        var y = paper.minY
        while y < paper.maxY {
            let line = NSBezierPath()
            line.move(to: NSPoint(x: paper.minX, y: y))
            line.line(to: NSPoint(x: paper.maxX, y: y))
            line.lineWidth = 1
            line.stroke()
            y += 4
        }
        NSColor(white: 1, alpha: 0.22).setFill()
        NSRect(x: paper.minX, y: paper.midY, width: paper.width * 0.55, height: paper.height * 0.16).fill()
    }
    image.unlockFocus()

    guard var cg = image.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return nil }
    if variant == "rotated" {
        cg = rotate(cg, degrees: 3) ?? cg
    }
    if variant == "monitor" {
        cg = perspective(cg) ?? cg
    }
    if variant == "blur" || variant == "blur-90" || variant == "blur-50" {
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
    return CIContext().createCGImage(output, from: input.extent)
}

func perspective(_ image: CGImage) -> CGImage? {
    let input = CIImage(cgImage: image)
    guard let filter = CIFilter(name: "CIPerspectiveTransform") else { return nil }
    let w = CGFloat(image.width)
    let h = CGFloat(image.height)
    filter.setValue(input, forKey: kCIInputImageKey)
    filter.setValue(CIVector(x: 16, y: h - 10), forKey: "inputTopLeft")
    filter.setValue(CIVector(x: w - 22, y: h - 18), forKey: "inputTopRight")
    filter.setValue(CIVector(x: w - 8, y: 14), forKey: "inputBottomRight")
    filter.setValue(CIVector(x: 20, y: 8), forKey: "inputBottomLeft")
    guard let output = filter.outputImage else { return nil }
    return CIContext().createCGImage(output, from: CGRect(x: 0, y: 0, width: w, height: h))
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
