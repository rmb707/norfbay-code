// Keeps the keys of the sign-ins for NB Code on another computer that has no Secure Enclave (`keeper.rs`). It runs in the
// session of the Mac's owner, because only there can a prompt appear, and listens on a socket only that account can open.
// NB Code comes in over SSH as `nb-keeper relay`, which passes one request and one answer, each a line of JSON.
//
// It believes nothing that it is sent. Both keys and the list of what the owner allowed stay here, and the prompts name what the
// sealed label says. So someone who can only send requests opens what is allowed and nothing else.

import AppKit
import CryptoKit
import LocalAuthentication

let folder = FileManager.default.homeDirectoryForCurrentUser.appending(path: "Library/Application Support/NB Code Sign-ins")
let socketPath = folder.appending(path: "keeper.sock").path

struct Request: Decodable {
    let op: String
    /// `key` is the SHA-256 of the public key that something was sealed for.
    let key, sealed: Data?
    let label, reason: String?
    let hands_free: Bool?
    let items: [Item]?
    let revoked: [Data]?

    /// Seconds after which nobody waits any more. A little longer than the prompts of `fingerprint.rs`.
    var longest: UInt32 {
        switch op {
        case "open", "confirm": 150
        case "grant": 330
        default: 20
        }
    }
}

/// What only this account can read or change: the keys, which mean nothing outside this Secure Enclave, and which sealed secrets
/// open without asking.
struct Kept: Codable {
    var key, handsFreeKey: Data?
    /// The SHA-256 of each.
    var allowed: Set<Data> = []

    static let lock = NSLock()
    static let file = folder.appending(path: "keys.json")

    static func load() throws -> Kept {
        guard FileManager.default.fileExists(atPath: file.path) else { return Kept() }
        return try JSONDecoder().decode(Kept.self, from: Data(contentsOf: file))
    }

    static func change<T>(_ edit: (inout Kept) throws -> T) throws -> T {
        try lock.withLock {
            var kept = try load()
            let result = try edit(&kept)
            try JSONEncoder().encode(kept).write(to: file, options: .atomic)
            return result
        }
    }

    /// The key, which is made when it is first needed.
    static func key(handsFree: Bool) throws -> Data {
        let place = handsFree ? \Kept.handsFreeKey : \Kept.key
        if let known = try lock.withLock({ try load()[keyPath: place] }) { return known }
        return try change { kept in
            if let known = kept[keyPath: place] { return known }
            let made = try newKey(asks: !handsFree).dataRepresentation
            kept[keyPath: place] = made
            return made
        }
    }
}

func digest(_ data: Data) -> Data { Data(SHA256.hash(data: data)) }

func publicKey(_ blob: Data) throws -> Data {
    try SecureEnclave.P256.KeyAgreement.PrivateKey(dataRepresentation: blob).publicKey.x963Representation
}

func address() -> sockaddr_un {
    var address = sockaddr_un()
    address.sun_family = sa_family_t(AF_UNIX)
    withUnsafeMutableBytes(of: &address.sun_path) { place in
        precondition(socketPath.utf8.count < place.count, "the path of the socket is too long")
        place.copyBytes(from: socketPath.utf8)
    }
    return address
}

func with<T>(_ address: sockaddr_un, _ use: (UnsafePointer<sockaddr>, socklen_t) -> T) -> T {
    withUnsafePointer(to: address) { $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { use($0, socklen_t(MemoryLayout<sockaddr_un>.size)) } }
}

/// One line, or nothing when the other side is gone or sends more than any list of passwords needs.
func line(from file: Int32) -> Data? {
    var all = Data(), piece = [UInt8](repeating: 0, count: 65_536)
    while all.count < 32 << 20 {
        let count = read(file, &piece, piece.count)
        guard count > 0 else { return nil }
        all.append(contentsOf: piece[..<count])
        if let end = all.firstIndex(of: 10) { return all[..<end] }
    }
    return nil
}

func send(_ bytes: Data, to file: Int32) {
    var rest = bytes[...]
    while !rest.isEmpty {
        let count = rest.withUnsafeBytes { write(file, $0.baseAddress, $0.count) }
        guard count > 0 else { return }
        rest = rest.dropFirst(count)
    }
}

func isLocked() -> Bool {
    (CGSessionCopyCurrentDictionary() as? [String: Any])?["CGSSessionScreenIsLocked"] as? Bool ?? false
}

/// One at a time, so that nobody can lay a list of theirs over the one that the owner reads.
let turn = DispatchSemaphore(value: 1)

func whileOpen(_ number: UInt64) throws -> LAContext {
    guard let context = prompts.context(number) else { throw LAError(.appCancel) }
    return context
}

/// macOS refuses a prompt behind a locked screen, so it waits for the owner to come.
func prompting<T>(_ number: UInt64, _ use: (LAContext) throws -> T) throws -> T {
    while turn.wait(timeout: .now() + 0.5) == .timedOut { _ = try whileOpen(number) }
    defer { turn.signal() }
    while isLocked() {
        _ = try whileOpen(number)
        Thread.sleep(forTimeInterval: 0.5)
    }
    return try use(whileOpen(number))
}

/// Shows a list that is too long for a prompt. It stays until the prompt after it is answered.
@MainActor final class List: NSObject, NSWindowDelegate {
    private let window: NSWindow
    private var answer: ((Bool) -> Void)?

    init(_ names: [String], _ answer: @escaping (Bool) -> Void) {
        window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 520, height: 460), styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
        self.answer = answer
        super.init()
        window.title = "NB Code"
        window.delegate = self
        window.isReleasedWhenClosed = false
        let title = NSTextField(wrappingLabelWithString: "Let agents sign in without asking at these \(names.count) sites?")
        title.font = .boldSystemFont(ofSize: 15)
        let scroll = NSTextView.scrollableTextView()
        let text = scroll.documentView as! NSTextView
        text.string = names.enumerated().map { "\($0 + 1).  \($1)" }.joined(separator: "\n")
        text.isEditable = false
        text.font = .systemFont(ofSize: 13)
        text.textContainerInset = NSSize(width: 6, height: 8)
        let no = NSButton(title: "Cancel", target: self, action: #selector(cancel))
        no.keyEquivalent = "\u{1b}"
        let yes = NSButton(title: "Allow all \(names.count)…", target: self, action: #selector(allow))
        let buttons = NSStackView(views: [no, yes])
        let all = NSStackView(views: [title, scroll, buttons])
        all.orientation = .vertical
        all.alignment = .leading
        all.spacing = 12
        all.edgeInsets = NSEdgeInsets(top: 16, left: 16, bottom: 16, right: 16)
        buttons.trailingAnchor.constraint(equalTo: all.trailingAnchor, constant: -16).isActive = true
        scroll.widthAnchor.constraint(equalTo: all.widthAnchor, constant: -32).isActive = true
        window.contentView = all
        window.center()
        window.level = .floating
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
    }

    private func say(_ yes: Bool) { answer?(yes); answer = nil }
    @objc private func allow() { say(true) }
    @objc private func cancel() { say(false) }
    func windowWillClose(_: Notification) { say(false) }
    func close() { answer = nil; window.close() }
}

func grant(_ items: [Item], _ number: UInt64) throws -> Data {
    let names = try items.map { try Owner($0.label).name }
    guard !names.isEmpty else { throw Problem("There is nothing to allow") }
    let (key, handsFreeKey) = (try Kept.key(handsFree: false), try Kept.key(handsFree: true))
    let short = "let agents sign in without asking at " + names.joined(separator: ", ")
    let again = try prompting(number) { context in
        try askAbout(names, short, context, number)
        return try regrant(items, from: key, to: handsFreeKey, context)
    }
    try Kept.change { $0.allowed.formUnion(again.map(digest)) }
    return try JSONEncoder().encode(again)
}

func askAbout(_ names: [String], _ short: String, _ context: LAContext, _ number: UInt64) throws {
    var list: List?
    defer { if let list { DispatchQueue.main.sync { list.close() } } }
    // macOS cuts a long text off, and nobody would see what is missing.
    if names.count > 3 || short.unicodeScalars.count > 200 {
        let answered = DispatchSemaphore(value: 0)
        nonisolated(unsafe) var yes = false
        list = DispatchQueue.main.sync { List(names) { yes = $0; answered.signal() } }
        while answered.wait(timeout: .now() + 0.5) == .timedOut {
            _ = try whileOpen(number)
        }
        guard yes else { throw LAError(.userCancel) }
        try ask(context, "let agents sign in without asking at the \(names.count) sites in its list")
    } else {
        try ask(context, short)
    }
}

/// The site and the account come first and from the label. What the server says it is for comes after that.
func purpose(_ owner: Owner, _ said: String) throws -> String {
    let usual = "sign in to \(owner.site)" + (owner.account.isEmpty ? "" : " as \(owner.account)")
    if said == usual { return usual }
    guard said.unicodeScalars.count <= 600, isPlain(said) else { throw Problem("This request can't be shown safely") }
    return "open what is saved for \(owner.name), to \(said)"
}

func answer(_ request: Request, _ number: UInt64) throws -> Data {
    let (sealed, label) = (request.sealed ?? Data(), request.label ?? "")
    func ours(handsFree: Bool) throws -> Data {
        let key = try Kept.key(handsFree: handsFree)
        guard try digest(publicKey(key)) == request.key else { throw Problem("This Mac no longer has the key for it") }
        return key
    }
    switch request.op {
    case "available":
        guard available() else { throw Problem("This Mac can't ask for a fingerprint or a password") }
        return Data()
    case "key":
        let key = try publicKey(Kept.key(handsFree: request.hands_free ?? false))
        return key + digest(key)
    case "open":
        let (key, reason) = (try ours(handsFree: false), try purpose(Owner(label), request.reason ?? ""))
        return try prompting(number) { context in
            try ask(context, reason)
            return try opened(sealed, with: .init(dataRepresentation: key, authenticationContext: context), Data(label.utf8))
        }
    case "open_hands_free":
        let key = try ours(handsFree: true)
        guard try Kept.lock.withLock({ try Kept.load().allowed.contains(digest(sealed)) }) else {
            throw Problem("Its owner did not allow this without asking, or took it back")
        }
        return try opened(sealed, with: .init(dataRepresentation: key), Data(label.utf8))
    case "confirm":
        let reason = request.reason ?? ""
        guard reason.unicodeScalars.count <= 600, isPlain(reason) else { throw Problem("This request can't be shown safely") }
        try prompting(number) { try ask($0, reason) }
        return Data()
    case "grant": return try grant(request.items ?? [], number)
    case "revoke":
        try Kept.change { $0.allowed.subtract((request.revoked ?? []).map(digest)) }
        return Data()
    default: throw Problem("This Mac runs an older version of the part that keeps sign-ins. Set it up again")
    }
}

func serve(_ client: Int32, _ number: UInt64) {
    struct Answer: Encodable { let status: Int32, data: Data }
    guard let asked = line(from: client), let request = try? JSONDecoder().decode(Request.self, from: asked) else { close(client); return }
    // When NB Code no longer waits, the prompt goes too, also one that has not opened yet.
    _ = prompts.start(number)
    defer { prompts.end(number) }
    let left = DispatchSource.makeReadSource(fileDescriptor: client, queue: .global())
    let isQuiet = DispatchSemaphore(value: 0)
    left.setEventHandler { cancel(number); left.cancel() }
    left.setCancelHandler { isQuiet.signal() }
    left.resume()
    defer { close(client) }
    let (status, data): (Int32, Data)
    do { (status, data) = (0, try answer(request, number)) } catch {
        let (ended, why) = outcome(error)
        (status, data) = (ended, Data(why.utf8))
    }
    left.cancel()
    isQuiet.wait()
    if var reply = try? JSONEncoder().encode(Answer(status: status, data: data)) {
        reply.append(10)
        send(reply, to: client)
    }
}

func listen() -> Never {
    worksWhileLocked = true
    try! FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
    try! FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: folder.path)
    unlink(socketPath)
    let server = socket(AF_UNIX, SOCK_STREAM, 0)
    umask(0o077)
    guard with(address(), { bind(server, $0, $1) }) == 0, Darwin.listen(server, 16) == 0 else { fatalError("could not listen: \(errno)") }
    Thread.detachNewThread {
        var number: UInt64 = 0
        while true {
            let client = accept(server, nil, nil)
            guard client >= 0 else { continue }
            var user = uid_t(), group = gid_t()
            guard getpeereid(client, &user, &group) == 0, user == getuid() else { close(client); continue }
            number += 1
            let mine = number
            Thread.detachNewThread { serve(client, mine) }
        }
    }
    // Windows and the prompts of macOS need a main loop.
    MainActor.assumeIsolated {
        NSApplication.shared.setActivationPolicy(.accessory)
        NSApplication.shared.run()
    }
    exit(0)
}

func relay() -> Never {
    alarm(20)
    let server = socket(AF_UNIX, SOCK_STREAM, 0)
    guard with(address(), { connect(server, $0, $1) }) == 0 else {
        FileHandle.standardError.write(Data("nb-keeper is not running in the Mac's login session\n".utf8))
        exit(3)
    }
    guard let asked = line(from: 0), let request = try? JSONDecoder().decode(Request.self, from: asked) else { exit(4) }
    alarm(request.longest)
    send(asked + [10], to: server)
    // Once whoever asked is gone, this ends, and with it the prompt.
    Thread.detachNewThread {
        var byte: UInt8 = 0
        while read(0, &byte, 1) > 0 {}
        exit(5)
    }
    guard let reply = line(from: server) else { exit(6) }
    send(reply + [10], to: 1)
    exit(0)
}

signal(SIGPIPE, SIG_IGN)
switch CommandLine.arguments.dropFirst().first {
case "listen": listen()
case "relay": relay()
default:
    print("nb-keeper listen | relay")
    exit(64)
}
