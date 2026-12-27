import MapKit
import SwiftUI

enum GalleryTab: String, CaseIterable, Identifiable {
    case library = "Library", albums = "Albums", places = "Places", people = "People"
    var id: String { rawValue }
    var icon: String {
        switch self {
        case .library: return "photo.on.rectangle"
        case .albums: return "rectangle.stack"
        case .places: return "map"
        case .people: return "person.2"
        }
    }
}

/// The gallery window of an account: four views (Library, Albums, Places, People), a search, and a viewer.
struct GalleryView: View {
    @StateObject private var store: GalleryStore
    @State private var tab = GalleryTab.library
    @State private var query = ""
    @State private var viewing: Viewing?
    @State private var openAlbum: Album?

    init(account: Account) { _store = StateObject(wrappedValue: GalleryStore(account: account)) }

    var body: some View {
        VStack(spacing: 0) {
            if let album = openAlbum {
                AlbumPage(store: store, album: album, back: { openAlbum = nil }, view: { viewing = $0 })
            } else {
                content
            }
        }
        .frame(minWidth: 760, minHeight: 520)
        .background(Theme.bg)
        .toolbar {
            ToolbarItem(placement: .navigation) {
                Picker("View", selection: $tab) {
                    ForEach(GalleryTab.allCases) { Label($0.rawValue, systemImage: $0.icon).tag($0) }
                }.pickerStyle(.segmented).onChange(of: tab) { _ in openAlbum = nil }
            }
            ToolbarItem {
                if store.spaces.count > 1 {
                    Picker("Space", selection: $store.space) { ForEach(store.spaces, id: \.name) { Text($0.name).tag($0.name) } }
                }
            }
            ToolbarItem { Button { store.reload() } label: { Image(systemName: "arrow.clockwise") }.help("Reload") }
        }
        .searchable(text: $query, prompt: "Search: a date, a place, a camera…")
        .onChange(of: query) { store.search($0) }
        .navigationTitle("Amana, \(store.account.name)")
        .sheet(item: $viewing) { v in ViewerView(store: store, photos: v.photos, index: v.index) }
        .alert("Gallery", isPresented: Binding(get: { store.error != nil }, set: { if !$0 { store.error = nil } })) {
            Button("OK") { store.error = nil }
        } message: { Text(store.error ?? "") }
        .task { store.start() }
    }

    @ViewBuilder private var content: some View {
        if store.loading && store.photos.isEmpty {
            VStack(spacing: 10) { ProgressView(); Text("Reading the pictures…").foregroundStyle(Theme.muted) }.frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if store.photos.isEmpty && store.error == nil && !store.spaces.isEmpty {
            Text("No picture in this space yet.").foregroundStyle(Theme.muted).frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            switch tab {
            case .library: LibraryGrid(store: store, photos: store.shown, view: { viewing = $0 })
            case .albums: AlbumsGrid(store: store, open: { openAlbum = $0 })
            case .places: PlacesView(store: store, view: { viewing = $0 })
            case .people: PeopleGrid(store: store, open: { openAlbum = $0 })
            }
        }
    }
}

struct Viewing: Identifiable {
    let photos: [Photo]
    let index: Int
    var id: String { photos[index].id }
}

// MARK: grids

private let cell: CGFloat = 132

/// One thumbnail of the grids.
struct ThumbCell: View {
    @ObservedObject var store: GalleryStore
    let photo: Photo
    var size: CGFloat = cell
    @State private var image: NSImage?

    var body: some View {
        ZStack {
            Rectangle().fill(Theme.panel)
            if let image { Image(nsImage: image).resizable().scaledToFill() }
            if photo.isVideo { Image(systemName: "play.circle.fill").font(.title).foregroundStyle(.white.opacity(0.9)).shadow(radius: 2) }
        }
        .frame(width: size, height: size).clipped().clipShape(RoundedRectangle(cornerRadius: 6))
        .task(id: photo.stem) {
            guard let t = store.thumbs else { return }
            image = t.cached(photo.stem)
            if image == nil { image = await t.image(photo.stem) }
        }
    }
}

/// The pictures by month, newest first.
struct LibraryGrid: View {
    @ObservedObject var store: GalleryStore
    let photos: [Photo]
    let view: (Viewing) -> Void

    private var months: [(month: Int, photos: [Photo])] {
        var out: [(Int, [Photo])] = []
        for p in photos {
            if let last = out.last, last.0 == p.month { out[out.count - 1].1.append(p) } else { out.append((p.month, [p])) }
        }
        return out.map { (month: $0.0, photos: $0.1) }
    }

    var body: some View {
        if photos.isEmpty { Text("Nothing found.").foregroundStyle(Theme.muted).frame(maxWidth: .infinity, maxHeight: .infinity) }
        else {
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 14, pinnedViews: [.sectionHeaders]) {
                    ForEach(months, id: \.month) { m in
                        Section {
                            LazyVGrid(columns: [GridItem(.adaptive(minimum: cell, maximum: cell), spacing: 4)], spacing: 4) {
                                ForEach(Array(m.photos.enumerated()), id: \.element.id) { i, p in
                                    ThumbCell(store: store, photo: p).onTapGesture { view(Viewing(photos: photos, index: photos.firstIndex(of: p) ?? i)) }
                                }
                            }
                        } header: {
                            Text(monthLabel(m.month)).font(.headline).foregroundStyle(Theme.text)
                                .padding(.vertical, 4).padding(.horizontal, 6).frame(maxWidth: .infinity, alignment: .leading).background(Theme.bg.opacity(0.95))
                        }
                    }
                }.padding(12)
            }
        }
    }
}

/// A cover: a picture of the space, or a face of a person (the picture cropped around it).
struct CoverView: View {
    @ObservedObject var store: GalleryStore
    let album: Album
    @State private var image: NSImage?

    var body: some View {
        ZStack {
            Rectangle().fill(Theme.panel)
            if let image { Image(nsImage: image).resizable().scaledToFill() }
            else { Image(systemName: album.isPerson ? "person.crop.circle" : "photo").font(.largeTitle).foregroundStyle(Theme.muted) }
        }
        .task(id: album.cover ?? "") {
            guard let cover = album.cover, let t = store.bigThumbs else { return }
            let stem = GalleryNames.stem(cover)
            var loaded = t.cached(stem)
            if loaded == nil { loaded = await t.image(stem) }
            guard let img = loaded else { return }
            image = album.isPerson ? (album.focus.flatMap { Self.crop(img, $0) } ?? img) : img
        }
    }

    /// The square around a face, with some air; the box is in fractions of the upright picture.
    static func crop(_ image: NSImage, _ f: [Float]) -> NSImage? {
        guard f.count == 4, let cg = image.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return nil }
        let w = CGFloat(cg.width), h = CGFloat(cg.height)
        let cx = CGFloat(f[0] + f[2] / 2) * w, cy = CGFloat(f[1] + f[3] / 2) * h
        let side = min(max(CGFloat(max(f[2] * Float(w), f[3] * Float(h))) * 1.8, 32), min(w, h))
        let rect = CGRect(x: min(max(cx - side / 2, 0), w - side), y: min(max(cy - side / 2, 0), h - side), width: side, height: side)
        return cg.cropping(to: rect).map { NSImage(cgImage: $0, size: NSSize(width: side, height: side)) }
    }
}

struct AlbumsGrid: View {
    @ObservedObject var store: GalleryStore
    let open: (Album) -> Void
    @State private var naming = false
    @State private var newName = ""

    var body: some View {
        VStack(spacing: 0) {
            if store.writable {
                HStack {
                    Spacer()
                    Button("New album") { newName = ""; naming = true }.buttonStyle(PillButton())
                }.padding(.horizontal, 12).padding(.top, 8)
            }
            if store.albums.isEmpty {
                Text("No album yet.").foregroundStyle(Theme.muted).frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView {
                    LazyVGrid(columns: [GridItem(.adaptive(minimum: 170, maximum: 200), spacing: 14)], spacing: 14) {
                        ForEach(store.albums) { a in
                            VStack(alignment: .leading, spacing: 4) {
                                CoverView(store: store, album: a).frame(height: 150).clipShape(RoundedRectangle(cornerRadius: 10))
                                Text(a.name).font(.callout.weight(.semibold)).foregroundStyle(Theme.text).lineLimit(1)
                                Text("\(store.photos(of: a).count) pictures").font(.caption).foregroundStyle(Theme.muted)
                            }.onTapGesture { open(a) }
                        }
                    }.padding(14)
                }
            }
        }
        .alert("New album", isPresented: $naming) {
            TextField("Name", text: $newName)
            Button("Create") { if !newName.trimmingCharacters(in: .whitespaces).isEmpty { store.createAlbum(name: newName, items: []) } }
            Button("Cancel", role: .cancel) {}
        }
    }
}

struct PeopleGrid: View {
    @ObservedObject var store: GalleryStore
    let open: (Album) -> Void

    var body: some View {
        if store.people.isEmpty {
            Text("No person yet: the node finds faces once its face index has run.").foregroundStyle(Theme.muted)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            ScrollView {
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 120, maximum: 150), spacing: 16)], spacing: 16) {
                    ForEach(store.people) { p in
                        VStack(spacing: 6) {
                            CoverView(store: store, album: p).frame(width: 110, height: 110).clipShape(Circle())
                            Text(p.name).font(.callout.weight(p.named ? .semibold : .regular)).foregroundStyle(p.named ? Theme.text : Theme.muted).lineLimit(1)
                            Text("\(p.items.count)").font(.caption).foregroundStyle(Theme.muted)
                        }.onTapGesture { open(p) }
                    }
                }.padding(14)
            }
        }
    }
}

/// The pictures of an album or of a person.
struct AlbumPage: View {
    @ObservedObject var store: GalleryStore
    let album: Album
    let back: () -> Void
    let view: (Viewing) -> Void
    @State private var renaming = false
    @State private var text = ""
    @State private var confirmDelete = false

    private var current: Album { (album.isPerson ? store.people : store.albums).first { $0.id == album.id } ?? album }

    var body: some View {
        let list = store.photos(of: current)
        VStack(spacing: 0) {
            HStack {
                Button { back() } label: { Label("Back", systemImage: "chevron.left") }.buttonStyle(.plain).foregroundStyle(Theme.accent)
                Text(current.name).font(.title3.bold()).foregroundStyle(Theme.text).padding(.leading, 8)
                Text("\(list.count) pictures").font(.caption).foregroundStyle(Theme.muted)
                Spacer()
                if current.isPerson || store.writable {
                    Button(current.isPerson ? "Name…" : "Rename…") { text = current.named || !current.isPerson ? current.name : ""; renaming = true }
                }
                if !current.isPerson && store.writable { Button("Delete", role: .destructive) { confirmDelete = true } }
            }.padding(12)
            LibraryGrid(store: store, photos: list, view: view)
        }
        .alert(current.isPerson ? "Name this person" : "Rename the album", isPresented: $renaming) {
            TextField("Name", text: $text)
            Button("OK") {
                let name = text.trimmingCharacters(in: .whitespaces)
                if current.isPerson { store.name(current, name) }
                else if !name.isEmpty { store.update(current) { $0.name = name } }
            }
            Button("Cancel", role: .cancel) {}
        }
        .confirmationDialog("Delete the album “\(current.name)”? The pictures stay.", isPresented: $confirmDelete) {
            Button("Delete", role: .destructive) { store.delete(current); back() }
            Button("Cancel", role: .cancel) {}
        }
    }
}

// MARK: places

/// The pictures on a map: those taken close together are one marker with their number.
struct PlacesView: View {
    @ObservedObject var store: GalleryStore
    let view: (Viewing) -> Void

    private struct Cluster: Identifiable {
        let id: String
        let coordinate: CLLocationCoordinate2D
        let photos: [Photo]
    }

    @State private var chosen: [Photo]?
    @State private var region = MKCoordinateRegion(center: CLLocationCoordinate2D(latitude: 30, longitude: 10),
                                                   span: MKCoordinateSpan(latitudeDelta: 120, longitudeDelta: 200))

    private var clusters: [Cluster] {
        let by = store.byStem
        // Markers are grouped on a grid whose cells follow the zoom.
        let step = max(region.span.latitudeDelta / 14, 0.0005)
        let shown = store.found
        var groups: [String: (lat: Double, lon: Double, photos: [Photo])] = [:]
        for s in store.spots {
            guard let p = by[s.stem], shown.map({ $0.contains(s.stem) }) ?? true else { continue }
            let key = "\(Int((s.lat / step).rounded(.down))):\(Int((s.lon / step).rounded(.down)))"
            var g = groups[key] ?? (0, 0, [])
            g.lat += s.lat; g.lon += s.lon; g.photos.append(p)
            groups[key] = g
        }
        return groups.map { k, g in
            Cluster(id: k, coordinate: CLLocationCoordinate2D(latitude: g.lat / Double(g.photos.count), longitude: g.lon / Double(g.photos.count)),
                    photos: g.photos.sorted(by: Photo.newestFirst))
        }
    }

    var body: some View {
        if store.spots.isEmpty {
            Text("No picture with a position yet: the node reads them once its places index has run.").foregroundStyle(Theme.muted)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            HStack(spacing: 0) {
                Map(coordinateRegion: $region, annotationItems: clusters) { c in
                    MapAnnotation(coordinate: c.coordinate) {
                        Text("\(c.photos.count)").font(.caption.bold()).foregroundStyle(.white)
                            .frame(minWidth: 26, minHeight: 26).padding(3)
                            .background(Circle().fill(Theme.accent)).overlay(Circle().stroke(.white, lineWidth: 2))
                            .onTapGesture { chosen = c.photos }
                    }
                }
                if let chosen {
                    Divider()
                    VStack(spacing: 0) {
                        HStack {
                            Text("\(chosen.count) pictures").font(.headline).foregroundStyle(Theme.text)
                            Spacer()
                            Button { self.chosen = nil } label: { Image(systemName: "xmark.circle.fill") }.buttonStyle(.plain).foregroundStyle(Theme.muted)
                        }.padding(10)
                        LibraryGrid(store: store, photos: chosen, view: view)
                    }.frame(width: 330)
                }
            }
        }
    }
}
