import XCTest
@testable import PosmosSDK

final class PosmosScanResultTests: XCTestCase {
    func testDoneResponseKeepsServerInternalId() throws {
        let data = Data(#"{"outcome":"Done","internal_id":"11111111-2222-3333-4444-555555555555"}"#.utf8)
        let response = try JSONDecoder().decode(ScanSubmitResponse.self, from: data)
        XCTAssertEqual(response.scanResult.outcome, .done)
        XCTAssertEqual(response.scanResult.internalId, "11111111-2222-3333-4444-555555555555")
    }

    func testDuplicateResponseKeepsOriginalInternalId() throws {
        let data = Data(#"{"outcome":"Duplicate","internal_id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"}"#.utf8)
        let response = try JSONDecoder().decode(ScanSubmitResponse.self, from: data)
        XCTAssertEqual(response.scanResult.outcome, .duplicate)
        XCTAssertEqual(response.scanResult.internalId, "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee")
    }

    func testRejectedResponseHasNilInternalId() throws {
        let data = Data(#"{"outcome":"Rejected","internal_id":null}"#.utf8)
        let response = try JSONDecoder().decode(ScanSubmitResponse.self, from: data)
        XCTAssertEqual(response.scanResult.outcome, .rejected)
        XCTAssertNil(response.scanResult.internalId)
    }

    func testMissingInternalIdIsNil() throws {
        let data = Data(#"{"outcome":"Rejected"}"#.utf8)
        let response = try JSONDecoder().decode(ScanSubmitResponse.self, from: data)
        XCTAssertNil(response.internalId)
        XCTAssertNil(response.scanResult.internalId)
    }

    func testFailedResultHasNilInternalId() {
        XCTAssertEqual(PosmosScanResult.failed.outcome, .failed)
        XCTAssertNil(PosmosScanResult.failed.internalId)
    }
}
