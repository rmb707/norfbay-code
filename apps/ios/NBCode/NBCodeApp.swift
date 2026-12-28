import SwiftUI
import UserNotifications

@main
struct NBCodeApp: App {
    init() {
        UNUserNotificationCenter.current().delegate = Notices.shared
    }

    var body: some Scene {
        WindowGroup(id: "studio") { ContentView() }
            .commands { StudioCommands() }
    }
}

/// Shown while ⌘ is held, and in the menu bar.
private struct StudioCommands: Commands {
    @Environment(\.openWindow) private var openWindow

    var body: some Commands {
        // In place of the standard ⌘N, which is a new thread in NB Code.
        CommandGroup(replacing: .newItem) {
            Button("New Window") { openWindow(id: "studio") }.keyboardShortcut("n", modifiers: [.command, .option])
        }
        CommandMenu("Studio") {
            Button("Reload") { Windows.shared.front?.reload() }.keyboardShortcut("r")
            Button("Back") { Windows.shared.front?.web.goBack() }.keyboardShortcut("[")
            Button("Forward") { Windows.shared.front?.web.goForward() }.keyboardShortcut("]")
            Divider()
            Button("Switch Computer…") { Windows.shared.front?.sheet = .computers }.keyboardShortcut("h", modifiers: [.command, .shift])
            Button("Scan QR Code…") { Windows.shared.front?.sheet = .scanner }.keyboardShortcut("q", modifiers: [.command, .shift])
        }
    }
}
