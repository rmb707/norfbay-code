// The little Markdown that a chat needs: bold, italic, code, links, lists, quotes and titles.

import AppKit

/// Writes a growing answer into a text. Lines that are complete stay as they are, so a long one costs no more than a short one.
struct Markdown {
    let font: NSFont
    let color: NSColor

    private struct Place {
        /// The box of the code that is still open.
        var code: NSTextBlock?
        var afterGap = false
    }
    private var settled = ""
    private var settledLength = 0
    private var place = Place()

    init(font: NSFont, color: NSColor) {
        self.font = font
        self.color = color
    }

    mutating func write(_ text: String, into target: NSMutableAttributedString) {
        if !text.hasPrefix(settled) { (settled, settledLength, place) = ("", 0, Place()) }
        target.beginEditing()
        defer { target.endEditing() }
        target.deleteCharacters(in: NSRange(location: settledLength, length: target.length - settledLength))
        let rest = text.dropFirst(settled.count)
        guard let end = rest.lastIndex(where: \.isNewline) else {
            var open = place
            return add(rest, to: target, &open)
        }
        for line in rest[..<end].split(omittingEmptySubsequences: false, whereSeparator: \.isNewline) { add(line, to: target, &place) }
        settled = String(text[...end])
        settledLength = target.length
        var open = place
        add(rest[rest.index(after: end)...], to: target, &open)
    }

    private func add(_ line: Substring, to target: NSMutableAttributedString, _ place: inout Place) {
        let bare = line.trimmingCharacters(in: .whitespaces)
        if bare.hasPrefix("```") || bare.hasPrefix("~~~") {
            place.code = place.code == nil ? Self.box() : nil
            place.afterGap = true
            return
        }
        if place.code == nil && (bare.isEmpty || ["---", "***", "___"].contains(bare)) {
            place.afterGap = true
            return
        }
        let style = NSMutableParagraphStyle()
        style.lineSpacing = 1.5
        style.paragraphSpacingBefore = place.afterGap ? font.pointSize * 0.6 : 2
        place.afterGap = false
        let written: NSMutableAttributedString
        if let code = place.code {
            style.textBlocks = [code]
            style.paragraphSpacingBefore = 0
            written = NSMutableAttributedString(string: String(line), attributes: [.font: mono, .foregroundColor: color])
        } else {
            written = words(line, bare, style)
        }
        if target.length > 0 {
            // A line's end belongs to the paragraph before it, but not to a link or code at its end.
            var ending = target.attributes(at: target.length - 1, effectiveRange: nil)
            (ending[.link], ending[.backgroundColor]) = (nil, nil)
            target.append(NSAttributedString(string: "\n", attributes: ending))
        }
        written.addAttribute(.paragraphStyle, value: style, range: NSRange(location: 0, length: written.length))
        target.append(written)
    }

    private func words(_ line: Substring, _ bare: String, _ style: NSMutableParagraphStyle) -> NSMutableAttributedString {
        let depth = CGFloat(min(line.prefix { $0 == " " || $0 == "\t" }.count / 2, 4)) * font.pointSize
        if let title = bare.firstMatch(of: #/^#{1,6}\s+(.+?)\s*#*$/#) {
            return inline(String(title.1), NSFontManager.shared.convert(font, toHaveTrait: .boldFontMask), color)
        }
        if let quote = bare.firstMatch(of: #/^>\s?(.*)$/#) {
            (style.firstLineHeadIndent, style.headIndent) = (font.pointSize * 0.8, font.pointSize * 0.8)
            return inline(String(quote.1), font, .secondaryLabelColor)
        }
        if let item = bare.firstMatch(of: #/^([-*+]|\d{1,3}[.)])\s+(.*)$/#) {
            let sign = item.1.first?.isNumber == true ? String(item.1) : "•"
            let indent = depth + font.pointSize * (sign == "•" ? 1.1 : 1.7)
            (style.firstLineHeadIndent, style.headIndent) = (depth, indent)
            style.tabStops = [NSTextTab(textAlignment: .left, location: indent)]
            let text = NSMutableAttributedString(string: sign + "\t", attributes: [.font: font, .foregroundColor: color])
            text.append(inline(String(item.2), font, color))
            return text
        }
        return inline(bare, font, color)
    }

    private var mono: NSFont { .monospacedSystemFont(ofSize: font.pointSize * 0.9, weight: .regular) }

    private func inline(_ text: String, _ font: NSFont, _ color: NSColor) -> NSMutableAttributedString {
        let plain: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: color]
        // Nothing to find in most lines.
        guard text.contains(where: { "*_`[<~\\!&".contains($0) }) || text.contains("http") else {
            return NSMutableAttributedString(string: text, attributes: plain)
        }
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace,
                                                              failurePolicy: .returnPartiallyParsedIfPossible)
        guard let parsed = try? AttributedString(markdown: text, options: options) else {
            return NSMutableAttributedString(string: text, attributes: plain)
        }
        let result = NSMutableAttributedString()
        for run in parsed.runs {
            var look = plain
            let intent = run.inlinePresentationIntent ?? []
            if intent.contains(.stronglyEmphasized) { look[.font] = NSFontManager.shared.convert(font, toHaveTrait: .boldFontMask) }
            if intent.contains(.emphasized) { look[.font] = NSFontManager.shared.convert(look[.font] as! NSFont, toHaveTrait: .italicFontMask) }
            if intent.contains(.strikethrough) { look[.strikethroughStyle] = NSUnderlineStyle.single.rawValue }
            if intent.contains(.code) {
                look[.font] = mono
                look[.backgroundColor] = NSColor.veil
            }
            if let link = run.link, Self.opens(link) { look[.link] = link }
            result.append(NSAttributedString(string: String(parsed[run.range].characters), attributes: look))
        }
        addBareLinks(to: result)
        return result
    }

    private static let addresses = try? NSDataDetector(types: NSTextCheckingResult.CheckingType.link.rawValue)

    private func addBareLinks(to text: NSMutableAttributedString) {
        guard text.string.contains("http") else { return }
        for match in Self.addresses?.matches(in: text.string, range: NSRange(location: 0, length: text.length)) ?? [] {
            guard let link = match.url, Self.opens(link), text.attribute(.link, at: match.range.location, effectiveRange: nil) == nil else { continue }
            text.addAttribute(.link, value: link, range: match.range)
        }
    }

    /// An agent's text can come from anywhere, so a click opens only what a browser opens, and never a file or a program.
    static func opens(_ link: URL) -> Bool {
        ["http", "https"].contains(link.scheme?.lowercased())
    }

    private static func box() -> NSTextBlock {
        let box = NSTextBlock()
        box.backgroundColor = .veil
        box.setContentWidth(100, type: .percentageValueType)
        box.setWidth(6, type: .absoluteValueType, for: .padding)
        return box
    }

    /// The line that `show.rs` puts above what the message says about its pictures. The person sees the pictures instead.
    private static let shown = "Shown on the screen ("

    /// The person's own words, and the pictures that went with them.
    static func sent(_ text: String) -> (text: String, paths: [String]) {
        guard text.contains("](/") else { return (text, []) }
        var paths: [String] = []
        var kept: [Substring] = []
        var isAbout = false
        for line in text.split(omittingEmptySubsequences: false, whereSeparator: \.isNewline) {
            if let picture = line.trimmingCharacters(in: .whitespaces).firstMatch(of: #/^!\[([^\]]*)\]\(<?(\/[^)>]+)>?\)$/#) {
                // The close up is part of the picture before it.
                if !picture.1.hasSuffix("close up") { paths.append(String(picture.2).removingPercentEncoding ?? String(picture.2)) }
            } else {
                isAbout = isAbout || line.hasPrefix(shown)
                if !isAbout { kept.append(line) }
            }
        }
        return (kept.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines), paths)
    }
}
