// Renders the background of the disk image (660 x 400 points, drawn at 2x):
//   swift apps/macos/dmg/make-background.swift assets/brand/logo/png/logo-horizontal-light@1024w.png apps/macos/dmg/background.png
import AppKit

let args = CommandLine.arguments
guard args.count == 3, let logo = NSImage(contentsOfFile: args[1]) else { fatalError("usage: logo.png out.png") }
let w = 660.0, h = 400.0, scale = 2.0
let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(w * scale), pixelsHigh: Int(h * scale),
                           bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                           colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
rep.size = NSSize(width: w, height: h)  // 144 dpi: Finder shows it at 660 x 400
NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)

func rgb(_ hex: Int, _ a: CGFloat = 1) -> NSColor {
    NSColor(srgbRed: CGFloat((hex >> 16) & 255) / 255, green: CGFloat((hex >> 8) & 255) / 255, blue: CGFloat(hex & 255) / 255, alpha: a)
}
let ivory = rgb(0xF6F1E7), ink = rgb(0x2B1D17), muted = rgb(0x7A6A5E), accent = rgb(0xA8492F)

ivory.setFill(); NSRect(x: 0, y: 0, width: w, height: h).fill()
// A soft panel behind the two icons.
let panel = NSBezierPath(roundedRect: NSRect(x: 40, y: 92, width: w - 80, height: 164), xRadius: 22, yRadius: 22)
rgb(0xFFFCF6).setFill(); panel.fill()
rgb(0xA8492F, 0.12).setStroke(); panel.lineWidth = 1; panel.stroke()

// Logo, at the top.
let lh = 38.0, lw = lh * logo.size.width / logo.size.height
logo.draw(in: NSRect(x: (w - lw) / 2, y: h - 24 - lh, width: lw, height: lh))

func centered(_ s: String, y: CGFloat, size: CGFloat, weight: NSFont.Weight, color: NSColor) {
    let a: [NSAttributedString.Key: Any] = [.font: NSFont.systemFont(ofSize: size, weight: weight), .foregroundColor: color]
    let t = NSAttributedString(string: s, attributes: a)
    t.draw(at: NSPoint(x: (w - t.size().width) / 2, y: y))
}
// Finder puts the icons at (180, 200) and (480, 200) from the top: y = 200 from the top.
// The arrow between them.
let ay = h - 215.0
// Three chevrons, fading in towards the right.
for (i, alpha) in [0.28, 0.55, 1.0].enumerated() {
    let x = 330.0 - 41 + Double(i) * 34  // the group (82 wide) is centered between the icons (x = 180 and 480)
    let c = NSBezierPath()
    c.move(to: NSPoint(x: x, y: ay + 13)); c.line(to: NSPoint(x: x + 14, y: ay)); c.line(to: NSPoint(x: x, y: ay - 13))
    rgb(0xA8492F, alpha).setStroke(); c.lineWidth = 4.5; c.lineCapStyle = .round; c.lineJoinStyle = .round; c.stroke()
}

centered("Your memories, kept among family", y: 286, size: 22, weight: .semibold, color: ink)
centered("Encrypted storage and photo backup, hosted by the people you trust.", y: 264, size: 12.5, weight: .regular, color: muted)
centered("Drag Amana to Applications", y: 62, size: 15, weight: .medium, color: ink)
centered("First launch: right-click Amana, then Open.", y: 42, size: 11.5, weight: .regular, color: muted)

NSGraphicsContext.restoreGraphicsState()
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: args[2]))
