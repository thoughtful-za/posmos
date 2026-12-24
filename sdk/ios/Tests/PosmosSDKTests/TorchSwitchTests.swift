import XCTest
@testable import PosmosSDK

final class TorchSwitchTests: XCTestCase {
    func testOffIsNeverDelayed() {
        XCTAssertFalse(TorchSwitch.shouldDelay(wanted: false, lastAttempt: 10, now: 10.2))
    }

    func testRepeatedOnWithinOneSecondIsDelayed() {
        XCTAssertTrue(TorchSwitch.shouldDelay(wanted: true, lastAttempt: 10, now: 10.2))
        XCTAssertFalse(TorchSwitch.shouldDelay(wanted: true, lastAttempt: 10, now: 11.1))
    }

    func testOlderRetryIsNotCurrent() {
        XCTAssertFalse(TorchSwitch.isCurrent(request: 1, latest: 2))
        XCTAssertTrue(TorchSwitch.isCurrent(request: 2, latest: 2))
    }
}
