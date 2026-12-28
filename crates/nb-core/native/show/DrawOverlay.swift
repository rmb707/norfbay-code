// The person draws around something, over whatever app is in front, and that app stays in front.

import AppKit
import Carbon.HIToolbox
import ScreenCaptureKit

/// A clear window over a screen or a part of it, above full-screen apps and in every Space. It never takes the keyboard.
final class ClearPanel: NSPanel {
    /// Layers in here are placed in points of the whole desktop, from the top left.
    let desktop = CALayer()
    /// What it covers, in those points.
    private(set) var area: CGRect

    init(over area: CGRect, level: NSWindow.Level) {
        self.area = area
        super.init(contentRect: DrawGeometry.flipped(area, mainHeight: Self.mainHeight), styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        self.level = level
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary, .ignoresCycle]
        backgroundColor = .clear
        isOpaque = false
        hasShadow = false
        hidesOnDeactivate = false
        // The daemon starts this program hidden.
        canHide = false
        isReleasedWhenClosed = false
        animationBehavior = .none
        sharingType = .none
    }

    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }

    // AppKit would move it below the menu bar.
    override func constrainFrameRect(_ frameRect: NSRect, to screen: NSScreen?) -> NSRect { frameRect }

    func fill(with view: NSView) {
        contentView = view
        view.wantsLayer = true
        desktop.isGeometryFlipped = true
        view.layer?.addSublayer(desktop)
        place()
    }

    /// What is drawn stays where it is on the screen.
    func cover(_ area: CGRect) {
        guard area != self.area else { return }
        self.area = area
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        setFrame(DrawGeometry.flipped(area, mainHeight: Self.mainHeight), display: false)
        place()
        CATransaction.commit()
    }

    private func place() {
        desktop.frame = CGRect(origin: .zero, size: area.size)
        desktop.bounds.origin = area.origin
    }

    /// AppKit's own coordinates start at the bottom of this screen.
    static var mainHeight: CGFloat { NSScreen.screens.first?.frame.height ?? 0 }
}

extension NSScreen {
    /// In points of the whole desktop, from the top left.
    @MainActor var area: CGRect { DrawGeometry.flipped(frame, mainHeight: ClearPanel.mainHeight) }

    var displayID: CGDirectDisplayID {
        deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? CGDirectDisplayID ?? CGMainDisplayID()
    }
}

@MainActor final class DrawOverlay: Drawing {
    private var session: DrawSession?

    init() {}

    var isActive: Bool { session != nil }

    func begin(except: [NSWindow], done: @escaping (DrawResult) -> Void) {
        cancel()
        guard CGPreflightScreenCaptureAccess() else {
            return DispatchQueue.main.async { done(.failed(Capture.noPermission)) }
        }
        let session = DrawSession(except: except)
        session.ended = { [weak self, weak session] result in
            guard let self, self.session === session else { return }
            self.session = nil
            done(result)
        }
        self.session = session
        session.open()
    }

    func cancel() {
        session?.cancel()
    }
}

/// One drawing, from the empty screen to the picture.
@MainActor final class DrawSession {
    var ended: ((DrawResult) -> Void)?
    private(set) var panels: [ClearPanel] = []
    private var ink: LineInk?
    private var line: [CGPoint] = []
    /// Our windows above the drawing, and the level that each goes back to.
    private var raised: [(window: NSWindow, level: NSWindow.Level)] = []
    private var content: SCShareableContent?
    private var escape: EscapeKey?
    private var screensChanged: NSObjectProtocol?

    private static let level = NSWindow.Level.screenSaver

    init(except: [NSWindow]) {
        raised = except.map { ($0, $0.level) }
    }

    func open() {
        for screen in NSScreen.screens {
            let panel = ClearPanel(over: screen.area, level: Self.level)
            panel.fill(with: DrawView(session: self))
            // Without this the clear parts of a window let clicks through.
            panel.ignoresMouseEvents = false
            panel.orderFrontRegardless()
            panels.append(panel)
        }
        for (window, _) in raised where window.level <= Self.level {
            window.level = Self.level + 1
        }
        ink = LineInk(panels: panels)
        Crosshair.show(true)
        // New windows bring the arrow back a moment later, and without a move of the mouse nobody would change that.
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { [weak self] in
            if self?.escape != nil { NSCursor.crosshair.set() }
        }
        escape = EscapeKey { [weak self] in self?.cancel() }
        screensChanged = NotificationCenter.default.addObserver(
            forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.cancel() }
        }
        // After our windows are there, so that a picture of the whole screen can leave them out.
        Capture.content { [weak self] content in
            DispatchQueue.main.async { self?.content = content }
        }
    }

    func start(at point: CGPoint) {
        line = [point]
        ink?.start(at: point)
    }

    func extend(to point: CGPoint) {
        guard let last = line.last, hypot(point.x - last.x, point.y - last.y) >= 1 else { return }
        line.append(point)
        ink?.extend(to: point)
    }

    /// `make` is given the line, what is under it and what there is to take pictures of.
    func finish(make: @escaping (Drawn, @escaping (DrawResult) -> Void) -> Void = { $0.mark(done: $1) }) {
        guard !line.isEmpty, escape != nil else { return }
        // Someone who clicks wants to go on in their app, and not to send its window.
        guard !DrawGeometry.isClick(line) else { return cancel() }
        letGo()
        let screens = panels.map { (id: $0.screen?.displayID ?? CGMainDisplayID(), frame: $0.area) }
        let drawn = Drawn(line: line, screens: screens, content: content)
        Capture.queue.async {
            make(drawn) { result in
                DispatchQueue.main.async { self.end(result) }
            }
        }
    }

    func cancel() {
        letGo()
        end(.cancelled)
    }

    /// The apps below get their mouse and Escape back while the picture is made.
    private func letGo() {
        guard escape != nil else { return }
        escape = nil
        Crosshair.show(false)
        screensChanged.map(NotificationCenter.default.removeObserver)
        screensChanged = nil
        for panel in panels { panel.ignoresMouseEvents = true }
        for (window, level) in raised { window.level = level }
        raised = []
    }

    private func end(_ result: DrawResult) {
        // A picture can still come after the person cancelled.
        guard !panels.isEmpty else { return }
        let panels = panels
        self.panels = []
        content = nil
        CATransaction.begin()
        CATransaction.setCompletionBlock { panels.forEach { $0.close() } }
        for panel in panels {
            let fade = CABasicAnimation(keyPath: "opacity")
            fade.fromValue = 1
            fade.toValue = 0
            fade.duration = 0.2
            panel.desktop.opacity = 0
            panel.desktop.add(fade, forKey: "fade")
        }
        CATransaction.commit()
        ink = nil
        ended?(result)
        ended = nil
    }
}

/// A finished line, to be turned into a mark away from the main thread.
struct Drawn {
    let line: [CGPoint]
    let screens: [(id: CGDirectDisplayID, frame: CGRect)]
    let content: SCShareableContent?

    func mark(done: @escaping (DrawResult) -> Void) {
        let center = DrawGeometry.center(of: DrawGeometry.box(of: line))
        guard let screen = DrawGeometry.screen(at: center, of: screens.map(\.frame)) else { return done(.failed(Mark.failed)) }
        let target = SeenWindow.most(of: DrawGeometry.box(of: line), in: SeenWindow.all(), ownPid: getpid())
        Mark.make(line: line, target: target, display: screens[screen], content: content, done: done)
    }
}

/// macOS ignores the pointer that an app in the background sets, unless its connection to the window server says that it
/// may. There is no public call for that. Where this one is missing, the pointer stays an arrow and drawing works the same.
@MainActor private enum Crosshair {
    private typealias Connection = @convention(c) () -> Int32
    private typealias SetProperty = @convention(c) (Int32, Int32, CFString, CFTypeRef) -> Int32

    static func show(_ isOn: Bool) {
        // Until the mouse moves, nobody else takes the crosshair back.
        if !isOn { NSCursor.arrow.set() }
        let everywhere = UnsafeMutableRawPointer(bitPattern: -2) // RTLD_DEFAULT
        if let connection = dlsym(everywhere, "CGSMainConnectionID"), let setProperty = dlsym(everywhere, "CGSSetConnectionProperty") {
            let own = unsafeBitCast(connection, to: Connection.self)()
            _ = unsafeBitCast(setProperty, to: SetProperty.self)(own, own, "SetsCursorInBackground" as CFString, isOn as CFBoolean)
        }
        if isOn { NSCursor.crosshair.set() }
    }
}

/// Takes the mouse. Its events also come from other screens while the button is down, so one line can cross them.
private final class DrawView: NSView {
    private weak var session: DrawSession?

    init(session: DrawSession) {
        self.session = session
        super.init(frame: .zero)
        addTrackingArea(NSTrackingArea(rect: .zero, options: [.activeAlways, .cursorUpdate, .mouseMoved, .inVisibleRect], owner: self))
    }

    required init?(coder: NSCoder) { nil }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func cursorUpdate(with event: NSEvent) { NSCursor.crosshair.set() }
    override func mouseMoved(with event: NSEvent) { NSCursor.crosshair.set() }

    override func mouseDown(with event: NSEvent) { session?.start(at: place(of: event)) }
    override func mouseDragged(with event: NSEvent) { session?.extend(to: place(of: event)) }
    override func mouseUp(with event: NSEvent) { session?.finish() }
    override func rightMouseDown(with event: NSEvent) { session?.cancel() }

    private func place(of event: NSEvent) -> CGPoint {
        DrawGeometry.flipped(window?.convertPoint(toScreen: event.locationInWindow) ?? .zero, mainHeight: ClearPanel.mainHeight)
    }
}

/// The line on the screens. It is cut into pieces, so that a new point never redraws a long line, and a piece exists only
/// on the screens that it touches.
@MainActor final class LineInk {
    private struct Sheet {
        let area: CGRect
        let edges = CALayer()
        let colors = CALayer()
        var edge: CAShapeLayer?
        var color: CAShapeLayer?
    }

    private static let pointsInPiece = 48
    private var sheets: [Sheet]
    private var piece = CGMutablePath()
    private var count = 0
    private var last = CGPoint.zero

    init(panels: [ClearPanel]) {
        sheets = panels.map { Sheet(area: $0.area) }
        for (panel, sheet) in zip(panels, sheets) {
            panel.desktop.addSublayer(sheet.edges)
            panel.desktop.addSublayer(sheet.colors)
        }
    }

    func start(at point: CGPoint) {
        for sheet in sheets {
            sheet.edges.sublayers = nil
            sheet.colors.sublayers = nil
        }
        begin(at: point)
        last = point
    }

    func extend(to point: CGPoint) {
        let middle = DrawGeometry.middle(last, point)
        piece.addQuadCurve(to: middle, control: last)
        last = point
        count += 1
        // The curve is sure up to the middle. The rest is straight until the next point comes.
        let shown = piece.mutableCopy()!
        shown.addLine(to: point)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        show(shown)
        CATransaction.commit()
        if count == Self.pointsInPiece { begin(at: middle) }
    }

    private func begin(at point: CGPoint) {
        piece = CGMutablePath()
        piece.move(to: point)
        count = 0
        for index in sheets.indices {
            sheets[index].edge = nil
            sheets[index].color = nil
        }
    }

    private func show(_ path: CGPath) {
        let box = path.boundingBoxOfPath.insetBy(dx: -Ink.edgeWidth, dy: -Ink.edgeWidth)
        for index in sheets.indices where sheets[index].area.intersects(box) {
            if sheets[index].edge == nil {
                sheets[index].edge = layer(Ink.edge, Ink.edgeWidth, in: sheets[index].edges)
                sheets[index].color = layer(Ink.color, Ink.width, in: sheets[index].colors)
            }
            sheets[index].edge?.path = path
            sheets[index].color?.path = path
        }
    }

    private func layer(_ color: CGColor, _ width: CGFloat, in parent: CALayer) -> CAShapeLayer {
        let layer = CAShapeLayer()
        layer.fillColor = nil
        layer.strokeColor = color
        layer.lineWidth = width
        layer.lineCap = .round
        layer.lineJoin = .round
        parent.addSublayer(layer)
        return layer
    }
}

/// Escape while someone draws. A hot key needs neither the keyboard focus nor a permission.
@MainActor private final class EscapeKey {
    private static let signature = OSType(0x4E42_6473) // "NBds"
    private let pressed: () -> Void
    private var key: EventHotKeyRef?
    private var handler: EventHandlerRef?

    init(pressed: @escaping () -> Void) {
        self.pressed = pressed
        var kind = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
        InstallEventHandler(GetApplicationEventTarget(), { _, event, me in
            var id = EventHotKeyID()
            GetEventParameter(event, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID), nil,
                              MemoryLayout<EventHotKeyID>.size, nil, &id)
            // The shortcut that opens the chat comes this way too.
            guard id.signature == EscapeKey.signature, let me else { return OSStatus(eventNotHandledErr) }
            let key = Unmanaged<EscapeKey>.fromOpaque(me).takeUnretainedValue()
            // Later, because the drawing ends with this and takes the handler away that is running now.
            DispatchQueue.main.async { key.pressed() }
            return noErr
        }, 1, &kind, Unmanaged.passUnretained(self).toOpaque(), &handler)
        RegisterEventHotKey(UInt32(kVK_Escape), 0, EventHotKeyID(signature: Self.signature, id: 1), GetApplicationEventTarget(), 0, &key)
    }

    deinit {
        key.map { _ = UnregisterEventHotKey($0) }
        handler.map { _ = RemoveEventHandler($0) }
    }
}
