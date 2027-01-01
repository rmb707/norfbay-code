import SafariServices
import SwiftUI
import UniformTypeIdentifiers
import WebKit

/// One window: the computer it shows, the page, and what the page asks of the device.
@MainActor
final class Studio: NSObject, ObservableObject {
    enum Phase: Equatable {
        case connecting
        case ready
        case failed(String)
    }

    enum Sheet: String, Identifiable {
        case computers, scanner
        var id: Self { self }
    }

    @Published private(set) var host: Host?
    @Published private(set) var phase = Phase.connecting
    @Published private(set) var background: UIColor
    @Published var sheet: Sheet?
    /// A link from outside to a computer this device doesn't know. Any website could have made it.
    @Published var proposed: HostAddress?
    @Published private(set) var isDemo = false
    /// What was shared into the app and isn't in a message yet.
    @Published private(set) var shared: [URL] = []
    @Published var sharedProblem: String?

    let web: WKWebView
    private var wanted: URL?
    private var crashed = false
    /// Windows the page opened empty, to send them somewhere a moment later.
    private var popups: [WKWebView] = []
    private var downloads: [WKDownload: URL] = [:]

    private static let colourKey = "background"
    private static let permissionKey = "notices"
    /// What iOS said last about notices. A page starts with it.
    private static var permission: String { UserDefaults.standard.string(forKey: permissionKey) ?? "default" }

    var scene: UIWindowScene? { web.window?.windowScene }
    var isLight: Bool { background.isLight }

    override init() {
        background = UserDefaults.standard.string(forKey: Self.colourKey).flatMap(UIColor.init(hex:)) ?? UIColor(hex: "#09090c")!
        let settings = WKWebViewConfiguration()
        settings.websiteDataStore = .default()
        settings.allowsInlineMediaPlayback = true
        settings.mediaTypesRequiringUserActionForPlayback = []
        // Some links are opened only after the computer has answered, too late to count as a tap.
        settings.preferences.javaScriptCanOpenWindowsAutomatically = true
        settings.setURLSchemeHandler(Demo.Files(), forURLScheme: Demo.scheme)
        web = WKWebView(frame: .zero, configuration: settings)
        super.init()
        let content = settings.userContentController
        content.add(WeakHandler(self), name: "nbColour")
        content.addScriptMessageHandler(WeakHandler(self), contentWorld: .page, name: "nbNotify")
        content.addScriptMessageHandler(WeakHandler(self), contentWorld: .page, name: "nbApp")
        web.navigationDelegate = self
        web.uiDelegate = self
        web.allowsBackForwardNavigationGestures = true
        web.isOpaque = false
        // The page fills the window, keeps clear of the edges itself, and scrolls inside itself.
        web.scrollView.contentInsetAdjustmentBehavior = .never
        web.scrollView.bounces = false
        paint()
        Windows.shared.add(self)
    }

    // MARK: Which computer

    /// `kept` is what this window showed before the app was closed.
    func start(kept: String?) {
        guard host == nil else { return }
        if let address = Windows.shared.takeWaiting() { return connect(to: address) }
        let store = HostStore.shared
        if let host = kept.flatMap(store.host) ?? store.hosts.first { connect(to: HostAddress(host.origin)!) }
    }

    func connect(to address: HostAddress) {
        sheet = nil
        isDemo = false
        host = HostStore.shared.use(address.origin)
        load(address.open)
    }

    func follow(_ link: URL) {
        guard let address = HostAddress(link.absoluteString) else { return }
        // Any website could have made this link.
        if isListed(address.origin) { connect(to: address) }
        else { proposed = address }
    }

    private func isListed(_ origin: String) -> Bool { HostStore.shared.host(origin) != nil }

    func remove(_ computer: Host) {
        HostStore.shared.remove(computer)
        hostsChanged()
        // After the page has left it.
        SiteData.forget(computer.origin)
    }

    private var scannedAddress: HostAddress?
    /// Whether the person is busy with another computer, or with a question about one.
    var isChoosing: Bool { sheet != nil || proposed != nil || scannedAddress != nil }

    /// Anybody can print a code, so one for a computer that isn't known asks like a link does.
    func scanned(_ address: HostAddress) {
        if isListed(address.origin) { return connect(to: address) }
        // The question can't show while the scanner is up.
        scannedAddress = address
        sheet = nil
    }

    func sheetClosed() {
        if let scannedAddress { proposed = scannedAddress }
        scannedAddress = nil
        takeKeyboard()
    }

    func startDemo() {
        sheet = nil
        host = nil
        isDemo = true
        load(Demo.start)
    }

    func leaveDemo() {
        isDemo = false
        blank()
        start(kept: nil)
    }

    private func blank() {
        wanted = nil
        web.load(URLRequest(url: URL(string: "about:blank")!))
    }

    // MARK: Shared into the app

    func lookForShared() {
        shared = SharedInbox.items()
        sharedProblem = nil
    }

    func discardShared() {
        SharedInbox.clear()
        lookForShared()
    }

    /// Puts it into the message box. Sending it stays with the person.
    func addShared() async {
        var texts: [String] = []
        var files: [[String: String]] = []
        // Before anything is read: a long video would take all the memory there is.
        guard SharedInbox.fits(shared) else {
            sharedProblem = "That is more than 25 MB. Add it from the message box instead."
            return
        }
        for url in shared {
            guard let data = try? Data(contentsOf: url) else {
                sharedProblem = "\(url.lastPathComponent) can’t be read. Discard it and share it again."
                return
            }
            if url.pathExtension == SharedInbox.textExtension { texts.append(String(decoding: data, as: UTF8.self)) }
            else {
                let type = UTType(filenameExtension: url.pathExtension)?.preferredMIMEType ?? "application/octet-stream"
                files.append(["name": url.lastPathComponent, "type": type, "base64": data.base64EncodedString()])
            }
        }
        let added = try? await web.callAsyncJavaScript("return window.__nbShare ? window.__nbShare(texts, files) : false", arguments: ["texts": texts, "files": files], in: nil, contentWorld: .page)
        if added as? Bool == true { discardShared() }
        else { sharedProblem = "Open a thread first, then add it." }
    }

    /// Its name or address was changed, or it was removed.
    func hostsChanged() {
        guard let host else { return }
        if let same = HostStore.shared.host(host.origin) { self.host = same }
        else if let next = HostStore.shared.hosts.first { connect(to: HostAddress(next.origin)!) }
        else {
            self.host = nil
            blank()
        }
    }

    // MARK: The page

    func reload() {
        if isDemo { return load(Demo.start) }
        guard let host else { return }
        let here = web.url.flatMap { HostAddress.origin(of: $0) == host.origin ? $0 : nil }
        load(here ?? wanted ?? host.url)
    }

    func clearCache() async {
        // Not the page's storage: it has the key that lets this device in.
        await WKWebsiteDataStore.default().removeData(ofTypes: [WKWebsiteDataTypeDiskCache, WKWebsiteDataTypeMemoryCache], modifiedSince: .distantPast)
        reload()
    }

    /// Opens a place in NB Code without loading it anew when it is there.
    func open(_ path: String) {
        guard let host, let url = URL(string: host.origin + path) else { return }
        guard phase == .ready else { return load(url) }
        web.callAsyncJavaScript("if (!window.__nbOpen) return false; window.__nbOpen(path); return true;", arguments: ["path": path], in: nil, in: .page) { [weak self] result in
            if (try? result.get()) as? Bool != true { self?.load(url) }
        }
    }

    /// NB Code has shortcuts of its own, and only hears them while the page has the keyboard.
    func takeKeyboard() {
        if sheet == nil, phase == .ready, !AppLock.shared.isLocked { web.becomeFirstResponder() }
    }

    func becameActive() {
        if crashed { reload() }
        lookForShared()
        takeKeyboard()
        // Somebody may have changed it in the settings of the device.
        if phase == .ready { askPermission() }
    }

    /// Runs while the connection is lost, and ends when it is back.
    func waitForComputer() async {
        guard let host, case .failed = phase else { return }
        while !Task.isCancelled {
            if await Health.check(host.origin).isGood, !Task.isCancelled { return reload() }
            try? await Task.sleep(for: .seconds(3))
        }
    }

    private func load(_ url: URL) {
        crashed = false
        phase = .connecting
        wanted = url
        placeScript()
        askPermission()
        // Without this an address that is open already, or differs only after the `#`, would not load anything.
        if let now = web.url, now.absoluteString.prefix(while: { $0 != "#" }) == url.absoluteString.prefix(while: { $0 != "#" }), url.fragment == nil || url.fragment == now.fragment {
            web.reload()
        } else {
            web.load(URLRequest(url: url, timeoutInterval: 15))
        }
    }

    /// Hands iOS's answer about notices to the page, which never waits for it: it can take minutes.
    private func askPermission() {
        Task {
            UserDefaults.standard.set(await Notices.shared.permission(), forKey: Self.permissionKey)
            placeScript()
            tellPermission()
        }
    }

    private func tellPermission() {
        web.evaluateJavaScript("window.__nbPermission?.('\(Self.permission)')")
    }

    private func placeScript() {
        let source = Self.script.replacingOccurrences(of: "\"PERMISSION\"", with: "\"\(Self.permission)\"")
        let content = web.configuration.userContentController
        content.removeAllUserScripts()
        content.addUserScript(WKUserScript(source: source, injectionTime: .atDocumentStart, forMainFrameOnly: true))
    }

    private static let script = try! String(contentsOf: Bundle.main.url(forResource: "page", withExtension: "js")!, encoding: .utf8)

    private func failed(_ error: Error) {
        let error = error as NSError
        // Another page came first, or it turned into a download.
        if error.domain == NSURLErrorDomain && error.code == NSURLErrorCancelled || error.domain == "WebKitErrorDomain" && error.code == 102 { return }
        phase = .failed(error.localizedDescription)
    }

    private func paint() {
        web.backgroundColor = background
        web.scrollView.backgroundColor = background
        web.underPageBackgroundColor = background
    }

    private func isOwn(_ origin: WKSecurityOrigin) -> Bool {
        HostAddress.origin(scheme: origin.protocol, host: origin.host, port: origin.port) == shownOrigin
    }

    private var shownOrigin: String? { isDemo ? Demo.origin : host?.origin }

    // MARK: Things over the page

    private func present(_ controller: UIViewController) -> Bool {
        guard var top = web.window?.rootViewController else { return false }
        while let next = top.presentedViewController, !next.isBeingDismissed { top = next }
        top.present(controller, animated: true)
        return true
    }

    func openOutside(_ url: URL) {
        if ["http", "https"].contains(url.scheme?.lowercased()) { _ = present(SFSafariViewController(url: url)) }
        else { UIApplication.shared.open(url) }
    }

    /// Shows a question of the page. `answer` gets the button and the text, and is always called.
    private func ask(_ message: String, buttons: [String], field: String? = nil, answer: @escaping (Int, String?) -> Void) {
        let alert = UIAlertController(title: nil, message: message, preferredStyle: .alert)
        if let field { alert.addTextField { $0.text = field } }
        for (at, title) in buttons.enumerated() {
            let action = UIAlertAction(title: title, style: title == "Cancel" ? .cancel : .default) { [weak alert] _ in answer(at, alert?.textFields?.first?.text) }
            alert.addAction(action)
            if title == "OK" { alert.preferredAction = action }
        }
        if !present(alert) { answer(0, nil) }
    }
}

// MARK: - What the page tells the app

extension Studio: WKScriptMessageHandler, WKScriptMessageHandlerWithReply {
    func userContentController(_: WKUserContentController, didReceive message: WKScriptMessage) {
        guard message.webView === web, message.frameInfo.isMainFrame, let text = message.body as? String, let colour = UIColor(hex: text) else { return }
        background = colour
        UserDefaults.standard.set(text, forKey: Self.colourKey)
        paint()
    }

    func userContentController(_: WKUserContentController, didReceive message: WKScriptMessage) async -> (Any?, String?) {
        guard message.frameInfo.isMainFrame, isOwn(message.frameInfo.securityOrigin), let shownOrigin else { return (nil, nil) }
        if message.name == "nbApp" {
            sheet = .computers
            return (nil, nil)
        }
        guard let body = message.body as? [String: Any] else { return (nil, nil) }
        return (await Notices.shared.take(body, from: shownOrigin), nil)
    }
}

/// The web view keeps its handlers, and the window would never go away.
private final class WeakHandler: NSObject, WKScriptMessageHandler, WKScriptMessageHandlerWithReply {
    private weak var studio: Studio?
    init(_ studio: Studio) { self.studio = studio }

    func userContentController(_ content: WKUserContentController, didReceive message: WKScriptMessage) {
        studio?.userContentController(content, didReceive: message)
    }

    func userContentController(_ content: WKUserContentController, didReceive message: WKScriptMessage) async -> (Any?, String?) {
        await studio?.userContentController(content, didReceive: message) ?? (nil, nil)
    }
}

// MARK: - Where the page goes

extension Studio: WKNavigationDelegate {
    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
        guard let url = action.request.url, let scheme = url.scheme?.lowercased() else { return .cancel }
        if webView !== web {
            if ["about", "blob", "data"].contains(scheme) { return .allow }
            popups.removeAll { $0 === webView }
            openOutside(url)
            return .cancel
        }
        if action.shouldPerformDownload { return .download }
        guard ["http", "https"].contains(scheme) else {
            if ["about", "blob", "data"].contains(scheme) || scheme == Demo.scheme && isDemo { return .allow }
            if action.navigationType == .linkActivated { openOutside(url) }
            return .cancel
        }
        guard action.targetFrame?.isMainFrame == true else { return .allow }
        // A link leaves NB Code only over it. A sign-in that the page itself goes to comes back by itself.
        if action.navigationType == .linkActivated, HostAddress.origin(of: url) != host?.origin {
            openOutside(url)
            return .cancel
        }
        return .allow
    }

    func webView(_ webView: WKWebView, decidePolicyFor response: WKNavigationResponse) async -> WKNavigationResponsePolicy {
        guard webView === web else { return .cancel }
        let http = response.response as? HTTPURLResponse
        // Tailscale answers itself while NB Code isn't running.
        if response.isForMainFrame, phase != .ready, let status = http?.statusCode, status >= 400 {
            phase = .failed("NB Code isn’t running there (\(status)).")
            return .cancel
        }
        let isAttachment = http?.value(forHTTPHeaderField: "Content-Disposition")?.lowercased().hasPrefix("attachment") == true
        return isAttachment || !response.canShowMIMEType ? .download : .allow
    }

    func webView(_ webView: WKWebView, didCommit _: WKNavigation!) {
        if webView === web, host != nil || isDemo { phase = .ready }
    }

    func webView(_ webView: WKWebView, didFinish _: WKNavigation!) {
        guard webView === web else { return }
        takeKeyboard()
        // The answer may have come while the page was on its way.
        tellPermission()
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation _: WKNavigation!, withError error: Error) {
        if webView === web { failed(error) }
    }

    func webView(_ webView: WKWebView, didFail _: WKNavigation!, withError error: Error) {
        if webView === web { failed(error) }
    }

    /// iPadOS takes back the memory of pages nobody looks at.
    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        guard webView === web else { return }
        crashed = true
        if scene?.activationState == .foregroundActive { reload() }
    }

    func webView(_: WKWebView, navigationAction _: WKNavigationAction, didBecome download: WKDownload) { download.delegate = self }
    func webView(_: WKWebView, navigationResponse _: WKNavigationResponse, didBecome download: WKDownload) { download.delegate = self }
}

// MARK: - What a browser does around a page

extension Studio: WKUIDelegate {
    func webView(_ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration, for action: WKNavigationAction, windowFeatures _: WKWindowFeatures) -> WKWebView? {
        guard let url = action.request.url, !url.absoluteString.isEmpty, url.absoluteString != "about:blank" else {
            let popup = WKWebView(frame: .zero, configuration: configuration)
            popup.navigationDelegate = self
            popup.uiDelegate = self
            popups.append(popup)
            return popup
        }
        if HostAddress.origin(of: url) == host?.origin { web.load(action.request) } else { openOutside(url) }
        return nil
    }

    func webViewDidClose(_ webView: WKWebView) { popups.removeAll { $0 === webView } }

    /// iPadOS asks once for the app. After that only the computer this window shows may listen.
    func webView(_: WKWebView, requestMediaCapturePermissionFor origin: WKSecurityOrigin, initiatedByFrame _: WKFrameInfo, type _: WKMediaCaptureType, decisionHandler: @escaping (WKPermissionDecision) -> Void) {
        decisionHandler(isOwn(origin) && shownOrigin.map(isListed) == true ? .grant : .deny)
    }

    func webView(_: WKWebView, runJavaScriptAlertPanelWithMessage message: String, initiatedByFrame _: WKFrameInfo, completionHandler: @escaping () -> Void) {
        ask(message, buttons: ["OK"]) { _, _ in completionHandler() }
    }

    func webView(_: WKWebView, runJavaScriptConfirmPanelWithMessage message: String, initiatedByFrame _: WKFrameInfo, completionHandler: @escaping (Bool) -> Void) {
        ask(message, buttons: ["Cancel", "OK"]) { button, _ in completionHandler(button == 1) }
    }

    func webView(_: WKWebView, runJavaScriptTextInputPanelWithPrompt prompt: String, defaultText: String?, initiatedByFrame _: WKFrameInfo, completionHandler: @escaping (String?) -> Void) {
        ask(prompt, buttons: ["Cancel", "OK"], field: defaultText ?? "") { button, text in completionHandler(button == 1 ? text : nil) }
    }
}

// MARK: - What a removed computer leaves behind

/// Removes what a computer's page kept here, the key that lets this device in included. WebKit removes by site, which for
/// a name in a tailnet is every computer of it, so an empty page at the address clears its own storage.
@MainActor
private final class SiteData: NSObject, WKNavigationDelegate {
    private static var working: Set<SiteData> = []
    private let view = WKWebView(frame: .zero)

    static func forget(_ origin: String) {
        guard let url = URL(string: origin), let host = url.host(percentEncoded: false) else { return }
        let one = SiteData()
        working.insert(one)
        one.view.navigationDelegate = one
        one.view.loadHTMLString("", baseURL: url)
        // Cookies belong to the name, not to the port.
        Task {
            let cookies = WKWebsiteDataStore.default().httpCookieStore
            for cookie in await cookies.allCookies() where cookie.domain == host { await cookies.deleteCookie(cookie) }
        }
    }

    func webView(_ webView: WKWebView, didFinish _: WKNavigation!) {
        Task {
            _ = try? await webView.callAsyncJavaScript(
                """
                localStorage.clear()
                for (const one of await indexedDB.databases()) indexedDB.deleteDatabase(one.name)
                if (window.caches) for (const name of await caches.keys()) await caches.delete(name)
                """, contentWorld: .page)
            Self.working.remove(self)
        }
    }
}

// MARK: - Files the page saves

extension Studio: WKDownloadDelegate {
    func download(_ download: WKDownload, decideDestinationUsing _: URLResponse, suggestedFilename name: String) async -> URL? {
        let folder = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        downloads[download] = folder.appending(path: name)
        return downloads[download]
    }

    func downloadDidFinish(_ download: WKDownload) {
        guard let file = downloads.removeValue(forKey: download) else { return }
        _ = present(UIDocumentPickerViewController(forExporting: [file]))
    }

    func download(_ download: WKDownload, didFailWithError error: Error, resumeData _: Data?) {
        downloads[download] = nil
        ask("The file could not be saved. \(error.localizedDescription)", buttons: ["OK"]) { _, _ in }
    }
}

extension UIColor {
    /// `#rrggbb`
    convenience init?(hex: String) {
        guard hex.count == 7, hex.hasPrefix("#"), let value = Int(hex.dropFirst(), radix: 16) else { return nil }
        self.init(red: CGFloat(value >> 16) / 255, green: CGFloat(value >> 8 & 255) / 255, blue: CGFloat(value & 255) / 255, alpha: 1)
    }

    var isLight: Bool {
        var (red, green, blue) = (CGFloat.zero, CGFloat.zero, CGFloat.zero)
        getRed(&red, green: &green, blue: &blue, alpha: nil)
        return 0.299 * red + 0.587 * green + 0.114 * blue > 0.5
    }
}
