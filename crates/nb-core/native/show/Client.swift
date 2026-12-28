// Talks to the daemon: one socket for what happens, and requests for messages, pictures and dictation.

import Foundation

struct ShowThread: Decodable, Equatable {
    let id: String
    let title: String
    let project: String?
    let status: String?
}

struct Said: Decodable, Equatable {
    let thread_id: String
    let message_id: String
    let from: String
    let text: String
    let done: Bool

    var isPerson: Bool { from == "person" }
}

/// An agent is about to use the mouse or the keyboard.
struct Way: Decodable {
    let id: String
    let keys: Bool
    /// Points of the whole desktop, from the top left. Without keys and points it scrolls where the mouse is.
    let points: [CGPoint]
}

struct WayAnswer: Encodable {
    let type = "way"
    let id: String
    let free: Bool
    let why: String?
}

enum FromDaemon {
    case hello(shortcut: String, thread: ShowThread?, threads: [ShowThread])
    case state(thread: String, status: String, step: String?)
    case said(Said)
    case open(draw: Bool)
    case makeWay(Way)
    /// Turned off in the settings. The end of the socket comes next.
    case off
    case cursor(CursorMove)
    case cursorGone(thread: String)

    /// Nil for a message that a newer daemon knows and this program doesn't.
    init?(_ data: Data) {
        struct Kind: Decodable { let type: String }
        struct Hello: Decodable { let shortcut: String; let thread: ShowThread?; let threads: [ShowThread] }
        struct State: Decodable { let thread_id: String; let status: String; let step: String? }
        struct Open: Decodable { let draw: Bool? }
        struct Gone: Decodable { let thread_id: String }
        func read<T: Decodable>(_ type: T.Type) -> T? { try? JSONDecoder().decode(type, from: data) }

        switch read(Kind.self)?.type {
        case "hello":
            guard let hello = read(Hello.self) else { return nil }
            self = .hello(shortcut: hello.shortcut, thread: hello.thread, threads: hello.threads)
        case "state":
            guard let state = read(State.self) else { return nil }
            self = .state(thread: state.thread_id, status: state.status, step: state.step)
        case "said":
            guard let said = read(Said.self) else { return nil }
            self = .said(said)
        case "open":
            self = .open(draw: read(Open.self)?.draw ?? false)
        case "off":
            self = .off
        case "make_way":
            guard let way = read(Way.self) else { return nil }
            self = .makeWay(way)
        case "cursor":
            guard let move = read(CursorMove.self) else { return nil }
            self = .cursor(move)
        case "cursor_gone":
            guard let gone = read(Gone.self) else { return nil }
            self = .cursorGone(thread: gone.thread_id)
        default:
            return nil
        }
    }
}

struct ClientError: LocalizedError {
    let errorDescription: String?
    /// The daemon can't say whether it took the message.
    let isUnsure: Bool
    init(_ text: String, isUnsure: Bool = false) { (errorDescription, self.isUnsure) = (text, isUnsure) }
}

/// A mark as a message has it. The pictures are JPEG, and base64 in JSON.
struct SentMark: Codable {
    let picture: Data
    let detail: Data?
    let app: String
    let window: String
    let url: String?
    let thing: String?
}

struct Message: Encodable {
    let thread_id: String
    /// The same for a repeat, so the daemon never sends a message twice.
    let client_id: String
    let text: String
    let marks: [SentMark]
}

final class Client: NSObject, URLSessionTaskDelegate, @unchecked Sendable {
    /// The page's address, which also opens a thread.
    let daemon: URL
    private let key: String
    private var session: URLSession!
    private var socket: URLSessionWebSocketTask?
    /// Set before `connect`. Called on the main thread.
    var received: (@MainActor (FromDaemon) -> Void)?
    /// `wasOpen` tells a daemon that went away from one that was never there.
    var ended: (@MainActor (_ wasOpen: Bool) -> Void)?

    /// Only the daemon of this Mac gets the key.
    init?(daemon: String, keyFile: String) {
        guard let url = URL(string: daemon), url.scheme == "http", url.host == "127.0.0.1", url.port != nil, url.user == nil,
              let data = FileManager.default.contents(atPath: keyFile),
              let key = try? JSONDecoder().decode(String.self, from: data), !key.isEmpty else { return nil }
        self.daemon = url
        self.key = key
        super.init()
        let settings = URLSessionConfiguration.ephemeral
        settings.connectionProxyDictionary = [:]
        settings.urlCache = nil
        session = URLSession(configuration: settings, delegate: self, delegateQueue: nil)
    }

    func connect() {
        var parts = URLComponents(url: daemon, resolvingAgainstBaseURL: false)!
        parts.scheme = "ws"
        parts.path = "/api/show/ws"
        var request = URLRequest(url: parts.url!)
        request.setValue(key, forHTTPHeaderField: "X-NB-Key")
        let socket = session.webSocketTask(with: request)
        // `said` holds the whole text each time.
        socket.maximumMessageSize = 16 * 1024 * 1024
        self.socket = socket
        socket.resume()
        listen(to: socket, wasOpen: false)
    }

    private func listen(to socket: URLSessionWebSocketTask, wasOpen: Bool) {
        socket.receive { [weak self] result in
            guard let self else { return }
            switch result {
            case .failure:
                DispatchQueue.main.async { self.ended?(wasOpen) }
            case .success(let message):
                let data: Data
                switch message {
                case .string(let text): data = Data(text.utf8)
                case .data(let bytes): data = bytes
                @unknown default: data = Data()
                }
                if let event = FromDaemon(data) {
                    DispatchQueue.main.async { self.received?(event) }
                }
                self.listen(to: socket, wasOpen: true)
            }
        }
    }

    func tell(_ message: some Encodable) {
        guard let data = try? JSONEncoder().encode(message) else { return }
        // A failure also ends `receive`, which is where it is dealt with.
        socket?.send(.string(String(decoding: data, as: UTF8.self))) { _ in }
    }

    /// The key stays with the daemon, whatever address it answers with.
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }

    func send(_ message: Message) async throws {
        _ = try await post("/api/show/send", message)
    }

    func writeDown(_ recording: Data) async throws -> String {
        struct Body: Encodable { let audio_base64: String; let mime_type = "audio/wav" }
        struct Answer: Decodable { let text: String? }
        // The daemon gives a long recording several minutes.
        let answer = try await post("/api/voice/transcribe", Body(audio_base64: recording.base64EncodedString()), patience: 600)
        return try JSONDecoder().decode(Answer.self, from: answer).text?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    }

    private func post(_ path: String, _ body: any Encodable, patience: TimeInterval = 30) async throws -> Data {
        var request = URLRequest(url: daemon.appendingPathComponent(path), timeoutInterval: patience)
        request.httpMethod = "POST"
        request.setValue(key, forHTTPHeaderField: "X-NB-Key")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        let encoder = JSONEncoder()
        encoder.outputFormatting = .withoutEscapingSlashes
        request.httpBody = try encoder.encode(body)
        let answer: (data: Data, response: URLResponse)
        do {
            answer = try await session.data(for: request)
        } catch {
            throw ClientError("NB Code didn't answer.")
        }
        let status = (answer.response as? HTTPURLResponse)?.statusCode ?? 0
        guard (200..<300).contains(status) else {
            struct Refusal: Decodable { let error: String }
            let why = (try? JSONDecoder().decode(Refusal.self, from: answer.data))?.error ?? "NB Code didn't take it."
            throw ClientError(why, isUnsure: status == 409)
        }
        return answer.data
    }
}

/// A picture that goes with the next message. Until then nobody but this program has it.
struct Attached {
    var id = UUID().uuidString
    let mark: Mark

    /// What an app calls the thing, or else its window.
    var name: String { [mark.thing, mark.window, mark.app].compactMap { $0 }.first { !$0.isEmpty } ?? "Picture" }

    var sent: SentMark {
        SentMark(picture: mark.picture, detail: mark.detail, app: mark.app, window: mark.window, url: mark.url, thing: mark.thing)
    }
}

/// A message as it was when the person pressed Send.
struct OnItsWay: Codable {
    let thread: String
    let words: String
    /// The ids of its pictures.
    let marks: [String]
}

/// Gives a repeat of the same message the same `client_id`, and any other message a new one.
struct Repeats: Codable {
    private struct Last: Codable {
        let thread: String
        let text: String
        let marks: [String]
        let id: String
    }

    private var last: Last?

    mutating func id(thread: String, text: String, marks: [String]) -> String {
        if let last, last.thread == thread, last.text == text, last.marks == marks { return last.id }
        let id = UUID().uuidString.lowercased()
        last = Last(thread: thread, text: text, marks: marks, id: id)
        return id
    }

    /// Saying the same thing again after it arrived is a new message.
    mutating func arrived() { last = nil }
}
