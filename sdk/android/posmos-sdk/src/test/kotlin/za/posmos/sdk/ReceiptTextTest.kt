package za.posmos.sdk

import org.junit.Assert.assertEquals
import org.junit.Test

class ReceiptTextTest {
    @Test
    fun rebuildsLabelAndValueOnOneRow() {
        val rows = rebuildRows(
            listOf(
                OcrFragment("12345678", 0.62f, 0.20f, 0.90f, 0.24f),
                OcrFragment("Terminal:", 0.08f, 0.21f, 0.30f, 0.25f),
                OcrFragment("RRN:", 0.08f, 0.40f, 0.22f, 0.44f),
                OcrFragment("04AbCd001005", 0.55f, 0.40f, 0.92f, 0.44f),
            ),
        )
        assertEquals("Terminal: 12345678\nRRN: 04AbCd001005", rows)
    }
}
