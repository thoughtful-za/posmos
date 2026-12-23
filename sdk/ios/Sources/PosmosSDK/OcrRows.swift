import Foundation
import Vision

/// Vision often returns a label and its value as separate observations.
/// Rebuild receipt rows by vertical overlap before the text is sent to the core.
enum OcrRows {
    static func rebuild(_ observations: [VNRecognizedTextObservation]) -> String {
        let items: [(text: String, box: CGRect)] = observations.compactMap { observation in
            guard let text = observation.topCandidates(1).first?.string, !text.isEmpty else { return nil }
            return (text, observation.boundingBox)
        }
        return rebuild(items)
    }

    /// Boxes use Vision's bottom-left normalised coordinates.
    static func rebuild(_ items: [(text: String, box: CGRect)]) -> String {
        let ordered = items.sorted { $0.box.midY > $1.box.midY }
        var rows: [[(text: String, box: CGRect)]] = []
        for item in ordered {
            if let index = rows.firstIndex(where: { row in row.contains(where: { sameRow($0.box, item.box) }) }) {
                rows[index].append(item)
            } else {
                rows.append([item])
            }
        }
        rows.sort { lhs, rhs in
            let left = lhs.map(\.box.midY).reduce(0, +) / CGFloat(lhs.count)
            let right = rhs.map(\.box.midY).reduce(0, +) / CGFloat(rhs.count)
            return left > right
        }
        return rows.map { row in
            row.sorted { $0.box.minX < $1.box.minX }.map(\.text).joined(separator: " ")
        }.joined(separator: "\n")
    }

    /// Same printed line when the boxes overlap vertically, allowing a little skew.
    static func sameRow(_ lhs: CGRect, _ rhs: CGRect) -> Bool {
        let overlap = min(lhs.maxY, rhs.maxY) - max(lhs.minY, rhs.minY)
        let shorter = min(lhs.height, rhs.height)
        if shorter > 0, overlap >= shorter * 0.45 {
            return true
        }
        let skew = max(lhs.height, rhs.height) * 0.35
        return abs(lhs.midY - rhs.midY) <= skew
    }
}
