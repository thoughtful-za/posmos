import Foundation

/// Torch retry rules that do not need a camera.
enum TorchSwitch {
    /// Only a repeated ON attempt is delayed. OFF always runs at once.
    static func shouldDelay(wanted: Bool, lastAttempt: CFTimeInterval, now: CFTimeInterval) -> Bool {
        wanted && lastAttempt > 0 && now - lastAttempt < 1
    }

    /// A pending retry belongs to an older request once a newer one has started.
    static func isCurrent(request: Int, latest: Int) -> Bool {
        request == latest
    }
}
