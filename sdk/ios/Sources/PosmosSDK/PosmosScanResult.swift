import Foundation

/// Completion states shown to the operator. Receipt fields are never displayed.
public enum PosmosScanResult: Equatable, Sendable {
    case done
    case duplicate
    case rejected
    case failed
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
    let videoUpload: PosmosPresignedPut?

    enum CodingKeys: String, CodingKey {
        case outcome
        case internalId = "internal_id"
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
