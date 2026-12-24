package za.posmos.sdk

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ScreenWakeTest {
    @Test
    fun hostThatAlreadyKeepsTheScreenOnIsLeftAlone() {
        assertFalse(ScreenWake.shouldTakeOver(alreadyKeepingAwake = true))
        assertTrue(ScreenWake.shouldTakeOver(alreadyKeepingAwake = false))
    }
}
