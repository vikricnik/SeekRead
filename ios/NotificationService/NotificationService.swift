import Foundation
import MessengerKit
import UserNotifications

/// Runs for each wake push. The push carries nothing; this connects to the relay so waiting
/// messages arrive (and are ACKed), and leaves the notification as the fixed "New message".
final class NotificationService: UNNotificationServiceExtension {
    private var finish: Finish?

    override func didReceive(
        _ request: UNNotificationRequest,
        withContentHandler contentHandler: @escaping (UNNotificationContent) -> Void
    ) {
        let finish = Finish(contentHandler, request.content)
        self.finish = finish
        Task {
            if let config = try? Config() { await Fetch.run(config) }
            finish()
        }
    }

    override func serviceExtensionTimeWillExpire() {
        finish?()
    }
}

/// Hands the notification back once: when the fetch ends, or when time runs out.
private final class Finish: @unchecked Sendable {
    private let lock = NSLock()
    private var handler: ((UNNotificationContent) -> Void)?
    private let content: UNNotificationContent

    init(_ handler: @escaping (UNNotificationContent) -> Void, _ content: UNNotificationContent) {
        (self.handler, self.content) = (handler, content)
    }

    func callAsFunction() {
        let handler = lock.withLock {
            defer { self.handler = nil }
            return self.handler
        }
        handler?(content)
    }
}
