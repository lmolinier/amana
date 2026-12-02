import FileProvider
import UniformTypeIdentifiers

/// Identifiers: `i:<space>/<path>`. The root of a space has an empty path. The system's own
/// identifiers (root, working set, trash) never start with `i:`.
struct ItemPath: Equatable {
    let space: String
    let path: String

    var identifier: NSFileProviderItemIdentifier { NSFileProviderItemIdentifier("i:\(space)/\(path)") }

    init(space: String, path: String) { self.space = space; self.path = path }

    init?(_ identifier: NSFileProviderItemIdentifier) {
        let raw = identifier.rawValue
        guard raw.hasPrefix("i:"), let slash = raw.firstIndex(of: "/") else { return nil }
        space = String(raw[raw.index(raw.startIndex, offsetBy: 2)..<slash])
        path = String(raw[raw.index(after: slash)...])
    }

    var isSpaceRoot: Bool { path.isEmpty }
    var name: String { (path as NSString).lastPathComponent }
    var parentPath: String { (path as NSString).deletingLastPathComponent }

    var parent: NSFileProviderItemIdentifier {
        isSpaceRoot ? .rootContainer : ItemPath(space: space, path: parentPath).identifier
    }

    func child(_ name: String) -> ItemPath {
        ItemPath(space: space, path: path.isEmpty ? name : path + "/" + name)
    }
}

final class AmanaItem: NSObject, NSFileProviderItem {
    let itemIdentifier: NSFileProviderItemIdentifier
    let parentItemIdentifier: NSFileProviderItemIdentifier
    let filename: String
    private let isDir: Bool
    private let size: UInt64
    private let modified: UInt64
    private let writable: Bool

    init(path: ItemPath, name: String? = nil, isDir: Bool, size: UInt64, modified: UInt64, writable: Bool) {
        itemIdentifier = path.identifier
        parentItemIdentifier = path.parent
        filename = name ?? (path.isSpaceRoot ? path.space : path.name)
        self.isDir = isDir
        self.size = size
        self.modified = modified
        self.writable = writable
    }

    convenience init(space: SpaceInfo) {
        self.init(path: ItemPath(space: space.name, path: ""), isDir: true, size: 0, modified: 0, writable: space.owned)
    }

    convenience init(path: ItemPath, entry: EntryInfo, writable: Bool) {
        self.init(path: path, isDir: entry.isDir, size: entry.size, modified: entry.modified, writable: writable)
    }

    var contentType: UTType {
        isDir ? .folder : (UTType(filenameExtension: (filename as NSString).pathExtension) ?? .data)
    }

    var capabilities: NSFileProviderItemCapabilities {
        if isDir {
            // A space (the root of itself) can be neither renamed, moved nor deleted yet.
            guard writable else { return [.allowsReading, .allowsContentEnumerating] }
            var caps: NSFileProviderItemCapabilities = [.allowsReading, .allowsContentEnumerating, .allowsAddingSubItems]
            if !itemIdentifier.rawValue.hasSuffix("/") { caps.formUnion([.allowsDeleting, .allowsRenaming, .allowsReparenting]) }
            return caps
        }
        return writable ? [.allowsReading, .allowsWriting, .allowsDeleting, .allowsRenaming, .allowsReparenting] : [.allowsReading]
    }

    var documentSize: NSNumber? { isDir ? nil : NSNumber(value: size) }
    var contentModificationDate: Date? { modified == 0 ? nil : Date(timeIntervalSince1970: TimeInterval(modified)) }

    var itemVersion: NSFileProviderItemVersion {
        let token = Data("\(modified)-\(size)".utf8)
        return NSFileProviderItemVersion(contentVersion: token, metadataVersion: token)
    }
}

extension Error {
    /// The error the Finder understands.
    var asProviderError: Error {
        guard let e = self as? AmanaError else { return self }
        switch e {
        case .NotAuthorized: return NSFileProviderError(.notAuthenticated)
        case .NotFound: return NSFileProviderError(.noSuchItem)
        case .AlreadyExists: return NSFileProviderError(.filenameCollision)
        case .Network: return NSFileProviderError(.serverUnreachable)
        case .Other: return self
        }
    }
}
