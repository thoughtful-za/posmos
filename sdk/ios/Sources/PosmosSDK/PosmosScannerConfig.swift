import Foundation

/// Runtime configuration supplied by the host app. Secrets and allow-lists
/// are never compiled into the SDK.
public struct PosmosScannerConfig: Sendable {
    public var apiBaseURL: URL
    public var apiToken: String
    public var hmacSecret: String
    public var profileId: String

    public init(
        apiBaseURL: URL,
        apiToken: String,
        hmacSecret: String,
        profileId: String = "emv-thermal-v1"
    ) {
        self.apiBaseURL = apiBaseURL
        self.apiToken = apiToken
        self.hmacSecret = hmacSecret
        self.profileId = profileId
    }
}

public struct PosmosClientConfig: Sendable, Equatable {
    public var videoUploadEnabled: Bool
    public var faultReportEnabled: Bool
    public var maxReceiptAgeHours: Int

    public init(videoUploadEnabled: Bool, faultReportEnabled: Bool, maxReceiptAgeHours: Int) {
        self.videoUploadEnabled = videoUploadEnabled
        self.faultReportEnabled = faultReportEnabled
        self.maxReceiptAgeHours = maxReceiptAgeHours
    }
}
