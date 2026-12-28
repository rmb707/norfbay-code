// The chat window. It floats over every app and leaves the keyboard with that app until its field is used.

import AppKit

class ChatPanel: NSPanel {
    private weak var actions: ChatActions?
    private let scale: CGFloat
    private let page: ChatPage
    private let places: Places
    /// Where the person or the mouse wants the top left corner. The window itself moves up when the screen ends.
    private(set) var wanted = CGPoint.zero
    private var area = CGRect.zero

    required init(scale: CGFloat, places: Places, actions: ChatActions) {
        self.scale = scale
        self.places = places
        self.actions = actions
        page = ChatPage(scale: scale, actions)
        super.init(contentRect: CGRect(x: 0, y: 0, width: page.width, height: 100),
                   styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        level = .floating
        // Also over an app that fills the screen, and in every Space.
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
        becomesKeyOnlyIfNeeded = true
        hidesOnDeactivate = false
        // The daemon starts this program hidden.
        canHide = false
        isReleasedWhenClosed = false
        backgroundColor = .clear
        isOpaque = false
        hasShadow = true
        animationBehavior = .none
        title = "Show and tell"
        contentView = page
        page.head.moved = { [weak self] in self?.follow($0) }
        page.head.dropped = { [weak self] in self?.keepPlace() }
        page.resized = { [weak self] in self?.fit() }
    }

    // The person's mouse and keyboard, and those of agents

    /// When the person last used it, by the clock of `ProcessInfo.systemUptime`.
    private(set) var lastUsed = -TimeInterval.infinity
    private var isPressed = false
    /// Buttons, menus and the selection of text keep the event that began them until they end.
    private var isBusy = false
    private var takesMouseAgain: DispatchWorkItem?

    /// What an agent does must never count as the person's word, wherever it lands.
    override func sendEvent(_ event: NSEvent) {
        guard !AgentInput.made(event) else { return }
        switch event.type {
        case .leftMouseDown, .rightMouseDown, .keyDown:
            lastUsed = ProcessInfo.processInfo.systemUptime
            isBusy = true
            super.sendEvent(event)
            isBusy = false
            // Whoever moves the window still holds it.
            isPressed = event.type != .keyDown && NSEvent.pressedMouseButtons != 0
        case .leftMouseUp, .rightMouseUp:
            isPressed = false
            super.sendEvent(event)
        default:
            super.sendEvent(event)
        }
    }

    /// The person holds the mouse button in it or has its menu open.
    var isHeld: Bool { isBusy || isPressed }
    var hasKeyboard: Bool { isKeyWindow }

    /// macOS gives the keyboard back to the app in front only when the window goes. It is there again before the next
    /// picture on the screen.
    func giveKeyboardBack() {
        orderOut(nil)
        orderFrontRegardless()
    }

    /// `point` is one of the whole desktop, from the top left.
    func covers(_ point: CGPoint) -> Bool {
        guard let main = NSScreen.screens.first else { return false }
        return frame.contains(CGPoint(x: point.x, y: main.frame.height - point.y))
    }

    /// The mouse reaches what is below, for as long as an agent needs.
    func letThrough(for seconds: TimeInterval) {
        takesMouseAgain?.cancel()
        ignoresMouseEvents = true
        let again = DispatchWorkItem { [weak self] in self?.ignoresMouseEvents = false }
        takesMouseAgain = again
        DispatchQueue.main.asyncAfter(deadline: .now() + seconds, execute: again)
    }

    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { false }
    // AppKit would move it below the menu bar of another screen.
    override func constrainFrameRect(_ frameRect: NSRect, to screen: NSScreen?) -> NSRect { frameRect }

    // Content

    var text: String {
        get { page.composer.field.string }
        set {
            page.composer.field.string = newValue
            page.composer.field.didChangeText()
        }
    }

    func set(thread: ShowThread?, threads: [ShowThread]) { page.head.set(thread, threads) }
    func set(status: String?, step: String?) {
        page.set(status: status, step: step, isSeen: isVisible)
        fit()
    }
    func set(notice: Notice?) {
        page.set(notice: notice)
        fit()
    }
    func set(marks: [Attached]) {
        page.composer.set(marks: marks)
        fit()
    }
    func set(voice: Voice.State) { page.composer.set(voice: voice) }
    func set(shortcut: String, isDrawing: Bool) {
        page.composer.set(shortcut: shortcut, isDrawing: isDrawing)
        fit()
    }
    func set(isSending: Bool) { page.composer.isSending = isSending }
    func say(_ said: Said) {
        page.list.show(said)
        fit()
    }
    func clearMessages() {
        page.list.clear()
        fit()
    }

    // Place

    /// Shows it on the screen with the mouse: where the person last put it there, or beside the mouse.
    /// At `corner` when it takes the place of another one, and else where the person put it or beside the mouse.
    func open(at corner: CGPoint? = nil) {
        let mouse = NSEvent.mouseLocation
        let screens = NSScreen.screens
        guard let screen = Placement.screen(at: corner ?? mouse, of: screens.map(\.frame)).map({ screens[$0] }) else { return }
        area = screen.visibleFrame
        wanted = corner ?? places.place(on: screen.name, area) ?? Placement.near(mouse, page.fit(below: area.height), in: area)
        fit()
        page.list.scrollToEnd()
        orderFrontRegardless()
        page.isSeen = true
    }

    /// Lets the person write at once. The app below stays the active one.
    func takeKeyboard() {
        lastUsed = ProcessInfo.processInfo.systemUptime
        makeKeyAndOrderFront(nil)
        focusField()
    }

    func focusField() { makeFirstResponder(page.composer.field) }

    func hide() {
        page.isSeen = false
        orderOut(nil)
    }

    /// After a screen went away or changed its size.
    func screensChanged() {
        guard isVisible else { return }
        let screens = NSScreen.screens
        guard let screen = Placement.screen(at: wanted, of: screens.map(\.frame)) else { return }
        layOut(in: screens[screen].visibleFrame)
    }

    func displayOptionsChanged() { page.displayOptionsChanged() }

    /// As it is on a screen with this much room.
    func layOut(in area: CGRect) {
        self.area = area
        fit()
    }

    private func fit() {
        guard area != .zero else { return }
        let next = Placement.frame(wanted, page.fit(below: area.height), in: area)
        guard next != frame else { return }
        setFrame(next, display: true)
        invalidateShadow()
    }

    private func follow(_ topLeft: CGPoint) {
        let screens = NSScreen.screens
        guard let screen = Placement.screen(at: NSEvent.mouseLocation, of: screens.map(\.frame)) else { return }
        area = screens[screen].visibleFrame
        let next = Placement.frame(topLeft, frame.size, in: area)
        wanted = CGPoint(x: next.minX, y: next.maxY)
        setFrameOrigin(next.origin)
    }

    private func keepPlace() {
        guard let screen = NSScreen.screens.first(where: { $0.visibleFrame == area }) else { return }
        places.keep(wanted, on: screen.name, area)
    }

    // Keys. A program without a menu bar has no Edit menu that would do these.

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        // These never come to `sendEvent`.
        guard !AgentInput.made(event) else { return true }
        lastUsed = ProcessInfo.processInfo.systemUptime
        guard event.modifierFlags.intersection([.command, .control, .option]) == .command else { return super.performKeyEquivalent(with: event) }
        let isShifted = event.modifierFlags.contains(.shift)
        let edit: Selector
        switch event.charactersIgnoringModifiers?.lowercased() {
        case "x": edit = #selector(NSText.cut(_:))
        case "c": edit = #selector(NSText.copy(_:))
        case "v": edit = #selector(NSText.paste(_:))
        case "a": edit = #selector(NSText.selectAll(_:))
        case "z": edit = Selector((isShifted ? "redo:" : "undo:"))
        case "w": actions?.close(); return true
        case "+", "=": actions?.zoom(1); return true
        case "-": actions?.zoom(-1); return true
        case "0": actions?.zoom(0); return true
        default: return super.performKeyEquivalent(with: event)
        }
        return NSApp.sendAction(edit, to: nil, from: self)
    }

    override func cancelOperation(_ sender: Any?) { actions?.close() }
}

private extension NSScreen {
    /// Stays the same when the screens are plugged in differently.
    var name: String {
        let id = deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? CGDirectDisplayID ?? 0
        guard let uuid = CGDisplayCreateUUIDFromDisplayID(id)?.takeRetainedValue() else { return "\(id)" }
        return CFUUIDCreateString(nil, uuid) as String
    }
}

/// The top of the chat: moves the window, and has the thread's name.
@MainActor final class HeadView: TopLeftView {
    var moved: (CGPoint) -> Void = { _ in }
    var dropped: () -> Void = {}
    private let close: ChatButton
    private let name: ChatButton
    private weak var actions: ChatActions?
    private var thread: ShowThread?
    private var threads: [ShowThread] = []
    private var grabbed: CGPoint?
    private var isMoving = false

    init(font: NSFont, small: NSFont, _ actions: ChatActions) {
        self.actions = actions
        close = ChatButton(symbol: "xmark", label: "Close", font: small) { [weak actions] in actions?.close() }
        var open: () -> Void = {}
        name = ChatButton(label: "Thread", font: font) { open() }
        super.init(frame: .zero)
        open = { [weak self] in self?.chooseThread() }
        name.imagePosition = .imageTrailing
        name.lineBreakMode = .byTruncatingTail
        [close, name].forEach(addSubview)
        set(nil, [])
    }

    required init?(coder: NSCoder) { nil }

    func set(_ thread: ShowThread?, _ threads: [ShowThread]) {
        (self.thread, self.threads) = (thread, threads)
        let title = thread?.title ?? "Choose a thread"
        name.set(symbol: "chevron.down", title: title, label: thread == nil ? title : "Thread: \(title). Choose another one")
        name.image = name.image?.withSymbolConfiguration(.init(pointSize: (name.font?.pointSize ?? 13) * 0.65, weight: .semibold))
        needsLayout = true
    }

    override func layout() {
        super.layout()
        let button = bounds.height - 12
        close.frame = CGRect(x: 7, y: 6, width: button, height: button)
        // In the middle of the window, and never over the close button.
        let width = min(name.intrinsicContentSize.width + 20, bounds.width - (button + 14) * 2)
        name.frame = CGRect(x: (bounds.width - width) / 2, y: 6, width: width, height: button)
    }

    func chooseThread() {
        let menu = NSMenu()
        for thread in threads {
            let item = ThreadItem(thread) { [weak self] in self?.actions?.choose(thread) }
            item.state = thread.id == self.thread?.id ? .on : .off
            menu.addItem(item)
        }
        if threads.isEmpty { menu.addItem(withTitle: "No threads yet", action: nil, keyEquivalent: "") }
        if let thread {
            menu.addItem(.separator())
            menu.addItem(ThreadItem(thread, title: "Open in NB Code") { [weak self] in self?.actions?.openThread() })
        }
        menu.popUp(positioning: nil, at: CGPoint(x: name.frame.minX, y: bounds.height), in: self)
    }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func mouseDown(with event: NSEvent) {
        guard let window else { return }
        let mouse = NSEvent.mouseLocation
        grabbed = CGPoint(x: window.frame.minX - mouse.x, y: window.frame.maxY - mouse.y)
    }

    override func mouseDragged(with event: NSEvent) {
        guard let grabbed else { return }
        let mouse = NSEvent.mouseLocation
        isMoving = true
        moved(CGPoint(x: mouse.x + grabbed.x, y: mouse.y + grabbed.y))
    }

    override func mouseUp(with event: NSEvent) {
        if isMoving { dropped() }
        (grabbed, isMoving) = (nil, false)
    }
}

private final class ThreadItem: NSMenuItem {
    private let chosen: () -> Void

    init(_ thread: ShowThread, title: String? = nil, chosen: @escaping () -> Void) {
        self.chosen = chosen
        super.init(title: title ?? thread.title, action: #selector(choose), keyEquivalent: "")
        target = self
        guard title == nil, let project = thread.project, !project.isEmpty else { return }
        let text = NSMutableAttributedString(string: thread.title, attributes: [.font: NSFont.menuFont(ofSize: 0)])
        text.append(NSAttributedString(string: "  \(project)", attributes: [.font: NSFont.menuFont(ofSize: 11), .foregroundColor: NSColor.secondaryLabelColor]))
        attributedTitle = text
    }

    required init(coder: NSCoder) { fatalError("never stored") }

    @objc private func choose() { chosen() }
}

/// Lies over everything, and clicks go through.
private final class Outline: TintedView {
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
}

/// Everything in the window. Measures its parts from top to bottom.
@MainActor final class ChatPage: TopLeftView {
    static let corner: CGFloat = 14
    let width: CGFloat
    let head: HeadView
    let list: MessageList
    let composer: Composer
    var resized: () -> Void = {} { didSet { composer.resized = resized } }
    /// Beside the rest and not around it, or macOS would mix the colors of the texts with what is under the window.
    private let backdrop = NSVisualEffectView()
    private let edge = Outline(edge: .separatorColor, radius: ChatPage.corner)
    private let dots = WorkingDots()
    private let step: NSTextField
    private var waits: NoticeView?
    private var notice: NoticeView?
    private let small: NSFont
    private let scale: CGFloat
    private weak var actions: ChatActions?
    private var isWorking = false

    init(scale: CGFloat, _ actions: ChatActions) {
        self.scale = scale
        self.actions = actions
        width = round(320 * scale)
        let body = NSFont.systemFont(ofSize: NSFont.preferredFont(forTextStyle: .body).pointSize * scale)
        small = body.withSize(body.pointSize * 0.92)
        head = HeadView(font: .systemFont(ofSize: body.pointSize, weight: .semibold), small: small, actions)
        list = MessageList(font: body)
        composer = Composer(font: body, small: small, actions)
        step = label("", small, .secondaryLabelColor)
        super.init(frame: CGRect(x: 0, y: 0, width: width, height: 100))
        backdrop.material = .popover
        // It usually floats over the app that is active.
        backdrop.state = .active
        backdrop.maskImage = Self.mask
        [backdrop, head, list, dots, step, composer, edge].forEach(addSubview)
        registerForDraggedTypes(Pictures.types)
        setAccessibilityLabel("Show and tell")
    }

    required init?(coder: NSCoder) { nil }

    private static let mask: NSImage = {
        let image = NSImage(size: CGSize(width: corner * 2 + 1, height: corner * 2 + 1), flipped: false) { rect in
            NSBezierPath(roundedRect: rect, xRadius: corner, yRadius: corner).fill()
            return true
        }
        image.capInsets = NSEdgeInsets(top: corner, left: corner, bottom: corner, right: corner)
        image.resizingMode = .stretch
        return image
    }()

    /// Whether anybody can see it. Nothing moves in a hidden window.
    var isSeen = false { didSet { dots.isMoving = isWorking && isSeen } }

    func set(status: String?, step text: String?, isSeen: Bool) {
        isWorking = status == "working"
        composer.isWorking = isWorking
        step.stringValue = text?.isEmpty == false ? text! : "Works on it"
        step.isHidden = !isWorking
        dots.isHidden = !isWorking
        self.isSeen = isSeen
        waits?.removeFromSuperview()
        waits = nil
        let says = ["needs_input": "Needs you", "failed": "Stopped by a problem"][status ?? ""]
        if let says {
            let view = NoticeView(Notice(text: says, button: "Open in NB Code") { [weak actions] in actions?.openThread() }, font: small)
            waits = view
            addSubview(view, positioned: .below, relativeTo: edge)
        }
    }

    func set(notice next: Notice?) {
        notice?.removeFromSuperview()
        notice = next.map { NoticeView($0, font: small) }
        if let notice { addSubview(notice, positioned: .below, relativeTo: edge) }
    }

    func displayOptionsChanged() {
        dots.isMoving = false
        dots.isMoving = isWorking && isSeen
    }

    /// Lays everything out and returns the size it needs.
    func fit(below screen: CGFloat) -> CGSize {
        let pad: CGFloat = 12
        let inner = width - pad * 2
        let headHeight = round(38 * scale)
        head.frame = CGRect(x: 0, y: 0, width: width, height: headHeight)
        let status = isWorking ? step.intrinsicContentSize.height : waits?.fit(inner) ?? 0
        let said = notice?.fit(inner) ?? 0
        let writing = composer.fit(width - 16)
        let others = headHeight + (status > 0 ? status + 10 : 0) + (said > 0 ? said + 10 : 0) + writing + 8
        if list.frame.width != inner { list.setFrameSize(CGSize(width: inner, height: list.frame.height)) }
        // Never more than 60 % of the screen, so the app below stays in sight.
        let talk = min(list.contentHeight, 320 * scale, max(60, screen * 0.6 - others))
        var y = headHeight
        list.frame = CGRect(x: pad, y: y, width: inner, height: talk)
        if talk > 0 { y += talk + 10 }
        if isWorking {
            dots.frame = CGRect(x: pad, y: y + (status - 4) / 2, width: 16, height: 4)
            step.frame = CGRect(x: pad + 22, y: y, width: inner - 22, height: status)
        }
        waits?.setFrameOrigin(CGPoint(x: pad, y: y))
        waits?.setFrameSize(CGSize(width: inner, height: status))
        if status > 0 { y += status + 10 }
        notice?.frame = CGRect(x: pad, y: y, width: inner, height: said)
        if said > 0 { y += said + 10 }
        composer.frame = CGRect(x: 8, y: y, width: width - 16, height: writing)
        let size = CGSize(width: width, height: y + writing + 8)
        edge.frame = CGRect(origin: .zero, size: size)
        backdrop.frame = edge.frame
        return size
    }

    // Pictures from other apps

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
        guard sender.draggingPasteboard.availableType(from: Pictures.types) != nil else { return [] }
        composer.edge = .controlAccentColor
        return .copy
    }

    override func draggingExited(_ sender: NSDraggingInfo?) { composer.edge = .separatorColor }

    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        composer.edge = .separatorColor
        let pictures = Pictures.on(sender.draggingPasteboard)
        actions?.add(pictures: pictures)
        return !pictures.isEmpty
    }
}
