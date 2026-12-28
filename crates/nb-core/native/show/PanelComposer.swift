// The lower part of the chat: what it does now, notices, pictures, the field and its buttons.

import AppKit

/// Everything a person can do in the chat.
@MainActor protocol ChatActions: AnyObject {
    func send()
    func show()
    func dictate()
    func stop()
    func close()
    func choose(_ thread: ShowThread)
    func openThread()
    func remove(_ mark: String)
    func add(pictures: [Data])
    func zoom(_ step: Int)
}

/// Says something the person has to know, with at most one thing to do about it.
struct Notice {
    let text: String
    var button: String?
    var action: () -> Void = {}
}

/// Works in a chat that doesn't have the keyboard, and Tab always reaches it.
class ChatButton: NSButton {
    private var press: () -> Void = {}
    private var isOver = false { didSet { needsDisplay = true } }
    var fill: NSColor? { didSet { needsDisplay = true } }

    convenience init(symbol: String? = nil, title: String = "", label: String, font: NSFont, press: @escaping () -> Void) {
        self.init(frame: .zero)
        self.press = press
        self.font = font
        isBordered = false
        imagePosition = title.isEmpty ? .imageOnly : .imageLeading
        imageHugsTitle = true
        focusRingType = .exterior
        target = self
        action = #selector(pressed)
        contentTintColor = .labelColor
        set(symbol: symbol, title: title, label: label)
    }

    func set(symbol: String?, title: String = "", label: String) {
        self.title = title
        image = symbol.flatMap { NSImage(systemSymbolName: $0, accessibilityDescription: nil) }?
            .withSymbolConfiguration(.init(pointSize: font?.pointSize ?? 13, weight: .medium))
        setAccessibilityLabel(label)
        toolTip = label
    }

    @objc private func pressed() { press() }

    override var canBecomeKeyView: Bool { isEnabled && !isHiddenOrHasHiddenAncestor }
    override var acceptsFirstResponder: Bool { isEnabled }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    // Return presses the focused button, as Space does.
    override func keyDown(with event: NSEvent) {
        event.keyCode == 36 ? performClick(nil) : super.keyDown(with: event)
    }
    override func drawFocusRingMask() { NSBezierPath(roundedRect: bounds, xRadius: corner, yRadius: corner).fill() }
    override var focusRingMaskBounds: NSRect { bounds }

    private var corner: CGFloat { min(bounds.height / 2, 14) }

    override func draw(_ dirtyRect: NSRect) {
        let shape = NSBezierPath(roundedRect: bounds, xRadius: corner, yRadius: corner)
        if let fill {
            fill.setFill()
            shape.fill()
        }
        if isOver && isEnabled {
            NSColor.veil.setFill()
            shape.fill()
        }
        super.draw(dirtyRect)
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(rect: bounds, options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect], owner: self))
    }

    override func mouseEntered(with event: NSEvent) { isOver = true }
    override func mouseExited(with event: NSEvent) { isOver = false }
}

func label(_ text: String, _ font: NSFont, _ color: NSColor = .labelColor, lines: Int = 1) -> NSTextField {
    let label = NSTextField(wrappingLabelWithString: text)
    label.font = font
    label.textColor = color
    label.isSelectable = false
    label.maximumNumberOfLines = lines
    label.lineBreakMode = lines == 1 ? .byTruncatingTail : .byWordWrapping
    return label
}

/// Three dots that breathe. macOS draws them, so this program sleeps meanwhile.
final class WorkingDots: NSView {
    private let dots = (0..<3).map { _ in CALayer() }

    var isMoving = false {
        didSet { if isMoving != oldValue { isMoving ? move() : dots.forEach { $0.removeAllAnimations() } } }
    }

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        for (index, dot) in dots.enumerated() {
            dot.frame = CGRect(x: CGFloat(index) * 6, y: 0, width: 4, height: 4)
            dot.cornerRadius = 2
            layer?.addSublayer(dot)
        }
    }

    required init?(coder: NSCoder) { nil }

    override var wantsUpdateLayer: Bool { true }
    override func updateLayer() { dots.forEach { $0.backgroundColor = NSColor.controlAccentColor.cgColor } }

    private func move() {
        guard !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion else { return }
        for (index, dot) in dots.enumerated() {
            let breath = CAKeyframeAnimation(keyPath: "opacity")
            breath.values = [1, 0.25, 0.25, 1]
            breath.keyTimes = [0, 0.4, 0.6, 1]
            breath.duration = 1.4
            breath.beginTime = CACurrentMediaTime() - 1.4 + Double(index) * 0.2
            breath.repeatCount = .infinity
            breath.preferredFrameRateRange = CAFrameRateRange(minimum: 8, maximum: 24, preferred: 15)
            dot.add(breath, forKey: "breath")
        }
    }
}

final class ComposerField: ChatText {
    weak var actions: ChatActions?
    var placeholder = "" {
        didSet {
            setAccessibilityPlaceholderValue(placeholder)
            needsDisplay = true
        }
    }

    func setUp(font: NSFont, _ actions: ChatActions) {
        self.actions = actions
        self.font = font
        textColor = .labelColor
        isRichText = false
        allowsUndo = true
        isAutomaticQuoteSubstitutionEnabled = false
        isAutomaticDashSubstitutionEnabled = false
        setAccessibilityLabel("Message")
    }

    override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)
        guard string.isEmpty, !hasMarkedText() else { return }
        placeholder.draw(at: .zero, withAttributes: [.font: font ?? .systemFont(ofSize: 13), .foregroundColor: NSColor.placeholderTextColor])
    }

    override func setMarkedText(_ string: Any, selectedRange: NSRange, replacementRange: NSRange) {
        super.setMarkedText(string, selectedRange: selectedRange, replacementRange: replacementRange)
        needsDisplay = true
    }

    override func doCommand(by selector: Selector) {
        switch selector {
        case #selector(insertNewline(_:)):
            NSApp.currentEvent?.modifierFlags.contains(.shift) == true ? insertNewlineIgnoringFieldEditor(nil) : actions?.send()
        case #selector(insertTab(_:)): window?.selectNextKeyView(self)
        case #selector(insertBacktab(_:)): window?.selectPreviousKeyView(self)
        case #selector(cancelOperation(_:)): actions?.close()
        default: super.doCommand(by: selector)
        }
    }

    override func paste(_ sender: Any?) {
        let pictures = Pictures.on(.general)
        pictures.isEmpty ? pasteAsPlainText(sender) : actions?.add(pictures: pictures)
    }

    // The whole chat takes pictures. This would write the path of a file into the text.
    override func updateDragTypeRegistration() {}
}

enum Pictures {
    static let types: [NSPasteboard.PasteboardType] = [.fileURL, .png, .tiff]

    /// Text that also comes as a picture, as from a spreadsheet, is meant as text.
    static func on(_ board: NSPasteboard) -> [Data] {
        let only: [NSPasteboard.ReadingOptionKey: Any] = [.urlReadingFileURLsOnly: true, .urlReadingContentsConformToTypes: ["public.image"]]
        if let files = board.readObjects(forClasses: [NSURL.self], options: only) as? [URL], !files.isEmpty {
            return files.prefix(8).compactMap { try? Data(contentsOf: $0, options: .mappedIfSafe) }
        }
        if board.availableType(from: [.string]) != nil { return [] }
        return (board.data(forType: .png) ?? board.data(forType: .tiff)).map { [$0] } ?? []
    }

    static func mark(from data: Data) -> Mark? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
              let image = Thumbnail.of(source, 1600), let small = Thumbnail.of(source, 144),
              let jpeg = NSBitmapImageRep(cgImage: image).representation(using: .jpeg, properties: [.compressionFactor: 0.85]) else { return nil }
        return Mark(picture: jpeg, detail: nil, thumbnail: NSImage(cgImage: small, size: .zero), app: "", window: "", url: nil, thing: nil)
    }
}

extension Mark {
    /// One that the process before this one had.
    init?(_ sent: SentMark) {
        guard let source = CGImageSourceCreateWithData(sent.picture as CFData, nil), let small = Thumbnail.of(source, 144) else { return nil }
        self.init(picture: sent.picture, detail: sent.detail, thumbnail: NSImage(cgImage: small, size: .zero),
                  app: sent.app, window: sent.window, url: sent.url, thing: sent.thing)
    }
}

final class ChipView: TintedView {
    private let picture = NSImageView()
    private let name: NSTextField
    private let remove: ChatButton

    init(_ mark: Attached, font: NSFont, remove action: @escaping () -> Void) {
        name = label(mark.name, font)
        remove = ChatButton(symbol: "xmark", label: "Remove \(mark.name)", font: .systemFont(ofSize: font.pointSize * 0.75), press: action)
        super.init(fill: .veil, radius: 8)
        picture.image = mark.mark.thumbnail
        picture.imageScaling = .scaleProportionallyUpOrDown
        picture.wantsLayer = true
        picture.layer?.cornerRadius = 4
        picture.layer?.masksToBounds = true
        picture.setAccessibilityElement(false)
        toolTip = mark.mark.app.isEmpty ? mark.name : "\(mark.name), \(mark.mark.app)"
        [picture, name, remove].forEach(addSubview)
        setAccessibilityElement(true)
        setAccessibilityRole(.group)
        setAccessibilityLabel("Picture: \(mark.name)")
    }

    required init?(coder: NSCoder) { nil }

    func wanted(_ height: CGFloat) -> CGFloat { height * 2.3 + ceil(name.intrinsicContentSize.width) + 6 }

    override func layout() {
        super.layout()
        let height = bounds.height
        picture.frame = CGRect(x: 4, y: 4, width: (height - 8) * 1.3, height: height - 8)
        remove.frame = CGRect(x: bounds.width - height + 4, y: 4, width: height - 8, height: height - 8)
        let text = name.intrinsicContentSize.height
        name.frame = CGRect(x: picture.frame.maxX + 6, y: (height - text) / 2, width: remove.frame.minX - picture.frame.maxX - 8, height: text)
    }
}

/// The rounded box with the pictures, the field and the buttons.
@MainActor final class Composer: TintedView, NSTextViewDelegate {
    let field = ComposerField.make()
    private let scroll = NSScrollView()
    private var chips: [ChipView] = []
    private let showButton: ChatButton
    private let micButton: ChatButton
    private let stopButton: ChatButton
    private let sendButton: ChatButton
    private let small: NSFont
    private let line: CGFloat
    private weak var actions: ChatActions?
    private var shortcut = ""
    private var isDrawing = false
    /// The height may have changed.
    var resized: () -> Void = {}

    init(font: NSFont, small: NSFont, _ actions: ChatActions) {
        self.small = small
        self.actions = actions
        line = NSLayoutManager().defaultLineHeight(for: font)
        showButton = ChatButton(symbol: "scribble.variable", title: "Show", label: "Show", font: small) { [weak actions] in actions?.show() }
        micButton = ChatButton(symbol: "mic", label: "Dictate", font: font) { [weak actions] in actions?.dictate() }
        stopButton = ChatButton(symbol: "stop.fill", label: "Stop the agent", font: small) { [weak actions] in actions?.stop() }
        sendButton = ChatButton(symbol: "arrow.up", label: "Send", font: font) { [weak actions] in actions?.send() }
        super.init(fill: .paper, edge: .separatorColor, radius: 11)
        field.setUp(font: font, actions)
        field.delegate = self
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.scrollerStyle = .overlay
        scroll.documentView = field
        showButton.fill = .veil
        stopButton.fill = .veil
        [scroll, showButton, micButton, stopButton, sendButton].forEach(addSubview)
        stopButton.isHidden = true
        update()
    }

    required init?(coder: NSCoder) { nil }

    func textDidChange(_ notification: Notification) {
        update()
        resized()
    }

    var isSending = false { didSet { update() } }
    var isWorking = false { didSet { stopButton.isHidden = !isWorking; needsLayout = true } }

    /// Send is there only when there is something to send.
    private func update() {
        field.isEditable = !isSending
        field.alphaValue = isSending ? 0.5 : 1
        let can = !isSending && (!chips.isEmpty || !field.string.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        sendButton.isEnabled = can
        sendButton.fill = can ? .controlAccentColor : .veil
        sendButton.contentTintColor = can ? .white : .tertiaryLabelColor
    }

    func set(voice: Voice.State) {
        let isOn = voice == .listening
        micButton.set(symbol: isOn ? "checkmark" : "mic", label: isOn ? "Write down what you said" : "Dictate")
        micButton.fill = isOn ? .systemRed : nil
        micButton.contentTintColor = isOn ? .white : .labelColor
        micButton.isEnabled = voice == .off || isOn
        field.placeholder = isOn ? "Listening" : voice == .writing ? "Writing it down" : "Message"
    }

    func set(shortcut: String, isDrawing: Bool) {
        (self.shortcut, self.isDrawing) = (shortcut, isDrawing)
        updateShow()
    }

    private func updateShow() {
        let full = chips.count >= ShowApp.mostMarks && !isDrawing
        showButton.isEnabled = !full
        let why = full ? "A message takes \(ShowApp.mostMarks) pictures" : isDrawing ? "Cancel" : "Draw around something"
        showButton.set(symbol: isDrawing ? "xmark" : "scribble.variable", title: isDrawing ? "Cancel" : "Show",
                       label: shortcut.isEmpty || full ? why : "\(why) (\(shortcut))")
        needsLayout = true
    }

    func set(marks: [Attached]) {
        chips.forEach { $0.removeFromSuperview() }
        chips = marks.map { mark in ChipView(mark, font: small) { [weak actions] in actions?.remove(mark.id) } }
        chips.forEach { addSubview($0) }
        updateShow()
        update()
    }

    private var chipHeight: CGFloat { ceil(small.pointSize * 2.4) }
    private var button: CGFloat { ceil(line * 1.65) }

    /// Lays itself out and returns its height.
    func fit(_ width: CGFloat) -> CGFloat {
        let pad: CGFloat = 8
        let inner = width - pad * 2
        var y = pad
        var x = pad
        for chip in chips {
            // Two always fit beside each other.
            let wide = min(chip.wanted(chipHeight), chips.count == 1 ? inner : (inner - 6) / 2)
            if x + wide > width - pad { (x, y) = (pad, y + chipHeight + 6) }
            chip.frame = CGRect(x: x, y: y, width: wide, height: chipHeight)
            x += wide + 6
        }
        if !chips.isEmpty { y += chipHeight + 8 }
        let text = max(line, field.height(within: inner - 4))
        let seen = min(text, line * 5)
        scroll.frame = CGRect(x: pad + 2, y: y + 1, width: inner - 4, height: seen)
        field.frame = CGRect(x: 0, y: 0, width: inner - 4, height: text)
        y = scroll.frame.maxY + 7
        showButton.frame = CGRect(x: pad - 2, y: y, width: showButton.intrinsicContentSize.width + 18, height: button)
        sendButton.frame = CGRect(x: width - pad + 2 - button, y: y, width: button, height: button)
        micButton.frame = sendButton.frame.offsetBy(dx: -(button + 4) * (isWorking ? 2 : 1), dy: 0)
        stopButton.frame = sendButton.frame.offsetBy(dx: -(button + 4), dy: 0)
        return y + button + 6
    }
}

/// One line about the agent, or a notice.
@MainActor final class NoticeView: TopLeftView {
    private let words: NSTextField
    private var button: ChatButton?
    private let font: NSFont

    init(_ notice: Notice, font: NSFont) {
        self.font = font
        words = label(notice.text, font, .secondaryLabelColor, lines: 6)
        super.init(frame: .zero)
        addSubview(words)
        if let title = notice.button {
            let button = ChatButton(title: title, label: title, font: font, press: notice.action)
            button.fill = .veil
            addSubview(button)
            self.button = button
        }
    }

    required init?(coder: NSCoder) { nil }

    func fit(_ width: CGFloat) -> CGFloat {
        let size = button.map { CGSize(width: $0.intrinsicContentSize.width + 20, height: ceil(font.pointSize * 2)) } ?? .zero
        let beside = width - (button == nil ? 0 : size.width + 10)
        words.preferredMaxLayoutWidth = beside
        let text = words.sizeThatFits(CGSize(width: beside, height: .greatestFiniteMagnitude)).height
        let height = max(text, size.height)
        words.frame = CGRect(x: 0, y: (height - text) / 2, width: beside, height: text)
        button?.frame = CGRect(x: width - size.width, y: (height - size.height) / 2, width: size.width, height: size.height)
        return height
    }
}
