// Where the agents point and click on this Mac: a small arrow for each, with its name.

import AppKit

/// The looks and ways of the cursors, without a screen.
enum CursorLook {
    /// Dark enough for white letters, and far enough apart to tell agents from each other. sRGB.
    static let colors: [(Double, Double, Double)] = [
        (0.15, 0.39, 0.92), (0.76, 0.15, 0.17), (0.08, 0.50, 0.24), (0.49, 0.23, 0.93), (0.76, 0.25, 0.05),
        (0.05, 0.46, 0.50), (0.75, 0.09, 0.36), (0.26, 0.35, 0.45), (0.63, 0.38, 0.03), (0.66, 0.13, 0.75),
    ]

    /// The same for a thread each time, also after a restart. Swift's own hash changes with every start.
    static func color(of thread: String) -> (Double, Double, Double) {
        let hash = thread.utf8.reduce(UInt64(0xcbf2_9ce4_8422_2325)) { ($0 ^ UInt64($1)) &* 0x100_0000_01b3 }
        return colors[Int(hash % UInt64(colors.count))]
    }

    static func duration(over distance: CGFloat) -> Double {
        0.18 + 0.17 * Double(min(1, distance / 1200))
    }

    /// Slightly bent, as a hand moves.
    static func path(from start: CGPoint, to end: CGPoint) -> CGPath {
        let away = CGPoint(x: end.x - start.x, y: end.y - start.y)
        let distance = hypot(away.x, away.y)
        let bend = distance > 0 ? min(40, distance * 0.08) * 2 / distance : 0
        let middle = DrawGeometry.middle(start, end)
        let path = CGMutablePath()
        path.move(to: start)
        path.addQuadCurve(to: end, control: CGPoint(x: middle.x + away.y * bend, y: middle.y - away.x * bend))
        return path
    }

    /// Where the label is, seen from the tip: below on the right, or on the other side where the screen ends.
    static func label(_ size: CGSize, at tip: CGPoint, in screen: CGRect) -> CGPoint {
        CGPoint(x: tip.x + 14 + size.width > screen.maxX ? -size.width - 4 : 14,
                y: tip.y + 18 + size.height > screen.maxY ? -size.height - 4 : 18)
    }

    /// Everything that arrow, ring and `label` touch while the tip goes along `way`. Whole points, so nothing gets blurred.
    static func space(along way: CGRect, label: CGRect) -> CGRect {
        let around = CGRect(x: -24, y: -24, width: 48, height: 52).union(label)
        return CGRect(x: way.minX + around.minX, y: way.minY + around.minY,
                      width: way.width + around.width, height: way.height + around.height).integral
    }
}

@MainActor final class CursorLayer: AgentCursors {
    private final class Agent {
        var name = ""
        var tip = CGPoint.zero
        var fadesAt = Date.distantFuture
        var label: CGImage?
        var pointers: [CGDirectDisplayID: Pointer] = [:]
    }

    /// An agent's cursor on one screen. While it moves from one to another it is on both.
    ///
    /// Its window is only as large as the way, and as arrow and name when it has arrived. AppKit wakes a program for each
    /// move of the mouse over one of its windows, also when that lets clicks through.
    private struct Pointer {
        let panel: ClearPanel
        let whole = CALayer()
        let label = CALayer()
    }

    private static let restsFor: TimeInterval = 4
    private var agents: [String: Agent] = [:]
    private var fadeTimer: Timer?
    private var screensChanged: NSObjectProtocol?

    init() {
        screensChanged = NotificationCenter.default.addObserver(
            forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.clear() }
        }
    }

    deinit {
        screensChanged.map(NotificationCenter.default.removeObserver)
    }

    func show(_ move: CursorMove) {
        let tip = CGPoint(x: move.x, y: move.y)
        let screens = NSScreen.screens
        guard let home = DrawGeometry.screen(at: tip, of: screens.map(\.area)) else { return }
        let scale = screens.map(\.backingScaleFactor).max() ?? 2

        let known = agents[move.thread_id]
        let agent = known ?? Agent()
        agents[move.thread_id] = agent
        let color = CursorLook.color(of: move.thread_id)
        if agent.name != move.name || agent.label == nil {
            agent.name = move.name
            agent.label = Self.label(move.name, color, scale)
        }

        let start = agent.pointers.values.first?.whole.presentation()?.position ?? agent.tip
        let moves = known != nil && start != tip && !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
        let way = moves ? CursorLook.path(from: start, to: tip) : nil
        let time = moves ? CursorLook.duration(over: hypot(tip.x - start.x, tip.y - start.y)) : 0
        agent.tip = tip

        let size = CGSize(width: CGFloat(agent.label?.width ?? 0) / scale, height: CGFloat(agent.label?.height ?? 0) / scale)
        let label = CGRect(origin: CursorLook.label(size, at: tip, in: screens[home].area), size: size)
        let rest = CursorLook.space(along: CGRect(origin: tip, size: .zero), label: label)
        let space = way.map { CursorLook.space(along: $0.boundingBoxOfPath, label: label) } ?? rest

        CATransaction.begin()
        CATransaction.setDisableActions(true)
        CATransaction.setCompletionBlock { [weak agent] in
            MainActor.assumeIsolated {
                if let agent, agent.tip == tip { Self.settle(agent, in: rest) }
            }
        }
        for screen in screens {
            let part = space.intersection(screen.area)
            let known = agent.pointers[screen.displayID]
            guard !part.isEmpty else {
                known?.panel.close()
                agent.pointers[screen.displayID] = nil
                continue
            }
            let pointer = known ?? Self.pointer(over: part, color, scale)
            if agent.pointers.isEmpty { Self.fade(pointer.whole, from: 0, to: 1, 0.15) }
            agent.pointers[screen.displayID] = pointer
            pointer.panel.cover(part)
            pointer.label.contents = agent.label
            pointer.label.frame = label
            pointer.whole.position = tip
            pointer.whole.removeAnimation(forKey: "move")
            if let way {
                let animation = CAKeyframeAnimation(keyPath: "position")
                animation.path = way
                animation.duration = time
                animation.timingFunction = CAMediaTimingFunction(name: .easeInEaseOut)
                pointer.whole.add(animation, forKey: "move")
            }
            if move.does == "click" { Self.ring(at: tip, on: pointer.panel, color, after: time) }
        }
        CATransaction.commit()

        agent.fadesAt = Date(timeIntervalSinceNow: Self.restsFor)
        if fadeTimer == nil { waitForFade() }
    }

    func remove(thread: String) {
        guard let agent = agents.removeValue(forKey: thread) else { return }
        let pointers = agent.pointers.values
        CATransaction.begin()
        CATransaction.setCompletionBlock {
            MainActor.assumeIsolated { pointers.forEach { $0.panel.close() } }
        }
        for pointer in pointers { Self.fade(pointer.panel.desktop, from: 1, to: 0, 0.25) }
        CATransaction.commit()
        if agents.isEmpty {
            fadeTimer?.invalidate()
            fadeTimer = nil
        }
    }

    /// It has arrived: only the screens and the space that it needs now.
    private static func settle(_ agent: Agent, in rest: CGRect) {
        for (id, pointer) in agent.pointers {
            let part = rest.intersection(pointer.panel.area)
            if part.isEmpty {
                pointer.panel.close()
                agent.pointers[id] = nil
            } else {
                pointer.panel.cover(part)
            }
        }
    }

    /// One timer for all agents. A move only sets its agent's time, and the timer looks again when it fires.
    private func waitForFade() {
        fadeTimer = agents.values.map(\.fadesAt).min().map { next in
            let timer = Timer(fire: next, interval: 0, repeats: false) { [weak self] _ in
                MainActor.assumeIsolated { self?.fadeRested() }
            }
            timer.tolerance = 0.2
            RunLoop.main.add(timer, forMode: .common)
            return timer
        }
    }

    private func fadeRested() {
        let now = Date()
        for (thread, agent) in agents where agent.fadesAt <= now { remove(thread: thread) }
        waitForFade()
    }

    /// The screens are others now. The next move draws on them.
    private func clear() {
        for agent in agents.values { agent.pointers.values.forEach { $0.panel.close() } }
        agents = [:]
        fadeTimer?.invalidate()
        fadeTimer = nil
    }

    private static func pointer(over area: CGRect, _ color: (Double, Double, Double), _ scale: CGFloat) -> Pointer {
        let pointer = Pointer(panel: ClearPanel(over: area, level: .screenSaver))
        pointer.panel.fill(with: NSView())
        pointer.panel.ignoresMouseEvents = true
        let arrow = CALayer()
        arrow.contents = Self.arrow(color, scale)
        arrow.frame = CGRect(x: -arrowInset, y: -arrowInset, width: arrowSize.width, height: arrowSize.height)
        pointer.whole.addSublayer(pointer.label)
        pointer.whole.addSublayer(arrow)
        pointer.panel.desktop.addSublayer(pointer.whole)
        pointer.panel.orderFrontRegardless()
        return pointer
    }

    private static func ring(at point: CGPoint, on panel: ClearPanel, _ color: (Double, Double, Double), after delay: Double) {
        let ring = CAShapeLayer()
        ring.path = CGPath(ellipseIn: CGRect(x: -18, y: -18, width: 36, height: 36), transform: nil)
        ring.position = point
        ring.fillColor = nil
        ring.strokeColor = CGColor(srgbRed: color.0, green: color.1, blue: color.2, alpha: 1)
        ring.lineWidth = 3
        ring.opacity = 0
        panel.desktop.insertSublayer(ring, at: 0)

        let fade = CABasicAnimation(keyPath: "opacity")
        fade.fromValue = 1
        fade.toValue = 0
        let both = CAAnimationGroup()
        both.animations = [fade]
        if !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion {
            let grow = CABasicAnimation(keyPath: "transform.scale")
            grow.fromValue = 0.3
            grow.toValue = 1
            both.animations?.append(grow)
        }
        both.duration = 0.45
        both.beginTime = CACurrentMediaTime() + delay
        both.timingFunction = CAMediaTimingFunction(name: .easeOut)
        CATransaction.begin()
        CATransaction.setCompletionBlock { ring.removeFromSuperlayer() }
        ring.add(both, forKey: "ring")
        CATransaction.commit()
    }

    private static func fade(_ layer: CALayer, from: Float, to: Float, _ duration: Double) {
        let fade = CABasicAnimation(keyPath: "opacity")
        fade.fromValue = layer.presentation()?.opacity ?? from
        fade.toValue = to
        fade.duration = duration
        layer.opacity = to
        layer.add(fade, forKey: "fade")
    }

    // Arrow and label are drawn once. After that only their place changes, which costs this process nothing.

    private static let arrowInset: CGFloat = 4
    private static let arrowSize = CGSize(width: 26, height: 30)

    private static func arrow(_ color: (Double, Double, Double), _ scale: CGFloat) -> CGImage? {
        drawn(arrowSize, scale) { context in
            context.translateBy(x: arrowInset, y: arrowInset)
            context.addLines(between: [CGPoint(x: 0, y: 0), CGPoint(x: 5.5, y: 18), CGPoint(x: 9, y: 10.5), CGPoint(x: 16.5, y: 7.5)])
            context.closePath()
            let shape = context.path!
            context.setShadow(offset: CGSize(width: 0, height: -1), blur: 3, color: CGColor(gray: 0, alpha: 0.45))
            context.setLineJoin(.round)
            context.setLineWidth(3.5)
            context.setStrokeColor(.white)
            context.strokePath()
            context.setShadow(offset: .zero, blur: 0, color: nil)
            context.addPath(shape)
            context.setFillColor(CGColor(srgbRed: color.0, green: color.1, blue: color.2, alpha: 1))
            context.fillPath()
        }
    }

    private static func label(_ name: String, _ color: (Double, Double, Double), _ scale: CGFloat) -> CGImage? {
        let short = name.count > 28 ? name.prefix(27) + "…" : name[...]
        let text = NSAttributedString(string: String(short), attributes: [
            .font: NSFont.systemFont(ofSize: 12, weight: .semibold), .foregroundColor: NSColor.white,
        ])
        let size = text.size()
        let whole = CGSize(width: ceil(size.width) + 22, height: ceil(size.height) + 12)
        return drawn(whole, scale) { context in
            let pill = CGRect(origin: .zero, size: whole).insetBy(dx: 3, dy: 3)
            context.setShadow(offset: CGSize(width: 0, height: -1), blur: 3, color: CGColor(gray: 0, alpha: 0.35))
            context.addPath(CGPath(roundedRect: pill, cornerWidth: pill.height / 2, cornerHeight: pill.height / 2, transform: nil))
            context.setFillColor(CGColor(srgbRed: color.0, green: color.1, blue: color.2, alpha: 1))
            context.fillPath()
            context.setShadow(offset: .zero, blur: 0, color: nil)
            // A light edge, for dark backgrounds.
            context.addPath(CGPath(roundedRect: pill.insetBy(dx: 0.5, dy: 0.5), cornerWidth: pill.height / 2 - 0.5,
                                   cornerHeight: pill.height / 2 - 0.5, transform: nil))
            context.setStrokeColor(CGColor(gray: 1, alpha: 0.7))
            context.setLineWidth(1)
            context.strokePath()
            text.draw(at: CGPoint(x: 11, y: 6))
        }
    }

    /// Draws from the top left, as everything here counts.
    private static func drawn(_ size: CGSize, _ scale: CGFloat, _ draw: (CGContext) -> Void) -> CGImage? {
        guard let context = CGContext(data: nil, width: Int(ceil(size.width * scale)), height: Int(ceil(size.height * scale)),
                                      bitsPerComponent: 8, bytesPerRow: 0, space: CGColorSpace(name: CGColorSpace.sRGB)!,
                                      bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue) else { return nil }
        context.translateBy(x: 0, y: CGFloat(context.height))
        context.scaleBy(x: scale, y: -scale)
        let before = NSGraphicsContext.current
        NSGraphicsContext.current = NSGraphicsContext(cgContext: context, flipped: true)
        draw(context)
        NSGraphicsContext.current = before
        return context.makeImage()
    }
}
