import UIKit
import UserNotifications
import WebKit

/// Shows the page's notices as notices of the device, and leads back to the thread when one is tapped.
@MainActor
final class Notices: NSObject, UNUserNotificationCenterDelegate {
    static let shared = Notices()
    private let center = UNUserNotificationCenter.current()

    /// In the page's words.
    func permission() async -> String {
        #if DEBUG
        // For the test of a page that must not wait: on a busy Mac the simulator takes minutes to answer.
        if UserDefaults.standard.bool(forKey: "silentNotices") { try? await Task.sleep(for: .seconds(3600)) }
        #endif
        return switch await center.notificationSettings().authorizationStatus {
        case .notDetermined: "default"
        case .denied: "denied"
        default: "granted"
        }
    }

    func take(_ message: [String: Any], from origin: String) async -> String? {
        if message["ask"] != nil {
            _ = try? await center.requestAuthorization(options: [.alert, .sound])
            return await permission()
        }
        if let notice = message["show"] as? [String: Any] {
            await show(notice, from: origin)
        } else if let closed = message["close"] as? [String] {
            center.removeDeliveredNotifications(withIdentifiers: closed.map { Self.id($0, origin) })
        } else if let open = message["open"] as? [String] {
            let still = Set(open.map { Self.id($0, origin) })
            let over = await center.deliveredNotifications().map(\.request)
                .filter { $0.content.userInfo["origin"] as? String == origin && !still.contains($0.identifier) }
            center.removeDeliveredNotifications(withIdentifiers: over.map(\.identifier))
        }
        return nil
    }

    private func show(_ notice: [String: Any], from origin: String) async {
        let content = UNMutableNotificationContent()
        content.title = notice["title"] as? String ?? "NB Code"
        content.body = notice["body"] as? String ?? ""
        // The page makes its own sound when it wants one.
        content.sound = notice["silent"] as? Bool == true ? nil : .default
        let tag = notice["tag"] as? String ?? UUID().uuidString
        content.threadIdentifier = tag
        content.userInfo = ["origin": origin, "path": notice["path"] as? String ?? ""]
        try? await center.add(UNNotificationRequest(identifier: Self.id(tag, origin), content: content, trigger: nil))
    }

    private static func id(_ tag: String, _ origin: String) -> String { "\(origin) \(tag)" }

    /// The computer only sends a notice about something that isn't on screen, so it counts while the app is open, too.
    nonisolated func userNotificationCenter(_: UNUserNotificationCenter, willPresent _: UNNotification) async -> UNNotificationPresentationOptions {
        [.banner, .list, .sound]
    }

    nonisolated func userNotificationCenter(_: UNUserNotificationCenter, didReceive response: UNNotificationResponse) async {
        let content = response.notification.request.content.userInfo
        guard let origin = content["origin"] as? String, let path = content["path"] as? String else { return }
        await Windows.shared.open(path, of: origin, in: response.targetScene)
    }
}
