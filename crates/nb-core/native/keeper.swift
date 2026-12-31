// Keeps the keys of the sign-ins for NB Code on another computer that has no Secure Enclave (`keeper.rs`). It runs in the
// session of the Mac's owner, because only there can a prompt appear, and listens on a socket only that account can open.
// NB Code comes in over SSH as `nb-keeper relay`, which passes one request and one answer, each a line of JSON.

import Foundation

let folder = FileManager.default.homeDirectoryForCurrentUser.appending(path: "Library/Application Support/NB Code Sign-ins")
let socketPath = folder.appending(path: "keeper.sock").path
/// Longer than a prompt stays.
let longest = 150

struct Request: Decodable {
    let op: String
    let key, sealed, request: Data?
    let label, reason: String?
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

func answer(_ request: Request, _ prompt: UInt64) -> (Int32, Data) {
    var bytes: Bytes?, size = 0
    func raw(_ data: Data?, _ use: (UnsafePointer<UInt8>, Int) -> Int32) -> Int32 {
        let data = data ?? Data()
        return (data.isEmpty ? Data([0]) : data).withUnsafeBytes { use($0.bindMemory(to: UInt8.self).baseAddress!, data.count) }
    }
    let label = Data((request.label ?? "").utf8), reason = Data((request.reason ?? "").utf8)
    let status: Int32
    switch request.op {
    case "available": status = available() ? 0 : 2
    case "make_key": status = makeKey(&bytes, &size)
    case "make_hands_free_key": status = makeHandsFreeKey(&bytes, &size)
    case "open":
        status = raw(request.key) { k, ks in raw(request.sealed) { s, ss in raw(label) { l, ls in raw(reason) { r, rs in
            open(prompt, k, ks, s, ss, l, ls, r, rs, &bytes, &size)
        } } } }
    case "open_hands_free":
        status = raw(request.key) { k, ks in raw(request.sealed) { s, ss in raw(label) { l, ls in
            openHandsFree(k, ks, s, ss, l, ls, &bytes, &size)
        } } }
    case "confirm": status = raw(reason) { confirm(prompt, $0, $1, &bytes, &size) }
    case "grant": status = raw(request.request) { grant(prompt, $0, $1, &bytes, &size) }
    default: return (2, Data("This Mac runs an older version of the part that keeps sign-ins. Set it up again".utf8))
    }
    guard let bytes else { return (status, Data()) }
    defer { NBKeeper.free(bytes, size) }
    return (status, Data(bytes: bytes, count: size))
}

func serve(_ client: Int32, _ number: UInt64) {
    defer { close(client) }
    struct Answer: Encodable { let status: Int32, data: Data }
    guard let asked = line(from: client) else { return }
    guard let request = try? JSONDecoder().decode(Request.self, from: asked) else { return }
    // When NB Code no longer waits, the prompt goes too.
    let left = DispatchSource.makeReadSource(fileDescriptor: client, queue: .global())
    left.setEventHandler { cancel(number); left.cancel() }
    left.resume()
    let (status, data) = answer(request, number)
    left.cancel()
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
    // The prompts of macOS need a main loop.
    dispatchMain()
}

func relay() -> Never {
    alarm(UInt32(longest))
    let server = socket(AF_UNIX, SOCK_STREAM, 0)
    guard with(address(), { connect(server, $0, $1) }) == 0 else {
        FileHandle.standardError.write(Data("nb-keeper is not running in the Mac's login session\n".utf8))
        exit(3)
    }
    guard let asked = line(from: 0) else { exit(4) }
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
