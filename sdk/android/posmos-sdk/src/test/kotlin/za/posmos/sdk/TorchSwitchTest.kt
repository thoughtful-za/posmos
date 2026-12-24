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

    @Test
    fun offWhileOnIsPendingIsSentAndWinsIfOnCompletesFirst() {
        val torch = TorchRequest()
        val on = torch.begin(true)!!
        val off = torch.begin(false)
        assertTrue(off != null)
        torch.complete(on, success = true, wanted = true, observedOn = true)
        assertFalse(torch.applied)
        torch.complete(off!!, success = true, wanted = false, observedOn = false)
        assertFalse(torch.applied)
        assertFalse(torch.inFlight)
    }

    @Test
    fun offWhileOnIsPendingWinsIfOffCompletesFirst() {
        val torch = TorchRequest()
        val on = torch.begin(true)!!
        val off = torch.begin(false)!!
        torch.complete(off, success = true, wanted = false, observedOn = false)
        torch.complete(on, success = true, wanted = true, observedOn = true)
        assertFalse(torch.applied)
        assertFalse(torch.requested!!)
    }

    @Test
    fun repeatedOffWhileOffIsPendingSendsOnce() {
        val torch = TorchRequest()
        torch.begin(true)
        val firstOff = torch.begin(false)
        assertTrue(firstOff != null)
        assertTrue(torch.begin(false) == null)
        assertTrue(torch.begin(false) == null)
    }

    @Test
    fun freshOffSendsNothing() {
        val torch = TorchRequest()
        assertTrue(torch.begin(false) == null)
        assertFalse(torch.inFlight)
    }

    @Test
    fun offAfterFailedOffWithTorchStillOnIsSentAgain() {
        val torch = TorchRequest()
        val on = torch.begin(true)!!
        torch.complete(on, success = true, wanted = true, observedOn = true)
        val off = torch.begin(false)!!
        torch.complete(off, success = false, wanted = false, observedOn = true)
        assertTrue(torch.applied)
        assertTrue(torch.begin(false) != null)
    }

    @Test
    fun onAfterFailedOnIsAllowedAgain() {
        val torch = TorchRequest()
        val on = torch.begin(true)!!
        torch.complete(on, success = false, wanted = true, observedOn = false)
        assertTrue(torch.begin(true) != null)
    }

    @Test
    fun finishWhileOnIsPendingTurnsTheTorchOff() {
        val torch = TorchRequest()
        val on = torch.begin(true)!!
        val finish = torch.begin(false)
        assertTrue(finish != null)
        torch.complete(on, success = true, wanted = true, observedOn = true)
        torch.complete(finish!!, success = true, wanted = false, observedOn = false)
        assertFalse(torch.applied)
    }
}
