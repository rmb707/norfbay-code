// Show and tell itself: joins the daemon, the chat, drawing, dictation and the agents' cursors.

import AppKit

@MainActor class ShowApp: ChatActions {
    static let mostMarks = 8
    private static let sizes: [CGFloat] = [1, 1.15, 1.3, 1.5]
    private static let sizeKey = "chat text size"
    private static let noMicrophone = "To dictate, turn on NB Code Screen under Microphone."
    private static let settings = "x-apple.systempreferences:com.apple.preference.security?Privacy_"

    let client: Client
    private let drawing: Drawing
    private let cursors: AgentCursors
    private let defaults: UserDefaults
    private var hotkey: Hotkey!
    private var voice: Voice!
    private(set) var panel: ChatPanel?
    private var release: DispatchWorkItem?
    private var isWarm = false

    private(set) var thread: ShowThread?
    private var threads: [ShowThread] = []
    private var shortcut: Shortcut?
    private var status: String?
    private var step: String?
    private var said: [Said] = []
    private(set) var marks: [Attached] = []
    /// What is written, while there is no window.
    private var draft = ""
    private(set) var notice: Notice? { didSet { panel?.set(notice: notice) } }
    private var repeats = Repeats()
    private var onItsWay: OnItsWay? { didSet { panel?.set(isSending: onItsWay != nil) } }
    private let handover: Handover
    /// What NB Code's settings show as wrong, until it no longer is.
    private var troubles: Set<String> = []
    private var settingsLeft: NSObjectProtocol?

    init(client: Client, drawing: Drawing, cursors: AgentCursors, defaults: UserDefaults = .standard) {
        self.client = client
        self.drawing = drawing
        self.cursors = cursors
        self.defaults = defaults
        handover = Handover(port: client.daemon.port ?? 0)
        hotkey = Hotkey(pressed: { [weak self] in self?.toggle() }, moved: { [weak self] in self?.register($0, $0.shown) })
        voice = newVoice { [weak self] in self?.panel?.set(voice: $0) }
    }

    func start() {
        client.received = { [weak self] in self?.take($0) }
        client.ended = { [weak self] wasOpen in
            self?.handOver()
            exit(wasOpen ? 0 : 1)
        }
        NotificationCenter.default.addObserver(forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.panel?.screensChanged() }
        }
        NSWorkspace.shared.notificationCenter.addObserver(forName: NSWorkspace.accessibilityDisplayOptionsDidChangeNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.panel?.displayOptionsChanged() }
        }
        client.connect()
    }

    // From the daemon

    private func take(_ event: FromDaemon) {
        switch event {
        case .hello(let wish, let thread, let threads):
            use(wish)
            self.threads = threads
            use(thread)
            guard !isWarm else { return }
            isWarm = true
            takeOver()
            warmUp()
        case .state(let id, let status, let step):
            guard id == thread?.id else { return }
            (self.status, self.step) = (status, step)
            panel?.set(status: status, step: step)
        case .said(let message):
            guard message.thread_id == thread?.id else { return }
            hear(message)
        case .open(let draw):
            open()
            if draw && !drawing.isActive { startDrawing() }
        // Nobody comes who could take over what is here.
        case .off: exit(0)
        case .makeWay(let way): makeWay(way, until: ProcessInfo.processInfo.systemUptime + 5)
        case .cursor(let move): cursors.show(move)
        case .cursorGone(let thread): cursors.remove(thread: thread)
        }
    }

    private func use(_ wish: String) {
        let next = Shortcut(wish)
        guard next != shortcut || next == nil else { return }
        register(next, next?.shown ?? wish)
    }

    private func register(_ next: Shortcut?, _ name: String) {
        if let next, hotkey.set(next) {
            shortcut = next
            isOver("shortcut")
        } else {
            shortcut = nil
            report("shortcut", "Another app uses \(name), or it can't be a shortcut. Choose another one.")
        }
        showShortcut()
    }

    private func report(_ trouble: String, _ text: String) {
        troubles.insert(trouble)
        client.tell(["type": "trouble", "what": trouble, "text": text])
    }

    private func isOver(_ trouble: String) {
        if troubles.remove(trouble) != nil { client.tell(["type": "trouble_over", "what": trouble]) }
    }

    private func use(_ next: ShowThread?) {
        if next?.id != thread?.id {
            said = []
            panel?.clearMessages()
            step = nil
            status = next?.status
        }
        thread = next
        panel?.set(thread: thread, threads: threads)
        panel?.set(status: status, step: step)
    }

    private func hear(_ message: Said) {
        if let known = said.lastIndex(where: { $0.message_id == message.message_id }) {
            // The last messages come again each time the chat opens, and those were read out before.
            if message.done && !said[known].done && !message.isPerson && isOpen { announce("Agent: \(message.text)") }
            said[known] = message
        } else {
            said.append(message)
            said.removeFirst(max(0, said.count - MessageList.most))
        }
        panel?.say(message)
    }

    private func announce(_ text: String) {
        guard NSWorkspace.shared.isVoiceOverEnabled, let panel else { return }
        NSAccessibility.post(element: panel, notification: .announcementRequested,
                             userInfo: [.announcement: text, .priority: NSAccessibilityPriorityLevel.medium.rawValue])
    }

    // The window

    var isOpen: Bool { panel?.isVisible == true }

    /// The shortcut: opens the chat and draws. Again, it takes back the drawing or closes the chat. Whoever is speaking
    /// wants to show something.
    func toggle() {
        if drawing.isActive { return drawing.cancel() }
        if isOpen && voice.state != .listening { return close() }
        open()
        startDrawing()
    }

    func open(at corner: CGPoint? = nil) {
        guard !isOpen else { return }
        release?.cancel()
        release = nil
        let panel = self.panel ?? makePanel()
        self.panel = panel
        panel.open(at: corner)
        client.tell(["type": "opened"])
    }

    /// The tests put a window here that stays out of the person's way.
    func newPanel(scale: CGFloat) -> ChatPanel { ChatPanel(scale: scale, places: Places(defaults: defaults), actions: self) }

    func newVoice(_ changed: @escaping (Voice.State) -> Void) -> Voice { Voice(changed: changed) }

    private func makePanel() -> ChatPanel {
        let size = defaults.integer(forKey: Self.sizeKey)
        let panel = newPanel(scale: Self.sizes[min(max(size, 0), Self.sizes.count - 1)])
        self.panel = panel
        panel.set(thread: thread, threads: threads)
        panel.set(status: status, step: step)
        panel.set(marks: marks)
        panel.set(notice: notice)
        panel.set(voice: voice.state)
        panel.set(isSending: onItsWay != nil)
        panel.text = draft
        showShortcut()
        said.forEach(panel.say)
        return panel
    }

    /// The first window of a process loads fonts and symbols, and its first picture prepares the way to the screen. That
    /// takes longer than anybody should wait after the shortcut, so one is shown that nobody can see, and thrown away.
    private func warmUp() {
        guard panel == nil else { return }
        autoreleasepool {
            let panel = makePanel()
            panel.layOut(in: CGRect(x: 0, y: 0, width: 1000, height: 1000))
            panel.alphaValue = 0
            panel.ignoresMouseEvents = true
            panel.orderFrontRegardless()
            CATransaction.flush()
            panel.orderOut(nil)
            self.panel = nil
        }
    }

    func close() {
        if drawing.isActive { return drawing.cancel() }
        guard isOpen, let panel else { return }
        voice.stopAsking()
        panel.hide()
        client.tell(["type": "closed"])
        let release = DispatchWorkItem { [weak self] in self?.dropPanel() }
        self.release = release
        DispatchQueue.main.asyncAfter(deadline: .now() + 60, execute: release)
        finishDictation()
    }

    /// What is in the field.
    private(set) var written: String {
        get { panel?.text ?? draft }
        set { if let panel { panel.text = newValue } else { draft = newValue } }
    }

    private func dropPanel() {
        draft = written
        panel = nil
    }

    func zoom(_ step: Int) {
        let size = defaults.integer(forKey: Self.sizeKey)
        let next = step == 0 ? 0 : min(max(size + step, 0), Self.sizes.count - 1)
        guard next != size, !drawing.isActive, let old = panel else { return }
        defaults.set(next, forKey: Self.sizeKey)
        dropPanel()
        let panel = makePanel()
        panel.open(at: old.wanted)
        panel.takeKeyboard()
        old.hide()
    }

    func choose(_ next: ShowThread) {
        guard next.id != thread?.id else { return }
        use(next)
        client.tell(["type": "choose", "thread_id": next.id])
    }

    /// In the app when it runs, which the daemon tells what to open, and else in the browser.
    func openThread() {
        guard let thread else { return }
        if let app = NSRunningApplication.runningApplications(withBundleIdentifier: "com.norfbay.nbcode").first?.bundleURL {
            client.tell(["type": "open_thread", "thread_id": thread.id])
            NSWorkspace.shared.open(app)
            return
        }
        guard var page = URLComponents(url: client.daemon, resolvingAgainstBaseURL: false) else { return }
        page.path = "/"
        page.queryItems = [URLQueryItem(name: "thread", value: thread.id)]
        page.url.map { _ = NSWorkspace.shared.open($0) }
    }

    func stop() {
        guard let thread else { return }
        client.tell(["type": "stop", "thread_id": thread.id])
    }

    // Pictures

    func show() {
        drawing.isActive ? drawing.cancel() : startDrawing()
    }

    /// macOS answers for this program only as it was when it started.
    var canSee: Bool { CGPreflightScreenCaptureAccess() }

    private func startDrawing() {
        guard marks.count < Self.mostMarks, let panel else { return }
        guard canSee else {
            // The person may have given it meanwhile.
            if troubles.contains("screen_recording") { startAgainIfAllowed() }
            report("screen_recording", "NB Code Screen may not see the screen yet.")
            lookWhenSettingsClose()
            notice = Notice(text: "To show something, turn on NB Code Screen under Screen Recording.", button: "Open Settings") { [weak self] in
                // Puts NB Code Screen in the list that the page shows.
                CGRequestScreenCaptureAccess()
                self?.openSettings("ScreenCapture")
            }
            return
        }
        notice = nil
        drawing.begin(except: [panel]) { [weak self] result in self?.drawn(result) }
        showShortcut()
    }

    private func drawn(_ result: DrawResult) {
        showShortcut()
        switch result {
        case .mark(let mark): add(mark)
        case .cancelled: break
        case .failed(let text): notice = Notice(text: text)
        }
    }

    private func showShortcut() { panel?.set(shortcut: shortcut?.shown ?? "", isDrawing: drawing.isActive) }

    private func add(_ mark: Mark) {
        guard marks.count < Self.mostMarks else { return notice = Notice(text: "A message takes \(Self.mostMarks) pictures.") }
        marks.append(Attached(mark: mark))
        panel?.set(marks: marks)
        if isOpen { panel?.takeKeyboard() }
    }

    func add(pictures: [Data]) {
        Task {
            let read = await Task.detached(priority: .userInitiated) { pictures.map(Pictures.mark) }.value
            read.compactMap { $0 }.forEach(add)
            if read.contains(where: { $0 == nil }) { notice = Notice(text: "That picture can't be read.") }
        }
    }

    func remove(_ mark: String) {
        marks.removeAll { $0.id == mark }
        panel?.set(marks: marks)
    }

    /// Only as long as a permission is missing. macOS doesn't tell when it is given.
    private func lookWhenSettingsClose() {
        guard settingsLeft == nil else { return }
        settingsLeft = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didDeactivateApplicationNotification, object: nil, queue: .main) { [weak self] note in
            let left = note.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication
            guard left?.bundleIdentifier == "com.apple.systempreferences" else { return }
            MainActor.assumeIsolated { self?.lookAgain() }
        }
    }

    func lookAgain() {
        if troubles.contains("microphone") && voice.mayListen { mayListen() }
        if troubles.contains("screen_recording") { startAgainIfAllowed() }
        if troubles.isDisjoint(with: ["microphone", "screen_recording"]) {
            settingsLeft.map(NSWorkspace.shared.notificationCenter.removeObserver)
            settingsLeft = nil
        }
    }

    private func mayListen() {
        isOver("microphone")
        if notice?.text == Self.noMicrophone { notice = nil }
    }

    private func openSettings(_ page: String) {
        URL(string: Self.settings + page).map { _ = NSWorkspace.shared.open($0) }
    }

    /// macOS tells a program about Screen Recording once. A new process knows better, and when it may see, this one ends and
    /// the daemon starts the next. Nobody is cut off in the middle of a sentence for it.
    private func startAgainIfAllowed() {
        guard onItsWay == nil, voice.state == .off, let program = Bundle.main.executableURL else { return }
        let check = Process()
        let answer = Pipe()
        check.executableURL = program
        check.arguments = ["check"]
        check.standardOutput = answer
        check.terminationHandler = { @Sendable [weak self] _ in
            let text = String(decoding: answer.fileHandleForReading.availableData, as: UTF8.self)
            guard text.contains("screenRecording: true") else { return }
            DispatchQueue.main.async { MainActor.assumeIsolated {
                self?.handOver()
                exit(0)
            } }
        }
        try? check.run()
    }

    // From one process to the next

    private func handOver() {
        let left = Left(corner: isOpen ? panel?.wanted : nil, text: written, pictures: marks.map { .init(id: $0.id, mark: $0.sent) },
                        recordings: voice.unwritten, repeats: repeats, onItsWay: onItsWay)
        if left.isWorthKeeping { handover.leave(left) }
    }

    private func takeOver() {
        guard let left = handover.take() else { return }
        if let corner = left.corner { open(at: corner) }
        written = left.text
        marks = left.pictures.compactMap { picture in Mark(picture.mark).map { Attached(id: picture.id, mark: $0) } }
        panel?.set(marks: marks)
        repeats = left.repeats
        left.onItsWay.map(deliver)
        voice.keep(left.recordings)
        writeDown()
    }

    // Agents at work

    /// Answers once an agent can use the mouse or the keyboard, or that it can't by then.
    private func makeWay(_ way: Way, until end: TimeInterval) {
        let why = obstacle(for: way)
        if why != nil, ProcessInfo.processInfo.systemUptime < end {
            return DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { [weak self] in self?.makeWay(way, until: end) }
        }
        client.tell(WayAnswer(id: way.id, free: why == nil, why: why))
    }

    /// Moves out of an agent's way, or says why not.
    private func obstacle(for way: Way) -> String? {
        guard isOpen, let panel else { return nil }
        if drawing.isActive { return "The person is drawing on the screen. Try again in a moment." }
        if panel.isHeld { return "The person is using NB Code's chat. Try again in a moment." }
        if way.keys && panel.hasKeyboard {
            if ProcessInfo.processInfo.systemUptime - panel.lastUsed > 3 { panel.giveKeyboardBack() }
            if panel.hasKeyboard { return "The person is writing in NB Code's chat. Try again in a moment." }
        }
        let points = way.keys || !way.points.isEmpty ? way.points : [CGEvent(source: nil)?.location].compactMap { $0 }
        // A drag takes longer than a click.
        if points.contains(where: panel.covers) { panel.letThrough(for: points.count > 1 ? 2 : 1) }
        return nil
    }

    // Words

    func dictate() {
        if voice.state == .listening { return finishDictation() }
        notice = nil
        voice.start(answer: { [weak self] refusal in
            guard let self else { return }
            guard refusal == .notAllowed else {
                self.mayListen()
                if refusal != nil { self.notice = Notice(text: "No microphone was found.") }
                return
            }
            self.report("microphone", "NB Code Screen may not use the microphone yet.")
            self.lookWhenSettingsClose()
            self.notice = Notice(text: Self.noMicrophone, button: "Open Settings") { [weak self] in self?.openSettings("Microphone") }
        }, ended: { [weak self] in self?.finishDictation() })
    }

    private func finishDictation() {
        voice.finish(client.writeDown) { [weak self] in self?.wroteDown($0) }
    }

    private func writeDown() {
        voice.writeDown(client.writeDown) { [weak self] in self?.wroteDown($0) }
    }

    /// The chat can be closed by now. The words are in it when it opens again.
    private func wroteDown(_ result: Result<String, Error>) {
        switch result {
        case .success(let text) where text.isEmpty: notice = Notice(text: "No speech was heard.")
        case .success(let text):
            written += (written.last?.isWhitespace == false ? " " : "") + text
            if isOpen { panel?.takeKeyboard() }
        case .failure(Voice.Refusal.tooShort):
            if isOpen { notice = Notice(text: "That was too short to write down.") }
        case .failure(let error):
            notice = Notice(text: "That couldn't be written down. \(error.localizedDescription)", button: "Try again") { [weak self] in
                self?.notice = nil
                self?.writeDown()
            }
        }
    }

    func send() {
        guard onItsWay == nil else { return }
        guard !written.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !marks.isEmpty else { return }
        guard let thread else { return notice = Notice(text: "Choose a thread at the top first.") }
        deliver(OnItsWay(thread: thread.id, words: written, marks: marks.map(\.id)))
    }

    private func deliver(_ sending: OnItsWay) {
        let text = sending.words.trimmingCharacters(in: .whitespacesAndNewlines)
        let id = repeats.id(thread: sending.thread, text: text, marks: sending.marks)
        let shown = marks.filter { sending.marks.contains($0.id) }.map(\.sent)
        onItsWay = sending
        notice = nil
        Task { [self] in
            do {
                try await client.send(Message(thread_id: sending.thread, client_id: id, text: text, marks: shown))
                repeats.arrived()
                // What came in meanwhile stays for the next one.
                marks.removeAll { sending.marks.contains($0.id) }
                panel?.set(marks: marks)
                if written.hasPrefix(sending.words) { written.removeFirst(sending.words.count) }
            } catch let error as ClientError where error.isUnsure {
                // Under the same name it would never be taken. Once the person has looked, it is a new message.
                repeats.arrived()
                notice = Notice(text: error.localizedDescription)
            } catch {
                let why = (error as? ClientError)?.errorDescription ?? "NB Code didn't answer."
                notice = Notice(text: "Not sent. \(why)", button: "Try again") { [weak self] in self?.send() }
            }
            onItsWay = nil
        }
    }
}
