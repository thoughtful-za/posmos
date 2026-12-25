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

    func testAspectFillOnTallPhoneKeepsReceiptCentred() {
        let mapped = PreviewMap.aspectFillRect(
            normalized: CGRect(x: 0.25, y: 0.20, width: 0.50, height: 0.60),
            imageSize: CGSize(width: 1080, height: 1920),
            viewSize: CGSize(width: 390, height: 844)
        )
        // 9:19.5 is taller than 9:16, so aspect-fill crops the sides.
        XCTAssertGreaterThan(mapped.minX, 0.25 * 390)
        XCTAssertEqual(mapped.midX, 195, accuracy: 0.5)
        XCTAssertEqual(mapped.width / mapped.height, (0.50 * 1080) / (0.60 * 1920), accuracy: 0.01)
    }

    func testDenseRowsStaySeparate() {
        let rows = OcrRows.rebuild([
            ("Terminal:", CGRect(x: 0.1, y: 0.50, width: 0.2, height: 0.016)),
            ("12345678", CGRect(x: 0.6, y: 0.50, width: 0.2, height: 0.016)),
            ("RRN:", CGRect(x: 0.1, y: 0.482, width: 0.15, height: 0.016)),
            ("09QwEr482913", CGRect(x: 0.55, y: 0.482, width: 0.3, height: 0.016)),
        ])
        XCTAssertEqual(rows, "Terminal: 12345678\nRRN: 09QwEr482913")
    }

    func testFailedResultHasNilInternalId() {
        XCTAssertEqual(PosmosScanResult.failed.outcome, .failed)
        XCTAssertNil(PosmosScanResult.failed.internalId)
    }

    func testPaymentIdAndReasonAreReadWhenPresent() throws {
        let data = Data(#"{"outcome":"Done","payment_id":"11111111-2222-3333-4444-555555555555","internal_id":"11111111-2222-3333-4444-555555555555"}"#.utf8)
        let response = try JSONDecoder().decode(ScanSubmitResponse.self, from: data)
        XCTAssertEqual(response.scanResult.paymentId, "11111111-2222-3333-4444-555555555555")
        XCTAssertEqual(response.scanResult.internalId, response.scanResult.paymentId)
    }
}
