import Network
import SwiftUI

struct ContentView: View {
    @StateObject private var studio = Studio()
    @ObservedObject private var store = HostStore.shared
    @SceneStorage("computer") private var kept: String?
    @Environment(\.scenePhase) private var scenePhase
    @ObservedObject private var lock = AppLock.shared

    var body: some View {
        ZStack {
            Color(studio.background).ignoresSafeArea()
            if studio.isDemo {
                VStack(spacing: 0) {
                    DemoBar(studio: studio)
                    StudioWebView(studio: studio).ignoresSafeArea(edges: .bottom)
                }
            } else if studio.host == nil {
                WelcomeView(studio: studio)
            } else {
                StudioWebView(studio: studio).ignoresSafeArea()
                if studio.phase != .ready { ConnectionView(studio: studio) }
            }
        }
        .safeAreaInset(edge: .bottom) {
            if !studio.shared.isEmpty, studio.host != nil || studio.isDemo, studio.phase == .ready { SharedBar(studio: studio) }
        }
        .background(LockCover(isShown: lock.isOn && (lock.isLocked || scenePhase != .active), isLocked: lock.isLocked))
        .preferredColorScheme(studio.isLight ? .light : .dark)
        .sheet(item: $studio.sheet, onDismiss: studio.sheetClosed) { sheet in
            Group {
                switch sheet {
                case .computers: ComputersView(studio: studio)
                case .scanner: ScannerView { studio.scanned($0) }
                }
            }
            .tint(.primary)
        }
        .tint(.primary)
        .alert("Connect to this computer?", isPresented: .init(get: { studio.proposed != nil }, set: { if !$0 { studio.proposed = nil } }), presenting: studio.proposed) { address in
            Button("Connect") { studio.connect(to: address) }
            Button("Cancel", role: .cancel) {}
        } message: { address in
            Text("This opens \(address.origin). Connect only if it is yours.")
        }
        .onOpenURL { studio.follow($0) }
        .task {
            studio.start(kept: kept)
            studio.lookForShared()
            await lock.unlockOnce()
        }
        // Once the cover has given the window back.
        .onChange(of: lock.isLocked) { if !lock.isLocked { Task { studio.takeKeyboard() } } }
        .onChange(of: studio.host) { kept = studio.host?.origin }
        .onChange(of: store.hosts) { studio.hostsChanged() }
        .onChange(of: scenePhase) {
            if scenePhase == .background { lock.lock() }
            if scenePhase == .active {
                Task {
                    await lock.unlockOnce()
                    studio.becameActive()
                }
            }
        }
    }
}

/// What was shared into the app, until it is in a message.
struct SharedBar: View {
    @ObservedObject var studio: Studio

    private var name: String {
        let items = studio.shared
        guard items.count == 1 else { return "\(items.count) shared things" }
        return items[0].pathExtension == SharedInbox.textExtension ? "Shared text" : items[0].lastPathComponent
    }

    var body: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 1) {
                Text(name).font(.subheadline).lineLimit(1)
                if let problem = studio.sharedProblem { Text(problem).font(.caption).foregroundStyle(.orange) }
            }
            Spacer(minLength: 0)
            Button("Add to Message") { Task { await studio.addShared() } }.buttonStyle(.bordered)
            Button { studio.discardShared() } label: { Image(systemName: "xmark") }
                .accessibilityLabel("Discard")
        }
        .controlSize(.small)
        .padding(12)
        .background(.regularMaterial)
    }
}

/// While the page isn't there: what it waits for, and what helps.
struct ConnectionView: View {
    @ObservedObject var studio: Studio
    @Environment(\.scenePhase) private var scenePhase
    @State private var isSlow = false
    @State private var hasTailscale = Tailscale.isConnected
    /// Counts the changes of the network. Each one is a reason to try again at once.
    @State private var network = 0

    private struct Attempt: Equatable {
        let phase: Studio.Phase
        let isActive: Bool
        let network: Int
    }

    private var problem: String? {
        if case .failed(let text) = studio.phase { text } else { nil }
    }

    var body: some View {
        ZStack {
            Color(studio.background).ignoresSafeArea()
            if problem != nil || isSlow { message }
        }
        .task(id: studio.phase) {
            isSlow = false
            // A good connection is faster than this, and shows nothing in between.
            try? await Task.sleep(for: .seconds(0.8))
            if !Task.isCancelled { isSlow = true }
        }
        .task(id: Attempt(phase: studio.phase, isActive: scenePhase == .active, network: network)) {
            hasTailscale = Tailscale.isConnected
            if scenePhase == .active { await studio.waitForComputer() }
        }
        .task {
            for await _ in NWPathMonitor() { network += 1 }
        }
    }

    private var message: some View {
        VStack(spacing: 20) {
            ProgressView()
            VStack(spacing: 6) {
                Text(problem == nil ? "Connecting to \(studio.host?.name ?? "")…" : "Can’t reach \(studio.host?.name ?? "")")
                    .font(.title3.weight(.semibold))
                if let problem {
                    Text(problem).foregroundStyle(.secondary)
                    Text("NB Code opens by itself as soon as the computer answers.").foregroundStyle(.secondary)
                }
            }
            .font(.subheadline)
            .multilineTextAlignment(.center)
            TailscaleLabel(isConnected: hasTailscale)
            ViewThatFits {
                HStack { buttons }
                VStack { buttons }
            }
            .buttonStyle(.bordered)
        }
        .frame(maxWidth: 460)
        .padding(24)
    }

    @ViewBuilder private var buttons: some View {
        Button("Reconnect") { studio.reload() }
        if !hasTailscale { OpenTailscaleButton() }
        Button("Switch Computer") { studio.sheet = .computers }
    }
}
