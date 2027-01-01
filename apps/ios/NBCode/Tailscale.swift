import Foundation

enum Tailscale {
    /// Whether this device is in a tailnet now: one of its tunnels has an address from Tailscale's range.
    static var isConnected: Bool {
        var first: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&first) == 0 else { return false }
        defer { freeifaddrs(first) }
        return sequence(first: first, next: { $0?.pointee.ifa_next }).contains { entry in
            guard let entry = entry?.pointee, let address = entry.ifa_addr, address.pointee.sa_family == UInt8(AF_INET),
                  entry.ifa_flags & UInt32(IFF_UP) != 0, String(cString: entry.ifa_name).hasPrefix("utun")
            else { return false }
            var text = [CChar](repeating: 0, count: Int(NI_MAXHOST))
            getnameinfo(address, socklen_t(address.pointee.sa_len), &text, socklen_t(text.count), nil, 0, NI_NUMERICHOST)
            return isOwnAddress(String(decoding: text.prefix { $0 != 0 }.map(UInt8.init(bitPattern:)), as: UTF8.self))
        }
    }

    /// Whether an address is one of the tailnet this device is in. Tailscale says the numbers of its computers only to them.
    static func leads(to address: HostAddress) async -> Bool {
        guard isConnected, let name = address.open.host(percentEncoded: false) else { return false }
        return await Task.detached { let all = numbers(of: name); return !all.isEmpty && all.allSatisfy(isOwnAddress) }.value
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
