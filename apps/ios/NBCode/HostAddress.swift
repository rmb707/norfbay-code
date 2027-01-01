import Foundation

/// An address of NB Code, from a code, a link or what somebody typed.
struct HostAddress: Equatable {
    /// `https://mac.tail1234.ts.net:7337`, without anything after it. A computer is known by this.
    let origin: String
    /// What to open the first time. The code from the computer has a key for one use after the `#`.
    let open: URL

    static let port = 7337

    init?(_ text: String) {
        var text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if text.lowercased().hasPrefix("nbcode:") {
            guard let inner = Self.inLink(text) else { return nil }
            text = inner
        }
        guard !text.isEmpty, !text.contains(where: \.isWhitespace) else { return nil }
        let hasScheme = text.contains("://")
        guard var parts = URLComponents(string: hasScheme ? text : "http://\(text)"),
              let scheme = parts.scheme?.lowercased(), ["http", "https"].contains(scheme),
              let host = parts.host?.lowercased(), !host.isEmpty,
              parts.user == nil, parts.password == nil
        else { return nil }
        parts.scheme = scheme
        parts.host = host
        if hasScheme, scheme == "http", !Self.isOnOwnNetwork(host) { return nil }
        if !hasScheme {
            let isOwnNetwork = Self.isOnOwnNetwork(host)
            parts.scheme = host.hasSuffix(".ts.net") || !isOwnNetwork ? "https" : "http"
            if parts.port == nil, isOwnNetwork { parts.port = Self.port }
        }
        if parts.path.isEmpty { parts.path = "/" }
        guard let open = parts.url, let origin = Self.origin(of: open) else { return nil }
        self.origin = origin
        self.open = open
    }

    /// One that a computer tells the network. It can only be one of a tailnet, and nothing but the address is taken from it.
    init?(announced text: String) {
        guard text.hasPrefix("https://"), let whole = HostAddress(text), let host = whole.open.host(percentEncoded: false), host.hasSuffix(".ts.net"),
              let bare = HostAddress(whole.origin) else { return nil }
        self = bare
    }

    /// The same text for the same server, however it was written.
    static func origin(of url: URL) -> String? {
        guard let scheme = url.scheme?.lowercased(), let host = url.host(percentEncoded: false)?.lowercased(), !host.isEmpty else { return nil }
        return origin(scheme: scheme, host: host, port: url.port ?? 0)
    }

    static func origin(scheme: String, host: String, port: Int) -> String {
        let isStandard = port == 0 || (scheme == "https" && port == 443) || (scheme == "http" && port == 80)
        let bare = host.trimmingCharacters(in: CharacterSet(charactersIn: "[]"))
        return "\(scheme)://\(bare.contains(":") ? "[\(bare)]" : bare)\(isStandard ? "" : ":\(port)")"
    }

    /// The first address among what the app was started with.
    static func inArguments(_ arguments: [String]) -> HostAddress? {
        arguments.lazy
            .filter { $0.range(of: "^(https?|nbcode)://", options: [.regularExpression, .caseInsensitive]) != nil }
            .compactMap { HostAddress($0) }
            .first
    }

    /// `nbcode://connect?url=…`
    private static func inLink(_ text: String) -> String? {
        guard let link = URLComponents(string: text), link.host?.lowercased() == "connect",
              let url = link.queryItems?.first(where: { $0.name == "url" })?.value,
              !url.lowercased().hasPrefix("nbcode:")
        else { return nil }
        // Somebody who didn't escape the inner address left its last part on the outer one.
        guard !url.contains("#"), let rest = link.percentEncodedFragment else { return url }
        return "\(url)#\(rest)"
    }

    /// Names and addresses that only mean something in a home, an office or a tailnet. Plain http goes nowhere else: on the
    /// way there it could be read and changed. iOS's own rules let it go to any address that is a number.
    private static func isOnOwnNetwork(_ host: String) -> Bool {
        let bare = host.trimmingCharacters(in: CharacterSet(charactersIn: "[]"))
        if bare.contains(":") {
            return bare == "::1" || bare.range(of: "^(f[cd][0-9a-f]{2}|fe[89ab][0-9a-f]):", options: .regularExpression) != nil
        }
        if [".ts.net", ".local", ".lan", ".home.arpa", ".internal"].contains(where: bare.hasSuffix) { return true }
        // A name without a dot is one of this network, unless it is a number written another way.
        if !bare.contains(".") { return bare.contains(where: \.isLetter) && !bare.hasPrefix("0x") }
        // To a web view a number that begins with 0 is in base eight, so only the plain way of writing counts.
        let parts = bare.split(separator: ".", omittingEmptySubsequences: false)
        let numbers = parts.compactMap { part in UInt8(part).flatMap { String($0) == part ? $0 : nil } }
        guard parts.count == 4, numbers.count == 4 else { return false }
        return switch (numbers[0], numbers[1]) {
        case (10, _), (127, _), (192, 168), (172, 16...31), (169, 254), (100, 64...127): true
        default: false
        }
    }
}
