// What the chat holds, from the end of this program to the start of the next one, for example at an update.

import Foundation

struct Left: Codable {
    struct Picture: Codable {
        let id: String
        let mark: SentMark
    }

    var at = Date()
    /// The top left corner of the chat, when it was open.
    let corner: CGPoint?
    let text: String
    let pictures: [Picture]
    let recordings: [Data]
    let repeats: Repeats
    let onItsWay: OnItsWay?

    var isWorthKeeping: Bool { corner != nil || !text.isEmpty || !pictures.isEmpty || !recordings.isEmpty }
}

struct Handover {
    /// Later than this, a chat that opens by itself would be a surprise.
    private static let fresh: TimeInterval = 120
    private let file: URL

    /// Each daemon has a helper of its own.
    init(port: Int) {
        file = FileManager.default.temporaryDirectory.appendingPathComponent("nb-show-\(port)")
    }

    func leave(_ left: Left) {
        guard let data = try? PropertyListEncoder().encode(left) else { return }
        try? FileManager.default.removeItem(at: file)
        FileManager.default.createFile(atPath: file.path, contents: data, attributes: [.posixPermissions: 0o600])
    }

    /// Whatever is there goes, also when it is too old.
    func take() -> Left? {
        guard let data = try? Data(contentsOf: file) else { return nil }
        try? FileManager.default.removeItem(at: file)
        guard let left = try? PropertyListDecoder().decode(Left.self, from: data), abs(left.at.timeIntervalSinceNow) < Self.fresh else { return nil }
        return left
    }
}
