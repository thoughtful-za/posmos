package za.posmos.sdk

/**
 * Tracks the torch request separately from the last completed camera result.
 * An OFF that arrives while ON is still in flight must still be sent.
 */
class TorchRequest {
    var applied: Boolean = false
        private set
    var requested: Boolean? = null
        private set
    var inFlight: Boolean = false
        private set
    var requestId: Int = 0
        private set

    /** Returns the new request id when the camera must be asked, or null to skip. */
    fun begin(wanted: Boolean): Int? {
        val mustSendOff = !wanted && (applied || requested == true || inFlight)
        val alreadySettled = applied == wanted && requested == wanted && !inFlight
        if (!mustSendOff && alreadySettled) return null
        if (wanted && requested == true && inFlight) return null
        requested = wanted
        inFlight = true
        requestId += 1
        return requestId
    }

    fun complete(request: Int, success: Boolean, wanted: Boolean, observedOn: Boolean) {
        if (request != requestId) return
        inFlight = false
        applied = if (success) wanted else observedOn
    }

    fun markUnboundOff() {
        requested = false
        inFlight = false
        applied = false
        requestId += 1
    }
}
