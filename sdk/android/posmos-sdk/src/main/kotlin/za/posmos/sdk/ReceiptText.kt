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
}

/** ML Kit can emit a label and its value as separate lines. Rebuild rows left to right. */
fun rebuildRows(fragments: List<OcrFragment>): String {
    val sorted = fragments.sortedWith(compareBy<OcrFragment> { it.midY }.thenBy { it.left })
    val rows = mutableListOf<MutableList<OcrFragment>>()
    for (item in sorted) {
        val last = rows.lastOrNull()
        if (last != null && kotlin.math.abs(last.first().midY - item.midY) <= 0.02f) {
            last.add(item)
            last.sortBy { it.left }
        } else {
            rows.add(mutableListOf(item))
        }
    }
    return rows.joinToString("\n") { row -> row.joinToString(" ") { it.text } }
}
