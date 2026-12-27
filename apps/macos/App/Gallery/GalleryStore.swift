import AppKit
import Foundation

/// The gallery of one account: the space shown, its pictures, albums, persons and places, and the
/// connection that reads them. Calls to the node run off the main thread.
@MainActor
final class GalleryStore: ObservableObject {
    let account: Account
    @Published private(set) var spaces: [SpaceInfo] = []
    @Published var space = "" { didSet { if space != oldValue, !space.isEmpty { spaceChanged() } } }
    @Published private(set) var photos: [Photo] = []
    @Published private(set) var albums: [Album] = []
    @Published private(set) var people: [Album] = []
    @Published private(set) var spots: [Spot] = []
    @Published private(set) var loading = false
    @Published var error: String?
    /// The hashes' stems that answer the search in the field, nil when there is no search.
    @Published private(set) var found: Set<String>?
    @Published private(set) var thumbs: Thumbs?
    /// Bigger thumbnails (the 512 px the node stores), for covers and the viewer's first picture.
    @Published private(set) var bigThumbs: Thumbs?

    private var client: AmanaClient?
    private var loadTask: Task<Void, Never>?
    private var placeNames: [String: String]?
    private var searchTask: Task<Void, Never>?

    init(account: Account) { self.account = account }

    var writable: Bool { spaces.first { $0.name == space }?.owned ?? false }
    var byStem: [String: Photo] { Dictionary(photos.map { ($0.stem, $0) }, uniquingKeysWith: { a, _ in a }) }

    // MARK: connection

    /// Runs a call to the node off the main thread; a connection that broke is made again once.
    func call<T: Sendable>(_ work: @escaping @Sendable (AmanaClient) throws -> T) async throws -> T {
        let account = self.account
        let existing = client
        do {
            return try await Task.detached {
                let c = try existing ?? AmanaConfig.connect(account)
                return try work(c)
            }.value
        } catch AmanaError.Network {
            client = nil
            return try await Task.detached { try work(AmanaConfig.connect(account)) }.value
        }
    }

    func start() {
        guard spaces.isEmpty else { return }
        loading = true
        Task {
            do {
                let account = self.account
                let c = try await Task.detached { try AmanaConfig.connect(account) }.value
                client = c
                let list = try await Task.detached { try c.spaces() }.value
                spaces = list
                let saved = UserDefaults.standard.string(forKey: "space.\(account.id)")
                space = [saved, "photos"].compactMap { $0 }.first { s in list.contains { $0.name == s } } ?? list.first?.name ?? ""
                if list.isEmpty { loading = false }
            } catch { self.error = error.localizedDescription; loading = false }
        }
    }

    private func spaceChanged() {
        UserDefaults.standard.set(space, forKey: "space.\(account.id)")
        photos = []; albums = []; people = []; spots = []; found = nil; placeNames = nil
        if let c = client {
            thumbs = Thumbs(client: c, space: space)
            bigThumbs = Thumbs(client: c, space: space, size: 0)
        }
        reload()
    }

    func reload() {
        loadTask?.cancel()
        let space = self.space
        loading = true; error = nil
        loadTask = Task {
            do {
                let list = try await call { try Self.readPhotos($0, space) }
                if Task.isCancelled || space != self.space { return }
                photos = list
                loading = false
                // The rest comes after the pictures, which are what the screen shows first.
                async let albumList = call { try Self.readAlbums($0, space) }
                async let spotList = call { try Self.readSpots($0, space) }
                async let peopleList = call { try Self.readPeople($0, space, list) }
                albums = (try? await albumList) ?? []
                spots = (try? await spotList) ?? []
                people = (try? await peopleList) ?? []
            } catch {
                if !Task.isCancelled { self.error = error.localizedDescription; loading = false }
            }
        }
    }

    // MARK: reading

    private nonisolated static func readPhotos(_ c: AmanaClient, _ space: String) throws -> [Photo] {
        var taken: [String: Int64] = [:]
        // The date each picture was taken, from the node's `facts` index; an older node has none.
        for r in (try? c.indexRecords(space: space, kind: "facts")) ?? [] {
            guard let o = try? JSONSerialization.jsonObject(with: r.body) as? [String: Any], let t = o["t"] as? String, t.count >= 10 else { continue }
            let digits = String(t.filter { $0.isNumber }.prefix(14))
            if digits.count >= 8, let v = Int64(digits.padding(toLength: 14, withPad: "0", startingAt: 0)) { taken[GalleryNames.stem(r.hash)] = v }
        }
        return try c.pictures(space: space)
            .filter { GalleryNames.isGalleryMedia($0.path) && !GalleryNames.isReserved($0.path) }
            .map { Photo(path: $0.path, size: Int64($0.size), modified: Int64($0.modified), hash: $0.contentHash, exif: taken[GalleryNames.stem($0.contentHash)] ?? 0) }
            .sorted(by: Photo.newestFirst)
    }

    private nonisolated static func readAlbums(_ c: AmanaClient, _ space: String) throws -> [Album] {
        let files: [EntryInfo]
        do { files = try c.list(space: space, path: GalleryNames.albums) } catch AmanaError.NotFound { return [] }
        let tmp = FileManager.default.temporaryDirectory.appendingPathComponent("amana-albums-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: tmp, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tmp) }
        var out: [Album] = []
        let lock = NSLock()
        DispatchQueue.concurrentPerform(iterations: files.count) { i in
            let f = files[i]
            guard !f.isDir, f.name.hasSuffix(".json") else { return }
            let dest = tmp.appendingPathComponent(f.name)
            guard (try? c.download(space: space, path: "\(GalleryNames.albums)/\(f.name)", destination: dest.path)) != nil,
                  let data = try? Data(contentsOf: dest),
                  let album = Album.parse(id: String(f.name.dropLast(5)), data: data) else { return }
            lock.lock(); out.append(album); lock.unlock()
        }
        return out.sorted { $0.name.lowercased() < $1.name.lowercased() }
    }

    private nonisolated static func readSpots(_ c: AmanaClient, _ space: String) throws -> [Spot] {
        try c.indexRecords(space: space, kind: "places").compactMap { r in
            guard let o = try? JSONSerialization.jsonObject(with: r.body) as? [String: Any],
                  let lat = o["lat"] as? Double, let lon = o["lon"] as? Double else { return nil }
            return Spot(stem: GalleryNames.stem(r.hash), lat: lat, lon: lon)
        }
    }

    /// The persons, as the node's `faces` index and what was corrected give them: one pseudo-album each, the biggest first.
    private nonisolated static func readPeople(_ c: AmanaClient, _ space: String, _ photos: [Photo]) throws -> [Album] {
        let byStem = Dictionary(photos.map { ($0.stem, $0) }, uniquingKeysWith: { a, _ in a })
        var n = 0
        return try c.people(space: space, minFaces: GalleryNames.minFaces, limit: 200).compactMap { person in
            n += 1
            let here = person.faces.compactMap { f in byStem[GalleryNames.stem(f.picture)].map { ($0, f) } }
            if here.isEmpty { return nil }
            let sure = here.filter { $0.1.score >= GalleryNames.sureFace }
            let (coverPhoto, coverFace) = (sure.isEmpty ? here : sure).max { $0.0.taken < $1.0.taken } ?? here[0]
            let inside = Set(here.map { $0.0.stem })
            return Album(
                id: "person:\(person.faces[0].key)", name: person.name ?? "Person \(n)", cover: coverPhoto.hash,
                items: photos.filter { inside.contains($0.stem) }.map { $0.hash },
                focus: [coverFace.x, coverFace.y, coverFace.width, coverFace.height],
                face: person.faces[0].key,
                faces: Dictionary(grouping: here, by: { $0.0.hash }).mapValues { $0.map { $0.1.key } },
                named: person.name != nil)
        }
    }

    // MARK: search

    /// Looks for pictures (a date, a place, a folder, a camera…); an empty text ends the search.
    func search(_ text: String) {
        searchTask?.cancel()
        let q = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if q.isEmpty { found = nil; return }
        let space = self.space
        searchTask = Task {
            try? await Task.sleep(nanoseconds: 300_000_000)
            if Task.isCancelled { return }
            do {
                let hashes = try await call { try $0.search(space: space, query: q) }
                if !Task.isCancelled { found = Set(hashes.map(GalleryNames.stem)) }
            } catch { if !Task.isCancelled { self.error = error.localizedDescription } }
        }
    }

    var shown: [Photo] { found.map { f in photos.filter { f.contains($0.stem) } } ?? photos }

    // MARK: pictures

    func photos(of album: Album) -> [Photo] {
        let by = byStem
        return album.items.compactMap { by[GalleryNames.stem($0)] }.sorted(by: Photo.newestFirst)
    }

    func meta(_ photo: Photo) async -> [String: Any]? {
        let (space, stem) = (self.space, photo.stem)
        guard let data = try? await call({ try $0.pictureMeta(space: space, hash: stem) }) else { return nil }
        return (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
    }

    /// The name of the place a picture was taken ("Montrouge, FR"), from the node's `geo` index read once per space.
    func placeName(_ photo: Photo) async -> String? {
        if placeNames == nil {
            let space = self.space
            let names = try? await call { c -> [String: String] in
                var out: [String: String] = [:]
                for r in try c.indexRecords(space: space, kind: "geo") {
                    guard let o = try? JSONSerialization.jsonObject(with: r.body) as? [String: Any], let city = o["c"] as? String else { continue }
                    out[GalleryNames.stem(r.hash)] = [city, o["k"] as? String ?? ""].filter { !$0.isEmpty }.joined(separator: ", ")
                }
                return out
            }
            placeNames = names ?? [:]
        }
        return placeNames?[photo.stem]
    }

    /// The original, downloaded to a file of the cache (kept for the next look).
    func original(_ photo: Photo) async throws -> URL {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("amana-gallery/\(account.id)/\(space.replacingOccurrences(of: "/", with: "_"))", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let dest = dir.appendingPathComponent("\(photo.stem)-\(photo.name)")
        if FileManager.default.fileExists(atPath: dest.path) { return dest }
        let (space, path) = (self.space, photo.path)
        let part = dest.appendingPathExtension("part")
        _ = try await call { try $0.download(space: space, path: path, destination: part.path) }
        try? FileManager.default.removeItem(at: dest)
        try FileManager.default.moveItem(at: part, to: dest)
        return dest
    }

    // MARK: changing albums and persons

    func createAlbum(name: String, items: [String]) {
        let space = self.space
        let album = Album(id: String(UUID().uuidString.lowercased().prefix(8)), name: name, created: Int64(Date().timeIntervalSince1970), cover: items.first, items: items)
        Task {
            do { try await call { try Self.save($0, space, album) }; albums = (albums + [album]).sorted { $0.name.lowercased() < $1.name.lowercased() } }
            catch { self.error = error.localizedDescription }
        }
    }

    /// Changes an album from what the node has *now*, not from what the screen showed: the web
    /// interface or another device may have changed it since.
    func update(_ album: Album, _ change: @escaping @Sendable (inout Album) -> Void) {
        let space = self.space
        Task {
            do {
                let fresh = try await call { c -> Album in
                    let tmp = FileManager.default.temporaryDirectory.appendingPathComponent("album-\(UUID().uuidString).json")
                    defer { try? FileManager.default.removeItem(at: tmp) }
                    _ = try c.download(space: space, path: "\(GalleryNames.albums)/\(album.id).json", destination: tmp.path)
                    guard var a = Album.parse(id: album.id, data: try Data(contentsOf: tmp)) else { throw AmanaError.Other("unreadable album") }
                    change(&a)
                    try Self.save(c, space, a)
                    return a
                }
                albums = albums.map { $0.id == fresh.id ? fresh : $0 }
            } catch { self.error = error.localizedDescription }
        }
    }

    func delete(_ album: Album) {
        let space = self.space
        Task {
            do { try await call { try $0.delete(space: space, path: "\(GalleryNames.albums)/\(album.id).json") }; albums.removeAll { $0.id == album.id } }
            catch { self.error = error.localizedDescription }
        }
    }

    private nonisolated static func save(_ c: AmanaClient, _ space: String, _ album: Album) throws {
        let tmp = FileManager.default.temporaryDirectory.appendingPathComponent("album-\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: tmp) }
        try album.json().write(to: tmp)
        _ = try c.upload(space: space, path: "\(GalleryNames.albums)/\(album.id).json", source: tmp.path)
    }

    /// Names the person (an empty name takes it away).
    func name(_ person: Album, _ name: String) {
        guard let face = person.face else { return }
        let space = self.space
        Task {
            do { try await call { try $0.peopleName(space: space, face: face, name: name) }; reload() }
            catch { self.error = error.localizedDescription }
        }
    }
}
