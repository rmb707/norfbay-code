import SwiftUI
import WebKit

/// The page over the whole window. NB Code itself keeps clear of the status bar, the keyboard and the home indicator.
struct StudioWebView: UIViewRepresentable {
    let studio: Studio

    func makeUIView(context _: Context) -> PageView { PageView(studio: studio) }
    func updateUIView(_: PageView, context _: Context) {}

    final class PageView: UIView, UIGestureRecognizerDelegate {
        private let studio: Studio
        private var following: UITraitChangeRegistration?

        init(studio: Studio) {
            self.studio = studio
            super.init(frame: .zero)
            studio.web.frame = bounds
            studio.web.autoresizingMask = [.flexibleWidth, .flexibleHeight]
            addSubview(studio.web)
            // Without a keyboard there is no other way to the list of computers. A tap with three fingers is the system's.
            let press = UILongPressGestureRecognizer(target: self, action: #selector(showComputers))
            press.numberOfTouchesRequired = 3
            press.minimumPressDuration = 0.4
            press.allowableMovement = 30
            press.delegate = self
            studio.web.addGestureRecognizer(press)
        }

        @available(*, unavailable) required init?(coder _: NSCoder) { nil }

        @objc private func showComputers(_ press: UIGestureRecognizer) {
            if press.state == .began { studio.sheet = .computers }
        }

        func gestureRecognizer(_: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith _: UIGestureRecognizer) -> Bool { true }

        /// The window takes its colours from the page. A page that follows the device must not follow the window, or it
        /// would only ever see its own choice.
        override func didMoveToWindow() {
            super.didMoveToWindow()
            guard let scene = window?.windowScene else { return }
            let follow = { [weak web = studio.web] (scene: UIWindowScene) in
                web?.overrideUserInterfaceStyle = scene.traitCollection.userInterfaceStyle
            }
            follow(scene)
            following = scene.registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (scene: UIWindowScene, _: UITraitCollection) in follow(scene) }
        }
    }
}
