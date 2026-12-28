// What the parts of show and tell know of each other. The messages are described in docs/show-and-tell.md.

import AppKit

/// Agents use the same mouse and keyboard as the person. macOS hands on this mark with everything that comes from here.
enum AgentInput {
    private static let mark: Int64 = 0x4E42_5354

    static let source: CGEventSource? = {
        let source = CGEventSource(stateID: .hidSystemState)
        source?.userData = mark
        return source
    }()

    static func made(_ event: NSEvent) -> Bool { event.cgEvent?.getIntegerValueField(.eventSourceUserData) == mark }
}

/// What someone drew around, ready to be sent.
struct Mark {
    /// The window with the line on it, and what is inside the line. JPEG.
    let picture: Data
    let detail: Data?
    let thumbnail: NSImage
    let app: String
    let window: String
    let url: String?
    let thing: String?
}

enum DrawResult {
    case mark(Mark)
    case cancelled
    /// Shown to the person as it is.
    case failed(String)
}

/// Lets the person draw on every screen. Everything it needs exists only from `begin` to `done`.
@MainActor protocol Drawing: AnyObject {
    var isActive: Bool { get }
    /// `except` are our own windows, which stay usable and are never in the picture.
    func begin(except: [NSWindow], done: @escaping (DrawResult) -> Void)
    func cancel()
}

struct CursorMove: Decodable {
    let thread_id: String
    let name: String
    /// Points of the whole desktop, from the top left.
    let x: Double
    let y: Double
    let does: String
}

/// The agents' cursors. They take no clicks and cost nothing while they rest.
@MainActor protocol AgentCursors: AnyObject {
    func show(_ move: CursorMove)
    func remove(thread: String)
}
