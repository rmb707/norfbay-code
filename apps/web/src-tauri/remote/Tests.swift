import AppKit
import WebKit

@main
struct Tests {
    @MainActor static func main() {
        let server = Server("https://build.example.com:7337")!
        for bad in ["", "http://build.example.com:7337", "https://localhost:7337", "https://127.0.0.1:7337",
                    "https://user@build.example.com", "https://build.example.com/path", "https://build.example.com#secret",
                    "https://build.example.com?x=1", "https://build.example.com:65536", "file:///tmp"] {
            precondition(Server(bad) == nil, "unexpected server accepted")
        }
        precondition(server.allows(URL(string:"https://build.example.com:7337/?thread=example")!))
        precondition(Server("https://build.example.com")!.allows(URL(string:"https://build.example.com:443/a")!))
        for address in ["http://build.example.com:7337", "https://build.example.com", "https://build.example.com.other.example:7337",
                        "https://other.example.com:7337", "https://build.example.com:7337@other.example.com", "file:///tmp"] {
            precondition(!server.allows(URL(string:address)!))
        }
        let example = "#allow=" + String(repeating: "a", count: 32)
        precondition(server.pairingLink("https://build.example.com:7337/" + example) != nil)
        for wrong in ["https://other.example.com:7337/", "https://build.example.com/",
                      "http://build.example.com:7337/", "https://build.example.com:7337/another",
                      "https://build.example.com:7337/?other"] {
            precondition(server.pairingLink(wrong + example) == nil)
        }
        precondition(server.pairingLink("https://build.example.com:7337/#allow=1234") == nil)
        let link = "https://build.example.com:7337/" + example
        let chosen = Destination(link)!
        precondition(chosen.once?.absoluteString == link && chosen.server.url.fragment == nil)
        precondition(Destination("https://build.example.com:7337")?.once == nil)
        precondition(Destination(link + "x") == nil && Destination("https://build.example.com/#bad") == nil)
        print("Origin and URL validation passed")
        let local = LocalWorkspace.command(bundle: URL(fileURLWithPath: "/Example.app"),
            support: URL(fileURLWithPath: "/ExampleSupport"),
            inherited: ["NB_CODE_HOME":"/old", "NB_CODE_PORT":"7337", "NB_CODE_REPO_ROOT":"/old", "PATH":"/bin"])
        precondition(local.environment?["NB_CODE_HOME"] == "/ExampleSupport/NB Code Connect/Local")
        precondition(local.environment?["NB_CODE_PORT"] == "7348")
        precondition(local.environment?["NB_CODE_REPO_ROOT"] == nil)
        precondition(local.environment?["PATH"] == "/bin" && !local.isRunning)
        print("Local mode is isolated and requires a launch")
        let app = NSApplication.shared
        app.setActivationPolicy(.prohibited)
        let name = "chooser-test-" + UUID().uuidString
        let prefs = UserDefaults(suiteName: name)!
        defer { prefs.removePersistentDomain(forName: name) }
        let chooser = Startup(defaults: prefs)
        chooser.applicationDidFinishLaunching(Notification(name: NSApplication.didFinishLaunchingNotification))
        chooser.address.stringValue = "http://localhost:7337"
        chooser.connect()
        precondition(chooser.client == nil && prefs.string(forKey: "LastRemoteOrigin") == nil)
        chooser.address.stringValue = "https://offline.invalid:7337/" + example
        chooser.connect()
        let remote = chooser.client!
        precondition(prefs.string(forKey: "LastRemoteOrigin") == remote.server.url.absoluteString)
        precondition(chooser.address.stringValue == remote.server.url.absoluteString && !chooser.address.stringValue.contains("#"))
        print("Chooser rejects insecure URLs and remembers a valid origin")
        func waitForFailure() {
            let until = Date().addingTimeInterval(25)
            while remote.retry.isHidden && Date() < until {
                RunLoop.main.run(until: Date().addingTimeInterval(0.05))
            }
            precondition(remote.page.isHidden && !remote.status.isHidden && !remote.retry.isHidden)
            precondition(remote.message.stringValue == "OFFLINE doesn't answer")
        }
        waitForFailure()
        remote.retry.performClick(nil)
        precondition(remote.retry.isHidden && remote.message.stringValue == "Connecting to OFFLINE…")
        waitForFailure()
        print("WebKit offline state and Retry passed without a daemon")
        remote.window.orderOut(nil)

        // Use an in-memory document with the configured origin, without
        // connecting to a production server or supplying an account.
        let preview = Remote(server: server)
        preview.page.navigationDelegate = preview
        preview.page.isHidden = true
        preview.page.loadHTMLString("<title>NB Code workspace</title><main>Workspace</main>", baseURL: server.url)
        let until = Date().addingTimeInterval(8)
        while (preview.page.isHidden || preview.page.title != "NB Code workspace") && Date() < until {
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        }
        precondition(!preview.page.isHidden && preview.status.isHidden && preview.page.title == "NB Code workspace",
                     "hidden=\(preview.page.isHidden), status=\(preview.status.isHidden), loading=\(preview.page.isLoading), origin=\(preview.page.url?.host ?? "none"), title=\(preview.page.title ?? "none"), state=\(preview.message.stringValue)")
        print("Same-origin WebKit document opened")
        if CommandLine.arguments.count == 2 {
            let support = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
            let desktop = LocalWorkspace.command(bundle: URL(fileURLWithPath: CommandLine.arguments[1]), support: support, inherited: ProcessInfo.processInfo.environment)
            do {
                try desktop.run()
                defer { if desktop.isRunning { desktop.terminate() } }
                let health = Process()
                health.executableURL = URL(fileURLWithPath: "/usr/bin/curl")
                health.arguments = ["-fsS", "--retry-connrefused", "--retry", "6", "--retry-delay", "1", "--max-time", "4", "http://127.0.0.1:7348/api/health"]
                let data = Pipe()
                health.standardOutput = data
                try health.run()
                health.waitUntilExit()
                precondition(health.terminationStatus == 0 && desktop.isRunning)
                let info = try JSONSerialization.jsonObject(with: data.fileHandleForReading.readDataToEndOfFile()) as! [String:Any]
                precondition(info["version"] as? String == "0.16.8")
                precondition(FileManager.default.fileExists(atPath: desktop.environment!["NB_CODE_HOME"]!))
                print("Bundled Mac desktop started an isolated local server on the requested port")
            } catch { fatalError("Local desktop did not start: \(error)") }
        }
    }
}
