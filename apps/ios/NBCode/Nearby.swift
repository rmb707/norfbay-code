import Foundation
import Network

/// Computers of this home that say where their NB Code is (`crates/nb-daemon/src/nearby.rs`).
///
/// Anybody in the network can say something there. So only an address counts that leads into the tailnet this device is in,
/// over https, and where NB Code answers.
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
            Task { @MainActor in self?.check(said) }
        }
        browser.start(queue: .main)
        self.browser = browser
    }

    func stop() {
        browser?.cancel()
        browser = nil
        checking?.cancel()
    }

    private nonisolated static func said(_ result: NWBrowser.Result) -> Computer? {
        guard case .service(let name, _, _, _) = result.endpoint, case .bonjour(let record) = result.metadata,
              let address = record["url"].flatMap(HostAddress.init(announced:)) else { return nil }
        return Computer(name: name, address: address)
    }

    private func check(_ said: [Computer]) {
        checking?.cancel()
        checking = Task {
            var good: [Computer] = []
            await withTaskGroup(of: Computer?.self) { group in
                for one in said {
                    group.addTask {
                        guard await Tailscale.leads(to: one.address), await Health.check(one.address.origin).isGood else { return nil }
                        return one
                    }
                }
                for await one in group { if let one { good.append(one) } }
            }
            guard !Task.isCancelled else { return }
            computers = good.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
        }
    }
}
