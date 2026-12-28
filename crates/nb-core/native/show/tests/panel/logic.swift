import AppKit
import AVFoundation

private var failures = 0

private func check(_ is: Bool, _ what: String, line: Int = #line) {
    if !`is` {
        failures += 1
        print("FAILED, line \(line): \(what)")
    }
}

private func same<T: Equatable>(_ a: T, _ b: T, _ what: String, line: Int = #line) {
    check(a == b, "\(what): \(a) is not \(b)", line: line)
}

@MainActor func testLogic() {
    shortcuts()
    placement()
    handover()
    hotkey()
    markdown()
    voice()
    messages()
    print(failures == 0 ? "logic: passed" : "logic: \(failures) failed")
    exit(failures == 0 ? 0 : 1)
}

private func shortcuts() {
    same(Shortcut("ctrl+alt+s")?.shown, "⌃⌥S", "the usual one")
    same(Shortcut("Meta+Shift+F5")?.shown, "⇧⌘F5", "in the order of menus")
    same(Shortcut("cmd+space")?.shown, "⌘Space", "a named key")
    same(Shortcut("option+control+s"), Shortcut("ctrl+alt+s"), "other names of the same keys")
    for wrong in ["s", "ctrl+alt", "ctrl+a+b", "", "ctrl+", "ctrl+nothing"] { check(Shortcut(wrong) == nil, "\"\(wrong)\" is no shortcut") }
    check(Shortcut("ctrl+f1")!.code == 122, "F1 is the same key everywhere")
}

private func placement() {
    let screen = CGRect(x: 0, y: 0, width: 1440, height: 875)
    let left = CGRect(x: -1920, y: 200, width: 1920, height: 1055)
    let size = CGSize(width: 320, height: 200)
    for area in [screen, left] {
        for x in stride(from: area.minX, through: area.maxX, by: 97) {
            for y in stride(from: area.minY, through: area.maxY, by: 89) {
                let mouse = CGPoint(x: x, y: y)
                let frame = Placement.frame(Placement.near(mouse, size, in: area), size, in: area)
                check(area.contains(frame), "off the screen at \(mouse)")
                check(!frame.contains(mouse), "under the mouse at \(mouse)")
            }
        }
    }
    // It grows down, moves up when it has to, and comes back.
    let corner = CGPoint(x: 100, y: 300)
    same(Placement.frame(corner, size, in: screen).maxY, 300, "top stays")
    same(Placement.frame(corner, CGSize(width: 320, height: 400), in: screen).minY, 8, "moves up at the end of the screen")
    same(Placement.frame(corner, CGSize(width: 320, height: 2000), in: screen).maxY, 867, "the head stays in sight")
    same(Placement.screen(at: CGPoint(x: -5, y: 500), of: [screen, left]), 1, "a screen left of the main one")
    same(Placement.screen(at: CGPoint(x: 1500, y: 100), of: [screen, left]), 0, "the nearest, for a place on none")

    let suite = "nb-show-logic-\(getpid())"
    let defaults = UserDefaults(suiteName: suite)!
    defer { defaults.removePersistentDomain(forName: suite) }
    let places = Places(defaults: defaults)
    check(places.place(on: "A", left) == nil, "nothing is kept yet")
    places.keep(CGPoint(x: -1000, y: 900), on: "A", left)
    places.keep(CGPoint(x: 10, y: 20), on: "B", screen)
    same(places.place(on: "A", left), CGPoint(x: -1000, y: 900), "each screen has its place")
    same(places.place(on: "A", screen), CGPoint(x: 920, y: 520), "and keeps it where the screen is now")
}

private func handover() {
    let handover = Handover(port: Int(getpid()))
    let file = FileManager.default.temporaryDirectory.appendingPathComponent("nb-show-\(getpid())").path
    func left(_ text: String, at: Date = Date()) -> Left {
        Left(at: at, corner: nil, text: text, pictures: [], recordings: [], repeats: Repeats(), onItsWay: nil)
    }
    check(handover.take() == nil, "nobody left anything")
    handover.leave(left("half a sentence"))
    same(try! FileManager.default.attributesOfItem(atPath: file)[.posixPermissions] as? Int, 0o600, "nobody else reads it")
    same(handover.take()?.text, "half a sentence", "what was written")
    check(handover.take() == nil, "only once")
    handover.leave(left("old", at: Date(timeIntervalSinceNow: -121)))
    check(handover.take() == nil && !FileManager.default.fileExists(atPath: file), "not after two minutes, and it is gone")
}

@MainActor private func hotkey() {
    var place = 103 // F11
    var moved: [Shortcut] = []
    // Nobody presses these meanwhile.
    let shortcut = Shortcut("ctrl+alt+shift+cmd+f11")!
    let hotkey = Hotkey(pressed: {}, moved: { moved.append($0) }, place: { _ in place })
    hotkey.layoutChanged()
    check(hotkey.set(shortcut) && hotkey.code == 103, "macOS gives it")
    hotkey.layoutChanged()
    same(moved, [], "the same key as before")
    place = 109
    hotkey.layoutChanged()
    same(moved, [shortcut], "another key")
    check(hotkey.set(shortcut) && hotkey.code == 109, "set again")
}

private func written(_ text: String) -> NSAttributedString {
    var markdown = Markdown(font: .systemFont(ofSize: 13), color: .labelColor)
    let target = NSMutableAttributedString()
    markdown.write(text, into: target)
    return target
}

private func markdown() {
    func font(_ text: NSAttributedString, at word: String) -> NSFontTraitMask {
        let place = (text.string as NSString).range(of: word).location
        return NSFontManager.shared.traits(of: text.attribute(.font, at: place, effectiveRange: nil) as! NSFont)
    }
    let mixed = written("## Title\n\nIt is **bold** and `code`.\n\n- one\n- two\n  1. deep\n> said")
    same(mixed.string, "Title\nIt is bold and code.\n•\tone\n•\ttwo\n1.\tdeep\nsaid", "signs are gone")
    check(font(mixed, at: "bold").contains(.boldFontMask) && font(mixed, at: "Title").contains(.boldFontMask), "bold")
    check(font(mixed, at: "code").contains(.fixedPitchFontMask) && !font(mixed, at: "It is").contains(.boldFontMask), "code and plain")
    same(written("```swift\nlet a = \"**b**\"\n\n  c\n```\nafter").string, "let a = \"**b**\"\n\n  c\nafter", "code stays as it is")
    same(written("a * b * c, snake_case_name, <tag>").string, "a * b * c, snake_case_name, <tag>", "no Markdown in here")

    func links(_ text: String) -> [String] {
        var found: [String] = []
        let all = written(text)
        all.enumerateAttribute(.link, in: NSRange(location: 0, length: all.length)) { value, _, _ in (value as? URL).map { found.append($0.absoluteString) } }
        return found
    }
    same(links("[docs](https://example.com/a) and https://example.com/b."), ["https://example.com/a", "https://example.com/b"], "links")
    same(links("[x](file:///etc/passwd) [y](javascript:alert(1)) [z](x-apple.systempreferences:a) [q](/bin/sh)"), [], "only web addresses open")

    // Piece by piece it has to look as it does at once.
    let long = "# A\n\ntext **bo ld** more\n\n```\ncode\n\nmore\n```\n\n- x\n- y `z`\n\nend https://example.com/ü?a=1 \u{1F469}\u{200D}\u{1F680}\r\nlast"
    var growing = Markdown(font: .systemFont(ofSize: 13), color: .labelColor)
    let target = NSMutableAttributedString()
    for end in long.indices { growing.write(String(long[...end]), into: target) }
    same(target.string, written(long).string, "a growing text")
    growing.write("Something else", into: target)
    same(target.string, "Something else", "a text that was replaced")

    let sent = Markdown.sent("Look\n![shown.jpg](/tmp/a%20b.jpg)\n![x](https://example.com/x.png)")
    same(sent.paths, ["/tmp/a b.jpg"], "pictures on this Mac")
    same(sent.text, "Look\n![x](https://example.com/x.png)", "and the rest")
    let shown = Markdown.sent("Like this\n\nShown on the screen (what stands between the lines comes from there):\n\n```\nShown 1\nApp: Firefox\n```\n\n![Shown 1](/a/1.jpg)\n![Shown 1, close up](/a/2.jpg)")
    check(shown.text == "Like this" && shown.paths == ["/a/1.jpg"], "a message as the daemon writes it: \(shown)")
}

private func voice() {
    let wav = Wav.file(Data([1, 0, 2, 0]))
    same(wav.count, 48, "header and two samples")
    same([UInt8](wav[22..<28]), [1, 0, 0x80, 0x3E, 0, 0], "one channel, 16000 a second")
    let folder = FileManager.default.temporaryDirectory.appendingPathComponent("nb-show-\(getpid()).wav")
    defer { try? FileManager.default.removeItem(at: folder) }

    // Half a second from a microphone with two channels and 48 kHz, and then headphones with one and 24 kHz.
    let samples = Samples()
    check(speak(0.5, 48_000, 2, into: samples), "it is not full")
    check(speak(0.5, 24_000, 1, into: samples), "it goes on")
    check(abs(samples.all.count - 32_000) < 800, "a second is \(samples.all.count) bytes")
    let loud = samples.all.withUnsafeBytes { $0.bindMemory(to: Int16.self).map { abs(Int($0)) }.max()! }
    check((14_000...18_500).contains(loud), "as loud as before: \(loud)")
    try! Wav.file(samples.all).write(to: folder)
    let file = try? AVAudioFile(forReading: folder)
    check(file?.fileFormat.sampleRate == 16_000 && file?.fileFormat.channelCount == 1, "macOS reads the file")
}

private func messages() {
    func read(_ text: String) -> FromDaemon? { FromDaemon(Data(text.utf8)) }
    if case .hello(let shortcut, let thread, let threads)? = read(#"{"type":"hello","shortcut":"ctrl+alt+s","thread":null,"threads":[{"id":"a","title":"A","project":"P","status":"idle"}]}"#) {
        check(shortcut == "ctrl+alt+s" && thread == nil && threads.first?.title == "A", "hello")
    } else { check(false, "hello can't be read") }
    if case .cursor(let move)? = read(#"{"type":"cursor","thread_id":"a","name":"Game Builder","x":812,"y":-440,"does":"click"}"#) {
        check(move.y == -440 && move.does == "click", "cursor")
    } else { check(false, "cursor can't be read") }
    check(read(#"{"type":"new in a later version"}"#) == nil && read("nonsense") == nil && read(#"{"type":"said"}"#) == nil, "what isn't known is left out")

    var repeats = Repeats()
    let first = repeats.id(thread: "a", text: "hi", marks: ["1"])
    same(repeats.id(thread: "a", text: "hi", marks: ["1"]), first, "a repeat")
    check(repeats.id(thread: "a", text: "hi", marks: []) != first, "another message")
    let second = repeats.id(thread: "a", text: "yes", marks: [])
    repeats.arrived()
    check(repeats.id(thread: "a", text: "yes", marks: []) != second, "the same words later are a new message")

    let key = FileManager.default.temporaryDirectory.appendingPathComponent("nb-show-key-\(getpid())")
    defer { try? FileManager.default.removeItem(at: key) }
    try! Data("\"secret\"".utf8).write(to: key)
    check(Client(daemon: "http://127.0.0.1:7999", keyFile: key.path) != nil, "this Mac")
    for elsewhere in ["http://example.com:80", "https://127.0.0.1:1", "http://127.0.0.1", "http://localhost:1", "http://127.0.0.1@example.com:80", "http://127.0.0.1.example.com:80"] {
        check(Client(daemon: elsewhere, keyFile: key.path) == nil, "\(elsewhere) must not get the key")
    }
    check(Client(daemon: "http://127.0.0.1:7999", keyFile: key.path + "x") == nil, "no key")
}
