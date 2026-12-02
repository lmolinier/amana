import FileProvider

/// Lists one folder. A change in the space (its latest version number) makes the sync anchor
/// expire: the system then lists the folder again and reconciles, deletions included.
final class ContainerEnumerator: NSObject, NSFileProviderEnumerator {
    private let container: NSFileProviderItemIdentifier
    private let provider: FileProviderExtension

    init(container: NSFileProviderItemIdentifier, provider: FileProviderExtension) {
        self.container = container
        self.provider = provider
        super.init()
        provider.track(container)
    }

    func invalidate() { provider.untrack(container) }

    func enumerateItems(for observer: NSFileProviderEnumerationObserver, startingAt page: NSFileProviderPage) {
        provider.background({ try self.provider.children(of: self.container) }) { result in
            switch result {
            case .success(let items):
                observer.didEnumerate(items)
                observer.finishEnumerating(upTo: nil)
            case .failure(let e): observer.finishEnumeratingWithError(e.asProviderError)
            }
        }
    }

    func currentSyncAnchor(completionHandler: @escaping (NSFileProviderSyncAnchor?) -> Void) {
        provider.background({ try self.provider.anchor(of: self.container) }) { result in
            completionHandler((try? result.get()).map { NSFileProviderSyncAnchor(Data($0.utf8)) })
        }
    }

    func enumerateChanges(for observer: NSFileProviderChangeObserver, from anchor: NSFileProviderSyncAnchor) {
        provider.background({ try self.provider.anchor(of: self.container) }) { result in
            switch result {
            case .success(let now) where Data(now.utf8) == anchor.rawValue:
                observer.finishEnumeratingChanges(upTo: anchor, moreComing: false)
            case .success:
                observer.finishEnumeratingWithError(NSFileProviderError(.syncAnchorExpired))
            case .failure(let e): observer.finishEnumeratingWithError(e.asProviderError)
            }
        }
    }
}

/// The working set holds nothing: the folders are enumerated when opened.
final class WorkingSetEnumerator: NSObject, NSFileProviderEnumerator {
    func invalidate() {}
    func enumerateItems(for observer: NSFileProviderEnumerationObserver, startingAt page: NSFileProviderPage) {
        observer.finishEnumerating(upTo: nil)
    }
    func currentSyncAnchor(completionHandler: @escaping (NSFileProviderSyncAnchor?) -> Void) {
        completionHandler(NSFileProviderSyncAnchor(Data("0".utf8)))
    }
    func enumerateChanges(for observer: NSFileProviderChangeObserver, from anchor: NSFileProviderSyncAnchor) {
        observer.finishEnumeratingChanges(upTo: anchor, moreComing: false)
    }
}
