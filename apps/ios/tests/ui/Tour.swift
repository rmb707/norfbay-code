import XCTest

/// Taps through the app on a simulator: `apps/ios/tests/ui.sh <simulator>`. The approval cases and the pictures
/// need `apps/mobile/tests/computer.mjs` running. With `NBCODE_SHOTS` set to a folder it also leaves pictures there.
final class Tour: XCTestCase {
    private var app = XCUIApplication()
    /// Marks the pictures of the browser apart from those of the app.
    private var picturesOf = ""
    /// How a version on the Home Screen is opened again: by its icon, not as an app.
    private var reopen: (() -> Void)?
    private var web: XCUIElement { app.webViews.firstMatch }
    /// The first connection of an app that was just installed. On a busy Mac the simulator takes minutes to let it start.
    private let connecting: TimeInterval = 300

    override func setUp() {
        continueAfterFailure = false
    }

    // MARK: The demo

    func testDemo() {
        // As on a device that knows no computer, whatever an earlier run left.
        app.launchArguments = ["-hosts", ""]
        app.launch()
        shot("welcome")
        app.buttons["Try the Demo"].tap()
        XCTAssert(app.staticTexts["Made-up projects. Nothing is sent."].waitForExistence(timeout: 5), "the demo is marked as one")
        let approve = web.buttons["Approve and continue"].firstMatch
        XCTAssert(approve.waitForExistence(timeout: 60), "the demo shows a request for a yes")
        shot("demo-approval")
        approve.tap()
        allowNotices()
        XCTAssert(says("nothing was really run").waitForExistence(timeout: 20))
        shot("demo-approved")
        says("See what changed").tap()
        XCTAssert(says("map.ts").waitForExistence(timeout: 20), "the offline demo includes the sample change")
        shot("demo-changes")
    }

    // MARK: A computer

    func testApprovals() throws {
        let computer = try Computer()
        app.launchArguments = [try computer.get("link")["address"] as! String]
        app.launch()
        XCTAssert(web.textViews.firstMatch.waitForExistence(timeout: connecting), "the code from the computer lets the device in")
        // From now on the app remembers the computer.
        app.launchArguments = []
        try approvals(computer)
    }

    /// A device that never had a computer connects to the only one it finds. With two, or after a Cancel, the person chooses.
    func testNearby() throws {
        let computer = try Computer()
        let connects = app.staticTexts["Connecting by itself…"]
        let new = ["-hosts", "", "-hadComputer", "NO", "-nearby"]
        app.launchArguments = new + ["Studio Mac=127.0.0.1:7440,Laptop=127.0.0.1:7449"]
        app.launch()
        XCTAssert(says("Laptop", in: app).waitForExistence(timeout: 20))
        XCTAssertFalse(connects.waitForExistence(timeout: 4), "with two it waits for a tap")
        app.terminate()
        app.launchArguments = new + ["Studio Mac=127.0.0.1:7440", "-patience", "25"]
        app.launch()
        XCTAssert(connects.waitForExistence(timeout: 20))
        app.buttons["Cancel"].tap()
        XCTAssertFalse(web.waitForExistence(timeout: 28), "after a Cancel it stays")
        shot("nearby")
        app.terminate()
        app.launchArguments = new + ["Studio Mac=127.0.0.1:7440"]
        app.launch()
        XCTAssert(web.waitForExistence(timeout: 30), "it connects without a tap")
        sleep(3)
        _ = try computer.get("allow")
        XCTAssert(web.textViews.firstMatch.waitForExistence(timeout: connecting), "the computer still decides who gets in")
    }

    /// The names of a home router work over plain HTTP, which iOS refuses for them unless the app says so.
    func testHomeNames() {
        for name in ["nas.lan", "nas.home.arpa", "nas.internal"] {
            app.terminate()
            app.launchArguments = ["http://\(name):7440"]
            app.launch()
            // Nothing has that name here, and that is all that is wrong with it.
            let unknown = app.staticTexts.matching(NSPredicate(format: "label CONTAINS 'hostname could not be found'")).firstMatch
            XCTAssert(unknown.waitForExistence(timeout: 60), "\(name) is looked up")
        }
    }

    /// While NB Code is locked, nothing typed reaches the page behind the lock.
    func testLock() throws {
        let computer = try Computer()
        app.launchArguments = [try computer.get("link")["address"] as! String]
        app.launch()
        let box = web.textViews.firstMatch
        XCTAssert(box.waitForExistence(timeout: connecting))
        app.terminate()

        // Turns the lock on: a launch argument counts as a setting. A simulator takes any passcode.
        app.launchArguments = ["-lock", "YES"]
        app.launch()
        let prompt = XCUIApplication(bundleIdentifier: "com.apple.LocalAuthenticationUIService")
        let passcode = prompt.secureTextFields.firstMatch
        XCTAssert(passcode.waitForExistence(timeout: 30), "the app asks who is there")
        passcode.typeText("1234\n")
        XCTAssert(passcode.waitForNonExistence(timeout: 20))
        XCTAssert(box.waitForExistence(timeout: 30))
        box.tap()
        XCTAssert(app.keyboards.firstMatch.waitForExistence(timeout: 10), "the message box takes the keyboard")

        XCUIDevice.shared.press(.home)
        sleep(3)
        app.activate()
        XCTAssert(passcode.waitForExistence(timeout: 30), "the app asks again")
        prompt.buttons["Cancel"].tap()
        XCTAssert(app.buttons["Unlock"].waitForExistence(timeout: 10))
        sleep(3)
        XCTAssertFalse(app.keyboards.firstMatch.exists, "nothing takes typing while locked")

        app.buttons["Unlock"].tap()
        XCTAssert(passcode.waitForExistence(timeout: 30))
        passcode.typeText("1234\n")
        XCTAssert(passcode.waitForNonExistence(timeout: 20))
        box.tap()
        XCTAssert(app.keyboards.firstMatch.waitForExistence(timeout: 10), "and it takes it again afterwards")
    }

    /// The page loads at once, whether or not iOS has said anything about notices. Here it never does.
    func testSilentNotices() throws {
        let computer = try Computer()
        app.launchArguments = ["-silentNotices", "YES", try computer.get("link")["address"] as! String]
        app.launch()
        XCTAssert(web.textViews.firstMatch.waitForExistence(timeout: 90), "the page doesn't wait for the answer")
    }

    /// Removing a computer takes the key that let this device in with it.
    func testRemove() throws {
        let computer = try Computer()
        let address = try computer.get("link")["address"] as! String
        app.launchArguments = [address]
        app.launch()
        XCTAssert(web.textViews.firstMatch.waitForExistence(timeout: connecting))
        // Nothing answers there, so the app shows the way to the list of computers.
        app.terminate()
        app.launchArguments = ["http://127.0.0.1:7499"]
        app.launch()
        let switching = app.buttons["Switch Computer"]
        XCTAssert(switching.waitForExistence(timeout: 30))
        switching.tap()
        let computerOfTest = app.cells.containing(NSPredicate(format: "label CONTAINS 'http://127.0.0.1:7440'")).firstMatch
        XCTAssert(computerOfTest.waitForExistence(timeout: 10))
        computerOfTest.swipeLeft()
        app.buttons["Remove"].tap()
        sleep(3)

        app.terminate()
        app.launchArguments = ["http://127.0.0.1:7440/"]
        app.launch()
        XCTAssert(says("Let this browser").waitForExistence(timeout: 60), "the computer has to let the device in again")
    }

    /// The same cases in Safari, whose engine also runs the version on the home screen.
    func testSafari() throws {
        let computer = try Computer()
        app = XCUIApplication(bundleIdentifier: "com.apple.mobilesafari")
        picturesOf = "safari-"
        app.terminate()
        XCUIDevice.shared.system.open(URL(string: try computer.get("link")["address"] as! String)!)
        XCTAssert(web.textViews.firstMatch.waitForExistence(timeout: connecting), "the code from the computer lets the browser in")
        try approvals(computer)
    }

    /// Shared from another app with the system's share sheet, it waits until it is added, and isn't sent by itself.
    func testShare() throws {
        let computer = try Computer()
        app.launchArguments = [try computer.get("link")["address"] as! String]
        app.launch()
        XCTAssert(web.textViews.firstMatch.waitForExistence(timeout: connecting))
        app.launchArguments = []

        let safari = XCUIApplication(bundleIdentifier: "com.apple.mobilesafari")
        safari.terminate()
        XCUIDevice.shared.system.open(URL(string: "http://127.0.0.1:7440/Shared-trail")!)
        openShareSheet(safari)
        safari.cells["NB Code"].firstMatch.tap()
        sleep(4)

        app.activate()
        let add = app.buttons["Add to Message"]
        XCTAssert(add.waitForExistence(timeout: 30), "what was shared waits")
        shot("shared")
        add.tap()
        let box = web.textViews.matching(NSPredicate(format: "value CONTAINS 'Shared-trail'")).firstMatch
        XCTAssert(box.waitForExistence(timeout: 20), "it is in the message box")
        XCTAssertFalse(add.exists)
    }

    /// The same cases in the version that Safari puts on the Home Screen. It runs only when asked for, with
    /// `TEST_RUNNER_NBCODE_HOME_SCREEN=1`, on a simulator without the app: both icons are called NB Code.
    func testHomeScreen() throws {
        try XCTSkipIf(ProcessInfo.processInfo.environment["NBCODE_HOME_SCREEN"] == nil, "not asked for")
        let computer = try Computer()
        let safari = XCUIApplication(bundleIdentifier: "com.apple.mobilesafari")
        let springboard = XCUIApplication(bundleIdentifier: "com.apple.springboard")
        picturesOf = "home-"
        safari.terminate()
        XCUIDevice.shared.system.open(URL(string: try computer.get("link")["address"] as! String)!)
        XCTAssert(safari.webViews.textViews.firstMatch.waitForExistence(timeout: 60))
        openShareSheet(safari)
        safari.cells["View More"].firstMatch.tap()
        let add = safari.cells["Add to Home Screen"].firstMatch
        if !add.waitForExistence(timeout: 5) { safari.swipeUp() }
        add.tap()
        safari.buttons["Add"].firstMatch.tap()
        sleep(3)
        XCUIDevice.shared.press(.home)
        let icon = springboard.icons["NB Code"].firstMatch
        // A new icon goes to the page that has room.
        for _ in 0..<3 where !(icon.waitForExistence(timeout: 5) && icon.isHittable) { springboard.swipeLeft() }
        XCTAssert(icon.isHittable, "the icon is on the Home Screen")
        icon.tap()
        sleep(10)
        shot("installed")
        app = XCUIApplication(bundleIdentifier: "com.apple.webapp")
        reopen = { icon.tap() }
        // The installed version keeps its own storage, so it is a browser of its own to let in.
        _ = try computer.get("allow")
        XCTAssert(web.textViews.firstMatch.waitForExistence(timeout: connecting), "the installed version is let in")
        // It starts on the newest thread. The requests are put to another one.
        web.buttons["Show sidebar"].firstMatch.tap()
        let thread = says("Offline tiles for the map")
        if !thread.waitForExistence(timeout: 5) { says("Trail Maps").tap() }
        thread.tap()
        shot("let-in")
        try approvals(computer)
    }

    private func openShareSheet(_ safari: XCUIApplication) {
        let menu = safari.buttons["MoreMenuButton"]
        XCTAssert(menu.waitForExistence(timeout: 30))
        menu.tap()
        let share = safari.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Share'")).firstMatch
        XCTAssert(share.waitForExistence(timeout: 10))
        share.tap()
        sleep(3)
    }

    private func approvals(_ computer: Computer) throws {
        shot("paired")

        // The network is gone at the moment of the tap, and the device goes to sleep.
        try computer.ask("lost")
        let approve = web.buttons["Approve and continue"].firstMatch
        XCTAssert(approve.waitForExistence(timeout: 30))
        try computer.net("off")
        approve.tap()
        XCTAssert(says("hasn’t arrived").waitForExistence(timeout: 20), "the app says that the answer is still on its way")
        shot("waiting")
        XCTAssertEqual(try computer.status("lost"), "pending")
        XCUIDevice.shared.press(.home)
        sleep(5)
        try computer.net("on")
        if let reopen { reopen() } else { app.activate() }
        try computer.arrives("lost", as: "approved", told: 1)

        // The app is closed before the answer got out.
        try computer.ask("closed")
        XCTAssert(approve.waitForExistence(timeout: 30))
        try computer.net("off")
        approve.tap()
        XCTAssert(says("hasn’t arrived").waitForExistence(timeout: 20))
        app.terminate()
        try computer.net("on")
        if let reopen { reopen() } else { app.launch() }
        try computer.arrives("closed", as: "approved", told: 1)

        // The answer arrives, its reply doesn't, and NB Code restarts.
        try computer.ask("reply")
        XCTAssert(approve.waitForExistence(timeout: 60))
        try computer.net("lose")
        approve.tap()
        try computer.arrives("reply", as: "approved", told: 1)
        _ = try computer.get("restart")
        sleep(8)
        XCTAssertFalse(says("was not taken").exists, "a lost reply is not a problem of the person")
        try computer.arrives("reply", as: "approved", told: 1)

        // Somebody else answers while this device has no network.
        try computer.ask("elsewhere")
        let deny = web.buttons["Deny"].firstMatch
        XCTAssert(deny.waitForExistence(timeout: 60))
        try computer.net("off")
        deny.tap()
        try computer.approves("elsewhere")
        try computer.net("on")
        XCTAssert(says("already answered").waitForExistence(timeout: 40), "the late no is refused and the person is told")
        shot("refused")
        XCTAssertEqual(try computer.status("elsewhere"), "approved")
    }

    // MARK: Pictures for the stores

    /// Takes them from a computer that was just started, without the demo's banner:
    /// `apps/ios/tests/ui.sh <simulator> <build> <pictures> -only-testing:NBCodeUITests/Tour/testPictures`.
    func testPictures() throws {
        try XCTSkipIf(ProcessInfo.processInfo.environment["NBCODE_SHOTS"] == nil, "no folder for pictures")
        let computer = try Computer()
        _ = try computer.get("clear")
        app.launchArguments = [try computer.get("link")["address"] as! String]
        app.launch()
        XCTAssert(web.textViews.firstMatch.waitForExistence(timeout: connecting))
        try computer.ask("picture")
        XCTAssert(web.buttons["Approve and continue"].firstMatch.waitForExistence(timeout: 30))
        shot("1-approval")
        press("See what changed")
        XCTAssert(says("map.ts").waitForExistence(timeout: 30))
        shot("2-changes")
        app.launch()
        showThreads()
        shot("3-projects")
        press("Elevation profile under the route")
        XCTAssert(says("in metres or in feet").waitForExistence(timeout: 30))
        shot("4-question")
        showThreads()
        // A later try finds the list as the one before left it, and a tap closes a project that is open.
        if !says("Dark mode for the timer screen").waitForExistence(timeout: 5) { press("Bread Timer") }
        press("Dark mode for the timer screen")
        XCTAssert(says("Contrast 12:1").waitForExistence(timeout: 30))
        shot("5-thread")
    }

    /// What is on the screen can be missing in the list that iOS has of it for a moment, above all after a start.
    private func press(_ text: String) {
        let listed = says(text).waitForExistence(timeout: 30)
        if !listed { keepWhatIsThere() }
        XCTAssert(listed, "\(text) is there to press")
        says(text).tap()
    }

    /// Leaves the screen, and what iOS lists of it, beside the pictures. Every try keeps its own.
    private func keepWhatIsThere() {
        guard let folder = ProcessInfo.processInfo.environment["NBCODE_SHOTS"] else { return }
        let file = URL(filePath: folder).appending(path: "failed-\(Int(Date.now.timeIntervalSince1970))")
        try? XCUIScreen.main.screenshot().pngRepresentation.write(to: file.appendingPathExtension("png"))
        try? app.debugDescription.write(to: file.appendingPathExtension("txt"), atomically: true, encoding: .utf8)
    }

    /// A narrow screen keeps the list of threads behind a button.
    private func showThreads() {
        XCTAssert(web.textViews.firstMatch.waitForExistence(timeout: connecting))
        let button = web.buttons["Show sidebar"].firstMatch
        if button.exists { button.tap() }
    }

    // MARK: -

    private func says(_ text: String) -> XCUIElement { says(text, in: web) }

    private func says(_ text: String, in place: XCUIElement) -> XCUIElement {
        place.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@ OR value CONTAINS %@", text, text)).firstMatch
    }

    /// The demo shows one notice, and iOS asks first.
    private func allowNotices() {
        let allow = XCUIApplication(bundleIdentifier: "com.apple.springboard").buttons["Allow"]
        if allow.waitForExistence(timeout: 4) { allow.tap() }
    }

    private func shot(_ name: String) {
        sleep(1)
        guard let folder = ProcessInfo.processInfo.environment["NBCODE_SHOTS"] else { return }
        try? XCUIScreen.main.screenshot().pngRepresentation.write(to: URL(filePath: folder).appending(path: "\(picturesOf)\(name).png"))
    }
}

/// What `apps/mobile/tests/computer.mjs` can be told.
private struct Computer {
    /// Makes the ids of one test its own, so that several can use the same computer.
    private let run = String(Int.random(in: 1000...9999))

    init() throws {
        do { _ = try get("net?mode=on") }
        catch { throw XCTSkip("apps/mobile/tests/computer.mjs isn’t running") }
    }

    func get(_ step: String) throws -> [String: Any] {
        var answer: Result<[String: Any], Error> = .failure(URLError(.timedOut))
        let done = DispatchSemaphore(value: 0)
        URLSession.shared.dataTask(with: URL(string: "http://127.0.0.1:7441/\(step)")!) { data, response, error in
            if let data, (response as? HTTPURLResponse)?.statusCode == 200, let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
                answer = .success(json)
            } else {
                answer = .failure(error ?? URLError(.badServerResponse))
            }
            done.signal()
        }.resume()
        _ = done.wait(timeout: .now() + 90)
        return try answer.get()
    }

    func ask(_ id: String) throws { _ = try get("ask?id=\(id)\(run)") }
    /// Somebody answers on another screen.
    func approves(_ id: String) throws { _ = try get("decide?id=\(id)\(run)&approved=true") }
    func net(_ mode: String) throws { _ = try get("net?mode=\(mode)") }
    func status(_ id: String) throws -> String { try get("approval?id=\(id)\(run)")["status"] as! String }

    /// Waits until the request is decided, and checks that the agent was told that often and no more.
    func arrives(_ id: String, as status: String, told: Int, file: StaticString = #filePath, line: UInt = #line) throws {
        let until = Date.now.addingTimeInterval(60)
        while try self.status(id) != status, .now < until { sleep(1) }
        sleep(3)
        let found = try get("approval?id=\(id)\(run)")
        XCTAssertEqual(found["status"] as? String, status, file: file, line: line)
        XCTAssertEqual(found["told"] as? Int, told, "the agent is told to go on once", file: file, line: line)
    }
}
