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
        val width = 1920
        val height = 1080
        val corners = listOf(
            0f to 0f,
            width.toFloat() to 0f,
            0f to height.toFloat(),
            width.toFloat() to height.toFloat(),
        )
        val rotated90 = corners.map { uprightPoint(it.first, it.second, width, height, 90) }
        assertEquals(listOf(1080f to 0f, 1080f to 1920f, 0f to 0f, 0f to 1920f), rotated90)
        val rotated270 = corners.map { uprightPoint(it.first, it.second, width, height, 270) }
        assertEquals(listOf(0f to 1920f, 0f to 0f, 1080f to 1920f, 1080f to 0f), rotated270)
    }

    @Test
    fun brightDeskDoesNotReplaceTheTextBox() {
        val text = floatArrayOf(0.30f, 0.20f, 0.70f, 0.80f)
        val desk = floatArrayOf(0.01f, 0.01f, 0.99f, 0.99f)
        val chosen = chooseReceiptBox(desk, text)!!
        assertEquals(0.27f, chosen[0], 0.001f)
        assertEquals(0.83f, chosen[3], 0.001f)
    }

    @Test
    fun fillCenterCropsTheSidesOnATallPreview() {
        val mapped = fillCenterRect(0.25f, 0.20f, 0.75f, 0.80f, 1080f, 1920f, 390f, 844f)
        assertEquals(195f, (mapped[0] + mapped[2]) / 2f, 0.5f)
        // Filling the taller preview crops the sides, so the box is wider than a straight scale.
        assert(mapped[0] < 0.25f * 390f)
        assert(mapped[2] > 0.75f * 390f)
    }
}
