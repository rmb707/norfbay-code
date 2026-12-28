import AppKit

@MainActor private final class Nobody: ChatActions {
    func send() {}
    func show() {}
    func dictate() {}
    func stop() {}
    func close() {}
    func choose(_ thread: ShowThread) {}
    func openThread() {}
    func remove(_ mark: String) {}
    func add(pictures: [Data]) {}
    func zoom(_ step: Int) {}
}

/// Draws the chat into files, in light and dark. No window is shown.
@MainActor func drawPictures(in folder: String) {
    NSApplication.shared.setActivationPolicy(.accessory)
    let nobody = Nobody()
    let thread = ShowThread(id: "a", title: "Game Builder", project: "Games", status: "working")
    let shown = "\(folder)/shown.jpg"
    try! jpeg(painted(CGSize(width: 480, height: 300), .systemPurple)).write(to: URL(fileURLWithPath: shown))
    func said(_ id: String, _ from: String, _ text: String) -> Said { Said(thread_id: "a", message_id: id, from: from, text: text, done: true) }
    let talk = [
        said("1", "person", "this kinda world\n\nShown on the screen (from there):\n\n```\nShown 1\nApp: Firefox\n```\n\n![Shown 1](\(shown))"),
        said("2", "agent", "Got it: a **floating cabin** at dusk, with a lamp and a small pond. I add it next:\n\n- ground and light\n- the cabin, from `cabin.glb`\n- a cat that walks around\n\nThe look comes from [Low Poly](https://example.com)."),
        said("3", "person", "and make the water calmer"),
    ]
    let marks = [
        Attached(mark: sampleMark("Cabin at dusk", app: "Firefox", window: "3d games", .systemOrange)),
        Attached(mark: sampleMark(nil, app: "Figma", window: "Little world, second draft", .systemTeal)),
        Attached(mark: sampleMark("Wizard tower", app: "Firefox", window: "3d games", .systemIndigo)),
    ]
    let scenes: [(String, CGFloat, (ChatPanel) -> Void)] = [
        ("empty", 1, { $0.set(status: "idle", step: nil) }),
        ("working", 1, { panel in
            talk.forEach(panel.say)
            panel.set(status: "working", step: "Reads cabin.rs")
        }),
        ("marks", 1, { panel in
            panel.say(talk[1])
            panel.set(marks: marks)
            panel.text = "These three together, but the tower smaller than the cabin. Keep the lamp"
            panel.set(status: "working", step: nil)
        }),
        ("needs-you", 1, { panel in
            panel.say(talk[2])
            panel.set(status: "needs_input", step: nil)
        }),
        ("not-sent", 1, { panel in
            panel.text = "this kinda world"
            panel.set(marks: Array(marks.prefix(1)))
            panel.set(notice: Notice(text: "Not sent. NB Code didn't answer.", button: "Try again"))
        }),
        ("permission", 1, { $0.set(notice: Notice(text: "To show something, turn on NB Code Screen under Screen Recording.", button: "Open Settings")) }),
        ("listening", 1, { panel in
            panel.say(talk[2])
            panel.set(voice: .listening)
        }),
        ("code", 1, { $0.say(said("4", "agent", "Run this:\n\n```\ncargo test -p nb-core\ncd apps/web && bun run a-command-that-is-too-long-for-one-line\n```\n\n> It takes a minute.\n\n1. first\n2. second, with a longer line that has to wrap under itself")) }),
        ("large-text", 1.5, { panel in
            talk.forEach(panel.say)
            panel.set(status: "working", step: "Reads cabin.rs")
        }),
    ]
    for (look, name) in [(NSAppearance.Name.aqua, "light"), (.darkAqua, "dark")] {
        for (scene, scale, fill) in scenes {
            let panel = ChatPanel(scale: scale, places: Places(defaults: testDefaults), actions: nobody)
            panel.appearance = NSAppearance(named: look)
            panel.set(thread: thread, threads: [thread])
            panel.set(shortcut: "⌃⌥S", isDrawing: false)
            panel.set(voice: .off)
            fill(panel)
            // The pictures in it are read beside the main thread.
            RunLoop.main.run(until: Date().addingTimeInterval(0.15))
            panel.layOut(in: CGRect(x: 0, y: 0, width: 1440, height: 875))
            // It takes its color from the screen, and there is none.
            panel.contentView!.subviews.first { $0 is NSVisualEffectView }?.isHidden = true
            save(panel.contentView!, look, "\(folder)/\(name)-\(scene).png")
        }
    }
    exit(0)
}

/// What is under the chat can't be drawn without the screen, so a plain color stands for it.
@MainActor private func save(_ view: NSView, _ look: NSAppearance.Name, _ path: String) {
    let around: CGFloat = 16
    let size = CGSize(width: view.bounds.width + around * 2, height: view.bounds.height + around * 2)
    let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(size.width * 2), pixelsHigh: Int(size.height * 2), bitsPerSample: 8,
                                  samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    bitmap.size = size
    view.layoutSubtreeIfNeeded()
    let chat = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(view.bounds.width * 2), pixelsHigh: Int(view.bounds.height * 2), bitsPerSample: 8,
                                samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    chat.size = view.bounds.size
    view.cacheDisplay(in: view.bounds, to: chat)
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)
    let isDark = look == .darkAqua
    NSColor(white: isDark ? 0.32 : 0.78, alpha: 1).setFill()
    CGRect(origin: .zero, size: size).fill()
    let place = CGRect(x: around, y: around, width: view.bounds.width, height: view.bounds.height)
    NSColor(white: isDark ? 0.15 : 0.96, alpha: 1).setFill()
    NSBezierPath(roundedRect: place, xRadius: 14, yRadius: 14).addClip()
    NSBezierPath(rect: place).fill()
    chat.draw(in: place, from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: false, hints: nil)
    NSGraphicsContext.restoreGraphicsState()
    try! bitmap.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: path))
}
