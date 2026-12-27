import AppKit
import SwiftUI

/// The look of the web interface and of the Android app: warm ivory and terracotta, light and dark.
enum Theme {
    private static func dynamic(_ light: UInt32, _ dark: UInt32) -> Color {
        Color(nsColor: NSColor(name: nil) { appearance in
            let isDark = appearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
            let v = isDark ? dark : light
            return NSColor(srgbRed: CGFloat((v >> 16) & 0xFF) / 255, green: CGFloat((v >> 8) & 0xFF) / 255,
                           blue: CGFloat(v & 0xFF) / 255, alpha: 1)
        })
    }

    static let bg = dynamic(0xF6F1E7, 0x2B1D17)
    static let panel = dynamic(0xFFFCF6, 0x35251D)
    static let text = dynamic(0x2B1D17, 0xF6F1E7)
    static let muted = dynamic(0x5A4A40, 0xCBBFB2)
    static let accent = dynamic(0xA8492F, 0xB5523B)
}

/// The main action: a filled terracotta pill.
struct PillButton: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.body.weight(.semibold)).foregroundStyle(.white)
            .padding(.horizontal, 18).padding(.vertical, 8)
            .background(Capsule().fill(Theme.accent.opacity(configuration.isPressed ? 0.8 : 1)))
    }
}
