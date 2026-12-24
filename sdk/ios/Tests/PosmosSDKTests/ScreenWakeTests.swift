import XCTest
@testable import PosmosSDK

final class ScreenWakeTests: XCTestCase {
    func testHostThatAlreadyKeepsTheScreenOnIsLeftAlone() {
        XCTAssertFalse(ScreenWake.shouldTakeOver(alreadyKeepingAwake: true))
        XCTAssertTrue(ScreenWake.shouldTakeOver(alreadyKeepingAwake: false))
    }
}
