import Foundation

/// What the web gallery shows, read the same way: the pictures of a space (any folder), their
/// thumbnails and descriptions (made by the node, asked for by the hash of the content), and the
/// albums in `.albums/<id>.json` (small files of the space).
enum GalleryNames {
    static let albums = ".albums"
    static let pictures: Set<String> = ["jpg", "jpeg", "png", "gif", "webp", "bmp"]
    /// The pictures the node converts to make a thumbnail; macOS decodes them itself.
    static let converted: Set<String> = ["heic", "heif", "hif", "avif", "tif", "tiff"]
    static let videos: Set<String> = ["mp4", "m4v", "mov", "mkv", "webm", "avi", "3gp", "3g2", "mts", "m2ts", "mpg", "mpeg"]
    static let reserved: Set<String> = [".thumbnails", ".sheets", ".index", ".albums"]
    /// A face counts for the cover from this score of the detector.
    static let sureFace: Float = 0.9
    /// A person is at least this many faces: a face seen once or twice is more often a mistake than somebody.
    static let minFaces: UInt32 = 3

    static func ext(_ path: String) -> String { (path as NSString).pathExtension.lowercased() }

    static func isGalleryMedia(_ path: String) -> Bool {
        let e = ext(path)
        return pictures.contains(e) || converted.contains(e) || videos.contains(e)
    }

    static func isReserved(_ path: String) -> Bool {
        reserved.contains(String(path.split(separator: "/", maxSplits: 1).first ?? ""))
    }

    /// The hash as it is written in file names: letters and digits only.
    static func stem(_ hash: String) -> String { hash.filter { $0.isLetter || $0.isNumber } }
}

private let backupMonth = try! NSRegularExpression(pattern: "(?:^|/)(\\d{4})/(\\d{2})/")
/// The date a camera puts in a file name: `PXL_20261201_141559867.jpg`, `20261201-141559.mp4`.
private let nameDate = try! NSRegularExpression(
    pattern: "(?:^|[^0-9])((?:19|20)\\d{2})(0[1-9]|1[0-2])(0[1-9]|[12]\\d|3[01])[_-]?([01]\\d|2[0-3])([0-5]\\d)([0-5]\\d)")

struct Photo: Identifiable, Hashable {
    let path: String
    let size: Int64
    let modified: Int64
    let hash: String
    /// When it was taken, as `YYYYMMDDHHMMSS` (for ordering): the camera's date, else a date in the
    /// file's name, else the file date, the least reliable.
    let taken: Int64
    /// Year and month it belongs to (`YYYYMM`): the folders of a photo backup, else the date taken.
    let month: Int

    var id: String { hash }
    let stem: String
    var name: String { (path as NSString).lastPathComponent }
    var isVideo: Bool { GalleryNames.videos.contains(GalleryNames.ext(path)) }

    init(path: String, size: Int64, modified: Int64, hash: String, exif: Int64 = 0) {
        self.path = path; self.size = size; self.modified = modified; self.hash = hash
        self.stem = GalleryNames.stem(hash)
        let name = (path as NSString).lastPathComponent
        func group(_ m: NSTextCheckingResult, _ s: String, _ i: Int) -> String { (s as NSString).substring(with: m.range(at: i)) }
        var t: Int64
        if exif > 0 { t = exif }
        else if let m = nameDate.firstMatch(in: name, range: NSRange(location: 0, length: (name as NSString).length)) {
            t = Int64((1...6).map { group(m, name, $0) }.joined()) ?? 0
        } else {
            let c = Calendar.current.dateComponents([.year, .month, .day, .hour, .minute, .second], from: Date(timeIntervalSince1970: TimeInterval(modified)))
            t = Int64(String(format: "%04d%02d%02d%02d%02d%02d", c.year ?? 0, c.month ?? 0, c.day ?? 0, c.hour ?? 0, c.minute ?? 0, c.second ?? 0)) ?? 0
        }
        self.taken = t
        if let m = backupMonth.firstMatch(in: path, range: NSRange(location: 0, length: (path as NSString).length)) {
            self.month = Int(group(m, path, 1))! * 100 + Int(group(m, path, 2))!
        } else { self.month = Int(t / 100_000_000) }
    }

    /// Newest month first, then newest taken, then path.
    static func newestFirst(_ a: Photo, _ b: Photo) -> Bool {
        if a.month != b.month { return a.month > b.month }
        if a.taken != b.taken { return a.taken > b.taken }
        return a.path > b.path
    }
}

func monthLabel(_ month: Int) -> String {
    var c = DateComponents(); c.year = month / 100; c.month = month % 100; c.day = 1
    guard let d = Calendar.current.date(from: c) else { return "\(month)" }
    let f = DateFormatter(); f.setLocalizedDateFormatFromTemplate("MMMM yyyy")
    return f.string(from: d).capitalized
}

/// An album of the space (a small file of `.albums/`), or a person, shown like one.
struct Album: Identifiable, Hashable {
    let id: String
    var name: String
    var created: Int64 = 0
    var cover: String?
    var items: [String]
    /// A person, not a file of the space: where the face is in the cover (x, y, width, height as fractions)…
    var focus: [Float]?
    /// …the key of its surest face (names the person in a correction), and its faces by picture.
    var face: String?
    var faces: [String: [String]] = [:]
    var named = false

    var isPerson: Bool { id.hasPrefix("person:") }

    func json() -> Data {
        let o: [String: Any] = ["name": name, "created": created, "cover": cover as Any? ?? NSNull(), "items": items]
        return (try? JSONSerialization.data(withJSONObject: o)) ?? Data()
    }

    static func parse(id: String, data: Data) -> Album? {
        guard let o = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return nil }
        let name = (o["name"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? "Untitled"
        let items = (o["items"] as? [Any] ?? []).compactMap { ($0 as? String).flatMap { $0.isEmpty ? nil : $0 } }
        let created = (o["created"] as? NSNumber)?.int64Value ?? 0
        return Album(id: id, name: name, created: created, cover: (o["cover"] as? String).flatMap { $0.isEmpty ? nil : $0 }, items: items)
    }
}

/// Where a picture was taken.
struct Spot: Hashable {
    let stem: String
    let lat: Double
    let lon: Double
}
