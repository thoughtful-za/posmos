import Foundation
import Vision

/// Vision often returns a label and its value as separate observations.
/// Rebuild receipt rows by baseline before the text is sent to the core.
enum OcrRows {
    static func rebuild(_ observations: [VNRecognizedTextObservation]) -> String {
        let items: [(text: String, box: CGRect)] = observations.compactMap { observation in
            guard let text = observation.topCandidates(1).first?.string, !text.isEmpty else { return nil }
            return (text, observation.boundingBox)
        }
        return rebuild(items)
    }

    static func rebuild(_ items: [(text: String, box: CGRect)]) -> String {
        let sorted = items.sorted { lhs, rhs in
            if abs(lhs.box.midY - rhs.box.midY) > 0.02 {
                return lhs.box.midY > rhs.box.midY
            }
            return lhs.box.minX < rhs.box.minX
        }
        var rows: [[(text: String, box: CGRect)]] = []
        for item in sorted {
            if var last = rows.last, let anchor = last.first, abs(anchor.box.midY - item.box.midY) <= 0.02 {
                last.append(item)
                rows[rows.count - 1] = last.sorted { $0.box.minX < $1.box.minX }
            } else {
                rows.append([item])
            }
        }
        return rows.map { row in row.map(\.text).joined(separator: " ") }.joined(separator: "\n")
    }
}
