// Run with `apps/ios/tests/run.sh`. It needs no simulator.
import Foundation

var failed = 0
@MainActor func check<T: Equatable>(_ what: String, _ got: T, _ want: T) {
    if got == want { return }
    failed += 1
    print("FAILED \(what)\n  got  \(got)\n  want \(want)")
}

let code = "0123456789abcdef0123456789abcdef"
let studio = "https://mac.tail1234.ts.net:7337"

// What is typed, pasted, scanned or passed at launch, and which computer it means.
let addresses: [(String, String?)] = [
    (studio, studio),
    ("  \(studio)/ \n", studio),
    ("HTTPS://Mac.Tail1234.ts.net:7337/?thread=thr_1", studio),
    ("mac.tail1234.ts.net", studio),
    ("mac.tail1234.ts.net:8443", "https://mac.tail1234.ts.net:8443"),
    ("https://mac.tail1234.ts.net:443/", "https://mac.tail1234.ts.net"),
    ("192.168.1.20", "http://192.168.1.20:7337"),
    ("studio.local:7400", "http://studio.local:7400"),
    ("localhost:7401", "http://localhost:7401"),
    ("http://[::1]:7337/", "http://[::1]:7337"),
    ("code.example.com", "https://code.example.com"),
    ("nbcode://connect?url=https%3A%2F%2Fmac.tail1234.ts.net%3A7337", studio),
    ("nbcode://connect?url=\(studio)", studio),
    ("", nil),
    ("not an address", nil),
    ("javascript:alert(1)", nil),
    ("file:///etc/passwd", nil),
    ("ftp://mac.tail1234.ts.net", nil),
    ("https://", nil),
    ("https://user:pass@mac.tail1234.ts.net", nil),
    ("nbcode://connect", nil),
    ("nbcode://other?url=\(studio)", nil),
    ("nbcode://connect?url=nbcode://connect?url=\(studio)", nil),
    ("nbcode://connect?url=javascript:alert(1)", nil),
    ("WIFI:S:home;T:WPA;P:secret;;", nil),
    // Plain http only goes where nobody outside this network or the tailnet is on the way.
    ("http://10.0.0.3:7337", "http://10.0.0.3:7337"),
    ("http://172.\(31).0.9", "http://172.\(31).0.9"),
    ("http://169.254.7.7", "http://169.254.7.7"),
    ("http://100.100.100.200:7337", "http://100.100.100.200:7337"),
    ("http://127.0.0.1:7337", "http://127.0.0.1:7337"),
    ("http://studio:7337", "http://studio:7337"),
    ("http://mac.tail1234.ts.net:7337", "http://mac.tail1234.ts.net:7337"),
    ("http://[fd7a:115c:a1e0::1]:7337", "http://[fd7a:115c:a1e0::1]:7337"),
    ("http://[fe80::1]", "http://[fe80::1]"),
    ("http://code.example.com", nil),
    ("http://8.8.8.8:7337", nil),
    ("http://172.32.0.1", nil),
    ("http://100.128.0.1", nil),
    ("http://010.0.0.1", nil),
    ("http://134744072", nil),
    ("http://0x08080808", nil),
    ("http://192.168.1.1.example.com", nil),
    ("http://[2001:db8::1]", nil),
    ("nbcode://connect?url=http%3A%2F%2Fcode.example.com", nil),
    ("8.8.8.8", "https://8.8.8.8"),
    ("http://mac.lan:7337", "http://mac.lan:7337"),
    ("http://nas.home.arpa", "http://nas.home.arpa"),
    ("build.internal", "http://build.internal:7337"),
    ("http://lan.example.com", nil),
    ("http://a%20b", nil),
]
for (text, want) in addresses { check(text, HostAddress(text)?.origin, want) }

// The key for one use has to get to the page, and must not be kept.
let scanned = HostAddress("\(studio)/?settings=phone#allow=\(code)")
check("code: opens", scanned?.open.absoluteString, "\(studio)/?settings=phone#allow=\(code)")
check("code: computer", scanned?.origin, studio)
let escaped = "\(studio)/?settings=phone#allow=\(code)".addingPercentEncoding(withAllowedCharacters: .alphanumerics)!
check("code in a link", HostAddress("nbcode://connect?url=\(escaped)")?.open, scanned?.open)
check("code in a link that wasn't escaped", HostAddress("nbcode://connect?url=\(studio)/?settings=phone#allow=\(code)")?.open, scanned?.open)

check("launch", HostAddress.inArguments(["/var/NBCode", "-NSSome", "YES", studio])?.origin, studio)
check("launch without one", HostAddress.inArguments(["/var/NBCode", "mac.tail1234.ts.net"])?.origin, nil)

let suite = "nbcode-tests-\(ProcessInfo.processInfo.processIdentifier)"
let defaults = UserDefaults(suiteName: suite)!
defer { defaults.removePersistentDomain(forName: suite) }
let store = HostStore(defaults: defaults)
check("starts with none", store.hosts, [])
store.use(scanned!.origin, at: Date(timeIntervalSince1970: 1))
store.use("http://192.168.1.20:7337", at: Date(timeIntervalSince1970: 2))
check("names", store.hosts.map(\.name), ["192.168.1.20", "Mac"])
store.use(studio, at: Date(timeIntervalSince1970: 3))
check("no double, last one first", store.hosts.map(\.origin), [studio, "http://192.168.1.20:7337"])
store.change(store.host(studio)!, name: " Desk ", address: HostAddress(studio)!)
check("after a restart", HostStore(defaults: defaults).hosts, store.hosts)
check("renamed", store.host(studio)?.name, "Desk")
check("keeps no key", String(decoding: defaults.data(forKey: "hosts")!, as: UTF8.self).contains(code), false)
store.change(store.host(studio)!, name: "Desk", address: HostAddress("192.168.1.20")!)
check("moved onto another", store.hosts.map(\.name), ["Desk"])
store.remove(store.hosts[0])
check("removed", HostStore(defaults: defaults).hosts, [])
// Saved by an earlier version, which let plain http go anywhere. It is left out, not opened.
// What a computer tells the network: only an address in a tailnet, and never with something to open there.
for (said, want) in [
    (studio, studio), ("https://mac.tail1234.ts.net", "https://mac.tail1234.ts.net"), ("\(studio)/?thread=x#allow=\(code)", studio),
    ("http://mac.tail1234.ts.net:7337", nil), ("mac.tail1234.ts.net", nil), ("https://192.168.1.20:7337", nil), ("https://code.example.com", nil),
    ("https://mac.tail1234.ts.net.example.com", nil), ("https://user:pass@mac.tail1234.ts.net", nil), ("nbcode://connect?url=\(studio)", nil), ("", nil),
] as [(String, String?)] {
    let got = HostAddress(announced: said)
    check("announced \(said)", got?.origin, want)
    check("announced \(said) opens its start", got?.open.absoluteString, want.map { "\($0)/" })
}

let earlier = [Host(origin: "http://code.example.com", name: "Old", usedAt: .now), Host(origin: studio, name: "Desk", usedAt: .now)]
defaults.set(try! JSONEncoder().encode(earlier), forKey: "hosts")
check("saved by an earlier version", HostStore(defaults: defaults).hosts.map(\.origin), [studio])
defaults.set(Data("damaged".utf8), forKey: "hosts")
check("damaged", HostStore(defaults: defaults).hosts, [])
// Only a device that never had a computer connects to one that it finds without asking.
let fresh = UserDefaults(suiteName: suite + ".fresh")!
fresh.removePersistentDomain(forName: suite + ".fresh")
check("new", HostStore(defaults: fresh).isNew, true)
HostStore(defaults: fresh).decline()
check("declined", HostStore(defaults: fresh).isNew, false)
fresh.removePersistentDomain(forName: suite + ".fresh")
fresh.set(try! JSONEncoder().encode([Host(origin: studio, name: "Desk", usedAt: .now)]), forKey: "hosts")
let desk = HostStore(defaults: fresh)
check("has one", desk.isNew, false)
desk.remove(desk.hosts[0])
check("removed it", HostStore(defaults: fresh).isNew, false)
fresh.removePersistentDomain(forName: suite + ".fresh")
check("name", HostStore.name(for: "https://studio-mac.tail1234.ts.net:7337"), "Studio Mac")

// What was shared is measured before it is read.
let video = FileManager.default.temporaryDirectory.appending(path: "nbcode-tests-\(ProcessInfo.processInfo.processIdentifier).mov")
FileManager.default.createFile(atPath: video.path, contents: nil)
let handle = try FileHandle(forWritingTo: video)
try handle.truncate(atOffset: UInt64(SharedInbox.mostBytes) + 1)
try handle.close()
check("too big to add", SharedInbox.fits([video]), false)
check("small enough", SharedInbox.fits([]), true)
try FileManager.default.removeItem(at: video)

// Whose number it is, as Tailscale answers.
let question = OwnerQuestion(id: 0x1234, number: "100.64.0.9")
let asked = question.bytes.dropFirst(12)
check("asks for the number backwards", String(decoding: asked.dropFirst(1).prefix(1), as: UTF8.self) + "\(asked.count)", "9\("9.0.64.100.in-addr.arpa".utf8.count + 6)")
func answer(_ name: String, id: [UInt8] = [0x12, 0x34], flags: [UInt8] = [0x85, 0x80], count: UInt8 = 1) -> [UInt8] {
    var said: [UInt8] = []
    for label in name.split(separator: ".") {
        said.append(UInt8(label.utf8.count))
        said += Array(label.utf8)
    }
    said.append(0)
    var all: [UInt8] = id + flags
    all += [0, 1, 0, count, 0, 0, 0, 0]
    all += asked
    all += [0xC0, 12, 0, 12, 0, 1, 0, 0, 2, 88, 0, UInt8(said.count)]
    return all + said
}
check("says whose it is", question.name(in: answer("Studio.tail1234.ts.net")), "studio.tail1234.ts.net")
check("another question's answer", question.name(in: answer("studio.tail1234.ts.net", id: [0, 1])), nil)
check("nobody's", question.name(in: answer("studio.tail1234.ts.net", flags: [0x85, 0x83], count: 0)), nil)
check("a question is no answer", question.name(in: answer("studio.tail1234.ts.net", flags: [1, 0])), nil)
for length in 0..<answer("studio.tail1234.ts.net").count {
    check("cut off at \(length)", question.name(in: Array(answer("studio.tail1234.ts.net").prefix(length))), nil)
}
check("points to itself", question.name(in: Array(answer("a").dropLast(3)) + [0xC0, UInt8(question.bytes.count + 12)]), nil)

check("own network of Tailscale", ["100.64.0.1", "100.100.100.200", "100.128.0.1", "100.63.0.1", "10.0.0.1", "100.64"].map(Tailscale.isOwnAddress), [true, true, false, false, false, false])

defaults.removePersistentDomain(forName: suite)
print(failed == 0 ? "All passed" : "\(failed) failed")
exit(failed == 0 ? 0 : 1)
