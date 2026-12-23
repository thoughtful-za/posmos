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

    @Test
    fun denseRowsStaySeparate() {
        val rows = rebuildRows(
            listOf(
                OcrFragment("Terminal:", 0.10f, 0.40f, 0.30f, 0.416f),
                OcrFragment("12345678", 0.60f, 0.40f, 0.85f, 0.416f),
                OcrFragment("RRN:", 0.10f, 0.418f, 0.25f, 0.434f),
                OcrFragment("04AbCd001005", 0.55f, 0.418f, 0.90f, 0.434f),
            ),
        )
        assertEquals("Terminal: 12345678\nRRN: 04AbCd001005", rows)
    }

    @Test
    fun portraitRotationUsesUprightSize() {
        assertEquals(1080 to 1920, uprightSize(1920, 1080, 90))
        val point = uprightPoint(0f, 0f, 1920, 1080, 90)
        assertEquals(0f, point.first)
        assertEquals(1920f, point.second)
    }

    @Test
    fun fillCenterCropsTheSidesOnATallPreview() {
        val mapped = fillCenterRect(0.25f, 0.20f, 0.75f, 0.80f, 1080f, 1920f, 390f, 844f)
        assertEquals(195f, (mapped[0] + mapped[2]) / 2f, 0.5f)
        assert(mapped[0] > 0.25f * 390f)
    }
}
