// Tests for what needs no screen: places, crops, the choice of a window, and the pictures of a mark.
// Run with scripts/show-test.sh.

import AppKit

var failures = 0

func check(_ holds: Bool, _ what: String) {
    if !holds { failures += 1 }
    print("\(holds ? "ok  " : "FAIL") \(what)")
}

func equal<Value: Equatable>(_ is: Value, _ wanted: Value, _ what: String) {
    check(`is` == wanted, `is` == wanted ? what : "\(what): \(`is`), not \(wanted)")
}

func window(_ id: CGWindowID, _ app: String, _ frame: CGRect, pid: pid_t = 7, layer: Int = 0, alpha: Double = 1) -> SeenWindow {
    SeenWindow(id: id, pid: pid, app: app, title: "\(app) \(id)", frame: frame, layer: layer, alpha: alpha)
}

/// The color in the middle of a square of a picture, as red, green, blue from 0 to 255.
func color(of picture: Data, x: Int, y: Int) -> [Int] {
    let place = NSBitmapImageRep(data: picture)?.colorAt(x: x, y: y)
    return place.map { [$0.redComponent, $0.greenComponent, $0.blueComponent].map { Int(($0 * 255).rounded()) } } ?? []
}

func near(_ a: [Int], _ b: [Int]) -> Bool {
    a.count == b.count && zip(a, b).allSatisfy { abs($0 - $1) < 25 }
}

func size(_ picture: Data?) -> CGSize {
    picture.flatMap(NSBitmapImageRep.init).map { CGSize(width: $0.pixelsWide, height: $0.pixelsHigh) } ?? .zero
}

// Screens: the main one with 2 pixels for a point, one left of it and lower with 1, one above it.
let main = CGRect(x: 0, y: 0, width: 1512, height: 982)
let left = DrawGeometry.flipped(CGRect(x: -1920, y: -200, width: 1920, height: 1080), mainHeight: main.height)
let above = DrawGeometry.flipped(CGRect(x: 100, y: 982, width: 1280, height: 720), mainHeight: main.height)
let screens = [main, left, above]
equal(left, CGRect(x: -1920, y: 102, width: 1920, height: 1080), "a screen left of the main one starts left of 0")
equal(above, CGRect(x: 100, y: -720, width: 1280, height: 720), "a screen above the main one starts above 0")
equal(DrawGeometry.flipped(left, mainHeight: main.height), CGRect(x: -1920, y: -200, width: 1920, height: 1080), "turning a place over twice changes nothing")
equal(DrawGeometry.flipped(CGPoint(x: -5, y: 1082), mainHeight: main.height), CGPoint(x: -5, y: -100), "a point above the main screen is above 0")
equal(DrawGeometry.screen(at: CGPoint(x: -1, y: 500), of: screens), 1, "a point left of 0 is on the left screen")
equal(DrawGeometry.screen(at: CGPoint(x: 0, y: 500), of: screens), 0, "the point 0 is on the main screen")
equal(DrawGeometry.screen(at: CGPoint(x: 90, y: -30), of: screens), 2, "a point in a gap is on the nearest screen")
equal(DrawGeometry.screen(at: .zero, of: []), nil, "without screens there is none")

// Lines.
let across = [CGPoint(x: -100, y: 300), CGPoint(x: 0, y: 250), CGPoint(x: 60, y: 420)]
equal(DrawGeometry.box(of: across), CGRect(x: -100, y: 250, width: 160, height: 170), "the box of a line over two screens")
check(DrawGeometry.isClick([CGPoint(x: 5, y: 5), CGPoint(x: 7, y: 6)]), "a hand that shakes still clicks")
check(!DrawGeometry.isClick([CGPoint(x: 5, y: 5), CGPoint(x: 5, y: 12)]), "a short line is no click")
let circle = (0...40).map { CGPoint(x: 100 + 50 * cos(Double($0) * .pi / 20), y: 100 + 50 * sin(Double($0) * .pi / 20)) }
let round = DrawGeometry.path(through: circle)
check(round.contains(CGPoint(x: 100, y: 100)), "a drawn circle goes around its middle")
check(abs(round.boundingBoxOfPath.width - 100) < 1.5, "a smooth line stays with the hand")
check(DrawGeometry.path(through: []).isEmpty, "no line has no path")

// Crops.
let shop = CGRect(x: -1800, y: 200, width: 1000, height: 600)
equal(DrawGeometry.detail(of: CGRect(x: -1500, y: 300, width: 200, height: 100), in: shop),
      CGRect(x: -1524, y: 276, width: 248, height: 148), "the detail has 12 % around the line")
equal(DrawGeometry.detail(of: CGRect(x: -1500, y: 300, width: 200, height: 0), in: shop),
      CGRect(x: -1524, y: 276, width: 248, height: 48), "a straight line has something above and below it")
equal(DrawGeometry.detail(of: CGRect(x: -1850, y: 150, width: 100, height: 100), in: shop),
      CGRect(x: -1800, y: 200, width: 62, height: 62), "a line that leaves the window ends at its edge")
equal(DrawGeometry.detail(of: CGRect(x: 500, y: 300, width: 100, height: 100), in: shop), nil, "outside of the window there is no detail")
let box = CGRect(x: -1524, y: 276, width: 248, height: 148)
equal(DrawGeometry.crop(box, of: shop, pixels: CGSize(width: 1000, height: 600)),
      CGRect(x: 276, y: 76, width: 248, height: 148), "a crop on a screen with 1 pixel for a point")
equal(DrawGeometry.crop(box, of: shop, pixels: CGSize(width: 2000, height: 1200)),
      CGRect(x: 552, y: 152, width: 496, height: 296), "the same crop on a screen with 2")
equal(DrawGeometry.crop(CGRect(x: -900.4, y: 700, width: 100.4, height: 100), of: shop, pixels: CGSize(width: 1000, height: 600)),
      CGRect(x: 899, y: 500, width: 101, height: 100), "a crop at the corner stays in the picture")
equal(DrawGeometry.fitted(CGSize(width: 5120, height: 2880), longest: 1600), CGSize(width: 1600, height: 900), "a large picture is made smaller")
equal(DrawGeometry.fitted(CGSize(width: 300, height: 2), longest: 1600), CGSize(width: 300, height: 2), "a small one is not made larger")
equal(DrawGeometry.fitted(CGSize(width: 9000, height: 1), longest: 1600), CGSize(width: 1600, height: 1), "a thin one keeps a pixel")

// Which window.
let full = CGRect(x: -1920, y: -720, width: 4000, height: 2000)
let windows = [
    window(1, "NB Code Screen", full, pid: 42, layer: 1000), window(2, "Dimmer", full, layer: 500), window(3, "Window Server", full, layer: 24),
    window(4, "Dock", full, layer: 18), window(5, "Ghost", full, alpha: 0), window(6, "Palette", CGRect(x: 10, y: 10, width: 50, height: 50), layer: 3),
    window(7, "Firefox", shop), window(8, "Xcode", main), window(9, "Desktop", full, layer: -2147483603),
]
func front(_ x: Double, _ y: Double) -> CGWindowID? {
    SeenWindow.front(at: CGPoint(x: x, y: y), in: windows, ownPid: 42)?.id
}
equal(front(-1500, 300), 7, "the front window on the left screen, not our own or an invisible one")
equal(front(20, 20), 6, "a floating window lies above the one below")
equal(front(500, 500), 8, "the window of the main screen")
equal(front(500, -300), nil, "the empty desktop is no window")
func most(_ box: CGRect) -> CGWindowID? { SeenWindow.most(of: box, in: windows, ownPid: 42)?.id }
equal(most(CGRect(x: 5, y: 5, width: 60, height: 60)), 6, "a line around a small window means that window")
equal(most(CGRect(x: 0, y: 0, width: 400, height: 300)), 8, "a line around much more than it means the one behind")
equal(most(CGRect(x: 0, y: -90, width: 300, height: 100)), nil, "a line that is mostly on the desktop means no window")
let sheet = window(20, "Xcode", CGRect(x: 400, y: 50, width: 500, height: 300)), menu = window(21, "Xcode", CGRect(x: 1400, y: 0, width: 300, height: 400), layer: 101)
let stack = [menu, window(22, "Other", main, pid: 8), sheet, window(23, "Xcode", CGRect(x: 3000, y: 0, width: 9, height: 9)), windows[7], window(24, "Xcode", main)]
equal(windows[7].covers(in: stack).map(\.id), [20, 21], "a sheet and a menu cover their window, not other apps or what is behind")
equal(DrawGeometry.part(around: CGRect(x: 10, y: 5, width: 100, height: 10), of: main), CGRect(x: 0, y: 0, width: 230, height: 135),
      "without a window only the place around the line is shown")
let listed: [String: Any] = [
    "kCGWindowNumber": NSNumber(value: 77), "kCGWindowOwnerPID": NSNumber(value: 9), "kCGWindowOwnerName": "Safari", "kCGWindowLayer": 0, "kCGWindowAlpha": 1.0,
    "kCGWindowBounds": ["X": -10.0, "Y": 5.0, "Width": 100.0, "Height": 50.0],
]
equal(SeenWindow(listed)?.frame, CGRect(x: -10, y: 5, width: 100, height: 50), "a window as the system lists it")
equal(SeenWindow(listed)?.title, "", "a window without a name")
check(SeenWindow(["kCGWindowNumber": 77]) == nil, "half a window is none")

// What lies under the line.
equal(UnderLine.described(role: "link", title: "Our\n prices ", address: "https://a.example/p"), "link \"Our prices\", https://a.example/p", "a link")
equal(UnderLine.described(role: "secure text field", title: "", address: nil), "secure text field", "a thing without a name")
check(UnderLine.described(role: "text", title: String(repeating: "a", count: 900), address: nil).count < 180, "a long text is cut")
equal(UnderLine.webAddress("file:///Users/someone/taxes.pdf"), nil, "the path of a file is not an address")
equal(UnderLine.webAddress(URL(string: "https://a.example/")), "https://a.example/", "the address of a page")

// An app that hangs: the answer comes when the time is over, and what comes later is ignored.
let answered = DispatchSemaphore(value: 0)
var answers: [String] = []
let began = Date()
let hung = FirstAnswer(within: 0.08, on: Capture.queue, late: { "late" }, done: { answers.append($0); answered.signal() })
answered.wait()
let waited = Date().timeIntervalSince(began)
hung.give { "too late" }
equal(answers, ["late"], "one answer when nothing comes in time")
check((0.08..<1).contains(waited), "the wait ends")
let quick = FirstAnswer(within: 0.05, on: Capture.queue, late: { "late" }, done: { answers.append($0) })
quick.give { "in time" }
Thread.sleep(forTimeInterval: 0.15)
equal(answers, ["late", "in time"], "an answer in time is the only one")

// After a click the picture is taken once the screen stands still.
func flat(_ gray: CGFloat, _ width: Int = 4, _ height: Int = 4) -> CGImage {
    let context = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0,
                            space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue)!
    context.setFillColor(CGColor(srgbRed: gray, green: gray, blue: gray, alpha: 1))
    context.fill(CGRect(x: 0, y: 0, width: width, height: height))
    return context.makeImage()!
}
/// The screen changes at `changes` seconds after the click, the last time to white. Gives the picture and when it was there.
func shot(_ changes: [Double], clicked: Double? = 0) -> (isLast: Bool, at: Double) {
    let start = Date(timeIntervalSince1970: 1000)
    var time = 0.0
    let image = AgentShots.settled(since: clicked.map { start.addingTimeInterval($0) }, clock: { start.addingTimeInterval(time) }, wait: { time += $0 }) {
        time += 0.03
        return flat(CGFloat(changes.filter { $0 <= time }.count) / CGFloat(max(1, changes.count)))
    }
    return (image?.dataProvider?.data == flat(1).dataProvider?.data, time)
}
check(shot([0.2]).isLast, "a page that changes 0.2 s after the click is shown as it is then")
check(shot([0.1, 0.25, 0.4, 0.45]).isLast, "one that moves in is shown when it has arrived")
check(shot([0.2]).at < 0.5, "and nobody waits longer than it moves")
check(shot(Array(stride(from: 0, to: 5, by: 0.02))).at < 1.05, "a film doesn't keep the agent waiting")
check(shot([0], clicked: nil).at < 0.04, "without a click the first picture is right")
check(shot([0], clicked: -5).at < 0.04, "and long after one too")

// A window with a sheet on it that sticks out: everything stays where it is on the screen.
let under = CGRect(x: 100, y: 100, width: 40, height: 40)
let joined = Capture.joined([(flat(0, 40, 40), under), (flat(1, 20, 10), CGRect(x: 130, y: 90, width: 20, height: 20))]).flatMap { Capture.encoded($0, as: .png) } ?? Data()
equal(size(joined), CGSize(width: 40, height: 40), "a sheet doesn't change the size of the window's picture")
check(near(color(of: joined, x: 35, y: 5), [255, 255, 255]), "it is at its place")
check(near(color(of: joined, x: 20, y: 30), [0, 0, 0]), "and the window is seen beside it")

// The pictures: a window that is blue on the left and green on the right, 2 pixels for a point.
func screenshot(_ frame: CGRect, scale: CGFloat) -> CGImage {
    let context = CGContext(data: nil, width: Int(frame.width * scale), height: Int(frame.height * scale), bitsPerComponent: 8, bytesPerRow: 0,
                            space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue)!
    context.setFillColor(CGColor(srgbRed: 0, green: 0, blue: 1, alpha: 1))
    context.fill(CGRect(x: 0, y: 0, width: context.width / 2, height: context.height))
    context.setFillColor(CGColor(srgbRed: 0, green: 1, blue: 0, alpha: 1))
    context.fill(CGRect(x: context.width / 2, y: 0, width: context.width / 2, height: context.height))
    return context.makeImage()!
}
let firefox = windows[6]
let around = (0...60).map { CGPoint(x: -1050 + 100 * cos(Double($0) * .pi / 30), y: 350 + 100 * sin(Double($0) * .pi / 30)) }
for scale in [1.0, 2.0] {
    let mark = Mark(image: screenshot(shop, scale: scale), frame: shop, line: around, target: firefox, found: UnderLine(thing: "link", url: nil))
    let picture = mark?.picture ?? Data()
    let wide = scale == 1 ? 1000.0 : 1600.0
    equal(size(picture), CGSize(width: wide, height: wide * 0.6), "\(Int(scale))x: the picture is at most 1600 wide")
    equal(size(mark?.detail), CGSize(width: 248 * scale, height: 248 * scale), "\(Int(scale))x: the detail has every pixel")
    let factor = wide / 1000
    // The line's top is at 250, so 50 below the window's top, and 750 from its left.
    check(near(color(of: picture, x: Int(750 * factor), y: Int(50 * factor)), [255, 69, 51]), "\(Int(scale))x: the line is where it was drawn")
    check(near(color(of: picture, x: Int(750 * factor), y: Int(150 * factor)), [0, 255, 0]), "\(Int(scale))x: inside of it is the window")
    check(near(color(of: mark?.detail ?? Data(), x: Int(124 * scale), y: Int(24 * scale)), [0, 255, 0]), "\(Int(scale))x: the detail has no line")
    equal(mark?.thumbnail.size.width, 72, "\(Int(scale))x: the thumbnail is 72 points wide")
    equal(mark.map { [$0.app, $0.window, $0.thing ?? ""] }, ["Firefox", "Firefox 7", "link"], "\(Int(scale))x: the names of a mark")
}

// The agents' cursors.
func light(_ c: (Double, Double, Double)) -> Double {
    let parts = [c.0, c.1, c.2].map { $0 <= 0.04045 ? $0 / 12.92 : pow(($0 + 0.055) / 1.055, 2.4) }
    return 0.2126 * parts[0] + 0.7152 * parts[1] + 0.0722 * parts[2]
}
check(CursorLook.colors.allSatisfy { 1.05 / (light($0) + 0.05) >= 4.5 }, "white letters can be read on every color")
check(CursorLook.color(of: "thr_1") == CursorLook.color(of: "thr_1"), "a thread keeps its color")
check(Set((0..<200).map { "\(CursorLook.color(of: "thr_\($0)"))" }).count == CursorLook.colors.count, "threads use all colors")
equal([0, 600, 1200, 9000].map { Int(CursorLook.duration(over: $0) * 1000 + 0.5) }, [180, 265, 350, 350], "a move takes 180 to 350 ms")
let way = CursorLook.path(from: .zero, to: CGPoint(x: 1000, y: 0)).boundingBoxOfPath
check(way.width == 1000 && (30...41).contains(way.height), "a move is slightly bent")
check(CursorLook.path(from: .zero, to: .zero).boundingBoxOfPath.height == 0, "a move to the same place is none")
let name = CGSize(width: 90, height: 27)
equal(CursorLook.label(name, at: CGPoint(x: 500, y: 500), in: main), CGPoint(x: 14, y: 18), "the name is right below the arrow")
equal(CursorLook.label(name, at: CGPoint(x: 1500, y: 975), in: main), CGPoint(x: -94, y: -31), "in the corner it goes to the other side")
equal(CursorLook.label(name, at: CGPoint(x: -10, y: 500), in: left).x, -94, "also at the edge to the next screen")
equal(CursorLook.space(along: CGRect(x: 100, y: 200, width: 300, height: 50), label: CGRect(x: 14, y: 18, width: 90.5, height: 27)),
      CGRect(x: 76, y: 176, width: 429, height: 119), "the window of a cursor has room for its way, its name and the ring")

print(failures == 0 ? "All passed" : "\(failures) failed")
exit(failures == 0 ? 0 : 1)
