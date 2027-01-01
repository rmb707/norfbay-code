import Foundation

struct Host: Codable, Identifiable, Equatable {
    var origin: String
    var name: String
    var usedAt: Date

    var id: String { origin }
    var url: URL { URL(string: origin)! }
    /// The address without what is the same for all.
    var shortAddress: String { origin.replacingOccurrences(of: "https://", with: "") }
}

/// The computers this device knows, the one used last first.
@MainActor
final class HostStore: ObservableObject {
    static let shared = HostStore()
    private static let key = "hosts"
    private static let hadKey = "hadComputer"

    @Published private(set) var hosts: [Host]
    private let defaults: UserDefaults

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        let kept = defaults.data(forKey: Self.key).flatMap { try? JSONDecoder().decode([Host].self, from: $0) } ?? []
        hosts = kept.filter { HostAddress($0.origin) != nil }
    }

    /// Whether this device never had a computer. Somebody who removed theirs is not connected to it again without asking.
    var isNew: Bool { hosts.isEmpty && !defaults.bool(forKey: Self.hadKey) }

    /// The person doesn't want the one that was found.
    func decline() { defaults.set(true, forKey: Self.hadKey) }

    func host(_ origin: String) -> Host? { hosts.first { $0.origin == origin } }

    /// Adds a computer, or brings the one that is there to the top.
    @discardableResult
    func use(_ origin: String, at now: Date = .now) -> Host {
        var host = host(origin) ?? Host(origin: origin, name: Self.name(for: origin), usedAt: now)
        host.usedAt = now
        defaults.set(true, forKey: Self.hadKey)
        hosts = [host] + hosts.filter { $0.origin != origin }
        save()
        return host
    }

    func change(_ host: Host, name: String, address: HostAddress) {
        guard let at = hosts.firstIndex(where: { $0.origin == host.origin }) else { return }
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        hosts[at] = Host(origin: address.origin, name: name.isEmpty ? Self.name(for: address.origin) : name, usedAt: host.usedAt)
        // It may be the address of one that is there already.
        hosts = hosts.enumerated().filter { $0.offset == at || $0.element.origin != address.origin }.map(\.element)
        save()
    }

    func remove(_ host: Host) {
        hosts.removeAll { $0.origin == host.origin }
        defaults.set(true, forKey: Self.hadKey)
        save()
    }

    /// `studio-mac.tail1234.ts.net` becomes `Studio Mac`. An address in numbers stays as it is.
    static func name(for origin: String) -> String {
        guard let host = URL(string: origin)?.host(percentEncoded: false) else { return origin }
        if host.contains(":") || host.allSatisfy({ $0.isNumber || $0 == "." }) { return host }
        let words = host.prefix { $0 != "." }.split(separator: "-")
        return words.map { $0.prefix(1).uppercased() + $0.dropFirst() }.joined(separator: " ")
    }

    private func save() {
        defaults.set(try? JSONEncoder().encode(hosts), forKey: Self.key)
    }
}

extension HostAddress {
    /// The address without what is the same for all.
    var short: String { origin.replacingOccurrences(of: "https://", with: "") }
}
