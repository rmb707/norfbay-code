import Foundation

/// A single HTTPS origin, never a sign-in URL or a local daemon address.
struct Server {
    let url: URL
    let host: String
    let port: Int

    init?(_ raw: String) {
        guard !raw.contains("\\"), !raw.contains("%"),
              let parts = URLComponents(string: raw),
              parts.scheme?.lowercased() == "https",
              parts.user == nil, parts.password == nil,
              parts.query == nil, parts.fragment == nil,
              ["", "/"].contains(parts.path),
              let host = parts.host?.lowercased(), host.contains("."),
              !host.hasSuffix(".localhost"), host.utf8.count <= 253,
              host.split(separator: ".", omittingEmptySubsequences: false).allSatisfy({
                  (1...63).contains($0.count) && $0.first != "-" && $0.last != "-" &&
                  $0.allSatisfy { $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "-") }
              }),
              host.split(separator: ".").last?.first?.isLetter == true,
              (1...65535).contains(parts.port ?? 443),
              let url = parts.url else { return nil }
        self.url = url
        self.host = host
        port = parts.port ?? 443
    }

    var name: String { String(host.prefix { $0 != "." }).uppercased() }
    var offline: String { "\(name) doesn't answer" }

    /// A one-time link is for this origin only. It is never a saved address.
    func pairingLink(_ input: String) -> URL? {
        guard let link = URL(string: input.trimmingCharacters(in: .whitespacesAndNewlines)),
              allows(link), ["", "/"].contains(link.path), link.query == nil,
              let fragment = link.fragment, fragment.hasPrefix("allow="),
              fragment.count == 38, fragment.dropFirst(6).allSatisfy({ "0123456789abcdef".contains($0) })
        else { return nil }
        return link
    }

    func allows(_ target: URL) -> Bool {
        target.scheme?.lowercased() == "https" && target.host?.lowercased() == host &&
        (target.port ?? 443) == port && target.user == nil && target.password == nil
    }
}

/// Accept only an origin or NB Code's own one-time link. Nothing from a
/// fragment is part of the saved address.
struct Destination {
    let server: Server
    let once: URL?

    init?(_ input: String) {
        let value = input.trimmingCharacters(in: .whitespacesAndNewlines)
        let base = String(value.prefix { $0 != "#" })
        guard let origin = Server(base) else { return nil }
        if base == value { once = nil }
        else {
            guard let link = origin.pairingLink(value) else { return nil }
            once = link
        }
        server = origin
    }
}
