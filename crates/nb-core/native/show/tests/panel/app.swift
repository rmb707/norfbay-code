// The program that client_test.py starts, and what the tests share.

import AppKit
import AVFoundation
import Carbon.HIToolbox

/// A picture without the screen.
func painted(_ size: CGSize, _ color: NSColor) -> NSImage {
    NSImage(size: size, flipped: false) { rect in
        color.setFill()
        rect.fill()
        NSColor.white.withAlphaComponent(0.7).setFill()
        NSBezierPath(ovalIn: rect.insetBy(dx: rect.width * 0.3, dy: rect.height * 0.2)).fill()
        return true
    }
}

func jpeg(_ image: NSImage) -> Data {
    let bitmap = NSBitmapImageRep(data: image.tiffRepresentation!)!
    return bitmap.representation(using: .jpeg, properties: [:])!
}

func sampleMark(_ thing: String?, app: String, window: String, _ color: NSColor) -> Mark {
    let image = painted(CGSize(width: 200, height: 140), color)
    return Mark(picture: jpeg(image), detail: jpeg(image), thumbnail: image, app: app, window: window, url: nil, thing: thing)
}

/// Draws nothing and answers when it is told to.
@MainActor final class ToldDrawing: Drawing {
    private var done: ((DrawResult) -> Void)?
    var isActive: Bool { done != nil }
    func begin(except: [NSWindow], done: @escaping (DrawResult) -> Void) { self.done = done }
    func cancel() { finish(.cancelled) }
    func finish(_ result: DrawResult) {
        let done = done
        self.done = nil
        done?(result)
    }
}

@MainActor final class NoCursors: AgentCursors {
    var seen: [String] = []
    func show(_ move: CursorMove) { seen.append("\(move.name) \(move.does)") }
    func remove(thread: String) { seen.append("gone") }
}

/// A tone. False when the recording is full.
func speak(_ seconds: Double, _ rate: Double, _ channels: AVAudioChannelCount, into samples: Samples) -> Bool {
    let format = AVAudioFormat(standardFormatWithSampleRate: rate, channels: channels)!
    let frames = AVAudioFrameCount(rate / 10)
    var goesOn = true
    for part in 0..<Int(seconds * 10) {
        let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frames)!
        buffer.frameLength = frames
        for channel in 0..<Int(channels) {
            for i in 0..<Int(frames) { buffer.floatChannelData![channel][i] = sin(Float(part * Int(frames) + i) * 2 * .pi * 440 / Float(rate)) * 0.5 }
        }
        goesOn = samples.add(buffer) && goesOn
    }
    return goesOn
}

/// Never touches the real one.
final class ToldMicrophone: Microphone {
    static var isThere = true
    var opened = 0
    override func open() -> Bool {
        opened += 1
        return Self.isThere
    }
    override func shut() {}
}

@MainActor final class ToldVoice: Voice {
    static var isAllowed = true
    override var mayListen: Bool { Self.isAllowed }
    override func ask(_ answer: @escaping @Sendable (Bool) -> Void) { answer(Self.isAllowed) }
    override func newMicrophone(ended: @escaping @Sendable () -> Void) -> Microphone? { ToldMicrophone(ended: ended) }
}

/// Stays out of the person's way: it can't be seen or clicked, and never takes the keyboard.
final class HiddenPanel: ChatPanel {
    var keyboards = 0
    /// What it would do if it could be seen.
    var takesMouse = true
    var isWrittenIn = false
    var isHeldNow = false
    override func takeKeyboard() { keyboards += 1 }
    override var hasKeyboard: Bool { isWrittenIn }
    override func giveKeyboardBack() { isWrittenIn = false }
    override var isHeld: Bool { isHeldNow }
    override var ignoresMouseEvents: Bool {
        get { super.ignoresMouseEvents }
        set {
            takesMouse = !newValue
            super.ignoresMouseEvents = true
        }
    }
    override func open(at corner: CGPoint?) {
        alphaValue = 0
        super.ignoresMouseEvents = true
        super.open(at: corner)
    }
}

@MainActor final class TestApp: ShowApp {
    var maySee = true
    override var canSee: Bool { maySee }
    private(set) var ear: ToldVoice!
    override func newVoice(_ changed: @escaping (Voice.State) -> Void) -> Voice {
        ear = ToldVoice(changed: changed)
        return ear
    }
    override func newPanel(scale: CGFloat) -> ChatPanel {
        HiddenPanel(scale: scale, places: Places(defaults: testDefaults), actions: self)
    }
}

let testSuite = "nb-show-test-\(getpid())"
let testDefaults = UserDefaults(suiteName: ProcessInfo.processInfo.environment["NB_SHOW_TEST_SUITE"] ?? testSuite)!

extension ChatPanel {
    /// Events for this window alone. The mouse and the keyboard of the person stay where they are.
    func press(_ label: String) -> Bool {
        func find(_ view: NSView) -> NSView? {
            if view is ChatButton, !view.isHidden, view.accessibilityLabel()?.hasPrefix(label) == true { return view }
            return view.subviews.lazy.compactMap(find).first
        }
        contentView?.layoutSubtreeIfNeeded()
        guard let page = contentView, let button = find(page) else { return false }
        let place = button.convert(CGPoint(x: button.bounds.midX, y: button.bounds.midY), to: nil)
        func event(_ type: NSEvent.EventType) -> NSEvent {
            NSEvent.mouseEvent(with: type, location: place, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                               windowNumber: windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)!
        }
        // The button waits for it once it is down.
        NSApp.postEvent(event(.leftMouseUp), atStart: false)
        sendEvent(event(.leftMouseDown))
        return true
    }

    func key(_ code: UInt16, _ characters: String, _ flags: NSEvent.ModifierFlags) {
        let event = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: flags, timestamp: ProcessInfo.processInfo.systemUptime,
                                     windowNumber: windowNumber, context: nil, characters: characters, charactersIgnoringModifiers: characters,
                                     isARepeat: false, keyCode: code)!
        // Return looks at the event that the program is dealing with.
        NSApp.postEvent(event, atStart: true)
        if let next = NSApp.nextEvent(matching: .keyDown, until: .distantPast, inMode: .default, dequeue: true), !performKeyEquivalent(with: next) {
            sendEvent(next)
        }
    }

    /// A key as macOS hands it on: from an agent, or from a program that isn't one of ours.
    func key(_ character: String, _ flags: CGEventFlags = [], from source: CGEventSource?) {
        let event = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: true)!
        let units = Array(character.utf16)
        event.keyboardSetUnicodeString(stringLength: units.count, unicodeString: units)
        event.flags = flags
        let key = NSEvent(cgEvent: event)!
        if flags.isEmpty || !performKeyEquivalent(with: key) { sendEvent(key) }
    }
}

/// The kernel's numbers for this process.
func usage() -> (seconds: Double, megabytes: Double, wakeups: UInt64) {
    var info = rusage_info_v4()
    withUnsafeMutablePointer(to: &info) { pointer in
        pointer.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) { _ = proc_pid_rusage(getpid(), RUSAGE_INFO_V4, $0) }
    }
    var base = mach_timebase_info_data_t()
    mach_timebase_info(&base)
    let time = Double(info.ri_user_time + info.ri_system_time) * Double(base.numer) / Double(base.denom) / 1e9
    return (time, Double(info.ri_phys_footprint) / 1_048_576, info.ri_pkg_idle_wkups + info.ri_interrupt_wkups)
}

@MainActor func runApp(_ arguments: [String]) {
    func value(_ name: String) -> String { arguments[arguments.firstIndex(of: name)! + 1] }
    guard let client = Client(daemon: value("--daemon"), keyFile: value("--key-file")) else { exit(2) }
    NSApplication.shared.setActivationPolicy(.accessory)
    let drawing = ToldDrawing()
    let cursors = NoCursors()
    let app = TestApp(client: client, drawing: drawing, cursors: cursors, defaults: testDefaults)
    var opened = 0.0

    func say(_ more: [String: Any] = [:]) {
        let used = usage()
        var state: [String: Any] = [
            "open": app.isOpen, "drawing": drawing.isActive, "text": app.written, "marks": app.marks.map(\.name),
            "notice": app.notice?.text ?? "", "button": app.notice?.button ?? "", "thread": app.thread?.id ?? "", "opened_ms": opened,
            "keyboards": (app.panel as? HiddenPanel)?.keyboards ?? 0, "cursors": cursors.seen,
            "takes_mouse": (app.panel as? HiddenPanel)?.takesMouse ?? true, "written_in": (app.panel as? HiddenPanel)?.isWrittenIn ?? false,
            "voice": "\(app.ear.state)", "microphones": (app.ear.microphone as? ToldMicrophone)?.opened ?? 0,
            "corner": app.panel.map { [$0.wanted.x, $0.wanted.y] } ?? [],
            "place": app.panel.map { [$0.frame.midX, NSScreen.screens[0].frame.height - $0.frame.midY] } ?? [],
            "cpu": used.seconds, "mb": used.megabytes, "wakeups": used.wakeups,
        ]
        state.merge(more) { $1 }
        print(String(decoding: try! JSONSerialization.data(withJSONObject: state, options: .sortedKeys), as: UTF8.self))
        fflush(stdout)
    }

    func obey(_ line: String) {
        let parts = line.split(separator: " ", maxSplits: 1).map(String.init)
        let rest = parts.count > 1 ? parts[1] : ""
        switch parts.first {
        case "shortcut":
            // What macOS sends when the keys are pressed. Nothing is typed.
            var event: EventRef?
            CreateEvent(nil, OSType(kEventClassKeyboard), UInt32(kEventHotKeyPressed), 0, 0, &event)
            var id = EventHotKeyID(signature: Hotkey.signature, id: 1)
            SetEventParameter(event, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID), MemoryLayout<EventHotKeyID>.size, &id)
            let start = CACurrentMediaTime()
            SendEventToEventTarget(event, GetApplicationEventTarget())
            CATransaction.flush()
            opened = (CACurrentMediaTime() - start) * 1000
        case "mark": drawing.finish(.mark(sampleMark(rest, app: "Firefox", window: "3d games", .systemTeal)))
        case "fail": drawing.finish(.failed(rest))
        case "blind": app.maySee = false
        case "type": app.panel?.text = rest.replacingOccurrences(of: "\\n", with: "\n")
        case "send": app.send()
        case "press": return say(["pressed": app.panel?.press(rest) ?? false])
        case "key":
            app.panel?.focusField()
            switch rest {
            case "return": app.panel?.key(36, "\r", [])
            case "shift return": app.panel?.key(36, "\r", .shift)
            case "escape": app.panel?.key(53, "\u{1B}", [])
            case "paste": app.panel?.key(9, "v", .command)
            default: app.panel?.key(0, rest, [])
            }
        case "agent":
            app.panel?.focusField()
            app.panel?.key("x", from: AgentInput.source)
            app.panel?.key("w", .maskCommand, from: AgentInput.source)
        case "program":
            app.panel?.focusField()
            app.panel?.key("x", from: CGEventSource(stateID: .hidSystemState))
        case "writing": (app.panel as? HiddenPanel)?.isWrittenIn = true
        case "hold": (app.panel as? HiddenPanel)?.isHeldNow = rest == "on"
        case "dictate": app.dictate()
        case "speak": _ = speak(Double(rest)!, 48_000, 1, into: app.ear.microphone!.samples)
        case "headphones":
            ToldMicrophone.isThere = rest == "on"
            NotificationCenter.default.post(name: .AVAudioEngineConfigurationChange, object: app.ear.microphone!.engine)
        case "deaf": ToldVoice.isAllowed = rest != "on"
        case "settings": app.lookAgain()
        case "again": app.notice?.action()
        case "close": app.close()
        case "corner":
            let at = rest.split(separator: " ").compactMap { Double($0) }
            app.open(at: CGPoint(x: at[0], y: at[1]))
        case "larger": app.zoom(1)
        case "stop": app.stop()
        case "show": app.show()
        case "drop": app.marks.last.map { app.remove($0.id) }
        case "choose": app.choose(try! JSONDecoder().decode(ShowThread.self, from: Data(rest.utf8)))
        default: break
        }
        say()
    }

    Thread.detachNewThread {
        while let line = readLine() { DispatchQueue.main.async { MainActor.assumeIsolated { obey(line) } } }
    }
    app.start()
    NSApplication.shared.run()
}
