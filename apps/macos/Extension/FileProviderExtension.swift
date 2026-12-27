import FileProvider
import Foundation

final class FileProviderExtension: NSObject, NSFileProviderReplicatedExtension {
    private let domain: NSFileProviderDomain
    private let manager: NSFileProviderManager?
    private let queue = DispatchQueue(label: "amana.provider", qos: .userInitiated, attributes: .concurrent)
    private let lock = NSLock()
    private var client: AmanaClient?
    private var tracked = Set<NSFileProviderItemIdentifier>()
    private var poller: DispatchSourceTimer?

    required init(domain: NSFileProviderDomain) {
        self.domain = domain
        self.manager = NSFileProviderManager(for: domain)
        super.init()
        startPolling()
    }

    func invalidate() {
        poller?.cancel()
        lock.lock(); client = nil; lock.unlock()
    }

    // MARK: connection and plumbing

    private func connected() throws -> AmanaClient {
        lock.lock(); defer { lock.unlock() }
        if let client { return client }
        let c = try AmanaConfig.connect(domain: domain.identifier.rawValue)
        client = c
        return c
    }

    /// Drops the connection after a network failure, so that the next call reconnects.
    private func reset() { lock.lock(); client = nil; lock.unlock() }

    func background<T>(_ work: @escaping () throws -> T, _ done: @escaping (Result<T, Error>) -> Void) {
        queue.async {
            do { done(.success(try work())) } catch {
                if case AmanaError.Network = error { self.reset() }
                done(.failure(error))
            }
        }
    }

    private func finish<T>(_ progress: Progress, _ work: @escaping () throws -> T, _ done: @escaping (Result<T, Error>) -> Void) -> Progress {
        background(work) { result in
            progress.completedUnitCount = 1
            done(result.mapError { $0.asProviderError })
        }
        return progress
    }

    func track(_ id: NSFileProviderItemIdentifier) { lock.lock(); tracked.insert(id); lock.unlock() }
    func untrack(_ id: NSFileProviderItemIdentifier) { lock.lock(); tracked.remove(id); lock.unlock() }

    /// Asks the system to look again at the folders it shows: it compares the sync anchors.
    private func startPolling() {
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(deadline: .now() + 30, repeating: 30)
        timer.setEventHandler { [weak self] in
            guard let self, let manager = self.manager else { return }
            self.lock.lock(); let ids = self.tracked; self.lock.unlock()
            for id in ids { manager.signalEnumerator(for: id) { _ in } }
        }
        timer.resume()
        poller = timer
    }

    // MARK: reading the tree

    private func spaces() throws -> [SpaceInfo] { try connected().spaces() }

    private func writable(_ space: String) throws -> Bool {
        try spaces().first { $0.name == space }?.owned ?? false
    }

    func children(of container: NSFileProviderItemIdentifier) throws -> [NSFileProviderItem] {
        if container == .rootContainer { return try spaces().map { AmanaItem(space: $0) } }
        guard let at = ItemPath(container) else { throw NSFileProviderError(.noSuchItem) }
        let canWrite = try writable(at.space)
        return try connected().list(space: at.space, path: at.path).map {
            AmanaItem(path: at.child($0.name), entry: $0, writable: canWrite)
        }
    }

    func anchor(of container: NSFileProviderItemIdentifier) throws -> String {
        if container == .rootContainer { return try spaces().map { $0.name }.sorted().joined(separator: "\u{1}") }
        guard let at = ItemPath(container) else { throw NSFileProviderError(.noSuchItem) }
        return String(try connected().latestSeq(space: at.space) ?? 0)
    }

    private func lookup(_ at: ItemPath) throws -> AmanaItem {
        if at.isSpaceRoot {
            guard let s = try spaces().first(where: { $0.name == at.space }) else { throw NSFileProviderError(.noSuchItem) }
            return AmanaItem(space: s)
        }
        let canWrite = try writable(at.space)
        let siblings = try connected().list(space: at.space, path: at.parentPath)
        guard let e = siblings.first(where: { $0.name == at.name }) else { throw NSFileProviderError(.noSuchItem) }
        return AmanaItem(path: at, entry: e, writable: canWrite)
    }

    // MARK: NSFileProviderReplicatedExtension

    func item(for identifier: NSFileProviderItemIdentifier, request: NSFileProviderRequest,
              completionHandler: @escaping (NSFileProviderItem?, Error?) -> Void) -> Progress {
        let p = Progress(totalUnitCount: 1)
        guard let at = ItemPath(identifier) else {
            completionHandler(nil, NSFileProviderError(.noSuchItem)); return p
        }
        return finish(p, { try self.lookup(at) }) { completionHandler((try? $0.get()), $0.failure) }
    }

    func fetchContents(for itemIdentifier: NSFileProviderItemIdentifier, version requestedVersion: NSFileProviderItemVersion?,
                       request: NSFileProviderRequest,
                       completionHandler: @escaping (URL?, NSFileProviderItem?, Error?) -> Void) -> Progress {
        let p = Progress(totalUnitCount: 1)
        guard let at = ItemPath(itemIdentifier), let manager else {
            completionHandler(nil, nil, NSFileProviderError(.noSuchItem)); return p
        }
        return finish(p, { () -> (URL, AmanaItem) in
            let dir = try manager.temporaryDirectoryURL()
            let url = dir.appendingPathComponent(UUID().uuidString)
            _ = try self.connected().download(space: at.space, path: at.path, destination: url.path)
            return (url, try self.lookup(at))
        }) { r in
            switch r {
            case .success(let (url, item)): completionHandler(url, item, nil)
            case .failure(let e): completionHandler(nil, nil, e)
            }
        }
    }

    func createItem(basedOn template: NSFileProviderItem, fields: NSFileProviderItemFields, contents url: URL?,
                    options: NSFileProviderCreateItemOptions = [], request: NSFileProviderRequest,
                    completionHandler: @escaping (NSFileProviderItem?, NSFileProviderItemFields, Bool, Error?) -> Void) -> Progress {
        let p = Progress(totalUnitCount: 1)
        let isFolder = template.contentType == .folder
        return finish(p, { () -> AmanaItem in
            let client = try self.connected()
            if template.parentItemIdentifier == .rootContainer {
                // Only a space can live at the root.
                guard isFolder else { throw NSFileProviderError(.noSuchItem) }
                return AmanaItem(space: try client.createSpace(name: template.filename))
            }
            guard let parent = ItemPath(template.parentItemIdentifier) else { throw NSFileProviderError(.noSuchItem) }
            let at = parent.child(template.filename)
            if isFolder {
                do { try client.makeDir(space: at.space, path: at.path) }
                catch AmanaError.AlreadyExists { throw NSFileProviderError(.filenameCollision) }
            } else {
                guard let url else { throw NSFileProviderError(.noSuchItem) }
                _ = try client.upload(space: at.space, path: at.path, source: url.path)
            }
            return try self.lookup(at)
        }) { r in
            switch r {
            case .success(let item): completionHandler(item, [], false, nil)
            case .failure(let e): completionHandler(nil, [], false, e)
            }
        }
    }

    func modifyItem(_ item: NSFileProviderItem, baseVersion version: NSFileProviderItemVersion,
                    changedFields: NSFileProviderItemFields, contents newContents: URL?,
                    options: NSFileProviderModifyItemOptions = [], request: NSFileProviderRequest,
                    completionHandler: @escaping (NSFileProviderItem?, NSFileProviderItemFields, Bool, Error?) -> Void) -> Progress {
        let p = Progress(totalUnitCount: 1)
        guard var at = ItemPath(item.itemIdentifier) else {
            completionHandler(nil, [], false, NSFileProviderError(.noSuchItem)); return p
        }
        let moves = !changedFields.intersection([.filename, .parentItemIdentifier]).isEmpty
        // Where it goes: another folder of the same space, and/or another name.
        var destination = at
        if moves {
            if item.parentItemIdentifier == .rootContainer {
                // Only spaces live at the root, and a space cannot be renamed or moved.
                completionHandler(nil, [], false, NSFileProviderError(.cannotSynchronize)); return p
            }
            guard let parent = ItemPath(item.parentItemIdentifier), parent.space == at.space else {
                completionHandler(nil, [], false, NSFileProviderError(.cannotSynchronize)); return p
            }
            destination = parent.child(item.filename)
        }
        let source = at
        at = destination
        return finish(p, { () -> AmanaItem in
            let client = try self.connected()
            // Content first, at the current place, then the move: one failure never loses both.
            if changedFields.contains(.contents), let newContents {
                _ = try client.upload(space: source.space, path: source.path, source: newContents.path)
            }
            if moves && source != destination {
                do { try client.rename(space: source.space, from: source.path, to: destination.path) }
                catch AmanaError.AlreadyExists { throw NSFileProviderError(.filenameCollision) }
            }
            return try self.lookup(at)
        }) { r in
            switch r {
            case .success(let item): completionHandler(item, [], false, nil)
            case .failure(let e): completionHandler(nil, [], false, e)
            }
        }
    }

    func deleteItem(identifier: NSFileProviderItemIdentifier, baseVersion version: NSFileProviderItemVersion,
                    options: NSFileProviderDeleteItemOptions = [], request: NSFileProviderRequest,
                    completionHandler: @escaping (Error?) -> Void) -> Progress {
        let p = Progress(totalUnitCount: 1)
        guard let at = ItemPath(identifier), !at.isSpaceRoot else {
            completionHandler(NSFileProviderError(.cannotSynchronize)); return p
        }
        return finish(p, { try self.connected().delete(space: at.space, path: at.path) }) { completionHandler($0.failure) }
    }

    func enumerator(for containerItemIdentifier: NSFileProviderItemIdentifier, request: NSFileProviderRequest) throws -> NSFileProviderEnumerator {
        if containerItemIdentifier == .workingSet { return WorkingSetEnumerator() }
        if containerItemIdentifier == .trashContainer { throw NSFileProviderError(.noSuchItem) }
        return ContainerEnumerator(container: containerItemIdentifier, provider: self)
    }
}

private extension Result {
    var failure: Failure? { if case .failure(let e) = self { return e } else { return nil } }
}
