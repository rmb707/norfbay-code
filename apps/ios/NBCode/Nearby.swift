import Foundation
import Network

/// Computers of this home that say where their NB Code is (`crates/nb-daemon/src/nearby.rs`).
///
/// Anybody in the network can say something there. So only an address counts that Tailscale confirms for the tailnet this
/// device is in, over https, and where NB Code answers. The name is that of the address and not what was said.
@MainActor
final class Nearby: ObservableObject {
    struct Computer: Identifiable, Equatable {
        let name: String
        let address: HostAddress
        var id: String { address.origin }
    }

    @Published private(set) var computers: [Computer] = []
    private var browser: NWBrowser?
    private var checking: Task<Void, Never>?
    private var heard: [HostAddress] = []

    func look() {
        guard browser == nil else { return }
        #if DEBUG
        // For the test on a simulator, which is in no tailnet: `name=address`, with commas between them.
        if let given = UserDefaults.standard.string(forKey: "nearby") {
            computers = given.split(separator: ",").compactMap { one in
                let parts = one.split(separator: "=").map(String.init)
                return parts.count == 2 ? HostAddress(parts[1]).map { Computer(name: parts[0], address: $0) } : nil
            }
            return
        }
        #endif
        let browser = NWBrowser(for: .bonjourWithTXTRecord(type: "_nbcode._tcp", domain: nil), using: .tcp)
        browser.browseResultsChangedHandler = { [weak self] results, _ in
            let said = results.compactMap(Self.said)
            Task { @MainActor in
                self?.heard = said
                self?.check()
            }
        }
        browser.stateUpdateHandler = { [weak self, weak browser] state in
            guard case .failed = state else { return }
            Task { @MainActor in
                guard let self, let browser, self.browser === browser else { return }
                browser.cancel()
                self.browser = nil
            }
        }
        browser.start(queue: .main)
        self.browser = browser
    }

    /// The person comes back, maybe from turning Tailscale on or allowing the app to look.
    func again() {
        if browser == nil { look() } else { check() }
    }

    func stop() {
        browser?.cancel()
        browser = nil
        checking?.cancel()
    }

    private nonisolated static func said(_ result: NWBrowser.Result) -> HostAddress? {
        guard case .bonjour(let record) = result.metadata else { return nil }
        return record["url"].flatMap(HostAddress.init(announced:))
    }

    private func check() {
        checking?.cancel()
        let said = Dictionary(heard.map { ($0.origin, $0) }, uniquingKeysWith: { first, _ in first }).values.prefix(8)
        checking = Task {
            var good: [Computer] = []
            await withTaskGroup(of: Computer?.self) { group in
                for one in said {
                    group.addTask {
                        guard await Tailscale.leads(to: one), await Health.check(one.origin).isGood else { return nil }
                        return await Computer(name: HostStore.name(for: one.origin), address: one)
                    }
                }
                for await one in group { if let one { good.append(one) } }
            }
            guard !Task.isCancelled else { return }
            computers = good.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
        }
    }
}
