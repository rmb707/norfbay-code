import AppKit

/// Local starts use a separate profile and port. Never point an offline Mac
/// at a migrated workspace or at the port used by a forwarded owner window.
enum LocalWorkspace {
    static let port = 7348

    static func command(bundle: URL, support: URL, inherited: [String: String]) -> Process {
        let process = Process()
        process.executableURL = bundle.appendingPathComponent("Contents/Helpers/NB Code Local.app/Contents/MacOS/nb-code-desktop")
        var env = inherited.filter { !$0.key.hasPrefix("NB_") }
        env["NB_CODE_HOME"] = support.appendingPathComponent("NB Code Connect/Local").path
        env["NB_CODE_PORT"] = String(port)
        env["NB_CODE_INTERNAL_URL"] = "http://127.0.0.1:\(port)"
        process.environment = env
        return process
    }
}

@MainActor
final class Startup: NSObject, NSApplicationDelegate {
    private let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 520, height: 430),
                                  styleMask: [.titled, .closable, .miniaturizable], backing: .buffered, defer: false)
    let address = NSTextField()
    private let problem = NSTextField(wrappingLabelWithString: "")
    private(set) var client: Remote?
    private var local: Process?
    private let defaults: UserDefaults
    private let preference = "LastRemoteOrigin"

    init(defaults: UserDefaults = .standard) { self.defaults = defaults }

    func applicationDidFinishLaunching(_ notification: Notification) {
        let appMenu = NSMenu()
        let app = NSMenu(title: "NB Code")
        app.addItem(withTitle: "Quit NB Code", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        appMenu.addItem(withTitle: "NB Code", action: nil, keyEquivalent: "").submenu = app
        let edit = NSMenu(title: "Edit")
        for (name, action, key) in [("Cut","cut:","x"),("Copy","copy:","c"),("Paste","paste:","v"),("Select All","selectAll:","a")] {
            edit.addItem(withTitle: name, action: Selector(action), keyEquivalent: key)
        }
        appMenu.addItem(withTitle: "Edit", action: nil, keyEquivalent: "").submenu = edit
        NSApp.mainMenu = appMenu
        window.title = "NB Code"
        window.isReleasedWhenClosed = false
        window.center()
        let panel = NSVisualEffectView()
        panel.material = .underWindowBackground
        panel.state = .active
        window.contentView = panel
        let stack = NSStackView()
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 12
        stack.translatesAutoresizingMaskIntoConstraints = false
        panel.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: panel.leadingAnchor, constant: 32),
            stack.trailingAnchor.constraint(equalTo: panel.trailingAnchor, constant: -32),
            stack.centerYAnchor.constraint(equalTo: panel.centerYAnchor)
        ])
        func add(_ view: NSView) {
            stack.addArrangedSubview(view)
            view.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
        }
        func label(_ text: String, size: CGFloat, weight: NSFont.Weight) {
            let field = NSTextField(wrappingLabelWithString: text)
            field.font = .systemFont(ofSize: size, weight: weight)
            if weight == .regular { field.textColor = .secondaryLabelColor }
            add(field)
        }
        label("Where do you want to work?", size: 23, weight: .semibold)
        label("Enter your HTTPS server address or paste its one-time link for another device.", size: 14, weight: .regular)
        address.placeholderString = "https://computer.tailnet.ts.net:7337"
        address.stringValue = defaults.string(forKey: preference) ?? ""
        address.controlSize = .large
        address.setAccessibilityLabel("Server address or one-time link")
        address.target = self
        address.action = #selector(connect)
        add(address)
        problem.textColor = .systemRed
        problem.isHidden = true
        add(problem)
        let join = NSButton(title: "Connect to server", target: self, action: #selector(connect))
        join.keyEquivalent = "\r"
        join.controlSize = .large
        add(join)
        let line = NSBox()
        line.boxType = .separator
        add(line)
        label("On this Mac", size: 16, weight: .semibold)
        label("Start a separate local workspace. This does not copy or run the remote server’s projects or automations.", size: 13, weight: .regular)
        let start = NSButton(title: "Start local server", target: self, action: #selector(startLocal))
        start.controlSize = .large
        add(start)
        show()
    }

    func show() {
        if NSApp.activationPolicy() != .prohibited {
            window.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
            window.makeFirstResponder(address)
        }
    }

    func report(_ text: String) {
        problem.stringValue = text
        problem.isHidden = false
        show()
    }

    @objc func connect() {
        let value = address.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        if value.contains("#") { address.stringValue = "" }
        guard let destination = Destination(value) else {
            report("Enter a trusted HTTPS origin or the complete one-time link from NB Code.")
            return
        }
        let server = destination.server
        address.stringValue = server.url.absoluteString
        address.currentEditor()?.undoManager?.removeAllActions()
        problem.isHidden = true
        defaults.set(server.url.absoluteString, forKey: preference)
        if let current = client, current.server.allows(server.url) {
            window.orderOut(nil)
            if let link = destination.once { current.openPairingLink(using: link) }
            else if current.page.isHidden { current.connect() }
            current.window.makeKeyAndOrderFront(nil)
            return
        }
        if let current = client {
            current.window.orderOut(nil)
            current.page.stopLoading()
            current.page.navigationDelegate = nil
        }
        let remote = Remote(server: server, firstLink: destination.once)
        remote.chooseServer = { [weak self] in self?.show() }
        client = remote
        window.orderOut(nil)
        remote.applicationDidFinishLaunching(Notification(name: NSApplication.didFinishLaunchingNotification))
    }

    @objc private func startLocal() {
        if let local, local.isRunning {
            NSRunningApplication(processIdentifier: local.processIdentifier)?.activate(options: [.activateAllWindows])
            return
        }
        let confirm = NSAlert()
        confirm.messageText = "Start a separate server on this Mac?"
        confirm.informativeText = "This opens a local workspace on port 7348. It does not connect to your other computer or start its old data."
        confirm.addButton(withTitle: "Start local server")
        confirm.addButton(withTitle: "Cancel").keyEquivalent = "\u{1b}"
        guard confirm.runModal() == .alertFirstButtonReturn else { return }
        do {
            let support = try FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
            let task = LocalWorkspace.command(bundle: Bundle.main.bundleURL, support: support, inherited: ProcessInfo.processInfo.environment)
            task.terminationHandler = { [weak self] process in
                let failed = process.terminationStatus != 0
                Task { @MainActor in
                    if failed { self?.report("The local app could not start. Check the installation.") }
                    else { self?.show() }
                }
            }
            try task.run()
            local = task
            problem.isHidden = true
            window.orderOut(nil)
        } catch {
            report("Could not open the local workspace. \(error.localizedDescription)")
        }
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if !flag { show() }
        return true
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }
}
