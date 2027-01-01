import SwiftUI

/// Before the first computer.
struct WelcomeView: View {
    let studio: Studio
    @StateObject private var nearby = Nearby()
    @Environment(\.scenePhase) private var scenePhase
    @State private var isConnecting = false
    /// Who types an address has one in mind, whatever is found meanwhile.
    @State private var hasTyped = false
    /// A second one may answer a little later, and then the person chooses.
    private static var patience: Duration {
        #if DEBUG
        // A test on a slow simulator looks later than a person does.
        if let seconds = UserDefaults.standard.string(forKey: "patience").flatMap(Int.init) { return .seconds(seconds) }
        #endif
        return Duration.seconds(2)
    }

    var body: some View {
        ScrollView {
            VStack(spacing: 28) {
                VStack(spacing: 8) {
                    Text("Connect to your computer").font(.largeTitle.weight(.semibold))
                    Text("On the computer, open NB Code and go to Settings, Phone and tablet. Scan the code you find there.")
                        .foregroundStyle(.secondary)
                }
                .multilineTextAlignment(.center)
                if !nearby.computers.isEmpty {
                    VStack(spacing: 10) {
                        ForEach(nearby.computers) { NearbyButton(computer: $0, connect: studio.connect) }
                        if isConnecting {
                            HStack {
                                ProgressView()
                                Text("Connecting by itself…").foregroundStyle(.secondary)
                                Button("Cancel") {
                                    isConnecting = false
                                    HostStore.shared.decline()
                                }
                            }
                            .font(.footnote)
                        }
                    }
                }
                Button { studio.sheet = .scanner } label: {
                    Label("Scan QR Code", systemImage: "qrcode.viewfinder").frame(maxWidth: .infinity)
                }
                .buttonStyle(.bordered)
                .controlSize(.large)
                AddressForm(typing: {
                    hasTyped = true
                    isConnecting = false
                }) { studio.connect(to: $0) }
                TailscaleStatus()
                Divider()
                VStack(spacing: 8) {
                    Button("Try the Demo") { studio.startDemo() }.buttonStyle(.bordered).controlSize(.large)
                    Text("No computer at hand? Look around with made-up projects. Nothing is sent anywhere.")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                }
            }
            .frame(maxWidth: 440)
            .padding(24)
            .frame(maxWidth: .infinity)
        }
        .defaultScrollAnchor(.center)
        .onAppear(perform: nearby.look)
        .onDisappear(perform: nearby.stop)
        .onChange(of: scenePhase) { if scenePhase == .active { nearby.again() } }
        .task(id: nearby.computers) {
            isConnecting = nearby.computers.count == 1 && HostStore.shared.isNew && !hasTyped
            guard isConnecting, (try? await Task.sleep(for: Self.patience)) != nil else { return }
            // Not under a scanner or a question that came up meanwhile.
            if isConnecting, HostStore.shared.isNew, !studio.isChoosing, let only = nearby.computers.first { studio.connect(to: only.address) }
            isConnecting = false
        }
    }
}

/// A computer that was found in the network.
private struct NearbyButton: View {
    let computer: Nearby.Computer
    let connect: (HostAddress) -> Void

    var body: some View {
        Button { connect(computer.address) } label: {
            HStack(spacing: 12) {
                Image(systemName: "desktopcomputer").font(.title2)
                VStack(alignment: .leading, spacing: 2) {
                    Text(computer.name).font(.headline)
                    Text("Found in your network").font(.footnote).foregroundStyle(.secondary)
                    Text(computer.address.short).font(.footnote).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
                }
                Spacer()
                Text("Connect").font(.subheadline.weight(.semibold))
            }
            .padding(.vertical, 4)
            .frame(maxWidth: .infinity)
        }
        .buttonStyle(.bordered)
        .controlSize(.large)
    }
}

/// An address by hand. It is asked before it is kept.
struct AddressForm: View {
    var typing: () -> Void = {}
    let connect: (HostAddress) -> Void
    @State private var text = ""
    @State private var problem: String?
    @State private var isChecking = false

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                TextField("https://computer.tailnet.ts.net:7337", text: $text)
                    .onChange(of: text) { typing() }
                    .textFieldStyle(.roundedBorder)
                    .keyboardType(.URL)
                    .textContentType(.URL)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .submitLabel(.go)
                    .onSubmit(check)
                    .accessibilityLabel("Address of the computer")
                PasteButton(payloadType: String.self) { pasted in
                    guard let first = pasted.first else { return }
                    text = first.trimmingCharacters(in: .whitespacesAndNewlines)
                    check()
                }
                .buttonBorderShape(.capsule)
                .labelStyle(.iconOnly)
                .tint(.gray)
            }
            HStack {
                Button("Connect", action: check).buttonStyle(.bordered).disabled(text.isEmpty || isChecking)
                if isChecking { ProgressView() }
                if let problem { Text(problem).font(.footnote).foregroundStyle(.red) }
            }
        }
    }

    private func check() {
        guard !isChecking else { return }
        guard let address = HostAddress(text) else {
            let isPlain = text.trimmingCharacters(in: .whitespaces).lowercased().hasPrefix("http://")
            problem = isPlain ? "Use https there. Plain http works only at home or over Tailscale." : "This isn’t an address of NB Code."
            return
        }
        problem = nil
        isChecking = true
        Task {
            let health = await Health.check(address.origin)
            isChecking = false
            if health.isGood { connect(address) } else { problem = health.text }
        }
    }
}

/// Switch, change, add and remove computers.
struct ComputersView: View {
    let studio: Studio
    @ObservedObject private var store = HostStore.shared
    @Environment(\.dismiss) private var dismiss
    @State private var health: [String: Health] = [:]
    @State private var edited: Host?
    @StateObject private var nearby = Nearby()
    @Environment(\.scenePhase) private var scenePhase

    private var others: [Nearby.Computer] { nearby.computers.filter { store.host($0.address.origin) == nil } }

    var body: some View {
        NavigationStack {
            List {
                Section {
                    ForEach(store.hosts) { host in
                        Button {
                            if host.origin == studio.host?.origin { dismiss() } else { studio.connect(to: HostAddress(host.origin)!) }
                        } label: { row(host) }
                            .swipeActions {
                                Button("Remove", role: .destructive) { studio.remove(host) }
                                Button("Edit") { edited = host }
                            }
                            .contextMenu {
                                Button("Edit", systemImage: "pencil") { edited = host }
                                Button("Remove", systemImage: "trash", role: .destructive) { studio.remove(host) }
                            }
                    }
                }
                Section("Add a computer") {
                    ForEach(others) { one in
                        Button { studio.connect(to: one.address) } label: {
                            Label {
                                Text(one.name)
                                Text("Found in your network, \(one.address.short)").font(.footnote).foregroundStyle(.secondary)
                            } icon: { Image(systemName: "desktopcomputer") }
                        }
                    }
                    Button("Scan QR Code", systemImage: "qrcode.viewfinder") { studio.sheet = .scanner }
                    AddressForm { studio.connect(to: $0) }.padding(.vertical, 4)
                }
                AppSettings(studio: studio)
                if studio.host != nil {
                    Section {
                        Button("Reload", systemImage: "arrow.clockwise") { studio.reload(); dismiss() }
                        Button("Clear cache and reload", systemImage: "trash") {
                            Task { await studio.clearCache() }
                            dismiss()
                        }
                    } footer: {
                        Text("Hold three fingers on NB Code to open this list. With a keyboard, press ⇧⌘H.")
                    }
                }
                Section { TailscaleStatus() }
            }
            .navigationTitle("Computers")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("Done") { dismiss() } }
            .sheet(item: $edited) { EditComputerView(host: $0) }
            .onAppear(perform: nearby.look)
            .onDisappear(perform: nearby.stop)
            .onChange(of: scenePhase) { if scenePhase == .active { nearby.again() } }
            .task(id: store.hosts.map(\.origin)) {
                await withTaskGroup(of: (String, Health).self) { group in
                    for host in store.hosts { group.addTask { (host.origin, await Health.check(host.origin)) } }
                    for await (origin, found) in group { health[origin] = found }
                }
            }
        }
    }

    private func row(_ host: Host) -> some View {
        HStack(spacing: 12) {
            Circle()
                .fill(health[host.origin].map { $0.isGood ? .green : .red } ?? Color.secondary.opacity(0.4))
                .frame(width: 8, height: 8)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(host.name)
                Text(host.shortAddress).font(.footnote).foregroundStyle(.secondary)
                Text(health[host.origin]?.text ?? "Looking…").font(.footnote).foregroundStyle(.secondary)
            }
            Spacer()
            if host.origin == studio.host?.origin { Image(systemName: "checkmark").accessibilityLabel("Open now") }
        }
        .contentShape(.rect)
    }
}

private struct EditComputerView: View {
    let host: Host
    @Environment(\.dismiss) private var dismiss
    @State private var name: String
    @State private var address: String

    init(host: Host) {
        self.host = host
        _name = State(initialValue: host.name)
        _address = State(initialValue: host.origin)
    }

    var body: some View {
        NavigationStack {
            Form {
                TextField("Name", text: $name)
                TextField("Address", text: $address)
                    .keyboardType(.URL)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
            }
            .navigationTitle("Edit computer")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        HostStore.shared.change(host, name: name, address: HostAddress(address)!)
                        dismiss()
                    }
                    .disabled(HostAddress(address) == nil)
                }
            }
        }
        .presentationDetents([.medium])
    }
}

/// What only the app knows: its lock, and what it can't do.
private struct AppSettings: View {
    let studio: Studio
    @ObservedObject private var lock = AppLock.shared
    private static let privacy = URL(string: "https://norfbay.com/privacy")!
    /// The stores want a way to report what an AI wrote, without leaving the app.
    private static let report = URL(string: "https://norfbay.com/contact")!

    var body: some View {
        Section {
            Toggle("Lock with Face ID or passcode", isOn: .init(get: { lock.isOn }, set: { on in Task { await lock.set(on) } }))
                .tint(.green)
            Button("Report an AI Answer") { studio.openOutside(Self.report) }
            Link("Privacy Policy", destination: Self.privacy)
        } header: {
            Text("This app")
        } footer: {
            Text(lock.problem ?? "Notices arrive only while NB Code is open here. When it’s closed, nothing arrives. For notices at any time, add NB Code to the Home Screen from Safari and turn on notifications there.")
        }
    }
}

struct TailscaleLabel: View {
    let isConnected: Bool

    var body: some View {
        Label(isConnected ? "Tailscale is connected" : "Tailscale is off on this device", systemImage: isConnected ? "checkmark.shield" : "shield.slash")
            .font(.footnote)
            .foregroundStyle(isConnected ? .green : .orange)
    }
}

/// Looks again when somebody comes back from the Tailscale app.
private struct TailscaleStatus: View {
    @Environment(\.scenePhase) private var scenePhase
    @State private var isConnected = Tailscale.isConnected

    var body: some View {
        HStack {
            TailscaleLabel(isConnected: isConnected)
            Spacer()
            if !isConnected { OpenTailscaleButton().font(.footnote) }
        }
        .onChange(of: scenePhase) { isConnected = Tailscale.isConnected }
    }
}

struct OpenTailscaleButton: View {
    @Environment(\.openURL) private var openURL
    private static let app = URL(string: "tailscale://")!

    var body: some View {
        if UIApplication.shared.canOpenURL(Self.app) {
            Button("Open Tailscale") { openURL(Self.app) }
        } else {
            Button("Get Tailscale") { openURL(URL(string: "https://apps.apple.com/app/tailscale/id1470499037")!) }
        }
    }
}
