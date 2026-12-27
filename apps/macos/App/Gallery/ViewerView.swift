import AVKit
import SwiftUI

/// One picture (or video) at full size: arrows (or the keys) to go through the list, pinch or the
/// buttons to zoom, and what is known of it (date, camera, exposure, place).
struct ViewerView: View {
    @ObservedObject var store: GalleryStore
    let photos: [Photo]
    @State var index: Int
    @Environment(\.dismiss) private var dismiss

    @State private var image: NSImage?
    @State private var player: AVPlayer?
    @State private var failed: String?
    @State private var zoom: CGFloat = 1
    @State private var pinch: CGFloat = 1
    @State private var facts: [String] = []
    @State private var showInfo = true

    private var photo: Photo { photos[index] }

    init(store: GalleryStore, photos: [Photo], index: Int) {
        self.store = store; self.photos = photos; _index = State(initialValue: index)
    }

    var body: some View {
        ZStack {
            Color.black
            media
            VStack {
                HStack(spacing: 14) {
                    Button { dismiss() } label: { Image(systemName: "xmark") }.keyboardShortcut(.cancelAction)
                    Text(photo.name).lineLimit(1)
                    Spacer()
                    Text("\(index + 1) / \(photos.count)").foregroundStyle(.white.opacity(0.7))
                    if !photo.isVideo {
                        Button { zoom = max(1, zoom / 1.5) } label: { Image(systemName: "minus.magnifyingglass") }
                        Button { zoom = min(8, zoom * 1.5) } label: { Image(systemName: "plus.magnifyingglass") }
                    }
                    Button { showInfo.toggle() } label: { Image(systemName: "info.circle") }.keyboardShortcut("i", modifiers: [])
                }
                .buttonStyle(.plain).foregroundStyle(.white).padding(12)
                .background(LinearGradient(colors: [.black.opacity(0.6), .clear], startPoint: .top, endPoint: .bottom))
                Spacer()
                if showInfo && !facts.isEmpty {
                    VStack(alignment: .leading, spacing: 3) {
                        ForEach(Array(facts.enumerated()), id: \.offset) { i, f in Text(f).font(i == 0 ? .callout.bold() : .caption) }
                    }
                    .foregroundStyle(.white).padding(12).frame(maxWidth: .infinity, alignment: .leading)
                    .background(LinearGradient(colors: [.clear, .black.opacity(0.7)], startPoint: .top, endPoint: .bottom))
                }
            }
            HStack {
                navButton("chevron.left", enabled: index > 0) { go(-1) }.keyboardShortcut(.leftArrow, modifiers: [])
                Spacer()
                navButton("chevron.right", enabled: index < photos.count - 1) { go(1) }.keyboardShortcut(.rightArrow, modifiers: [])
            }.padding(10)
        }
        .frame(minWidth: 820, minHeight: 600)
        .task(id: photo.id) { await load() }
    }

    @ViewBuilder private var media: some View {
        if let player {
            VideoPlayer(player: player)
        } else if let image {
            GeometryReader { geo in
                ScrollView([.horizontal, .vertical], showsIndicators: zoom * pinch > 1) {
                    Image(nsImage: image).resizable().scaledToFit()
                        .frame(width: geo.size.width * zoom * pinch, height: geo.size.height * zoom * pinch)
                        .frame(minWidth: geo.size.width, minHeight: geo.size.height)
                }
                .gesture(MagnificationGesture().onChanged { pinch = $0 }.onEnded { zoom = min(8, max(1, zoom * $0)); pinch = 1 })
                .onTapGesture(count: 2) { zoom = zoom > 1 ? 1 : 2.5 }
            }
        } else if let failed {
            Text(failed).foregroundStyle(.white.opacity(0.8)).padding()
        } else {
            ProgressView().controlSize(.large).colorScheme(.dark)
        }
    }

    private func navButton(_ icon: String, enabled: Bool, _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: icon).font(.title2.bold()).foregroundStyle(.white).frame(width: 38, height: 38)
                .background(Circle().fill(.black.opacity(0.4)))
        }.buttonStyle(.plain).opacity(enabled ? 1 : 0).disabled(!enabled)
    }

    private func go(_ delta: Int) {
        let n = index + delta
        guard photos.indices.contains(n) else { return }
        index = n
    }

    private func load() async {
        player?.pause(); player = nil; image = nil; failed = nil; zoom = 1; pinch = 1; facts = []
        let current = photo
        Task { await loadFacts(current) }
        // The node's thumbnail first (it is there at once), then the original.
        if !current.isVideo, let t = store.bigThumbs { image = await t.image(current.stem) }
        do {
            let url = try await store.original(current)
            if Task.isCancelled { return }
            if current.isVideo { player = AVPlayer(url: url); player?.play() }
            else if let full = NSImage(contentsOf: url) { image = full }
            else if image == nil { failed = "This picture cannot be shown here." }
        } catch {
            if image == nil { failed = error.localizedDescription }
        }
    }

    /// What is known of the picture, in a few lines: when it was taken, with what, where.
    private func loadFacts(_ p: Photo) async {
        let meta = await store.meta(p)
        let place = await store.placeName(p)
        guard p.id == photo.id else { return }
        func string(_ k: String) -> String? { (meta?[k] as? String).flatMap { $0.isEmpty ? nil : $0 } }
        func number(_ s: String?) -> Double? { s.flatMap { Double($0.split(separator: " ").first.map(String.init) ?? "") } }
        var lines: [String] = []
        if let t = string("taken") {
            let f = ISO8601DateFormatter(); f.formatOptions = [.withFullDate, .withTime, .withDashSeparatorInDate, .withColonSeparatorInTime]
            let local = DateFormatter(); local.locale = .current
            local.dateStyle = .full; local.timeStyle = .short
            let parsed = f.date(from: t + (t.hasSuffix("Z") || t.contains("+") ? "" : "Z"))
            lines.append(parsed.map { local.string(from: $0) } ?? t)
        }
        if let place { lines.append(place) }
        var gear: [String] = []
        if let camera = string("camera") { gear.append(camera) }
        if let lens = string("lens"), !gear.contains(where: { lens.localizedCaseInsensitiveContains($0) }) { gear.append(lens) }
        if let a = number(string("aperture")) { gear.append("f/" + String(format: "%g", a)) }
        if let e = string("exposure") { gear.append(e.hasSuffix(" s") ? e : e + " s") }
        if let iso = meta?["iso"] as? Int, iso > 0 { gear.append("ISO \(iso)") }
        if let f = number(string("focal_length")) { gear.append(String(format: "%g mm", f)) }
        if !gear.isEmpty { lines.append(gear.joined(separator: " · ")) }
        var size: [String] = []
        if let w = meta?["width"] as? Int, let h = meta?["height"] as? Int, w > 0, h > 0 { size.append("\(w) × \(h)") }
        if let d = meta?["duration"] as? Int, d > 0 { size.append(String(format: "%d:%02d", d / 60, d % 60)) }
        size.append(ByteCountFormatter.string(fromByteCount: p.size, countStyle: .file))
        lines.append(size.joined(separator: " · "))
        lines.append(p.path)
        facts = lines
    }
}
