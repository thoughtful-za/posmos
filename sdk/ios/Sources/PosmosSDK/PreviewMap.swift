import CoreGraphics

/// Maps a normalised image rect onto a preview that uses resizeAspectFill.
enum PreviewMap {
    static func aspectFillRect(
        normalized: CGRect,
        imageSize: CGSize,
        viewSize: CGSize
    ) -> CGRect {
        guard imageSize.width > 0, imageSize.height > 0, viewSize.width > 0, viewSize.height > 0 else {
            return .zero
        }
        let scale = max(viewSize.width / imageSize.width, viewSize.height / imageSize.height)
        let drawn = CGSize(width: imageSize.width * scale, height: imageSize.height * scale)
        let origin = CGPoint(
            x: (viewSize.width - drawn.width) / 2,
            y: (viewSize.height - drawn.height) / 2
        )
        return CGRect(
            x: origin.x + normalized.minX * drawn.width,
            y: origin.y + normalized.minY * drawn.height,
            width: normalized.width * drawn.width,
            height: normalized.height * drawn.height
        )
    }

    static func aspectFillPoint(
        normalized: CGPoint,
        imageSize: CGSize,
        viewSize: CGSize
    ) -> CGPoint {
        let rect = aspectFillRect(
            normalized: CGRect(origin: normalized, size: .zero),
            imageSize: imageSize,
            viewSize: viewSize
        )
        return rect.origin
    }
}

/// Four receipt corners in top-left normalised image coordinates.
struct ReceiptQuad: Equatable {
    var topLeft: CGPoint
    var topRight: CGPoint
    var bottomRight: CGPoint
    var bottomLeft: CGPoint

    var bounds: CGRect {
        let xs = [topLeft.x, topRight.x, bottomRight.x, bottomLeft.x]
        let ys = [topLeft.y, topRight.y, bottomRight.y, bottomLeft.y]
        let minX = xs.min() ?? 0
        let maxX = xs.max() ?? 0
        let minY = ys.min() ?? 0
        let maxY = ys.max() ?? 0
        return CGRect(x: minX, y: minY, width: maxX - minX, height: maxY - minY)
    }

    static func from(bounds: CGRect) -> ReceiptQuad {
        ReceiptQuad(
            topLeft: CGPoint(x: bounds.minX, y: bounds.minY),
            topRight: CGPoint(x: bounds.maxX, y: bounds.minY),
            bottomRight: CGPoint(x: bounds.maxX, y: bounds.maxY),
            bottomLeft: CGPoint(x: bounds.minX, y: bounds.maxY)
        )
    }

    func smoothed(toward previous: ReceiptQuad?, amount: CGFloat = 0.35) -> ReceiptQuad {
        guard let previous else { return self }
        func mix(_ a: CGPoint, _ b: CGPoint) -> CGPoint {
            CGPoint(x: a.x + (b.x - a.x) * amount, y: a.y + (b.y - a.y) * amount)
        }
        return ReceiptQuad(
            topLeft: mix(previous.topLeft, topLeft),
            topRight: mix(previous.topRight, topRight),
            bottomRight: mix(previous.bottomRight, bottomRight),
            bottomLeft: mix(previous.bottomLeft, bottomLeft)
        )
    }
}
