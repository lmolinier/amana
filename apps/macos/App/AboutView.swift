import SwiftUI

private let repository = "https://github.com/lmolinier/amana"

/// The "about" of the app: the mark, the version, what it is, and where to read more.
struct AboutView: View {
    @Environment(\.dismiss) private var dismiss
    private let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? ""

    var body: some View {
        VStack(spacing: 10) {
            Image("Logo").resizable().scaledToFit().frame(width: 200)
                .accessibilityLabel("Amana")
            Text("Version \(version)").font(.callout.weight(.semibold)).foregroundStyle(Theme.accent).padding(.top, 8)
            Text("Encrypted, self-hosted file storage shared within a community (family, friends).")
                .font(.callout).foregroundStyle(Theme.muted).multilineTextAlignment(.center).padding(.bottom, 8)
            link("Source code on GitHub", repository)
            link("What is new in this version", "\(repository)/releases/tag/v\(version)")
            link("Licence", "\(repository)/blob/main/LICENSE")
            Text("Free software, AGPL-3.0-or-later").font(.caption).foregroundStyle(Theme.muted).padding(.top, 6)
            Button("Close") { dismiss() }.buttonStyle(PillButton()).keyboardShortcut(.defaultAction).padding(.top, 6)
        }
        .padding(24).frame(width: 340).background(Theme.panel)
    }

    private func link(_ label: String, _ url: String) -> some View {
        Link(destination: URL(string: url)!) {
            Text(label).font(.callout.weight(.semibold)).foregroundStyle(Theme.accent)
                .frame(maxWidth: .infinity).padding(.vertical, 8)
                .background(RoundedRectangle(cornerRadius: 12).fill(Theme.bg))
        }
    }
}
