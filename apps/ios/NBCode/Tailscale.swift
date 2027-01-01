import Foundation

enum Tailscale {
    /// Whether this device is in a tailnet now.
    static var isConnected: Bool { tunnel != nil }

    /// The way into the tailnet: the tunnel that has an address from Tailscale's range.
    private static var tunnel: String? {
        var first: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&first) == 0 else { return nil }
        defer { freeifaddrs(first) }
        return sequence(first: first, next: { $0?.pointee.ifa_next }).lazy.compactMap { entry -> String? in
            guard let entry = entry?.pointee, let address = entry.ifa_addr, address.pointee.sa_family == UInt8(AF_INET),
                  entry.ifa_flags & UInt32(IFF_UP) != 0, String(cString: entry.ifa_name).hasPrefix("utun")
            else { return nil }
            var text = [CChar](repeating: 0, count: Int(NI_MAXHOST))
            getnameinfo(address, socklen_t(address.pointee.sa_len), &text, socklen_t(text.count), nil, 0, NI_NUMERICHOST)
            let number = String(decoding: text.prefix { $0 != 0 }.map(UInt8.init(bitPattern:)), as: UTF8.self)
            return isOwnAddress(number) ? String(cString: entry.ifa_name) : nil
        }.first
    }

    /// Whether an address is one of the tailnet this device is in.
    ///
    /// Who runs a network can answer a name with any number, and differently the next time. So Tailscale itself is asked,
    /// through its tunnel, whose number that is. It answers from its own list of this tailnet's computers.
    static func leads(to address: HostAddress) async -> Bool {
        guard let tunnel, let name = address.open.host(percentEncoded: false)?.lowercased() else { return false }
        return await withCheckedContinuation { done in
            questions.addOperation {
                let all = numbers(of: name)
                done.resume(returning: !all.isEmpty && all.allSatisfy { isOwnAddress($0) && owner(of: $0, through: tunnel) == name })
            }
        }
    }

    /// They wait for their answers, and nothing else of the app may wait with them.
    private static let questions: OperationQueue = {
        let queue = OperationQueue()
        queue.maxConcurrentOperationCount = 4
        return queue
    }()

    /// The name that Tailscale has for a number. Its resolver is at the same address in every tailnet.
    private static func owner(of number: String, through tunnel: String) -> String? {
        let connection = socket(AF_INET, SOCK_DGRAM, 0)
        guard connection >= 0 else { return nil }
        defer { close(connection) }
        // Never through the Wi-Fi, where anybody could answer.
        var way = if_nametoindex(tunnel)
        var patience = timeval(tv_sec: 1, tv_usec: 0)
        var resolver = sockaddr_in()
        resolver.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        resolver.sin_family = sa_family_t(AF_INET)
        resolver.sin_port = in_port_t(53).bigEndian
        inet_pton(AF_INET, "100.100.100.100", &resolver.sin_addr)
        guard way != 0, setsockopt(connection, IPPROTO_IP, IP_BOUND_IF, &way, socklen_t(MemoryLayout.size(ofValue: way))) == 0,
              setsockopt(connection, SOL_SOCKET, SO_RCVTIMEO, &patience, socklen_t(MemoryLayout.size(ofValue: patience))) == 0,
              withUnsafePointer(to: &resolver, { pointer in
                  pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(connection, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) }
              }) == 0
        else { return nil }
        let id = UInt16.random(in: .min ... .max)
        let question = OwnerQuestion(id: id, number: number)
        // The first one can get lost while the tunnel wakes up.
        for _ in 0..<3 {
            guard send(connection, question.bytes, question.bytes.count, 0) == question.bytes.count else { return nil }
            var answer = [UInt8](repeating: 0, count: 1500)
            let length = recv(connection, &answer, answer.count, 0)
            if length > 0 { return question.name(in: Array(answer.prefix(length))) }
        }
        return nil
    }

    private static func numbers(of name: String) -> [String] {
        var wanted = addrinfo()
        wanted.ai_family = AF_INET
        wanted.ai_socktype = SOCK_STREAM
        var first: UnsafeMutablePointer<addrinfo>?
        guard getaddrinfo(name, nil, &wanted, &first) == 0 else { return [] }
        defer { freeaddrinfo(first) }
        return sequence(first: first, next: { $0?.pointee.ai_next }).compactMap { entry in
            guard let entry = entry?.pointee else { return nil }
            var text = [CChar](repeating: 0, count: Int(NI_MAXHOST))
            getnameinfo(entry.ai_addr, entry.ai_addrlen, &text, socklen_t(text.count), nil, 0, NI_NUMERICHOST)
            return String(decoding: text.prefix { $0 != 0 }.map(UInt8.init(bitPattern:)), as: UTF8.self)
        }
    }

    /// 100.64.0.0/10
    static func isOwnAddress(_ text: String) -> Bool {
        let parts = text.split(separator: ".").compactMap { UInt8($0) }
        return parts.count == 4 && parts[0] == 100 && (64...127).contains(parts[1])
    }
}

/// Asks a name server whose a number is (a PTR question), and reads what it says.
struct OwnerQuestion {
    let bytes: [UInt8]

    init(id: UInt16, number: String) {
        var bytes: [UInt8] = [UInt8(id >> 8), UInt8(id & 255), 1, 0, 0, 1, 0, 0, 0, 0, 0, 0]
        for label in number.split(separator: ".").reversed().map(String.init) + ["in-addr", "arpa"] {
            bytes.append(UInt8(label.utf8.count))
            bytes += label.utf8
        }
        self.bytes = bytes + [0, 0, 12, 0, 1]
    }

    /// The name in the answer to this question, in small letters and without the dot at its end.
    func name(in answer: [UInt8]) -> String? {
        // The same id and question, an answer without an error, and exactly one name.
        guard answer.count > bytes.count + 12, answer[0...1] == bytes[0...1], answer[2] & 0x80 != 0, answer[3] & 15 == 0,
              answer[4...7] == [0, 1, 0, 1], answer[12..<bytes.count] == bytes[12...] else { return nil }
        guard let (_, after) = Self.read(answer, at: bytes.count), after + 10 <= answer.count,
              answer[after..<after + 4] == [0, 12, 0, 1], let (name, _) = Self.read(answer, at: after + 10) else { return nil }
        return name.isEmpty ? nil : name.lowercased()
    }

    /// A name and where it ends. Parts that came before are only pointed to.
    private static func read(_ all: [UInt8], at start: Int) -> (String, Int)? {
        var labels: [String] = []
        var at = start
        var end: Int?
        for _ in 0..<128 {
            guard at < all.count else { return nil }
            let length = Int(all[at])
            if length == 0 { return (labels.joined(separator: "."), end ?? at + 1) }
            if length >= 192 {
                guard at + 1 < all.count else { return nil }
                end = end ?? at + 2
                at = (length & 63) << 8 | Int(all[at + 1])
                continue
            }
            guard length < 64, at + length < all.count else { return nil }
            labels.append(String(decoding: all[at + 1...at + length], as: UTF8.self))
            at += length + 1
        }
        return nil
    }
}
