// Remote web content gets no command bridge or local access key.
import AppKit
import WebKit

@MainActor
final class Remote: NSObject, NSApplicationDelegate, WKNavigationDelegate, WKUIDelegate {
    let server: Server
    var chooseServer: (() -> Void)?
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1320, height: 850),
                          styleMask: [.titled, .resizable, .closable, .miniaturizable],
                          backing: .buffered, defer: false)
    let page = WKWebView(frame: .zero)
    let message = NSTextField(labelWithString: "")
    let detail = NSTextField(wrappingLabelWithString: "")
    let status = NSStackView()
    let retry = NSButton()
    private var pending: WKNavigation?
    private var timeout: Timer?
    private var lastPage: URL?
    private var failed = false

    private var firstLink: URL?
    init(server: Server, firstLink: URL? = nil) {
        self.server = server
        self.firstLink = firstLink
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        let bar = NSMenu()
        func menu(_ name: String) -> NSMenu {
            let group = NSMenu(title: name)
            bar.addItem(withTitle: name, action: nil, keyEquivalent: "").submenu = group
            return group
        }
        let app = menu("NB Code")
        app.addItem(withTitle: "Hide NB Code", action: #selector(NSApplication.hide(_:)), keyEquivalent: "h")
        app.addItem(withTitle: "Quit NB Code", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        let edit = menu("Edit")
        for (label, action, key) in [("Undo","undo:","z"),("Redo","redo:","Z"),("Cut","cut:","x"),("Copy","copy:","c"),("Paste","paste:","v"),("Select All","selectAll:","a")] {
            edit.addItem(withTitle: label, action: Selector(action), keyEquivalent: key)
        }
        let view = menu("View")
        if chooseServer != nil {
            view.addItem(withTitle: "Choose Server…", action: #selector(choose), keyEquivalent: "K").target = self
        }
        view.addItem(withTitle: "Pair This Mac…", action: #selector(pair), keyEquivalent: "").target = self
        view.addItem(withTitle: "Reconnect to \(server.name)", action: #selector(connect), keyEquivalent: "r").target = self
        view.addItem(withTitle: "Back", action: #selector(back), keyEquivalent: "[").target = self
        view.addItem(withTitle: "Forward", action: #selector(forward), keyEquivalent: "]").target = self
        let windows = menu("Window")
        windows.addItem(withTitle: "Minimize", action: #selector(NSWindow.performMiniaturize(_:)), keyEquivalent: "m")
        windows.addItem(withTitle: "Close", action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
        NSApp.windowsMenu = windows
        NSApp.mainMenu = bar

        window.title = "NB Code · \(server.name)"
        window.isReleasedWhenClosed = false
        window.minSize = NSSize(width: 420, height: 440)
        window.center()
        window.setFrameAutosaveName("RemoteWorkspace")
        let content = window.contentView!
        page.frame = content.bounds
        page.autoresizingMask = [.width, .height]
        page.navigationDelegate = self
        page.uiDelegate = self
        page.allowsBackForwardNavigationGestures = true
        content.addSubview(page)

        message.font = .systemFont(ofSize: 23, weight: .semibold)
        detail.textColor = .secondaryLabelColor
        detail.alignment = .center
        retry.title = "Retry"
        retry.target = self
        retry.action = #selector(connect)
        retry.bezelStyle = .rounded
        retry.controlSize = .large
        retry.keyEquivalent = "\r"
        status.orientation = .vertical
        status.spacing = 14
        status.translatesAutoresizingMaskIntoConstraints = false
        for child in [message, detail, retry] { status.addArrangedSubview(child) }
        if chooseServer != nil {
            status.addArrangedSubview(NSButton(title: "Choose another server…", target: self, action: #selector(choose)))
        }
        content.addSubview(status)
        NSLayoutConstraint.activate([
            status.centerXAnchor.constraint(equalTo: content.centerXAnchor),
            status.centerYAnchor.constraint(equalTo: content.centerYAnchor),
            status.widthAnchor.constraint(lessThanOrEqualTo: content.widthAnchor, constant: -32),
            detail.widthAnchor.constraint(lessThanOrEqualToConstant: 410)
        ])
        if NSApp.activationPolicy() != .prohibited {
            window.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
        }
        if let link = firstLink {
            firstLink = nil
            openPairingLink(using: link)
        } else { connect() }
    }

    func openPairingLink(using link: URL) {
        guard server.pairingLink(link.absoluteString) != nil else { return }
        lastPage = nil
        load(link)
    }

    @objc func choose() { chooseServer?() }
    @objc func back() { if !failed && page.canGoBack { page.goBack() } }
    @objc func forward() { if !failed && page.canGoForward { page.goForward() } }

    @objc func pair() {
        let prompt = NSAlert()
        prompt.messageText = "Pair this Mac with \(server.name)"
        prompt.informativeText = "Paste the one-time HTTPS link for another device from nb open on \(server.host). The four digits on the screen are for matching an approval, not for this field."
        let field = NSSecureTextField(frame: NSRect(x: 0, y: 0, width: 340, height: 30))
        field.placeholderString = "One-time link for \(server.name)"
        field.setAccessibilityLabel("One-time link")
        prompt.accessoryView = field
        prompt.addButton(withTitle: "Pair")
        prompt.addButton(withTitle: "Cancel").keyEquivalent = "\u{1b}"
        prompt.window.initialFirstResponder = field
        defer { field.stringValue = "" }
        guard prompt.runModal() == .alertFirstButtonReturn else { return }
        guard let link = server.pairingLink(field.stringValue) else {
            let alert = NSAlert()
            alert.messageText = "That link does not match this server."
            alert.informativeText = "Use a new HTTPS link from the selected computer. Do not open it in Safari first."
            alert.runModal()
            return
        }
        openPairingLink(using: link)
    }

    @objc func connect() { load(lastPage ?? server.url) }

    private func load(_ target: URL) {
        timeout?.invalidate()
        pending = nil
        page.stopLoading()
        failed = false
        page.isHidden = true
        status.isHidden = false
        message.stringValue = "Connecting to \(server.name)…"
        detail.stringValue = server.url.absoluteString
        retry.isHidden = true
        pending = page.load(URLRequest(url: target, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 15))
        if pending == nil { unavailable() }
    }

    func unavailable() {
        timeout?.invalidate()
        pending = nil
        failed = true
        page.stopLoading()
        page.isHidden = true
        status.isHidden = false
        message.stringValue = server.offline
        detail.stringValue = "\(server.url.absoluteString)\nCheck Tailscale and the server, then try again."
        retry.isHidden = false
        window.makeFirstResponder(retry)
    }

    func webView(_ webView: WKWebView, didStartProvisionalNavigation navigation: WKNavigation!) {
        pending = navigation
        timeout?.invalidate()
        timeout = Timer.scheduledTimer(withTimeInterval: 20, repeats: false) { [weak self] _ in
            Task { @MainActor in
                if self?.pending != nil { self?.unavailable() }
            }
        }
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        guard pending === navigation, !failed, let url = webView.url, server.allows(url) else { return }
        timeout?.invalidate()
        pending = nil
        lastPage = url.fragment == nil ? url : server.url
        status.isHidden = true
        page.isHidden = false
        window.makeFirstResponder(page)
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        if pending === navigation { unavailable() }
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        if pending === navigation { unavailable() }
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) { unavailable() }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction, decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        guard let url = action.request.url else { decisionHandler(.cancel); return }
        if action.targetFrame?.isMainFrame == false {
            // A browser preview may embed a remote site. It gets no native bridge.
            decisionHandler(.allow)
        } else if server.allows(url) {
            if action.targetFrame == nil {
                decisionHandler(.cancel)
                webView.load(action.request)
            } else { decisionHandler(.allow) }
        } else {
            decisionHandler(.cancel)
            if action.navigationType == .linkActivated && ["https","http"].contains(url.scheme) {
                NSWorkspace.shared.open(url)
            } else if page.isHidden { unavailable() }
        }
    }

    func webView(_ webView: WKWebView, decidePolicyFor response: WKNavigationResponse, decisionHandler: @escaping (WKNavigationResponsePolicy) -> Void) {
        if response.isForMainFrame && (response.response.url.map(server.allows) != true ||
            (response.response as? HTTPURLResponse)?.statusCode ?? 0 >= 500) {
            decisionHandler(.cancel)
            unavailable()
        } else { decisionHandler(.allow) }
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }
}

#if !TESTING
@main
struct RemoteApp {
    @MainActor static func main() {
        #if CHOOSER
        let app = NSApplication.shared
        let client = Startup()
        #else
        guard let server = Server(Bundle.main.object(forInfoDictionaryKey: "NBServerOrigin") as? String ?? "") else {
            fputs("NB Code Remote requires a valid HTTPS server.\n", stderr)
            exit(78)
        }
        if CommandLine.arguments.dropFirst().first == "--check-server" {
            print(server.url.absoluteString)
            return
        }
        let app = NSApplication.shared
        let client = Remote(server: server)
        #endif
        app.setActivationPolicy(.regular)
        app.delegate = client
        withExtendedLifetime(client) { app.run() }
    }
}
#endif
