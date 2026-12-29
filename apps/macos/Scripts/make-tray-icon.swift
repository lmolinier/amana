// The icon of the menu bar: the symbol of the app as a template image (black on transparent;
// macOS tints it). The four terracotta tiles stay, the yellow disc in the middle is cut out.
//   swift Scripts/make-tray-icon.swift ../../assets/brand/logo/png/symbol-dark-512.png App/Assets.xcassets/TrayIcon.imageset
import AppKit

let a = CommandLine.arguments
guard a.count == 3, let src = NSBitmapImageRep(data: try! Data(contentsOf: URL(fileURLWithPath: a[1]))) else { fatalError("usage: symbol.png outdir") }
try? FileManager.default.createDirectory(atPath: a[2], withIntermediateDirectories: true)

func render(_ px: Int) -> Data {
    let out = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: px, pixelsHigh: px, bitsPerSample: 8, samplesPerPixel: 4,
                               hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    for y in 0..<px {
        for x in 0..<px {
            // Mean of the source pixels under this one, so the edges stay smooth.
            let s = src.pixelsWide / px
            var alpha = 0.0
            for dy in 0..<s { for dx in 0..<s {
                guard let c = src.colorAt(x: x * s + dx, y: y * s + dy)?.usingColorSpace(.sRGB) else { continue }
                let tile = 1 - min(max((c.greenComponent - 0.35) / 0.3, 0), 1)  // terracotta: low green; yellow: high
                alpha += Double(c.alphaComponent) * Double(tile)
            } }
            alpha /= Double(s * s)
            let i = y * out.bytesPerRow + x * 4
            out.bitmapData![i] = 0; out.bitmapData![i + 1] = 0; out.bitmapData![i + 2] = 0
            out.bitmapData![i + 3] = UInt8(min(max(alpha, 0), 1) * 255)
        }
    }
    return out.representation(using: .png, properties: [:])!
}
try! render(18).write(to: URL(fileURLWithPath: a[2] + "/tray@1x.png"))
try! render(36).write(to: URL(fileURLWithPath: a[2] + "/tray@2x.png"))
try! """
{"images":[{"idiom":"universal","filename":"tray@1x.png","scale":"1x"},{"idiom":"universal","filename":"tray@2x.png","scale":"2x"}],
 "info":{"author":"xcode","version":1},"properties":{"template-rendering-intent":"template"}}
""".write(toFile: a[2] + "/Contents.json", atomically: true, encoding: .utf8)
