package za.posmos.sdk

/** Torch retry rules that do not need a camera. */
object TorchSwitch {
    /** Only a repeated ON attempt is delayed. OFF always runs at once. */
    fun shouldDelay(wanted: Boolean, lastWanted: Boolean?, elapsedMs: Long): Boolean {
        return wanted && lastWanted == true && elapsedMs < 1_000L
    }

    fun isCurrent(request: Int, latest: Int): Boolean = request == latest

    /**
     * After a failed switch, record the real torch state.
     * An unbound camera is treated as off so resume can turn the torch on again.
     */
    fun stateAfterFailure(cameraBound: Boolean, torchOn: Boolean): Boolean {
        return cameraBound && torchOn
    }
}
