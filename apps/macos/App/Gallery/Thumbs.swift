import AppKit
import Foundation

/// The thumbnails of one space, asked of the node in batches (one round trip for many pictures) and
/// kept in memory. The node makes them; nothing is decoded from the originals here.
actor ThumbLoader {
    private let client: AmanaClient
    private let space: String
    private let size: UInt16
    private var waiting: [String: [CheckedContinuation<Data?, Never>]] = [:]
    private var order: [String] = []
    private var flushing = false

    init(client: AmanaClient, space: String, size: UInt16) {
        self.client = client; self.space = space; self.size = size
    }

    func data(_ stem: String) async -> Data? {
        await withCheckedContinuation { c in
            waiting[stem, default: []].append(c)
            if waiting[stem]!.count == 1 { order.append(stem) }
            if !flushing { flushing = true; Task { await flush() } }
        }
    }

    private func flush() async {
        try? await Task.sleep(nanoseconds: 30_000_000)
        while !order.isEmpty {
            let batch = Array(order.prefix(48))
            order.removeFirst(batch.count)
            let (client, space, size) = (self.client, self.space, self.size)
            let result = try? await Task.detached { try client.thumbnails(space: space, hashes: batch, size: size) }.value
            var found: [String: Data] = [:]
            result?.found.forEach { found[$0.hash] = $0.jpeg }
            for s in batch {
                for c in waiting.removeValue(forKey: s) ?? [] { c.resume(returning: found[s]) }
            }
        }
        flushing = false
    }
}

/// Thumbnails as images, for the cells of the grids.
final class Thumbs {
    private let loader: ThumbLoader
    private let cache = NSCache<NSString, NSImage>()
    /// A picture the node has no thumbnail of yet is asked for again later, a few times.
    private static let retryDelays: [UInt64] = [2, 5, 15, 45, 120]

    init(client: AmanaClient, space: String, size: UInt16 = 256) {
        loader = ThumbLoader(client: client, space: space, size: size)
        cache.countLimit = 4000
    }

    func cached(_ stem: String) -> NSImage? { cache.object(forKey: stem as NSString) }

    func image(_ stem: String) async -> NSImage? {
        if let i = cached(stem) { return i }
        for delay in [0] + Self.retryDelays {
            if delay > 0 { try? await Task.sleep(nanoseconds: delay * 1_000_000_000) }
            if Task.isCancelled { return nil }
            if let d = await loader.data(stem), let img = NSImage(data: d) {
                cache.setObject(img, forKey: stem as NSString)
                return img
            }
        }
        return nil
    }
}
