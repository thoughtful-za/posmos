package za.posmos.sdk

/** One OCR fragment with a top-left normalised box. */
data class OcrFragment(
    val text: String,
    val left: Float,
    val top: Float,
    val right: Float,
    val bottom: Float,
) {
    val midY: Float get() = (top + bottom) * 0.5f
    val height: Float get() = (bottom - top).coerceAtLeast(0f)
}

/** ML Kit can emit a label and its value as separate lines. Rebuild rows left to right. */
fun rebuildRows(fragments: List<OcrFragment>): String {
    val ordered = fragments.sortedBy { it.midY }
    val rows = mutableListOf<MutableList<OcrFragment>>()
    for (item in ordered) {
        val row = rows.firstOrNull { existing -> existing.any { sameRow(it, item) } }
        if (row != null) {
            row.add(item)
        } else {
            rows.add(mutableListOf(item))
        }
    }
    rows.sortBy { row -> row.map { it.midY }.average() }
    return rows.joinToString("\n") { row ->
        row.sortedBy { it.left }.joinToString(" ") { it.text }
    }
}

fun sameRow(lhs: OcrFragment, rhs: OcrFragment): Boolean {
    val overlap = minOf(lhs.bottom, rhs.bottom) - maxOf(lhs.top, rhs.top)
    val shorter = minOf(lhs.height, rhs.height)
    if (shorter > 0f && overlap >= shorter * 0.45f) return true
    val skew = maxOf(lhs.height, rhs.height) * 0.35f
    return kotlin.math.abs(lhs.midY - rhs.midY) <= skew
}

/** Size of the image after rotationDegrees is applied. */
fun uprightSize(width: Int, height: Int, rotationDegrees: Int): Pair<Int, Int> {
    return if (rotationDegrees == 90 || rotationDegrees == 270) height to width else width to height
}

/**
 * Map a buffer pixel into the upright image ML Kit reports.
 * rotationDegrees is the clockwise rotation that makes the buffer upright.
 * For 90, buffer (0, 0) lands at the top-right: (height - y, x).
 */
fun uprightPoint(x: Float, y: Float, width: Int, height: Int, rotationDegrees: Int): Pair<Float, Float> {
    return when (rotationDegrees) {
        90 -> (height - y) to x
        180 -> (width - x) to (height - y)
        270 -> y to (width - x)
        else -> x to y
    }
}

fun boxArea(box: FloatArray): Float {
    return (box[2] - box[0]).coerceAtLeast(0f) * (box[3] - box[1]).coerceAtLeast(0f)
}

fun padBox(box: FloatArray, margin: Float): FloatArray {
    return floatArrayOf(
        (box[0] - margin).coerceAtLeast(0f),
        (box[1] - margin).coerceAtLeast(0f),
        (box[2] + margin).coerceAtMost(1f),
        (box[3] + margin).coerceAtMost(1f),
    )
}

/**
 * Prefer the text union unless the bright region tightly encloses that text.
 * A lamp or a white desk otherwise stretches the bright box to the whole frame.
 */
fun chooseReceiptBox(bright: FloatArray?, text: FloatArray?): FloatArray? {
    if (text == null) {
        return if (bright != null && boxArea(bright) < 0.80f) bright else null
    }
    val padded = padBox(text, 0.03f)
    if (bright == null) return padded
    val encloses = bright[0] <= text[0] + 0.01f &&
        bright[1] <= text[1] + 0.01f &&
        bright[2] >= text[2] - 0.01f &&
        bright[3] >= text[3] - 0.01f
    val tight = boxArea(bright) <= boxArea(text) * 2.4f && boxArea(bright) < 0.80f
    return if (encloses && tight) bright else padded
}

fun smoothBox(previous: FloatArray?, next: FloatArray?, amount: Float = 0.35f): FloatArray? {
    if (next == null) return null
    if (previous == null || previous.size != 4) return next
    return FloatArray(4) { index -> previous[index] + (next[index] - previous[index]) * amount }
}

/** FILL_CENTER preview mapping, matching PreviewView's default scale type. */
fun fillCenterRect(
    left: Float,
    top: Float,
    right: Float,
    bottom: Float,
    imageWidth: Float,
    imageHeight: Float,
    viewWidth: Float,
    viewHeight: Float,
): FloatArray {
    val scale = maxOf(viewWidth / imageWidth, viewHeight / imageHeight)
    val drawnW = imageWidth * scale
    val drawnH = imageHeight * scale
    val originX = (viewWidth - drawnW) / 2f
    val originY = (viewHeight - drawnH) / 2f
    return floatArrayOf(
        originX + left * drawnW,
        originY + top * drawnH,
        originX + right * drawnW,
        originY + bottom * drawnH,
    )
}
