import LocalAuthentication
import SwiftUI

/// Asks for Face ID, Touch ID or the device's code before NB Code is shown, when the person wants that.
@MainActor
final class AppLock: ObservableObject {
    static let shared = AppLock()
    private static let key = "lock"

    @Published private(set) var isOn = UserDefaults.standard.bool(forKey: key)
    @Published private(set) var isLocked = UserDefaults.standard.bool(forKey: key)
    /// Why it couldn't be turned on.
    @Published private(set) var problem: String?
    /// Ask by itself once after the app was away. After a cancel the button asks.
    private var shouldAsk = true
    private var isAsking = false

    func set(_ on: Bool) async {
        guard canAsk() else {
            problem = "Set a passcode on this device first."
            return
        }
        problem = nil
        guard await ask(on ? "Lock NB Code" : "Stop locking NB Code") else { return }
        keep(on)
    }

    func lock() {
        guard isOn else { return }
        isLocked = true
        shouldAsk = true
    }

    func unlockOnce() async {
        guard isLocked, shouldAsk else { return }
        shouldAsk = false
        await unlock()
    }

    func unlock() async {
        // Without a passcode there is nothing to ask for, and nothing the lock could keep out.
        guard canAsk() else { return keep(false) }
        if await ask("Open NB Code") { isLocked = false }
    }

    private func keep(_ on: Bool) {
        isOn = on
        isLocked = false
        UserDefaults.standard.set(on, forKey: Self.key)
    }

    private func canAsk() -> Bool { LAContext().canEvaluatePolicy(.deviceOwnerAuthentication, error: nil) }

    private func ask(_ why: String) async -> Bool {
        guard !isAsking else { return false }
        isAsking = true
        defer { isAsking = false }
        return (try? await LAContext().evaluatePolicy(.deviceOwnerAuthentication, localizedReason: why)) == true
    }
}

/// Covers everything while locked, also sheets and questions, and in the list of apps. A window of its own does that.
struct LockCover: UIViewRepresentable {
    let isShown: Bool
    /// Locked, and not only hidden from the list of apps: then the cover takes the keyboard from what is behind it.
    let isLocked: Bool

    final class Anchor: UIView {
        var isShown = false { didSet { update() } }
        var isLocked = false { didSet { update() } }
        private var cover: UIWindow?

        override func didMoveToWindow() {
            super.didMoveToWindow()
            update()
        }

        private func update() {
            guard isShown, let scene = window?.windowScene else {
                let hadKeyboard = cover?.isKeyWindow == true
                cover?.isHidden = true
                cover = nil
                if hadKeyboard { window?.makeKey() }
                return
            }
            if cover == nil {
                let cover = UIWindow(windowScene: scene)
                cover.windowLevel = .alert + 1
                cover.rootViewController = UIHostingController(rootView: LockView())
                cover.isHidden = false
                self.cover = cover
            }
            // A window over another one doesn't stop typing into that one.
            if isLocked, cover?.isKeyWindow == false {
                window?.endEditing(true)
                cover?.makeKey()
            }
        }
    }

    func makeUIView(context _: Context) -> Anchor { Anchor() }
    func updateUIView(_ view: Anchor, context _: Context) {
        view.isLocked = isLocked
        view.isShown = isShown
    }
}

private struct LockView: View {
    @ObservedObject private var lock = AppLock.shared

    var body: some View {
        ZStack {
            Color(uiColor: .systemBackground).ignoresSafeArea()
            VStack(spacing: 16) {
                Image(systemName: "lock.fill").font(.largeTitle).accessibilityHidden(true)
                Text("NB Code is locked").font(.title3.weight(.semibold))
                if lock.isLocked {
                    Button("Unlock") { Task { await lock.unlock() } }.buttonStyle(.bordered).controlSize(.large)
                }
            }
        }
        .tint(.primary)
    }
}
