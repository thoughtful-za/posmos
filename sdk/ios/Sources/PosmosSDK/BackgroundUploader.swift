import Foundation

/// Background URLSession so media PUTs continue after the operator taps OK
/// and leaves or backgrounds the app. Video only — no audio is captured.
final class BackgroundUploader: NSObject, URLSessionDelegate, URLSessionTaskDelegate {
    static let shared = BackgroundUploader()
    static let sessionIdentifier = "com.posmos.sdk.media-upload"

    private lazy var session: URLSession = {
        let configuration = URLSessionConfiguration.background(withIdentifier: Self.sessionIdentifier)
        configuration.isDiscretionary = false
        configuration.sessionSendsLaunchEvents = true
        configuration.waitsForConnectivity = true
        return URLSession(configuration: configuration, delegate: self, delegateQueue: nil)
    }()

    func upload(fileURL: URL, ticket: PosmosPresignedPut) {
        var request = URLRequest(url: ticket.url)
        request.httpMethod = "PUT"
        request.setValue(ticket.contentType, forHTTPHeaderField: "Content-Type")
        let task = session.uploadTask(with: request, fromFile: fileURL)
        task.resume()
    }
}
