import UIKit

/// Keeps the screen awake while the scanner is visible.
/// A host that already disabled the idle timer is left unchanged.
enum ScreenWake {
    private static var savedIdleTimerDisabled: Bool?
    private static var changedIdleTimer = false

    static func shouldTakeOver(alreadyKeepingAwake: Bool) -> Bool {
        !alreadyKeepingAwake
    }

    static func begin() {
        DispatchQueue.main.async {
            guard savedIdleTimerDisabled == nil else { return }
            let already = UIApplication.shared.isIdleTimerDisabled
            savedIdleTimerDisabled = already
            if shouldTakeOver(alreadyKeepingAwake: already) {
                UIApplication.shared.isIdleTimerDisabled = true
                changedIdleTimer = true
            }
        }
    }

    static func end() {
        DispatchQueue.main.async {
            guard let saved = savedIdleTimerDisabled else { return }
            if changedIdleTimer {
                UIApplication.shared.isIdleTimerDisabled = saved
            }
            savedIdleTimerDisabled = nil
            changedIdleTimer = false
        }
    }

    static func enterBackground() {
        end()
    }

    static func enterForeground() {
        begin()
    }
}
