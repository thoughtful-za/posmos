package za.posmos.sdk

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class TorchSwitchTest {
    @Test
    fun offIsNeverDelayed() {
        assertFalse(TorchSwitch.shouldDelay(wanted = false, lastWanted = true, elapsedMs = 200L))
    }

    @Test
    fun repeatedOnWithinOneSecondIsDelayed() {
        assertTrue(TorchSwitch.shouldDelay(wanted = true, lastWanted = true, elapsedMs = 200L))
        assertFalse(TorchSwitch.shouldDelay(wanted = true, lastWanted = true, elapsedMs = 1_100L))
    }

    @Test
    fun failedOffOnAnUnboundCameraIsTreatedAsOff() {
        assertFalse(TorchSwitch.stateAfterFailure(cameraBound = false, torchOn = true))
        assertTrue(TorchSwitch.stateAfterFailure(cameraBound = true, torchOn = true))
        assertFalse(TorchSwitch.stateAfterFailure(cameraBound = true, torchOn = false))
    }

    @Test
    fun olderCallbackIsNotCurrent() {
        assertFalse(TorchSwitch.isCurrent(request = 1, latest = 2))
        assertTrue(TorchSwitch.isCurrent(request = 2, latest = 2))
    }
}
