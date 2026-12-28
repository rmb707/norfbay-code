import UIKit
import UniformTypeIdentifiers

/// Share, NB Code: keeps what was shared until the app is open. Nothing leaves the device here.
final class ShareViewController: UIViewController {
    private let label = UILabel()

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        label.text = "Adding to NB Code…"
        label.font = .preferredFont(forTextStyle: .headline)
        label.adjustsFontForContentSizeCategory = true
        label.textAlignment = .center
        label.numberOfLines = 0
        label.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(label)
        NSLayoutConstraint.activate([
            label.centerYAnchor.constraint(equalTo: view.centerYAnchor),
            label.leadingAnchor.constraint(equalTo: view.layoutMarginsGuide.leadingAnchor),
            label.trailingAnchor.constraint(equalTo: view.layoutMarginsGuide.trailingAnchor),
        ])
        Task { await take() }
    }

    private func take() async {
        let providers = (extensionContext?.inputItems as? [NSExtensionItem] ?? []).flatMap { $0.attachments ?? [] }
        var kept = 0
        var isTooBig = false
        for provider in providers {
            do {
                try await keep(provider)
                kept += 1
            } catch {
                // The others may still work.
                if (error as? CocoaError)?.code == .fileReadTooLarge { isTooBig = true }
            }
        }
        label.text = kept > 0 && kept == providers.count ? "Added. Open NB Code to send it."
            : kept > 0 ? "Added \(kept) of \(providers.count). Open NB Code to send them."
            : "NB Code can’t take this."
        if isTooBig { label.text! += " A file can have 25 MB at most." }
        try? await Task.sleep(for: .seconds(1.6))
        extensionContext?.completeRequest(returningItems: nil)
    }

    private func keep(_ provider: NSItemProvider) async throws {
        let isFile = provider.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier)
        if !isFile, provider.canLoadObject(ofClass: URL.self) {
            let url: URL = try await withCheckedThrowingContinuation { done in
                _ = provider.loadObject(ofClass: URL.self) { url, error in done.resume(with: url.map(Result.success) ?? .failure(error ?? CocoaError(.fileReadUnknown))) }
            }
            return try keep(text: url.absoluteString)
        }
        if !isFile, provider.hasItemConformingToTypeIdentifier(UTType.plainText.identifier), provider.suggestedName == nil {
            let text: String = try await withCheckedThrowingContinuation { done in
                _ = provider.loadObject(ofClass: String.self) { text, error in done.resume(with: text.map(Result.success) ?? .failure(error ?? CocoaError(.fileReadUnknown))) }
            }
            return try keep(text: text)
        }
        guard let type = provider.registeredTypeIdentifiers.first else { throw CocoaError(.fileReadUnknown) }
        let name = provider.suggestedName
        try await withCheckedThrowingContinuation { (done: CheckedContinuation<Void, Error>) in
            // The file is gone when this returns.
            _ = provider.loadFileRepresentation(forTypeIdentifier: type) { file, error in
                done.resume(with: Result {
                    guard let file else { throw error ?? CocoaError(.fileReadUnknown) }
                    var called = name ?? file.lastPathComponent
                    if (called as NSString).pathExtension.isEmpty, !file.pathExtension.isEmpty { called += ".\(file.pathExtension)" }
                    guard SharedInbox.fits([file]) else { throw CocoaError(.fileReadTooLarge) }
                    try FileManager.default.copyItem(at: file, to: SharedInbox.place(for: called))
                })
            }
        }
    }

    private func keep(text: String) throws {
        try Data(text.utf8).write(to: SharedInbox.place(for: "shared.\(SharedInbox.textExtension)"))
    }
}
