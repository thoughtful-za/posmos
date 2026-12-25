import Foundation

/// Completion states shown to the operator. Receipt fields are never displayed.
public enum PosmosScanOutcome: Equatable, Sendable {
    case done
    case duplicate
    case rejected
    case failed
}

/// Result delivered to the host app when the operator taps OK.
///
/// `internalId` is the server-issued identifier from `POST /v1/scans`
/// (`internal_id`). It is present for `.done` and `.duplicate`, and `nil`
/// for `.rejected` and `.failed`. The scanner never displays `internalId`
/// or extracted receipt fields.
public struct PosmosScanResult: Equatable, Sendable {
    public let outcome: PosmosScanOutcome
    public let internalId: String?
    public let paymentId: String?
    public let reason: String?

    public init(
        outcome: PosmosScanOutcome,
        internalId: String?,
        paymentId: String? = nil,
        reason: String? = nil
    ) {
        self.outcome = outcome
        self.internalId = internalId
        self.paymentId = paymentId ?? internalId
        self.reason = reason
    }

    public static let failed = PosmosScanResult(outcome: .failed, internalId: nil)
}

extension ScanSubmitResponse {
    var scanResult: PosmosScanResult {
        let mapped: PosmosScanOutcome
        switch outcome {
        case "Done": mapped = .done
        case "Duplicate": mapped = .duplicate
        default: mapped = .rejected
        }
        let id = (paymentId ?? internalId).flatMap { $0.isEmpty ? nil : $0 }
        let why = reason.flatMap { $0.isEmpty ? nil : $0 }
        return PosmosScanResult(outcome: mapped, internalId: id, paymentId: id, reason: why)
    }
}

public struct PosmosPresignedPut: Decodable, Sendable {
    public let url: URL
    public let method: String
    public let contentType: String
    public let contentLength: UInt64
    public let maxBytes: UInt64
    public let objectKey: String

    enum CodingKeys: String, CodingKey {
        case url, method
        case contentType = "content_type"
        case contentLength = "content_length"
        case maxBytes = "max_bytes"
        case objectKey = "object_key"
    }
}

struct ScanSubmitResponse: Decodable {
    let outcome: String
    let internalId: String?
    let paymentId: String?
    let reason: String?
    let videoUpload: PosmosPresignedPut?

    enum CodingKeys: String, CodingKey {
        case outcome
        case internalId = "internal_id"
        case paymentId = "payment_id"
        case reason
        case videoUpload = "video_upload"
    }
}

struct FaultSubmitResponse: Decodable {
    let faultId: String
    let videoUpload: PosmosPresignedPut
    let photoUpload: PosmosPresignedPut

    enum CodingKeys: String, CodingKey {
        case faultId = "fault_id"
        case videoUpload = "video_upload"
        case photoUpload = "photo_upload"
    }
}

struct ClientConfigDTO: Decodable {
    let videoUploadEnabled: Bool
    let faultReportEnabled: Bool
    let maxReceiptAgeHours: Int

    enum CodingKeys: String, CodingKey {
        case videoUploadEnabled = "video_upload_enabled"
        case faultReportEnabled = "fault_report_enabled"
        case maxReceiptAgeHours = "max_receipt_age_hours"
    }
}
