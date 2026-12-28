// Measures what show and tell costs on this Mac. scripts/show-bench.sh builds and runs it.
// Every overlay is up for less than a second at a time, almost invisible, and lets clicks through.

import AppKit
import Darwin
@preconcurrency import ScreenCaptureKit

@MainActor enum ShowBench {
    private static let parts: [(name: String, run: () async -> Void)] = [
        ("capture", capture), ("mark", mark), ("draw", draw), ("cursor", cursor), ("idle", idle), ("shot", shot),
    ]
    private static let unmeasured = "not measured: no Screen Recording permission"

    /// `what` is one part or `all`.
    static func run(_ what: String) -> Never {
        let wanted = parts.filter { what == "all" || $0.name == what }
        guard !wanted.isEmpty else {
            fputs("Usage: --show-bench <all|\(parts.map(\.name).joined(separator: "|"))>\n", stderr)
            exit(1)
        }
        NSApplication.shared.setActivationPolicy(.accessory)
        Task { @MainActor in
            for part in wanted { await part.run() }
            exit(0)
        }
        NSApplication.shared.run()
        exit(0)
    }

    private static func row(_ what: String, _ value: String, _ limit: String = "") {
        print("| \(what) | \(value) | \(limit) |")
        fflush(stdout)
    }

    private static func ms(_ values: [Double]) -> String {
        guard !values.isEmpty else { return "failed" }
        let sorted = values.sorted()
        return String(format: "%.0f ms (median of %d, %.0f to %.0f)", median(values), sorted.count, sorted[0], sorted[sorted.count - 1])
    }

    private static func median(_ values: [Double]) -> Double {
        let sorted = values.sorted()
        return sorted.isEmpty ? .nan : (sorted[(sorted.count - 1) / 2] + sorted[sorted.count / 2]) / 2
    }

    private static func pause(_ seconds: Double) async {
        try? await Task.sleep(nanoseconds: UInt64(seconds * 1e9))
    }

    private static func now() -> Double { CACurrentMediaTime() * 1000 }

    /// Milliseconds on a processor, of this process or of the programs that it started and that have ended.
    private static func processorTime(_ who: Int32 = RUSAGE_SELF) -> Double {
        var used = rusage()
        getrusage(who, &used)
        return Double(used.ru_utime.tv_sec + used.ru_stime.tv_sec) * 1000 + Double(used.ru_utime.tv_usec + used.ru_stime.tv_usec) / 1000
    }

    private static func ownContent() async -> SCShareableContent? {
        guard #available(macOS 14.4, *) else { return nil }
        return try? await SCShareableContent.currentProcess
    }

    /// A window of our own, which macOS lets a program picture without the permission. Its content is text and color,
    /// because an empty one would be too easy to compress.
    private static func exampleWindow() -> (panel: ClearPanel, seen: SeenWindow)? {
        guard let screen = NSScreen.screens.first else { return nil }
        let frame = CGRect(origin: screen.area.origin, size: CGSize(width: 1280, height: 800))
        let panel = ClearPanel(over: frame, level: .normal)
        let text = NSTextField(wrappingLabelWithString: String(repeating: "The quick brown fox jumps over the lazy dog. ", count: 250))
        text.drawsBackground = true
        text.backgroundColor = .systemTeal
        panel.contentView = text
        panel.ignoresMouseEvents = true
        panel.alphaValue = 0.02
        panel.orderFrontRegardless()
        return (panel, SeenWindow(id: CGWindowID(panel.windowNumber), pid: getpid(), app: "Bench", title: "Bench", frame: frame, layer: 0, alpha: 1))
    }

    private static func image(of subject: Capture.Subject, _ size: Capture.Size, _ content: SCShareableContent?) async -> CGImage? {
        await withCheckedContinuation { back in
            Capture.image(of: subject, size: size, content: content) { image, _ in back.resume(returning: image) }
        }
    }

    private static func content() async -> SCShareableContent? {
        await withCheckedContinuation { back in Capture.content { back.resume(returning: $0) } }
    }

    private static func circle(_ center: CGPoint, _ radius: CGFloat, points: Int) -> [CGPoint] {
        (0...points).map {
            let turn = Double($0) / Double(points) * 2 * .pi
            return CGPoint(x: center.x + radius * cos(turn), y: center.y + radius * 0.6 * sin(turn))
        }
    }

    /// Runs `body` with our own window on the screen, for less than a second each time.
    private static func withExample(times: Int, _ body: (SeenWindow, SCShareableContent) async -> Double?) async -> [Double] {
        var values: [Double] = []
        for _ in 0..<times {
            guard let example = exampleWindow() else { return [] }
            await pause(0.15)
            if let own = await ownContent(), let value = await body(example.seen, own) { values.append(value) }
            example.panel.close()
            await pause(0.05)
        }
        return values
    }

    private static func capture() async {
        let own = await withExample(times: 20) { seen, content in
            let start = now()
            return await image(of: .window(seen.id), .pixels, content) == nil ? nil : now() - start
        }
        row("Capture, a window of our own, 1280x800 points", ms(own))
        guard CGPreflightScreenCaptureAccess(), let front = SeenWindow.all().first(where: { $0.layer == 0 }) else {
            return row("Capture, the front window of another app", unmeasured)
        }
        var asked: [Double] = [], taken: [Double] = []
        for _ in 0..<20 {
            let start = now()
            let content = await content()
            asked.append(now() - start)
            let begin = now()
            if await image(of: .window(front.id), .pixels, content) != nil { taken.append(now() - begin) }
        }
        row("Asking what there is, when drawing begins", ms(asked))
        row("Capture, the front window of another app, \(Int(front.frame.width))x\(Int(front.frame.height)) points", ms(taken))
    }

    private static func mark() async {
        let own = await withExample(times: 20) { seen, content in
            let line = circle(DrawGeometry.center(of: seen.frame), 200, points: 200)
            return await time { done in
                Capture.queue.async {
                    // The same work as at the end of a line, but for the choice of the window, which skips our own.
                    _ = SeenWindow.most(of: DrawGeometry.box(of: line), in: SeenWindow.all(), ownPid: getpid())
                    Mark.make(line: line, target: seen, display: (CGMainDisplayID(), seen.frame), content: content, done: done)
                }
            }
        }
        row("End of the line to Mark, a window of our own", ms(own), "150 ms")
        guard CGPreflightScreenCaptureAccess() else { return row("End of the line to Mark, another app", unmeasured, "150 ms") }
        var values: [Double] = []
        for _ in 0..<20 {
            let session = open()
            await pause(0.4)
            let line = circle(DrawGeometry.center(of: CGDisplayBounds(CGMainDisplayID())), 200, points: 40)
            session.start(at: line[0])
            line.dropFirst().forEach(session.extend)
            if let value = await time({ done in
                session.ended = done
                session.finish()
            }) { values.append(value) }
            await pause(0.3)
        }
        row("End of the line to Mark, another app", ms(values), "150 ms")
    }

    /// Nil when there was no mark.
    private static func time(_ work: (@escaping (DrawResult) -> Void) -> Void) async -> Double? {
        let start = now()
        return await withCheckedContinuation { back in
            work { result in
                if case .mark = result { back.resume(returning: now() - start) } else { back.resume(returning: nil) }
            }
        }
    }

    private static func open() -> DrawSession {
        let session = DrawSession(except: [])
        session.open()
        for panel in session.panels {
            panel.ignoresMouseEvents = true
            panel.alphaValue = 0.02
        }
        return session
    }

    /// 5 seconds of line, 120 points a second, in 7 pieces.
    private static func draw() async {
        var shares: [Double] = []
        for _ in 0..<7 {
            let session = open()
            let line = circle(DrawGeometry.center(of: CGDisplayBounds(CGMainDisplayID())), 400, points: 85)
            await pause(0.05)
            session.start(at: line[0])
            let begin = now(), used = processorTime()
            for (index, point) in line.dropFirst().enumerated() {
                await pause(max(0, (begin + Double(index + 1) * 1000 / 120 - now()) / 1000))
                session.extend(to: point)
            }
            shares.append((processorTime() - used) / (now() - begin) * 100)
            session.cancel()
            await pause(0.5)
        }
        row("Drawing, 5 s of line at 120 points a second", percent(shares), "15 % of one core")
    }

    private static func percent(_ values: [Double]) -> String {
        String(format: "%.2f %% of one core (median of %d, up to %.2f)", median(values), values.count, values.max() ?? 0)
    }

    private static func cursor() async {
        var moving: [Double] = [], resting: [Double] = []
        for turn in 0..<8 {
            let cursors = CursorLayer()
            let center = DrawGeometry.center(of: CGDisplayBounds(CGMainDisplayID()))
            func move(_ x: Double) { cursors.show(CursorMove(thread_id: "bench", name: "Bench", x: x, y: center.y, does: "move")) }
            move(center.x)
            NSApp.windows.forEach { $0.alphaValue = 0.02 }
            await pause(0.05)
            var used = processorTime()
            move(center.x + 300 + Double(turn))
            await pause(0.45)
            moving.append(processorTime() - used)
            used = processorTime()
            let begin = now()
            await pause(0.4)
            resting.append((processorTime() - used) / (now() - begin) * 100)
            cursors.remove(thread: "bench")
            await pause(0.4)
        }
        row("Agent's cursor, one move", String(format: "%.1f ms of processor time (median of %d)", median(moving), moving.count))
        row("Agent's cursor at rest", percent(resting), "0")
    }

    /// Both parts exist, and nobody uses them.
    private static func idle() async {
        let kept: (DrawOverlay, CursorLayer) = (DrawOverlay(), CursorLayer())
        await pause(1)
        let used = processorTime(), begin = now()
        await pause(10)
        let share = (processorTime() - used) / (now() - begin) * 100
        var info = task_vm_info_data_t()
        var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<natural_t>.size)
        let asked = withUnsafeMutablePointer(to: &info) {
            $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) { task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count) }
        }
        withExtendedLifetime(kept) {}
        row("Processor time idle, 10 s", String(format: "%.3f %% of one core", share), "0.1 %")
        row("Memory idle", asked == KERN_SUCCESS ? String(format: "%.0f MB", Double(info.phys_footprint) / 1_048_576) : "failed", "40 MB")
    }

    /// The JPEG for agents: before with screencapture and sips, which the daemon still does for macuse, now in this process.
    private static func shot() async {
        guard CGPreflightScreenCaptureAccess() else {
            row("Shot for agents, before", unmeasured)
            return row("Shot for agents, now", unmeasured)
        }
        let file = FileManager.default.temporaryDirectory.appendingPathComponent("nb-show-bench-\(getpid()).png").path
        let small = file + ".jpg"
        defer { [file, small].forEach { try? FileManager.default.removeItem(atPath: $0) } }
        let shots = AgentShots()
        var first = now()
        _ = shots.take(to: small, window: nil, longest: 1280)
        first = now() - first
        let points = Int(max(CGDisplayBounds(CGMainDisplayID()).width, CGDisplayBounds(CGMainDisplayID()).height))
        var before: (time: [Double], used: [Double]) = ([], []), after: (time: [Double], used: [Double]) = ([], [])
        // In turns, so that both meet the same load.
        for _ in 0..<20 {
            var start = now(), used = processorTime(RUSAGE_CHILDREN)
            if run("/usr/sbin/screencapture", "-x", "-o", file), run("/usr/bin/sips", "-Z", "\(points)", file),
               run("/usr/bin/sips", "-Z", "1280", "-s", "format", "jpeg", "-s", "formatOptions", "72", file, "--out", small) {
                before.time.append(now() - start)
                before.used.append(processorTime(RUSAGE_CHILDREN) - used)
            }
            start = now()
            used = processorTime()
            if shots.take(to: small, window: nil, longest: 1280) != nil {
                after.time.append(now() - start)
                after.used.append(processorTime() - used)
            }
        }
        row("Shot for agents, before", ms(before.time) + String(format: ", %.0f ms of processor time", median(before.used)))
        row("Shot for agents, the first one of the helper", ms([first]))
        row("Shot for agents, now", ms(after.time) + String(format: ", %.0f ms of processor time", median(after.used)))
    }

    private static func run(_ program: String, _ arguments: String...) -> Bool {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: program)
        process.arguments = arguments
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        guard (try? process.run()) != nil else { return false }
        process.waitUntilExit()
        return process.terminationStatus == 0
    }
}
