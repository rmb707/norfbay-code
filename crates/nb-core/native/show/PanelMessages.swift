// What was said, in the chat. A new line changes only the message it belongs to.

import AppKit
import ImageIO

class TopLeftView: NSView {
    override var isFlipped: Bool { true }
}

extension NSColor {
    /// Behind buttons, chips and code. A light veil on dark and a dark one on light.
    static let veil = byLook(light: NSColor(white: 0, alpha: 0.07), dark: NSColor(white: 1, alpha: 0.1))
    /// Behind the field.
    static let paper = byLook(light: NSColor(white: 1, alpha: 0.7), dark: NSColor(white: 0, alpha: 0.22))
    /// Behind the person's own words.
    static let own = NSColor(name: nil) { _ in .controlAccentColor.withAlphaComponent(0.2) }

    private static func byLook(light: NSColor, dark: NSColor) -> NSColor {
        NSColor(name: nil) { $0.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua ? dark : light }
    }
}

/// A layer whose colors follow light and dark.
class TintedView: TopLeftView {
    var fill: NSColor? { didSet { needsDisplay = true } }
    var edge: NSColor? { didSet { needsDisplay = true } }

    init(fill: NSColor? = nil, edge: NSColor? = nil, radius: CGFloat) {
        self.fill = fill
        self.edge = edge
        super.init(frame: .zero)
        wantsLayer = true
        layer?.cornerRadius = radius
        layer?.cornerCurve = .continuous
    }

    required init?(coder: NSCoder) { nil }

    override var wantsUpdateLayer: Bool { true }

    override func updateLayer() {
        layer?.backgroundColor = fill?.cgColor
        layer?.borderColor = edge?.cgColor
        layer?.borderWidth = edge == nil ? 0 : 1
    }
}

/// Uses the older text system, which measures exactly.
class ChatText: NSTextView {
    /// The view doesn't keep it alive by itself.
    private var kept: NSTextStorage?

    required override init(frame: NSRect, textContainer: NSTextContainer?) {
        super.init(frame: frame, textContainer: textContainer)
    }

    required init?(coder: NSCoder) { nil }

    static func make() -> Self {
        let container = NSTextContainer(size: CGSize(width: 100, height: CGFloat.greatestFiniteMagnitude))
        container.lineFragmentPadding = 0
        let layout = NSLayoutManager()
        layout.addTextContainer(container)
        let storage = NSTextStorage()
        storage.addLayoutManager(layout)
        let text = Self(frame: .zero, textContainer: container)
        text.kept = storage
        text.drawsBackground = false
        text.textContainerInset = .zero
        return text
    }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    /// Lays out only what changed, and says how high the text is.
    func height(within width: CGFloat) -> CGFloat {
        guard let layoutManager, let textContainer else { return 0 }
        if textContainer.size.width != width { textContainer.size = CGSize(width: width, height: .greatestFiniteMagnitude) }
        layoutManager.ensureLayout(for: textContainer)
        return ceil(layoutManager.usedRect(for: textContainer).maxY)
    }
}

/// Text that can be selected and has links. A click on it leaves the keyboard with the app below.
final class ReadText: ChatText {
    override var needsPanelToBecomeKey: Bool { false }
}

@MainActor final class MessageView: TopLeftView {
    private static let pictureHeight: CGFloat = 84
    private let isPerson: Bool
    private let bubble: TintedView
    private let words = ReadText.make()
    private var markdown: Markdown
    private var pictures: [NSView] = []
    private var paths: [String] = []
    private var shown: String?

    init(_ said: Said, font: NSFont) {
        isPerson = said.isPerson
        markdown = Markdown(font: font, color: .labelColor)
        bubble = TintedView(fill: isPerson ? .own : nil, radius: isPerson ? 12 : 0)
        super.init(frame: .zero)
        addSubview(bubble)
        bubble.addSubview(words)
        words.isEditable = false
        words.linkTextAttributes = [.foregroundColor: NSColor.linkColor, .cursor: NSCursor.pointingHand]
        words.setAccessibilityLabel(isPerson ? "You" : "Agent")
        show(said.text)
    }

    required init?(coder: NSCoder) { nil }

    func show(_ text: String) {
        guard text != shown, let storage = words.textStorage else { return }
        shown = text
        // Only the person's own pictures are shown: a path in an agent's text could be any file.
        let parts = isPerson ? Markdown.sent(text) : (text: text, paths: [])
        markdown.write(parts.text, into: storage)
        if parts.paths != paths {
            paths = parts.paths
            pictures.forEach { $0.removeFromSuperview() }
            pictures = paths.prefix(8).map(picture)
        }
    }

    private func picture(_ path: String) -> NSView {
        let view = NSView()
        view.wantsLayer = true
        view.layer?.cornerRadius = 8
        view.layer?.masksToBounds = true
        view.layer?.contentsGravity = .resizeAspectFill
        view.setAccessibilityElement(true)
        view.setAccessibilityRole(.image)
        view.setAccessibilityLabel("Picture you sent")
        addSubview(view)
        Task { [weak view] in
            let small = await Task.detached(priority: .userInitiated) { Thumbnail.of(path: path, pixels: 400) }.value
            view?.layer?.contents = small
        }
        return view
    }

    /// Lays itself out and returns its height.
    func fit(_ width: CGFloat) -> CGFloat {
        var y: CGFloat = 0
        // Two in a row, on the person's side.
        let pictureWidth = floor(width * 0.42)
        for (index, picture) in pictures.enumerated() {
            let inRow = index % 2
            let alone = inRow == 0 && index == pictures.count - 1
            let x = width - pictureWidth * (inRow == 0 && !alone ? 2 : 1) - (inRow == 0 && !alone ? 6 : 0)
            picture.frame = CGRect(x: x, y: y, width: pictureWidth, height: Self.pictureHeight)
            if inRow == 1 || alone { y += Self.pictureHeight + 6 }
        }
        guard let text = words.textStorage, text.length > 0 else {
            bubble.isHidden = true
            return max(0, y - 6)
        }
        bubble.isHidden = false
        guard isPerson else {
            bubble.frame = CGRect(x: 0, y: y, width: width, height: words.height(within: width))
            words.frame = bubble.bounds
            return bubble.frame.maxY
        }
        // As wide as its longest line.
        let most = floor(width * 0.86) - 20
        let long = text.boundingRect(with: CGSize(width: most, height: .greatestFiniteMagnitude), options: .usesLineFragmentOrigin).width
        let wide = min(ceil(long) + 1, most)
        let height = words.height(within: wide)
        bubble.frame = CGRect(x: width - wide - 20, y: y, width: wide + 20, height: height + 12)
        words.frame = CGRect(x: 10, y: 6, width: wide, height: height)
        return bubble.frame.maxY
    }
}

enum Thumbnail {
    static func of(path: String, pixels: Int) -> CGImage? {
        CGImageSourceCreateWithURL(URL(fileURLWithPath: path) as CFURL, nil).flatMap { of($0, pixels) }
    }

    /// Reads a picture no larger than it is needed.
    static func of(_ source: CGImageSource, _ pixels: Int) -> CGImage? {
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: pixels,
        ]
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
    }
}

@MainActor final class MessageList: NSScrollView {
    static let most = 40
    private static let space: CGFloat = 12
    private let page = TopLeftView()
    private var views: [(id: String, view: MessageView)] = []
    private let font: NSFont

    init(font: NSFont) {
        self.font = font
        super.init(frame: .zero)
        drawsBackground = false
        hasVerticalScroller = true
        autohidesScrollers = true
        scrollerStyle = .overlay
        documentView = page
        page.setAccessibilityElement(true)
        page.setAccessibilityRole(.list)
        page.setAccessibilityLabel("Messages")
    }

    required init?(coder: NSCoder) { nil }

    var contentHeight: CGFloat { page.frame.height }

    func show(_ said: Said) {
        let follows = isAtEnd
        let index: Int
        if let known = views.lastIndex(where: { $0.id == said.message_id }) {
            index = known
            views[index].view.show(said.text)
        } else {
            let view = MessageView(said, font: font)
            page.addSubview(view)
            views.append((said.message_id, view))
            if views.count > Self.most { views.removeFirst().view.removeFromSuperview() }
            index = views.count == Self.most ? 0 : views.count - 1
        }
        place(from: index)
        if follows { scrollToEnd() }
    }

    func clear() {
        views.forEach { $0.view.removeFromSuperview() }
        views = []
        place(from: 0)
    }

    /// The ones before `first` stay where they are.
    private func place(from first: Int) {
        let width = frame.width
        guard width > 0 else { return }
        var y = first == 0 ? 0 : views[first - 1].view.frame.maxY + Self.space
        for (_, view) in views[first...] {
            // Only the changed one is measured again, the others know their height.
            view.frame = CGRect(x: 0, y: y, width: width, height: view.fit(width))
            y = view.frame.maxY + Self.space
        }
        page.frame = CGRect(x: 0, y: 0, width: width, height: views.isEmpty ? 0 : y - Self.space)
    }

    private var isAtEnd: Bool { contentView.bounds.maxY >= page.frame.height - 24 }

    func scrollToEnd() {
        contentView.scroll(to: CGPoint(x: 0, y: max(0, page.frame.height - contentView.bounds.height)))
        reflectScrolledClipView(contentView)
    }

    override func setFrameSize(_ size: NSSize) {
        let follows = isAtEnd
        let isNewWidth = size.width != frame.width
        super.setFrameSize(size)
        if isNewWidth { place(from: 0) }
        if follows { scrollToEnd() }
    }
}
