import CryptoKit
import Foundation

/// Authenticated API client. Request bodies are never logged.
public final class PosmosClient: @unchecked Sendable {
    private let config: PosmosScannerConfig
    private let session: URLSession

    public init(config: PosmosScannerConfig, session: URLSession = .shared) {
        self.config = config
        self.session = session
    }

    public func fetchConfig() async throws -> PosmosClientConfig {
        let data = try await send(method: "GET", path: "/v1/config", body: Data())
        let dto = try JSONDecoder().decode(ClientConfigDTO.self, from: data)
        return PosmosClientConfig(
            videoUploadEnabled: dto.videoUploadEnabled,
            faultReportEnabled: dto.faultReportEnabled,
            maxReceiptAgeHours: dto.maxReceiptAgeHours
        )
    }

    func submitScan(_ receipt: ParsedReceipt, videoBytes: Int?) async throws -> ScanSubmitResponse {
        var payload: [String: Any] = [
            "date_time": receipt.dateTime,
            "terminal_id": receipt.terminalId,
            "uti": receipt.uti,
            "rrn": receipt.rrn,
            "auth_code": receipt.authCode,
            "response_code": receipt.responseCode,
            "total_amount_cents": receipt.totalAmountCents,
            "dedup_key": receipt.dedupKey,
            "profile_id": receipt.profileId
        ]
        if let last4 = receipt.maskedPanLast4 {
            payload["masked_pan_last4"] = last4
        }
        if let tsn = receipt.tsn {
            payload["tsn"] = tsn
        }
        if let videoBytes, videoBytes > 0 {
            payload["video_content_type"] = "video/mp4"
            payload["video_content_length"] = videoBytes
        }
        let body = try JSONSerialization.data(withJSONObject: payload)
        let data = try await send(method: "POST", path: "/v1/scans", body: body)
        return try JSONDecoder().decode(ScanSubmitResponse.self, from: data)
    }

    func submitFault(
        videoBytes: Int,
        photoBytes: Int
    ) async throws -> FaultSubmitResponse {
        let payload: [String: Any] = [
            "reason": "scan_failed",
            "video_content_type": "video/mp4",
            "video_content_length": videoBytes,
            "photo_content_type": "image/jpeg",
            "photo_content_length": photoBytes
        ]
        let body = try JSONSerialization.data(withJSONObject: payload)
        let data = try await send(method: "POST", path: "/v1/faults", body: body)
        return try JSONDecoder().decode(FaultSubmitResponse.self, from: data)
    }

    private func send(method: String, path: String, body: Data) async throws -> Data {
        guard let url = URL(string: path, relativeTo: config.apiBaseURL)?.absoluteURL else {
            throw PosmosClientError.requestFailed
        }
        var request = URLRequest(url: url)
        request.httpMethod = method
        request.httpBody = body.isEmpty ? nil : body
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        let timestamp = String(Int(Date().timeIntervalSince1970))
        request.setValue("Bearer \(config.apiToken)", forHTTPHeaderField: "Authorization")
        request.setValue(timestamp, forHTTPHeaderField: "X-Posmos-Timestamp")
        request.setValue(
            Self.sign(secret: config.hmacSecret, timestamp: timestamp, method: method, path: path, body: body),
            forHTTPHeaderField: "X-Posmos-Signature"
        )
        let (data, response) = try await session.data(for: request)
        guard let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            throw PosmosClientError.requestFailed
        }
        return data
    }

    static func sign(secret: String, timestamp: String, method: String, path: String, body: Data) -> String {
        var message = Data()
        message.append(Data(timestamp.utf8))
        message.append(Data("\n".utf8))
        message.append(Data(method.utf8))
        message.append(Data("\n".utf8))
        message.append(Data(path.utf8))
        message.append(Data("\n".utf8))
        message.append(body)
        let key = SymmetricKey(data: Data(secret.utf8))
        let mac = HMAC<SHA256>.authenticationCode(for: message, using: key)
        return mac.map { String(format: "%02x", $0) }.joined()
    }
}

public enum PosmosClientError: Error {
    case requestFailed
}
