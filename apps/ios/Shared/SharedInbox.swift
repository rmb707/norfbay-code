import Foundation

/// What was shared into NB Code and waits to be put into a message. The share extension writes it, the app reads it.
enum SharedInbox {
    static let group = "group.com.norfbay.nbcode"
    /// Text and links, which go into the message box as text.
    static let textExtension = "nbtext"
    /// More than this would not get into the page in one piece.
    static let mostBytes = 25 << 20

    static var folder: URL? {
        FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group)?.appending(path: "shared", directoryHint: .isDirectory)
    }

    /// A place for one more, so that two files of the same name don't meet.
    static func place(for name: String) throws -> URL {
        guard let folder else { throw CocoaError(.fileNoSuchFile) }
        let own = folder.appending(path: UUID().uuidString, directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: own, withIntermediateDirectories: true)
        return own.appending(path: name.replacingOccurrences(of: "/", with: "-"))
    }

    static func items() -> [URL] {
        guard let folder, let walk = FileManager.default.enumerator(at: folder, includingPropertiesForKeys: [.isRegularFileKey]) else { return [] }
        return walk.compactMap { $0 as? URL }.filter { (try? $0.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) == true }
    }

    /// Whether these files get into the page together.
    static func fits(_ files: [URL]) -> Bool {
        files.reduce(0) { $0 + ((try? $1.resourceValues(forKeys: [.fileSizeKey]).fileSize) ?? 0) } <= mostBytes
    }

    static func clear() {
        if let folder { try? FileManager.default.removeItem(at: folder) }
    }
}
