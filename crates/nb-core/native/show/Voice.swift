// Dictation. The microphone is on only while the button is, and what it hears stays in memory until it is written down.

import AVFoundation

/// 16 kHz, one channel, 16 bit: what the speech recognizer reads without converting.
enum Wav {
    static let rate = 16_000
    /// As much as fits in one request to the daemon.
    static let longest = 600 * rate * 2
    /// Less than this is a tap and not speech.
    static let shortest = rate * 2 * 3 / 10

    static func file(_ samples: Data) -> Data {
        func bytes<T: FixedWidthInteger>(_ value: T) -> Data { withUnsafeBytes(of: value.littleEndian) { Data($0) } }
        var file = Data("RIFF".utf8) + bytes(UInt32(36 + samples.count)) + Data("WAVEfmt ".utf8)
        file += bytes(UInt32(16)) + bytes(UInt16(1)) + bytes(UInt16(1)) + bytes(UInt32(rate)) + bytes(UInt32(rate * 2))
        file += bytes(UInt16(2)) + bytes(UInt16(16)) + Data("data".utf8) + bytes(UInt32(samples.count))
        return file + samples
    }
}

/// Turns what the microphone gives into samples of `Wav`. Used on the audio thread, and read on the main one.
final class Samples: @unchecked Sendable {
    private static let format = AVAudioFormat(commonFormat: .pcmFormatInt16, sampleRate: Double(Wav.rate), channels: 1, interleaved: true)!
    private let lock = NSLock()
    private var converter: AVAudioConverter?
    private var heard = Data()

    /// False once it is full.
    func add(_ buffer: AVAudioPCMBuffer) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        if converter?.inputFormat != buffer.format { converter = AVAudioConverter(from: buffer.format, to: Self.format) }
        let room = AVAudioFrameCount(Double(buffer.frameLength) * Self.format.sampleRate / buffer.format.sampleRate) + 64
        guard let converter, let out = AVAudioPCMBuffer(pcmFormat: Self.format, frameCapacity: room) else { return true }
        var given = false
        converter.convert(to: out, error: nil) { _, status in
            status.pointee = given ? .noDataNow : .haveData
            defer { given = true }
            return given ? nil : buffer
        }
        if let samples = out.int16ChannelData { heard.append(UnsafeBufferPointer(start: samples[0], count: Int(out.frameLength))) }
        return heard.count < Wav.longest
    }

    var all: Data {
        lock.lock()
        defer { lock.unlock() }
        return heard
    }
}

/// The microphone while it is on.
class Microphone {
    let engine = AVAudioEngine()
    let samples = Samples()
    private let ended: @Sendable () -> Void
    private var changed: NSObjectProtocol?

    /// `ended` is called on the main thread, when the recording can't get longer or the microphone went away.
    init?(ended: @escaping @Sendable () -> Void) {
        self.ended = ended
        guard open() else {
            shut()
            return nil
        }
        // It comes on a thread of the engine, which waits for the answer and can't be started from there.
        changed = NotificationCenter.default.addObserver(forName: .AVAudioEngineConfigurationChange, object: engine, queue: nil) { [weak self] _ in
            DispatchQueue.main.async { self?.goOn() }
        }
    }

    /// Bluetooth headphones change their format when their microphone turns on, and macOS stops the engine for that.
    private func goOn() {
        guard changed != nil, !engine.isRunning else { return }
        shut()
        if !open() { ended() }
    }

    func open() -> Bool {
        let input = engine.inputNode
        let format = input.outputFormat(forBus: 0)
        guard format.sampleRate > 0, format.channelCount > 0 else { return false }
        input.installTap(onBus: 0, bufferSize: 4096, format: nil) { [samples, ended] buffer, _ in
            if !samples.add(buffer) { DispatchQueue.main.async(execute: ended) }
        }
        engine.prepare()
        return (try? engine.start()) != nil
    }

    func shut() {
        engine.inputNode.removeTap(onBus: 0)
        engine.stop()
    }

    func stop() -> Data {
        changed.map(NotificationCenter.default.removeObserver)
        changed = nil
        shut()
        return samples.all
    }
}

@MainActor class Voice {
    enum State { case off, asking, listening, writing }
    enum Refusal: Error {
        case notAllowed, noMicrophone, tooShort
    }

    private(set) var state = State.off { didSet { changed(state) } }
    private let changed: (State) -> Void
    private(set) var microphone: Microphone?
    /// What was said and is not written down yet.
    private var recordings: [Data] = []

    init(changed: @escaping (State) -> Void) {
        self.changed = changed
    }

    var mayListen: Bool { AVCaptureDevice.authorizationStatus(for: .audio) == .authorized }
    func ask(_ answer: @escaping @Sendable (Bool) -> Void) { AVCaptureDevice.requestAccess(for: .audio, completionHandler: answer) }
    func newMicrophone(ended: @escaping @Sendable () -> Void) -> Microphone? { Microphone(ended: ended) }

    /// Asks macOS for the microphone the first time, because the person has just pressed its button. Nil is a yes.
    func start(answer: @escaping (Refusal?) -> Void, ended: @escaping () -> Void) {
        guard state == .off else { return }
        state = .asking
        ask { @Sendable allowed in
            DispatchQueue.main.async { MainActor.assumeIsolated {
                guard self.state == .asking else { return }
                if allowed {
                    self.microphone = self.newMicrophone { MainActor.assumeIsolated { if self.state == .listening { ended() } } }
                }
                self.state = self.microphone == nil ? .off : .listening
                answer(!allowed ? .notAllowed : self.microphone == nil ? .noMicrophone : nil)
            } }
        }
    }

    func stopAsking() {
        if state == .asking { state = .off }
    }

    /// Turns the microphone off and has the recording written down.
    func finish(_ write: @escaping (Data) async throws -> String, done: @escaping (Result<String, Error>) -> Void) {
        guard state == .listening, let samples = microphone?.stop() else { return }
        microphone = nil
        state = .off
        guard samples.count >= Wav.shortest else { return done(.failure(Refusal.tooShort)) }
        recordings.append(samples)
        writeDown(write, done: done)
    }

    /// What can't be written down stays, for another try.
    func writeDown(_ write: @escaping (Data) async throws -> String, done: @escaping (Result<String, Error>) -> Void) {
        guard state == .off, !recordings.isEmpty else { return }
        state = .writing
        Task {
            var failure: Error?
            for recording in recordings {
                do {
                    let text = try await write(Wav.file(recording))
                    recordings.removeAll { $0 == recording }
                    done(.success(text))
                } catch {
                    failure = error
                }
            }
            state = .off
            failure.map { done(.failure($0)) }
        }
    }

    /// For the next process, with what the microphone has heard so far.
    var unwritten: [Data] { recordings + [microphone?.samples.all].compactMap { $0 }.filter { $0.count >= Wav.shortest } }

    func keep(_ recordings: [Data]) { self.recordings += recordings }
}
