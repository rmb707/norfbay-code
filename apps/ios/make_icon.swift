// Draws the icon of the app from the NB logo. Run `swift apps/ios/make_icon.swift` after changing `apps/web/public/favicon.svg`.
import AppKit

let here = URL(filePath: #filePath).deletingLastPathComponent()
let logo = try String(contentsOf: here.appending(path: "../web/public/favicon.svg"), encoding: .utf8)
// The device cuts the corners itself, so the tile fills the whole square.
let square = logo.replacingOccurrences(of: #"rx="112""#, with: "")
precondition(square != logo, "favicon.svg no longer has a tile with rx=\"112\"")

let side = 1024
// Without transparency, which iOS doesn't take in an icon.
let canvas = CGContext(data: nil, width: side, height: side, bitsPerComponent: 8, bytesPerRow: 0, space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
NSGraphicsContext.current = NSGraphicsContext(cgContext: canvas, flipped: false)
NSImage(data: Data(square.utf8))!.draw(in: NSRect(x: 0, y: 0, width: side, height: side))
let png = NSBitmapImageRep(cgImage: canvas.makeImage()!).representation(using: .png, properties: [:])!
try png.write(to: here.appending(path: "NBCode/Assets.xcassets/AppIcon.appiconset/AppIcon.png"))
