// Where the chat is on the screens. AppKit's coordinates: the origin is at the bottom left of the main screen.

import AppKit

enum Placement {
    static let gap: CGFloat = 24
    static let margin: CGFloat = 8

    /// Beside the mouse, on the side with room for it.
    static func near(_ mouse: CGPoint, _ size: CGSize, in screen: CGRect) -> CGPoint {
        let right = mouse.x + gap
        let left = right + size.width + margin > screen.maxX ? mouse.x - gap - size.width : right
        return CGPoint(x: left, y: mouse.y + size.height / 3)
    }

    /// `topLeft` is where it wants to be. It grows down from there, and moves up only when the screen ends.
    static func frame(_ topLeft: CGPoint, _ size: CGSize, in screen: CGRect) -> CGRect {
        let room = screen.insetBy(dx: margin, dy: margin)
        let x = max(room.minX, min(topLeft.x, room.maxX - size.width))
        // The head matters most when a screen is too small.
        let top = min(room.maxY, max(topLeft.y, room.minY + size.height))
        return CGRect(x: x, y: top - size.height, width: size.width, height: size.height)
    }

    static func screen(at point: CGPoint, of frames: [CGRect]) -> Int? {
        frames.firstIndex { NSMouseInRect(point, $0, false) } ?? frames.indices.min { away(point, frames[$0]) < away(point, frames[$1]) }
    }

    private static func away(_ point: CGPoint, _ frame: CGRect) -> CGFloat {
        hypot(max(frame.minX - point.x, 0, point.x - frame.maxX), max(frame.minY - point.y, 0, point.y - frame.maxY))
    }
}

/// Where the person put the chat on each screen, from that screen's top left.
struct Places {
    private static let key = "chat places"
    let defaults: UserDefaults

    func place(on screen: String, _ area: CGRect) -> CGPoint? {
        guard let kept = defaults.dictionary(forKey: Self.key)?[screen] as? [Double], kept.count == 2 else { return nil }
        return CGPoint(x: area.minX + kept[0], y: area.maxY - kept[1])
    }

    func keep(_ topLeft: CGPoint, on screen: String, _ area: CGRect) {
        var all = defaults.dictionary(forKey: Self.key) ?? [:]
        all[screen] = [topLeft.x - area.minX, area.maxY - topLeft.y]
        defaults.set(all, forKey: Self.key)
    }
}
