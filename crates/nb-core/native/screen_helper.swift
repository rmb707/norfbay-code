// NB Code Screen: self-contained macOS screen & accessibility helper.
// Runs inside `NB Code Screen.app` (`LSBackgroundOnly = true`, bundle ID `com.norfbay.nbcode.screen`)
// launched via LaunchServices so macOS TCC attributes Screen Recording and Accessibility to a single
// stable, signed app bundle rather than `nbd` (which restarts on every update).
//
// Modes:
//   nb-screen --serve <unix-socket-path> --token-file <0600-token-path>
//   nb-screen <check|request|windows|activate|shot|click|move|drag|type|key|scroll|ax|press|setvalue|wait> ...

import AppKit
import ApplicationServices
import CoreGraphics
import Darwin
import Foundation
import Security

private struct CommandResult {
    let exitCode: Int32
    let stdout: String
    let stderr: String
}

private let eventSource = CGEventSource(stateID: .hidSystemState)
private let idleTimeoutSecs: TimeInterval = 600

private func pauseMs(_ ms: Int) {
    usleep(useconds_t(max(0, ms) * 1000))
}

private func postMouse(_ type: CGEventType, _ point: CGPoint, _ button: CGMouseButton = .left, clicks: Int = 1) {
    guard let event = CGEvent(mouseEventSource: eventSource, mouseType: type, mouseCursorPosition: point, mouseButton: button) else { return }
    event.setIntegerValueField(.mouseEventClickState, value: Int64(clicks))
    event.post(tap: .cghidEventTap)
}

private func doClick(_ point: CGPoint, right: Bool = false, count: Int = 1) {
    let (down, up, btn): (CGEventType, CGEventType, CGMouseButton) =
        right ? (.rightMouseDown, .rightMouseUp, .right) : (.leftMouseDown, .leftMouseUp, .left)
    postMouse(.mouseMoved, point)
    pauseMs(60)
    for i in 1...max(1, count) {
        postMouse(down, point, btn, clicks: i)
        pauseMs(30)
        postMouse(up, point, btn, clicks: i)
        pauseMs(60)
    }
}

private let keyCodes: [String: CGKeyCode] = [
    "return": 36, "enter": 76, "tab": 48, "space": 49, "delete": 51, "backspace": 51, "esc": 53, "escape": 53,
    "left": 123, "right": 124, "down": 125, "up": 126, "home": 115, "end": 119, "pageup": 116, "pagedown": 121,
    "fwddelete": 117, "f1": 122, "f2": 120, "f3": 99, "f4": 118, "f5": 96, "f6": 97, "f7": 98, "f8": 100,
    "f9": 101, "f10": 109, "f11": 103, "f12": 111,
    "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9, "b": 11, "q": 12, "w": 13,
    "e": 14, "r": 15, "y": 16, "t": 17, "1": 18, "2": 19, "3": 20, "4": 21, "6": 22, "5": 23, "=": 24, "9": 25,
    "7": 26, "-": 27, "8": 28, "0": 29, "]": 30, "o": 31, "u": 32, "[": 33, "i": 34, "p": 35, "l": 37, "j": 38,
    "'": 39, "k": 40, ";": 41, "\\": 42, ",": 43, "/": 44, "n": 45, "m": 46, ".": 47, "`": 50,
]

private func sendKey(_ combo: String) -> String? {
    var flags: CGEventFlags = []
    var name = ""
    for part in combo.lowercased().split(separator: "+").map(String.init) {
        switch part {
        case "cmd", "command", "meta", "super": flags.insert(.maskCommand)
        case "shift": flags.insert(.maskShift)
        case "alt", "opt", "option": flags.insert(.maskAlternate)
        case "ctrl", "control": flags.insert(.maskControl)
        case "fn": flags.insert(.maskSecondaryFn)
        default: name = part
        }
    }
    guard let code = keyCodes[name] else { return "unknown key: \(name)" }
    guard let down = CGEvent(keyboardEventSource: eventSource, virtualKey: code, keyDown: true),
          let up = CGEvent(keyboardEventSource: eventSource, virtualKey: code, keyDown: false) else {
        return "failed creating keyboard event"
    }
    down.flags = flags
    up.flags = flags
    down.post(tap: .cghidEventTap)
    pauseMs(20)
    up.post(tap: .cghidEventTap)
    pauseMs(40)
    return nil
}

private func typeText(_ text: String) {
    for ch in text {
        if ch == "\n" {
            _ = sendKey("return")
            continue
        }
        let units = Array(String(ch).utf16)
        guard let down = CGEvent(keyboardEventSource: eventSource, virtualKey: 0, keyDown: true),
              let up = CGEvent(keyboardEventSource: eventSource, virtualKey: 0, keyDown: false) else { continue }
        down.keyboardSetUnicodeString(stringLength: units.count, unicodeString: units)
        up.keyboardSetUnicodeString(stringLength: units.count, unicodeString: units)
        down.post(tap: .cghidEventTap)
        pauseMs(8)
        up.post(tap: .cghidEventTap)
        pauseMs(12)
    }
}

private func scrollWheel(_ dy: Int32, _ dx: Int32 = 0) {
    CGEvent(scrollWheelEvent2Source: eventSource, units: .pixel, wheelCount: 2, wheel1: dy, wheel2: dx, wheel3: 0)?
        .post(tap: .cghidEventTap)
}

private func listWindows(all: Bool) -> [[String: Any]] {
    let opt: CGWindowListOption = all ? [.optionAll] : [.optionOnScreenOnly, .excludeDesktopElements]
    return (CGWindowListCopyWindowInfo(opt, kCGNullWindowID) as? [[String: Any]] ?? []).filter {
        ($0[kCGWindowLayer as String] as? Int ?? 1) == 0
    }
}

private func pidOf(_ app: String) -> pid_t? {
    let needle = app.lowercased()
    let match = NSWorkspace.shared.runningApplications.first {
        ($0.localizedName ?? "").lowercased() == needle || ($0.bundleIdentifier ?? "").lowercased() == needle
    }
    return match?.processIdentifier
}

private func axAttr(_ el: AXUIElement, _ name: String) -> AnyObject? {
    var value: AnyObject?
    return AXUIElementCopyAttributeValue(el, name as CFString, &value) == .success ? value : nil
}

private func axFrame(_ el: AXUIElement) -> CGRect? {
    guard let pos = axAttr(el, kAXPositionAttribute), let size = axAttr(el, kAXSizeAttribute) else { return nil }
    var pt = CGPoint.zero
    var sz = CGSize.zero
    AXValueGetValue(pos as! AXValue, .cgPoint, &pt)
    AXValueGetValue(size as! AXValue, .cgSize, &sz)
    return CGRect(origin: pt, size: sz)
}

private func axLabel(_ el: AXUIElement) -> String {
    for attr in [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute, "AXPlaceholderValue"] {
        if let s = axAttr(el, attr) as? String, !s.isEmpty {
            return s.replacingOccurrences(of: "\n", with: " ")
        }
    }
    return ""
}

private func axWalk(_ el: AXUIElement, depth: Int, maxDepth: Int, filter: String?, hits: inout [(AXUIElement, String)]) {
    if depth > maxDepth || hits.count >= 400 { return }
    let role = axAttr(el, kAXRoleAttribute) as? String ?? "?"
    let text = axLabel(el)
    let interactive = ["AXButton", "AXTextField", "AXTextArea", "AXCheckBox", "AXRadioButton", "AXLink", "AXPopUpButton", "AXComboBox", "AXMenuItem"]
    if let f = axFrame(el), !text.isEmpty || interactive.contains(role) {
        let line = "\(role) \"\(text.prefix(80))\" @\(Int(f.midX)),\(Int(f.midY)) \(Int(f.width))x\(Int(f.height))"
        if filter == nil || line.lowercased().contains(filter!.lowercased()) {
            hits.append((el, line))
        }
    }
    for child in (axAttr(el, kAXChildrenAttribute) as? [AXUIElement] ?? []) {
        axWalk(child, depth: depth + 1, maxDepth: maxDepth, filter: filter, hits: &hits)
    }
}

private struct ScreenError: Error {
    let message: String
}

private func axRoot(_ app: String, windowFilter: String?) -> Result<AXUIElement, ScreenError> {
    guard let pid = pidOf(app) else { return .failure(ScreenError(message: "app not running: \(app)")) }
    let root = AXUIElementCreateApplication(pid)
    AXUIElementSetAttributeValue(root, "AXEnhancedUserInterface" as CFString, kCFBooleanTrue)
    AXUIElementSetAttributeValue(root, "AXManualAccessibility" as CFString, kCFBooleanTrue)
    if let want = windowFilter?.trimmingCharacters(in: .whitespacesAndNewlines), !want.isEmpty {
        for win in (axAttr(root, kAXWindowsAttribute) as? [AXUIElement] ?? []) {
            if let title = axAttr(win, kAXTitleAttribute) as? String, title.lowercased().contains(want.lowercased()) {
                return .success(win)
            }
        }
        return .failure(ScreenError(message: "no \(app) window titled like \"\(want)\""))
    }
    if let focused = axAttr(root, kAXFocusedWindowAttribute) {
        return .success(focused as! AXUIElement)
    }
    return .success(root)
}

private func runCommand(_ rawArgs: [String], windowFilter: String?) -> CommandResult {
    guard let cmd = rawArgs.first else {
        return CommandResult(exitCode: 1, stdout: "", stderr: "missing command")
    }
    var args = Array(rawArgs.dropFirst())
    let needAX = { () -> CommandResult? in
        AXIsProcessTrusted()
            ? nil
            : CommandResult(exitCode: 1, stdout: "", stderr: "NB Code Screen can't click, type or read apps until it is turned on in System Settings, Privacy & Security, Accessibility (macOS 27 calls it System & App Protection Override)")
    }
    let num = { (idx: Int) -> Double? in idx < args.count ? Double(args[idx]) : nil }

    switch cmd {
    case "ping":
        return CommandResult(exitCode: 0, stdout: "pong \(getpid())\n", stderr: "")

    case "check":
        let out = "accessibility: \(AXIsProcessTrusted()) postEvent: \(CGPreflightPostEventAccess()) screenRecording: \(CGPreflightScreenCaptureAccess())\n"
        return CommandResult(exitCode: 0, stdout: out, stderr: "")

    // Only when the person asks to turn it on: macOS then lists this app in System Settings and shows its question.
    case "request":
        if args.first == "screen_recording" {
            _ = CGRequestScreenCaptureAccess()
        } else {
            _ = AXIsProcessTrustedWithOptions([kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true] as CFDictionary)
        }
        return CommandResult(exitCode: 0, stdout: "", stderr: "")

    case "windows":
        var lines: [String] = []
        for w in listWindows(all: args.contains("--all")) {
            let b = w[kCGWindowBounds as String] as? [String: Any] ?? [:]
            lines.append("\(w[kCGWindowNumber as String] ?? 0)\t\(w[kCGWindowOwnerName as String] ?? "")\t\(w[kCGWindowName as String] ?? "")\t\(b["X"] ?? 0),\(b["Y"] ?? 0) \(b["Width"] ?? 0)x\(b["Height"] ?? 0)")
        }
        return CommandResult(exitCode: 0, stdout: lines.joined(separator: "\n") + (lines.isEmpty ? "" : "\n"), stderr: "")

    case "activate":
        guard let name = args.first else { return CommandResult(exitCode: 1, stdout: "", stderr: "activate requires <app>") }
        guard let pid = pidOf(name) else { return CommandResult(exitCode: 1, stdout: "", stderr: "app not running: \(name)") }
        NSRunningApplication(processIdentifier: pid)?.activate(options: [.activateAllWindows])
        pauseMs(250)
        return CommandResult(exitCode: 0, stdout: "", stderr: "")

    case "shot":
        guard let out = args.first else { return CommandResult(exitCode: 1, stdout: "", stderr: "shot requires <out.png>") }
        // Without it the picture shows an empty desktop, which an agent would take for the truth.
        guard CGPreflightScreenCaptureAccess() else {
            return CommandResult(exitCode: 1, stdout: "", stderr: "NB Code Screen can't see the screen until it is turned on in System Settings, Privacy & Security, Screen Recording")
        }
        var sc = ["-x", "-o"]
        if let i = args.firstIndex(of: "--window"), i + 1 < args.count {
            sc += ["-l", args[i + 1]]
        }
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
        proc.arguments = sc + [out]
        let errPipe = Pipe()
        proc.standardError = errPipe
        do {
            try proc.run()
            proc.waitUntilExit()
        } catch {
            return CommandResult(exitCode: 1, stdout: "", stderr: "screencapture failed: \(error)")
        }
        if proc.terminationStatus != 0 {
            let errText = String(data: errPipe.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
            return CommandResult(exitCode: proc.terminationStatus, stdout: "", stderr: errText)
        }
        let scale = NSScreen.main?.backingScaleFactor ?? 2
        if scale > 1, let img = NSImage(contentsOfFile: out), let rep = img.representations.first {
            let maxDim = max(Int(Double(rep.pixelsWide) / scale), Int(Double(rep.pixelsHigh) / scale))
            let sips = Process()
            sips.executableURL = URL(fileURLWithPath: "/usr/bin/sips")
            sips.arguments = ["-Z", "\(maxDim)", out]
            sips.standardOutput = FileHandle.nullDevice
            sips.standardError = FileHandle.nullDevice
            try? sips.run()
            sips.waitUntilExit()
        }
        return CommandResult(exitCode: 0, stdout: out + "\n", stderr: "")

    case "click":
        if let err = needAX() { return err }
        guard let x = num(0), let y = num(1) else { return CommandResult(exitCode: 1, stdout: "", stderr: "click requires <x> <y>") }
        doClick(CGPoint(x: x, y: y), right: args.contains("--right"), count: args.contains("--double") ? 2 : 1)
        return CommandResult(exitCode: 0, stdout: "", stderr: "")

    case "move":
        if let err = needAX() { return err }
        guard let x = num(0), let y = num(1) else { return CommandResult(exitCode: 1, stdout: "", stderr: "move requires <x> <y>") }
        postMouse(.mouseMoved, CGPoint(x: x, y: y))
        return CommandResult(exitCode: 0, stdout: "", stderr: "")

    case "drag":
        if let err = needAX() { return err }
        guard let x1 = num(0), let y1 = num(1), let x2 = num(2), let y2 = num(3) else {
            return CommandResult(exitCode: 1, stdout: "", stderr: "drag requires <x1> <y1> <x2> <y2>")
        }
        let a = CGPoint(x: x1, y: y1)
        let b = CGPoint(x: x2, y: y2)
        postMouse(.mouseMoved, a); pauseMs(50)
        postMouse(.leftMouseDown, a); pauseMs(80)
        for i in 1...12 {
            let t = Double(i) / 12.0
            postMouse(.leftMouseDragged, CGPoint(x: a.x + (b.x - a.x) * t, y: a.y + (b.y - a.y) * t))
            pauseMs(15)
        }
        postMouse(.leftMouseUp, b)
        return CommandResult(exitCode: 0, stdout: "", stderr: "")

    case "type":
        if let err = needAX() { return err }
        typeText(args.joined(separator: " "))
        return CommandResult(exitCode: 0, stdout: "", stderr: "")

    case "key":
        if let err = needAX() { return err }
        for k in args {
            if let err = sendKey(k) { return CommandResult(exitCode: 1, stdout: "", stderr: err) }
        }
        return CommandResult(exitCode: 0, stdout: "", stderr: "")

    case "scroll":
        if let err = needAX() { return err }
        guard let dy = num(0) else { return CommandResult(exitCode: 1, stdout: "", stderr: "scroll requires <dy> [dx]") }
        scrollWheel(Int32(dy), Int32(num(1) ?? 0))
        return CommandResult(exitCode: 0, stdout: "", stderr: "")

    case "ax", "press":
        if let err = needAX() { return err }
        guard args.count >= (cmd == "press" ? 2 : 1) else { return CommandResult(exitCode: 1, stdout: "", stderr: "\(cmd) missing arguments") }
        var depth = 40
        if let i = args.firstIndex(of: "--depth"), i + 1 < args.count {
            depth = Int(args[i + 1]) ?? 40
            args.removeSubrange(i...(i + 1))
        }
        let root: AXUIElement
        switch axRoot(args[0], windowFilter: windowFilter) {
        case .success(let r): root = r
        case .failure(let err): return CommandResult(exitCode: 1, stdout: "", stderr: err.message)
        }
        var hits: [(AXUIElement, String)] = []
        axWalk(root, depth: 0, maxDepth: depth, filter: args.count > 1 ? args[1...].joined(separator: " ") : nil, hits: &hits)
        if cmd == "ax" {
            let out = hits.map { $0.1 }.joined(separator: "\n") + (hits.isEmpty ? "" : "\n")
            return CommandResult(exitCode: 0, stdout: out, stderr: "")
        }
        guard let hit = hits.first else {
            return CommandResult(exitCode: 1, stdout: "", stderr: "no element matching \"\(args[1...].joined(separator: " "))\"")
        }
        let res = AXUIElementPerformAction(hit.0, kAXPressAction as CFString)
        if res != .success, let f = axFrame(hit.0) {
            doClick(CGPoint(x: f.midX, y: f.midY))
        }
        return CommandResult(exitCode: 0, stdout: "pressed: \(hit.1)\n", stderr: "")

    case "setvalue":
        if let err = needAX() { return err }
        guard args.count >= 3 else { return CommandResult(exitCode: 1, stdout: "", stderr: "setvalue requires <app> <label> <value>") }
        let root: AXUIElement
        switch axRoot(args[0], windowFilter: windowFilter) {
        case .success(let r): root = r
        case .failure(let err): return CommandResult(exitCode: 1, stdout: "", stderr: err.message)
        }
        var hits: [(AXUIElement, String)] = []
        axWalk(root, depth: 0, maxDepth: 60, filter: args[1], hits: &hits)
        guard let hit = hits.first(where: { $0.1.hasPrefix("AXTextField") || $0.1.hasPrefix("AXTextArea") || $0.1.hasPrefix("AXComboBox") }) ?? hits.first else {
            return CommandResult(exitCode: 1, stdout: "", stderr: "no field matching \"\(args[1])\"")
        }
        AXUIElementSetAttributeValue(hit.0, kAXFocusedAttribute as CFString, kCFBooleanTrue)
        let res = AXUIElementSetAttributeValue(hit.0, kAXValueAttribute as CFString, args[2] as CFString)
        return CommandResult(exitCode: res == .success ? 0 : 1, stdout: "setvalue \(res == .success ? "ok" : "failed(\(res.rawValue))"): \(hit.1)\n", stderr: "")

    case "wait":
        pauseMs(Int(num(0) ?? 0))
        return CommandResult(exitCode: 0, stdout: "", stderr: "")

    default:
        return CommandResult(exitCode: 1, stdout: "", stderr: "unknown command: \(cmd)")
    }
}

private func constantTimeEquals(_ a: String, _ b: String) -> Bool {
    let ab = Array(a.utf8)
    let bb = Array(b.utf8)
    guard ab.count == bb.count, !ab.isEmpty else { return false }
    var diff: UInt8 = 0
    for i in 0..<ab.count { diff |= ab[i] ^ bb[i] }
    return diff == 0
}

private struct SocketRequest: Decodable {
    let token: String
    let args: [String]
    let window: String?
}

private struct SocketResponse: Encodable {
    let ok: Bool
    let exit: Int32
    let stdout: String
    let stderr: String
}

private func readLine(fd: Int32, maxBytes: Int = 262_144) -> Data? {
    var buffer = Data()
    var chunk = [UInt8](repeating: 0, count: 4096)
    while buffer.count < maxBytes {
        let n = Darwin.read(fd, &chunk, chunk.count)
        if n <= 0 { break }
        buffer.append(contentsOf: chunk[0..<n])
        if let nl = buffer.firstIndex(of: 0x0A) {
            return buffer.subdata(in: 0..<nl)
        }
    }
    return buffer.isEmpty ? nil : buffer
}

private func writeAll(fd: Int32, data: Data) {
    data.withUnsafeBytes { raw in
        guard let base = raw.baseAddress else { return }
        var sent = 0
        while sent < data.count {
            let n = Darwin.write(fd, base.advanced(by: sent), data.count - sent)
            if n <= 0 { break }
            sent += n
        }
    }
}

/// Who signed this program. An unsigned build has nobody.
private func ownTeam() -> String? {
    var me: SecCode?
    var still: SecStaticCode?
    var info: CFDictionary?
    guard SecCodeCopySelf([], &me) == errSecSuccess, let me,
          SecCodeCopyStaticCode(me, [], &still) == errSecSuccess, let still,
          SecCodeCopySigningInformation(still, SecCSFlags(rawValue: kSecCSSigningInformation), &info) == errSecSuccess else { return nil }
    return (info as? [String: Any])?[kSecCodeInfoTeamIdentifier as String] as? String
}

/// Whether the program at the other end is signed by `team`. Otherwise any program of this user that reads the token
/// could see the screen and type with the permission the person gave to NB Code alone.
private func isSigned(by team: String, _ client: Int32) -> Bool {
    var token = audit_token_t()
    var size = socklen_t(MemoryLayout<audit_token_t>.size)
    guard getsockopt(client, SOL_LOCAL, LOCAL_PEERTOKEN, &token, &size) == 0 else { return false }
    let who = [kSecGuestAttributeAudit as String: withUnsafeBytes(of: token) { Data($0) }] as CFDictionary
    var code: SecCode?
    var rule: SecRequirement?
    let text = "anchor apple generic and certificate leaf[subject.OU] = \"\(team)\"" as CFString
    return SecCodeCopyGuestWithAttributes(nil, who, [], &code) == errSecSuccess
        && SecRequirementCreateWithString(text, [], &rule) == errSecSuccess
        && code.map { SecCodeCheckValidity($0, [], rule) == errSecSuccess } == true
}

private func inode(_ path: String) -> ino_t? {
    var info = stat()
    return lstat(path, &info) == 0 ? info.st_ino : nil
}

private func serve(socketPath: String, tokenFile: String) -> Never {
    signal(SIGPIPE, SIG_IGN)
    guard let token = try? String(contentsOfFile: tokenFile, encoding: .utf8).trimmingCharacters(in: .whitespacesAndNewlines),
          !token.isEmpty else {
        fputs("nb-screen: missing or empty token file\n", stderr)
        exit(1)
    }

    unlink(socketPath)
    let fd = socket(AF_UNIX, SOCK_STREAM, 0)
    guard fd >= 0 else {
        perror("socket")
        exit(1)
    }

    var addr = sockaddr_un()
    addr.sun_family = sa_family_t(AF_UNIX)
    let maxLen = MemoryLayout.size(ofValue: addr.sun_path)
    let pathBytes = Array(socketPath.utf8)
    guard pathBytes.count < maxLen else {
        fputs("nb-screen: socket path too long\n", stderr)
        exit(1)
    }
    withUnsafeMutablePointer(to: &addr.sun_path) { ptr in
        ptr.withMemoryRebound(to: UInt8.self, capacity: maxLen) { dst in
            for (i, b) in pathBytes.enumerated() { dst[i] = b }
            dst[pathBytes.count] = 0
        }
    }

    let bindRes = withUnsafePointer(to: &addr) { ptr in
        ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sa in
            bind(fd, sa, socklen_t(MemoryLayout<sockaddr_un>.size))
        }
    }
    guard bindRes == 0 else {
        perror("bind")
        exit(1)
    }
    chmod(socketPath, 0o600)
    guard listen(fd, 16) == 0 else {
        perror("listen")
        exit(1)
    }

    let myUid = getuid()
    let team = ownTeam()
    // A newer helper can have taken the path over, and its socket has to stay.
    let ownSocket = inode(socketPath)
    var lastActivity = Date()

    while true {
        var pfd = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
        let ready = Darwin.poll(&pfd, 1, 5000)
        if ready == 0 {
            if Date().timeIntervalSince(lastActivity) > idleTimeoutSecs {
                break
            }
            if inode(socketPath) != ownSocket {
                break
            }
            continue
        }
        if ready < 0 {
            if errno == EINTR { continue }
            break
        }
        let client = accept(fd, nil, nil)
        if client < 0 { continue }
        lastActivity = Date()

        // One that connects and says nothing must not hold up the others.
        var patience = timeval(tv_sec: 5, tv_usec: 0)
        setsockopt(client, SOL_SOCKET, SO_RCVTIMEO, &patience, socklen_t(MemoryLayout<timeval>.size))

        // Kernel-enforced same-user peer check + owner-only bearer token check.
        var euid: uid_t = 0
        var egid: gid_t = 0
        let sameUser = getpeereid(client, &euid, &egid) == 0 && euid == myUid && (team.map { isSigned(by: $0, client) } ?? true)
        var isStale = false

        let response: SocketResponse
        if !sameUser {
            response = SocketResponse(ok: false, exit: 1, stdout: "", stderr: "unauthorized peer")
        } else if let line = readLine(fd: client),
                  let req = try? JSONDecoder().decode(SocketRequest.self, from: line) {
            if !constantTimeEquals(req.token, token) {
                response = SocketResponse(ok: false, exit: 1, stdout: "", stderr: "unauthorized")
            } else {
                let res = runCommand(req.args, windowFilter: req.window)
                // macOS tells a running program about Screen Recording only once, so the next try needs a new one.
                isStale = ["check", "shot"].contains(req.args.first) && !CGPreflightScreenCaptureAccess()
                response = SocketResponse(ok: res.exitCode == 0, exit: res.exitCode, stdout: res.stdout, stderr: res.stderr)
            }
        } else {
            response = SocketResponse(ok: false, exit: 1, stdout: "", stderr: "invalid request")
        }

        if var encoded = try? JSONEncoder().encode(response) {
            encoded.append(0x0A)
            writeAll(fd: client, data: encoded)
        }
        close(client)
        if isStale { break }
    }

    if inode(socketPath) == ownSocket { unlink(socketPath) }
    close(fd)
    exit(0)
}

let cliArgs = Array(CommandLine.arguments.dropFirst())
if let serveIdx = cliArgs.firstIndex(of: "--serve"), serveIdx + 1 < cliArgs.count,
   let tokIdx = cliArgs.firstIndex(of: "--token-file"), tokIdx + 1 < cliArgs.count {
    serve(socketPath: cliArgs[serveIdx + 1], tokenFile: cliArgs[tokIdx + 1])
} else {
    let res = runCommand(cliArgs, windowFilter: ProcessInfo.processInfo.environment["MACUSE_WINDOW"])
    if !res.stdout.isEmpty { FileHandle.standardOutput.write(Data(res.stdout.utf8)) }
    if !res.stderr.isEmpty { FileHandle.standardError.write(Data(res.stderr.utf8)) }
    exit(res.exitCode)
}
