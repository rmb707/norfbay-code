// `nb-screen --show`: the chat over other apps. What it does is described in docs/show-and-tell.md.

import AppKit

enum ShowMain {
    static func run(_ arguments: [String]) -> Never {
        func value(_ name: String) -> String? {
            arguments.firstIndex(of: name).flatMap { $0 + 1 < arguments.count ? arguments[$0 + 1] : nil }
        }
        guard let daemon = value("--daemon"), let keyFile = value("--key-file"), let client = Client(daemon: daemon, keyFile: keyFile) else {
            fputs("Usage: nb-screen --show --daemon http://127.0.0.1:<port> --key-file <path>\n", stderr)
            exit(2)
        }
        MainActor.assumeIsolated {
            NSApplication.shared.setActivationPolicy(.accessory)
            let show = ShowApp(client: client, drawing: DrawOverlay(), cursors: CursorLayer())
            show.start()
            withExtendedLifetime(show) { NSApplication.shared.run() }
        }
        exit(0)
    }
}
