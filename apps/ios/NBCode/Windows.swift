import UIKit

/// The open windows. Menus, links and notices reach the right one through this.
@MainActor
final class Windows {
    static let shared = Windows()
    private var studios = NSHashTable<Studio>.weakObjects()
    /// A tapped notice, or the address the app was started with, from before there was a window.
    private var waiting: HostAddress? = HostAddress.inArguments(Array(ProcessInfo.processInfo.arguments.dropFirst()))

    /// The window in front, which is the one that has the keyboard.
    var front: Studio? {
        let open = studios.allObjects.filter { $0.scene?.activationState == .foregroundActive }
        return open.first { $0.web.window?.isKeyWindow == true } ?? open.first
    }

    func add(_ studio: Studio) { studios.add(studio) }

    func takeWaiting() -> HostAddress? {
        defer { waiting = nil }
        return waiting
    }

    func open(_ path: String, of origin: String, in scene: UIScene?) {
        // Not one that was removed since: connecting would add it again.
        guard HostStore.shared.host(origin) != nil, let address = HostAddress(origin + path), address.origin == origin else { return }
        let showing = studios.allObjects.filter { $0.host?.origin == origin }
        if let studio = showing.first(where: { $0.scene === scene }) ?? showing.first {
            studio.open(path)
        } else if let studio = front ?? studios.allObjects.first {
            studio.connect(to: address)
        } else {
            waiting = address
        }
    }
}
