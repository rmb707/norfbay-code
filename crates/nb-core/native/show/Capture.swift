// Takes one picture of a window or a screen, finds out what lies under a line, and makes the mark that is sent.
// Positions are points of the whole desktop from the top left of the main screen, as `CGEvent` has them.

import AppKit
import ApplicationServices
import ScreenCaptureKit
import UniformTypeIdentifiers

/// The arithmetic of lines, windows and pictures. It knows no screen, so it can be tested without one.
enum DrawGeometry {
    /// AppKit counts from the bottom of the main screen. The same step leads back.
    static func flipped(_ point: CGPoint, mainHeight: CGFloat) -> CGPoint {
        CGPoint(x: point.x, y: mainHeight - point.y)
    }

    static func flipped(_ rect: CGRect, mainHeight: CGFloat) -> CGRect {
        CGRect(x: rect.minX, y: mainHeight - rect.maxY, width: rect.width, height: rect.height)
    }

    static func box(of line: [CGPoint]) -> CGRect {
        guard let first = line.first else { return .null }
        return line.reduce(CGRect(origin: first, size: .zero)) { $0.union(CGRect(origin: $1, size: .zero)) }
    }

    /// A hand moves a little while it clicks.
    static func isClick(_ line: [CGPoint]) -> Bool {
        let box = box(of: line)
        return line.isEmpty || max(box.width, box.height) < 4
    }

    static func center(of rect: CGRect) -> CGPoint {
        CGPoint(x: rect.midX, y: rect.midY)
    }

    /// What the detail shows: the box with 12 % of its longer side around it, so an underline keeps the text above it.
    static func detail(of box: CGRect, in frame: CGRect) -> CGRect? {
        let margin = max(box.width, box.height) * 0.12
        let area = box.insetBy(dx: -margin, dy: -margin).intersection(frame)
        return area.isNull || area.width < 1 || area.height < 1 ? nil : area
    }

    /// Where `area` is in a picture of `frame` that is `pixels` large. Whole pixels, never outside the picture.
    static func crop(_ area: CGRect, of frame: CGRect, pixels: CGSize) -> CGRect {
        let across = pixels.width / frame.width
        let down = pixels.height / frame.height
        return CGRect(x: (area.minX - frame.minX) * across, y: (area.minY - frame.minY) * down,
                      width: area.width * across, height: area.height * down)
            .integral.intersection(CGRect(origin: .zero, size: pixels))
    }

    /// What is shown of a screen when no window is meant: the box and some room, because everything else that is open
    /// there is nobody's business.
    static func part(around box: CGRect, of screen: CGRect) -> CGRect {
        let margin = max(120, max(box.width, box.height) * 0.3)
        let area = box.insetBy(dx: -margin, dy: -margin).intersection(screen).integral
        return area.isNull ? screen : area
    }

    /// Made smaller until the longer side is `longest`, and never larger.
    static func fitted(_ size: CGSize, longest: CGFloat) -> CGSize {
        let factor = min(1, longest / max(size.width, size.height, 1))
        return CGSize(width: max(1, (size.width * factor).rounded()), height: max(1, (size.height * factor).rounded()))
    }

    /// The screen that has the point, or the nearest one: between screens of different size there are gaps.
    static func screen(at point: CGPoint, of frames: [CGRect]) -> Int? {
        func away(_ frame: CGRect) -> CGFloat {
            hypot(max(frame.minX - point.x, 0, point.x - frame.maxX), max(frame.minY - point.y, 0, point.y - frame.maxY))
        }
        return frames.firstIndex { $0.contains(point) } ?? frames.indices.min { away(frames[$0]) < away(frames[$1]) }
    }

    /// A smooth line through the points: each one bends the way between the middles of its neighbours.
    static func path(through line: [CGPoint]) -> CGPath {
        let path = CGMutablePath()
        guard let first = line.first, let last = line.last else { return path }
        path.move(to: first)
        for (point, next) in zip(line.dropFirst(), line.dropFirst(2)) {
            path.addQuadCurve(to: middle(point, next), control: point)
        }
        path.addLine(to: last)
        return path
    }

    static func middle(_ a: CGPoint, _ b: CGPoint) -> CGPoint {
        CGPoint(x: (a.x + b.x) / 2, y: (a.y + b.y) / 2)
    }
}

/// A window as the window server lists it.
struct SeenWindow {
    let id: CGWindowID
    let pid: pid_t
    let app: String
    let title: String
    let frame: CGRect
    let layer: Int
    let alpha: Double

    /// What is on the screen now, the front one first.
    static func all() -> [SeenWindow] {
        let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]]
        return (list ?? []).compactMap(SeenWindow.init)
    }

    /// Belongs to an app and can be seen. The Dock is at 20, the menu bar at 24, open menus at 101, and what lies higher
    /// covers whole screens without showing anything.
    private var isShown: Bool {
        alpha > 0.05 && ((0..<20).contains(layer) || layer == 101) && !["Dock", "Window Server"].contains(app)
    }

    /// The front window at `point` that belongs to an app: not one of `ownPid`, the Dock, the menu bar or an invisible one.
    static func front(at point: CGPoint, in windows: [SeenWindow], ownPid: pid_t) -> SeenWindow? {
        windows.first { $0.frame.contains(point) && $0.pid != ownPid && $0.isShown }
    }

    /// The window that has most of what is inside `box`. Nil when most of it is the desktop, the Dock or the menu bar.
    static func most(of box: CGRect, in windows: [SeenWindow], ownPid: pid_t) -> SeenWindow? {
        let steps = stride(from: 0.1, through: 0.9, by: 0.2)
        let found = steps.flatMap { x in steps.map { y in
            front(at: CGPoint(x: box.minX + box.width * x, y: box.minY + box.height * y), in: windows, ownPid: ownPid)
        } }
        let counts = Dictionary(grouping: found) { $0?.id }.mapValues(\.count)
        let middle = front(at: DrawGeometry.center(of: box), in: windows, ownPid: ownPid)?.id
        // With as much of two of them, the one in the middle.
        let id = counts.max { ($0.value, $0.key == middle ? 1 : 0) < ($1.value, $1.key == middle ? 1 : 0) }?.key
        return id.flatMap { id in windows.first { $0.id == id } }
    }

    /// What the same app shows on top of the window: sheets, menus, small windows. The one at the back comes first.
    func covers(in windows: [SeenWindow]) -> [SeenWindow] {
        windows.prefix { $0.id != id }.filter { $0.pid == pid && $0.isShown && $0.frame.intersects(frame) }.reversed()
    }
}

extension SeenWindow {
    init?(_ info: [String: Any]) {
        guard let id = info[kCGWindowNumber as String] as? CGWindowID, let pid = info[kCGWindowOwnerPID as String] as? pid_t,
              let bounds = info[kCGWindowBounds as String] as? NSDictionary,
              let frame = CGRect(dictionaryRepresentation: bounds) else { return nil }
        self.init(id: id, pid: pid, app: info[kCGWindowOwnerName as String] as? String ?? "",
                  title: info[kCGWindowName as String] as? String ?? "", frame: frame,
                  layer: info[kCGWindowLayer as String] as? Int ?? 0, alpha: info[kCGWindowAlpha as String] as? Double ?? 1)
    }
}

/// Calls `done` once, with the first answer or with `late` when none came in time.
final class FirstAnswer<Answer> {
    private let lock = NSLock()
    private var done: ((Answer) -> Void)?

    init(within seconds: Double, on queue: DispatchQueue, late: @escaping () -> Answer, done: @escaping (Answer) -> Void) {
        self.done = done
        queue.asyncAfter(deadline: .now() + seconds) { self.give(late) }
    }

    func give(_ answer: () -> Answer) {
        lock.lock()
        let done = self.done
        self.done = nil
        lock.unlock()
        if let done { done(answer()) }
    }
}

/// Pictures of the screen. Nothing here asks for the permission: without it every picture is nil.
enum Capture {
    enum Subject {
        /// With what the same app shows on top of it, but never larger than the window.
        case window(CGWindowID)
        /// Without our own windows.
        case display(CGDirectDisplayID)
    }

    enum Size {
        case pixels
        /// One pixel for each point, and smaller until the longer side is this.
        case points(longest: CGFloat)

        func factor(_ frame: CGRect, scale: CGFloat) -> CGFloat {
            switch self {
            case .pixels: scale
            case .points(let longest): min(1, longest / max(frame.width, frame.height, 1))
            }
        }
    }

    static let noPermission = "NB Code Screen can't see the screen until it is turned on in System Settings, Privacy & Security, Screen Recording"

    static let queue = DispatchQueue(label: "com.norfbay.nbcode.capture", qos: .userInteractive, attributes: .concurrent)

    /// What there is to take a picture of. Asking takes longer than the picture, so drawing asks when it begins.
    static func content(_ done: @escaping (SCShareableContent?) -> Void) {
        guard CGPreflightScreenCaptureAccess() else { return done(nil) }
        SCShareableContent.getExcludingDesktopWindows(false, onScreenWindowsOnly: false) { content, _ in done(content) }
    }

    /// `content` may be old: it is asked for again when something is missing in it. `done` also gets what was used.
    static func image(of subject: Subject, size: Size, content: SCShareableContent?,
                      done: @escaping (CGImage?, SCShareableContent?) -> Void) {
        guard #available(macOS 14.0, *) else { return done(nil, nil) }
        // The system's capture service can hang, and the person or agent must not wait for that.
        let answer = FirstAnswer<(CGImage?, SCShareableContent?)>(within: 3, on: queue, late: { (nil, nil) }) { done($0.0, $0.1) }
        let windows = SeenWindow.all()
        if let content, let shot = Shot(subject, size, content, windows) {
            return shot.take { image in answer.give { (image, content) } }
        }
        self.content { content in
            guard let content, let shot = Shot(subject, size, content, windows, isNew: true) else { return answer.give { (nil, nil) } }
            shot.take { image in answer.give { (image, content) } }
        }
    }

    /// One picture, put together from one or more windows.
    @available(macOS 14.0, *)
    private struct Shot {
        /// The one at the back comes first, and gives the picture its size.
        private var layers: [(filter: SCContentFilter, frame: CGRect)] = []
        private let factor: CGFloat

        /// Nil when `content` doesn't know something that belongs in the picture or has to stay out of it. A new one that
        /// doesn't know it never will: the system keeps some windows to itself.
        init?(_ subject: Subject, _ size: Size, _ content: SCShareableContent, _ windows: [SeenWindow], isNew: Bool = false) {
            switch subject {
            case .window(let id):
                guard let window = content.windows.first(where: { $0.windowID == id }) else { return nil }
                let seen = windows.first { $0.id == id }
                // `content` has the place that the window had when it was asked for.
                layers = [(SCContentFilter(desktopIndependentWindow: window), seen?.frame ?? window.frame)]
                for cover in seen?.covers(in: windows) ?? [] {
                    guard let window = content.windows.first(where: { $0.windowID == cover.id }) else {
                        if isNew { continue }
                        return nil
                    }
                    layers.append((SCContentFilter(desktopIndependentWindow: window), cover.frame))
                }
            case .display(let id):
                guard let display = content.displays.first(where: { $0.displayID == id }) else { return nil }
                // The other process of this app draws on the screen too.
                let own = content.applications.filter {
                    $0.processID == getpid() || $0.bundleIdentifier == Bundle.main.bundleIdentifier
                }
                let name = Bundle.main.object(forInfoDictionaryKey: "CFBundleName") as? String
                let drawing = Set(windows.filter { $0.pid == getpid() || $0.app == name }.map(\.pid))
                guard isNew || drawing.isSubset(of: Set(own.map(\.processID))) else { return nil }
                layers = [(SCContentFilter(display: display, excludingApplications: own, exceptingWindows: []), CGDisplayBounds(id))]
            }
            factor = size.factor(layers[0].frame, scale: CGFloat(layers[0].filter.pointPixelScale))
        }

        /// Nil when one of them could not be taken: half a picture would be taken for the truth.
        func take(_ done: @escaping (CGImage?) -> Void) {
            let all = DispatchGroup()
            let lock = NSLock()
            var images = [CGImage?](repeating: nil, count: layers.count)
            for (index, layer) in layers.enumerated() {
                let config = SCStreamConfiguration()
                config.width = max(1, Int((layer.frame.width * factor).rounded()))
                config.height = max(1, Int((layer.frame.height * factor).rounded()))
                config.showsCursor = false
                config.ignoreShadowsSingleWindow = true
                config.captureResolution = .best
                config.colorSpaceName = CGColorSpace.sRGB
                // With them the system shrinks the window to make room for a sheet or a menu that sticks out, and then
                // no place in the picture is right. `covers` adds them where they are.
                if #available(macOS 14.2, *), layer.filter.style == .window { config.includeChildWindows = false }
                all.enter()
                SCScreenshotManager.captureImage(contentFilter: layer.filter, configuration: config) { image, _ in
                    lock.lock()
                    images[index] = image
                    lock.unlock()
                    all.leave()
                }
            }
            all.notify(queue: queue) {
                let taken = images.compactMap { $0 }
                guard taken.count == layers.count else { return done(nil) }
                done(Capture.joined(zip(taken, layers).map { ($0, $1.frame) }))
            }
        }
    }

    /// The first picture with the others on it, each where its frame is.
    static func joined(_ layers: [(image: CGImage, frame: CGRect)]) -> CGImage? {
        guard let first = layers.first, layers.count > 1 else { return layers.first?.image }
        let size = CGSize(width: first.image.width, height: first.image.height)
        guard let context = CGContext(data: nil, width: first.image.width, height: first.image.height, bitsPerComponent: 8, bytesPerRow: 0,
                                      space: CGColorSpace(name: CGColorSpace.sRGB)!,
                                      bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue)
        else { return nil }
        let across = size.width / first.frame.width, down = size.height / first.frame.height
        for (image, frame) in layers {
            context.draw(image, in: CGRect(x: ((frame.minX - first.frame.minX) * across).rounded(),
                                           y: ((first.frame.maxY - frame.maxY) * down).rounded(),
                                           width: CGFloat(image.width), height: CGFloat(image.height)))
        }
        return context.makeImage()
    }

    /// The way before macOS 14, and the second try when the new one fails. Waits for the program.
    static func imageFromProgram(of frame: CGRect, window: CGWindowID?) -> CGImage? {
        guard CGPreflightScreenCaptureAccess() else { return nil }
        let file = FileManager.default.temporaryDirectory.appendingPathComponent("nb-show-\(UUID().uuidString).png")
        // A picture of the screen must not stay.
        defer { try? FileManager.default.removeItem(at: file) }
        let program = Process()
        program.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
        let what = window.map { ["-l", "\($0)"] }
            ?? ["-R", [frame.minX, frame.minY, frame.width, frame.height].map { "\(Int($0))" }.joined(separator: ",")]
        program.arguments = ["-x", "-o"] + what + [file.path]
        program.standardError = FileHandle.nullDevice
        guard (try? program.run()) != nil else { return nil }
        program.waitUntilExit()
        guard let source = (try? Data(contentsOf: file)).flatMap({ CGImageSourceCreateWithData($0 as CFData, nil) }) else { return nil }
        return CGImageSourceCreateImageAtIndex(source, 0, nil)
    }

    /// On white, because a JPEG has no transparent corners.
    static func resized(_ image: CGImage, _ size: CGSize, over: (CGContext, CGSize) -> Void = { _, _ in }) -> CGImage? {
        guard let context = CGContext(data: nil, width: Int(size.width), height: Int(size.height), bitsPerComponent: 8, bytesPerRow: 0,
                                      space: CGColorSpace(name: CGColorSpace.sRGB)!,
                                      bitmapInfo: CGImageAlphaInfo.noneSkipFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue)
        else { return nil }
        let all = CGRect(origin: .zero, size: size)
        context.setFillColor(.white)
        context.fill(all)
        context.interpolationQuality = .medium
        context.draw(image, in: all)
        over(context, size)
        return context.makeImage()
    }

    static func encoded(_ image: CGImage, as type: UTType, quality: Double = 0.85) -> Data? {
        let data = NSMutableData()
        guard let file = CGImageDestinationCreateWithData(data, type.identifier as CFString, 1, nil) else { return nil }
        CGImageDestinationAddImage(file, image, [kCGImageDestinationLossyCompressionQuality: quality] as CFDictionary)
        return CGImageDestinationFinalize(file) ? data as Data : nil
    }
}

/// The pictures that agents ask for, one after the other.
final class AgentShots {
    private static let quality = 0.72
    /// After a click a page needs a moment. Then the picture has to be the same twice, or this long after it.
    static let settles = (first: 0.3, last: 0.9)

    /// Kept, because asking takes several times as long as the picture.
    private var content: SCShareableContent?
    private let lock = NSLock()
    private var lastInput: Date?

    /// For the first picture, while the agent still reads the list of windows.
    func prepare() {
        guard lock.withLock({ content }) == nil else { return }
        Capture.content { new in self.lock.withLock { self.content = self.content ?? new } }
    }

    func didInput() { lastInput = Date() }

    /// `longest` is the longer side of a JPEG. Without it the file is a PNG with one pixel for each point.
    /// Gives the size of what it shows in points, or nil when the system took no picture.
    func take(to path: String, window: CGWindowID?, longest: CGFloat?) -> CGSize? {
        let subject = window.map(Capture.Subject.window) ?? .display(CGMainDisplayID())
        let size = Capture.Size.points(longest: longest ?? .infinity)
        let picture = Self.settled(since: lastInput) { self.image(of: subject, size) }
        lastInput = nil
        let frame = window.map { id in SeenWindow.all().first { $0.id == id }?.frame } ?? CGDisplayBounds(CGMainDisplayID())
        guard let image = picture ?? Capture.imageFromProgram(of: frame ?? .zero, window: window).flatMap({ image in
            // This one has all pixels of the screen.
            let points = frame?.size ?? CGSize(width: image.width, height: image.height)
            return Capture.resized(image, DrawGeometry.fitted(points, longest: longest ?? .infinity))
        }) else { return nil }
        guard let file = Capture.encoded(image, as: longest == nil ? .png : .jpeg, quality: Self.quality),
              (try? file.write(to: URL(fileURLWithPath: path))) != nil else { return nil }
        return frame?.size ?? CGSize(width: image.width, height: image.height)
    }

    private func image(of subject: Capture.Subject, _ size: Capture.Size) -> CGImage? {
        let ready = DispatchSemaphore(value: 0)
        var picture: CGImage?
        var used: SCShareableContent?
        Capture.image(of: subject, size: size, content: lock.withLock { content }) {
            (picture, used) = ($0, $1)
            ready.signal()
        }
        ready.wait()
        lock.withLock { content = used }
        return picture
    }

    /// Takes pictures until the screen stands still after `input`. Long after it, or without one, the first is right.
    static func settled(since input: Date?, clock: () -> Date = Date.init, wait: (Double) -> Void = Thread.sleep(forTimeInterval:),
                        take: () -> CGImage?) -> CGImage? {
        func passed() -> Double { input.map { clock().timeIntervalSince($0) } ?? .infinity }
        guard (0..<settles.last).contains(passed()) else { return take() }
        var before: CFData?
        while true {
            if passed() < settles.first { wait(settles.first - passed()) }
            guard let image = take() else { return nil }
            let pixels = image.dataProvider?.data
            if passed() >= settles.last || pixels != nil && pixels == before { return image }
            before = pixels
            wait(0.05)
        }
    }
}

/// How the line looks, on the screen and in the picture. The light edge keeps it visible on red and on dark things.
enum Ink {
    static let color = CGColor(srgbRed: 1, green: 0.27, blue: 0.2, alpha: 1)
    static let edge = CGColor(srgbRed: 1, green: 1, blue: 1, alpha: 0.9)
    static let width: CGFloat = 4
    static let edgeWidth: CGFloat = 7
}

extension Mark {
    static let longestSide: CGFloat = 1600
    static let failed = "The picture could not be taken. Draw again."

    /// Takes the picture and looks at what lies under the line, both at once. `done` comes on another thread.
    static func make(line: [CGPoint], target: SeenWindow?, display: (id: CGDirectDisplayID, frame: CGRect),
                     content: SCShareableContent?, done: @escaping (DrawResult) -> Void) {
        let both = DispatchGroup()
        let whole = target?.frame ?? display.frame
        let frame = target?.frame ?? DrawGeometry.part(around: DrawGeometry.box(of: line), of: display.frame)
        var image: CGImage?
        var found = UnderLine()

        both.enter()
        Capture.image(of: target.map { .window($0.id) } ?? .display(display.id), size: .pixels, content: content) { picture, _ in
            Capture.queue.async {
                image = (picture ?? Capture.imageFromProgram(of: whole, window: target?.id)).flatMap {
                    let pixels = CGSize(width: $0.width, height: $0.height)
                    return frame == whole ? $0 : $0.cropping(to: DrawGeometry.crop(frame, of: whole, pixels: pixels))
                }
                both.leave()
            }
        }
        if let target {
            both.enter()
            UnderLine.look(at: DrawGeometry.center(of: DrawGeometry.box(of: line)), pid: target.pid) {
                found = $0
                both.leave()
            }
        }
        both.notify(queue: Capture.queue) {
            let mark = image.flatMap { Mark(image: $0, frame: frame, line: line, target: target, found: found) }
            done(mark.map(DrawResult.mark) ?? .failed(failed))
        }
    }

    /// `image` shows `frame`.
    init?(image: CGImage, frame: CGRect, line: [CGPoint], target: SeenWindow?, found: UnderLine) {
        let pixels = CGSize(width: image.width, height: image.height)
        guard let shown = Capture.resized(image, DrawGeometry.fitted(pixels, longest: Mark.longestSide), over: { context, size in
            Mark.draw(line, of: frame, in: context, size)
        }), let picture = Capture.encoded(shown, as: .jpeg) else { return nil }

        let area = DrawGeometry.detail(of: DrawGeometry.box(of: line), in: frame)
        detail = area.flatMap { image.cropping(to: DrawGeometry.crop($0, of: frame, pixels: pixels)) }
            .flatMap { Capture.resized($0, DrawGeometry.fitted(CGSize(width: $0.width, height: $0.height), longest: Mark.longestSide)) }
            .flatMap { Capture.encoded($0, as: .jpeg) }

        let small = DrawGeometry.fitted(CGSize(width: shown.width, height: shown.height), longest: 144)
        guard let thumbnail = Capture.resized(shown, small) else { return nil }
        self.thumbnail = NSImage(cgImage: thumbnail, size: CGSize(width: small.width / 2, height: small.height / 2))
        self.picture = picture
        app = target?.app ?? "macOS"
        window = target?.title ?? "Part of the screen"
        url = found.url
        thing = found.thing
    }

    private static func draw(_ line: [CGPoint], of frame: CGRect, in context: CGContext, _ size: CGSize) {
        context.translateBy(x: 0, y: size.height)
        context.scaleBy(x: size.width / frame.width, y: -size.height / frame.height)
        context.translateBy(x: -frame.minX, y: -frame.minY)
        context.setLineCap(.round)
        context.setLineJoin(.round)
        // A large window is made small, and the line has to be seen all the same.
        let thicker = max(1, frame.width / size.width)
        for (color, width) in [(Ink.edge, Ink.edgeWidth), (Ink.color, Ink.width)] {
            context.addPath(DrawGeometry.path(through: line))
            context.setStrokeColor(color)
            context.setLineWidth(width * thicker)
            context.strokePath()
        }
    }
}

/// What Accessibility says about the place under a line. Empty when it is off or the app does not answer.
struct UnderLine {
    var thing: String?
    var url: String?

    /// An app that hangs answers late or never, so this ends after 80 ms with what it has by then.
    static func look(at point: CGPoint, pid: pid_t, within seconds: Double = 0.08, done: @escaping (UnderLine) -> Void) {
        guard AXIsProcessTrusted() else { return done(UnderLine()) }
        let search = Search(until: Date(timeIntervalSinceNow: seconds))
        let answer = FirstAnswer(within: seconds, on: Capture.queue, late: { search.found }, done: done)
        Capture.queue.async {
            search.run(at: point, pid: pid)
            answer.give { search.found }
        }
    }

    /// `button "Save"`, `link "Pricing", https://…`
    static func described(role: String, title: String?, address: String?) -> String {
        let name = title.map { $0.split(whereSeparator: \.isWhitespace).joined(separator: " ") } ?? ""
        let short = name.count > 160 ? name.prefix(159) + "…" : name[...]
        return (short.isEmpty ? role : "\(role) \"\(short)\"") + (address.map { ", \($0)" } ?? "")
    }

    /// Only addresses of the web: the path of someone's file is theirs.
    static func webAddress(_ value: Any?) -> String? {
        let text = (value as? URL)?.absoluteString ?? value as? String
        return text.flatMap { $0.hasPrefix("https://") || $0.hasPrefix("http://") ? $0 : nil }
    }

    private final class Search {
        private let end: Date
        private let lock = NSLock()
        private var result = UnderLine()

        init(until end: Date) { self.end = end }

        var found: UnderLine {
            lock.lock()
            defer { lock.unlock() }
            return result
        }

        private func note(_ change: (inout UnderLine) -> Void) {
            lock.lock()
            change(&result)
            lock.unlock()
        }

        private func value(_ element: AXUIElement, _ name: String) -> AnyObject? {
            let left = end.timeIntervalSinceNow
            guard left > 0 else { return nil }
            AXUIElementSetMessagingTimeout(element, Float(left))
            var value: AnyObject?
            return AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success ? value : nil
        }

        private func element(_ of: AXUIElement, _ name: String) -> AXUIElement? {
            value(of, name).flatMap { CFGetTypeID($0) == AXUIElementGetTypeID() ? ($0 as! AXUIElement) : nil }
        }

        func run(at point: CGPoint, pid: pid_t) {
            // Asking the app and not the whole system, which would answer with our own window on top.
            let app = AXUIElementCreateApplication(pid)
            AXUIElementSetMessagingTimeout(app, Float(max(0.001, end.timeIntervalSinceNow)))
            var hit: AXUIElement?
            guard AXUIElementCopyElementAtPosition(app, Float(point.x), Float(point.y), &hit) == .success, let hit else { return }

            describe(hit)
            if let window = element(hit, kAXWindowAttribute), let address = webAddress(value(window, kAXDocumentAttribute)) {
                return note { $0.url = address }
            }
            var next: AXUIElement? = hit
            while let here = next, end.timeIntervalSinceNow > 0 {
                if value(here, kAXRoleAttribute) as? String == "AXWebArea", let address = webAddress(value(here, kAXURLAttribute)) {
                    // The outermost one is the page. Those inside it are frames.
                    note { $0.url = address }
                }
                next = element(here, kAXParentAttribute)
            }
        }

        /// The element, or the link or button that it is the text of.
        private func describe(_ hit: AXUIElement) {
            var best = hit
            var isSecure = false
            var next: AXUIElement? = hit
            for _ in 0..<4 {
                guard let here = next else { break }
                isSecure = value(here, kAXSubroleAttribute) as? String == kAXSecureTextFieldSubrole
                let role = value(here, kAXRoleAttribute) as? String
                if isSecure || role == "AXLink" || role == kAXButtonRole {
                    best = here
                    break
                }
                next = element(here, kAXParentAttribute)
            }
            guard let role = (value(best, kAXRoleDescriptionAttribute) ?? value(best, kAXRoleAttribute)) as? String else { return }
            var text = value(best, kAXTitleAttribute) as? String
            if text?.isEmpty != false { text = value(best, kAXDescriptionAttribute) as? String }
            // The value of a plain text is what it says. The value of a field is what someone typed, and is never read.
            if text?.isEmpty != false, !isSecure, value(hit, kAXRoleAttribute) as? String == kAXStaticTextRole {
                text = value(hit, kAXValueAttribute) as? String
            }
            let address = webAddress(value(best, kAXURLAttribute))
            note { $0.thing = UnderLine.described(role: role, title: text, address: address) }
        }
    }
}
