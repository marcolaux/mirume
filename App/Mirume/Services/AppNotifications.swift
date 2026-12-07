import UserNotifications

/// System notifications, for news about work that can outlast the user's
/// attention: a card import can take hours.
@MainActor
final class AppNotifications: NSObject, UNUserNotificationCenterDelegate {
    static let shared = AppNotifications()

    private var center: UNUserNotificationCenter { .current() }

    /// Without a delegate the system swallows a notification while the app is
    /// frontmost, and that is often exactly where the user is.
    func activate() {
        center.delegate = self
    }

    /// Asks once, the first time it matters. The system remembers the answer and
    /// never asks again, so calling this every time costs nothing.
    func requestPermission() async {
        _ = try? await center.requestAuthorization(options: [.alert, .sound])
    }

    /// - Returns: whether the system took it. False means the user has
    ///   notifications off for this app, and the caller has to say it another way.
    func post(title: String, body: String) async -> Bool {
        let settings = await center.notificationSettings()
        guard settings.authorizationStatus == .authorized || settings.authorizationStatus == .provisional else {
            Trace.note("notification not posted: status \(settings.authorizationStatus.rawValue)")
            return false
        }
        let content = UNMutableNotificationContent()
        content.title = title
        content.body = body
        content.sound = .default
        let request = UNNotificationRequest(identifier: UUID().uuidString, content: content, trigger: nil)
        do {
            try await center.add(request)
            return true
        } catch {
            Trace.note("notification not posted: \(error.localizedDescription)")
            return false
        }
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        [.banner, .sound, .list]
    }
}
