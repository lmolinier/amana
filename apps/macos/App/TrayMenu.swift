import FileProvider
import SwiftUI

/// What the menu of the menu bar shows: the accounts of this Mac and the state of its node. It is
/// read again every 20 seconds, so the menu is current when it opens.
@MainActor
final class TrayModel: ObservableObject {
    @Published private(set) var accounts: [Account] = []
    let host = HostModel()
    private var timer: Timer?

    init() {
        Task { await refresh() }
        timer = Timer.scheduledTimer(withTimeInterval: 20, repeats: true) { [weak self] _ in
            Task { @MainActor in await self?.refresh() }
        }
    }

    func refresh() async {
        accounts = Accounts.list()
        await host.refresh()
    }

    /// The folder of an account in the Finder.
    func openInFinder(_ account: Account) async {
        let domains = (try? await NSFileProviderManager.domains()) ?? []
        guard let domain = domains.first(where: { $0.identifier.rawValue == account.domainIdentifier }),
              let manager = NSFileProviderManager(for: domain),
              let url = try? await manager.getUserVisibleURL(for: .rootContainer) else { return }
        NSWorkspace.shared.open(url)
    }

    var nodeLine: String {
        switch host.state {
        case .unknown: return "Node: …"
        case .noNode: return "This Mac is not a node"
        case .stopped: return "Node stopped"
        case .running: return host.peers == 1 ? "Node running · 1 peer" : "Node running · \(host.peers) peers"
        }
    }
}

/// The menu of the menu bar: the gallery and the folder of each account, the node of this Mac.
struct TrayMenu: View {
    @ObservedObject var tray: TrayModel
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        if tray.accounts.isEmpty {
            Button("Log in…") { show("main") }
        } else {
            ForEach(tray.accounts, id: \.id) { account in
                Menu(account.displayName) {
                    Button("Gallery") { show("gallery", value: account.id) }
                    Button("Open in Finder") { Task { await tray.openInFinder(account) } }
                }
            }
        }
        Divider()
        Text(tray.nodeLine)
        if tray.host.state == .running {
            Button("Synchronize now") { Task { await tray.host.syncNow() } }
        }
        Button("This Mac as a node…") { show("host") }
        Divider()
        Button("Open Amana") { show("main") }
        Button("Quit Amana") { NSApp.terminate(nil) }.keyboardShortcut("q")
    }

    private func show(_ id: String) {
        openWindow(id: id)
        NSApp.activate(ignoringOtherApps: true)
    }

    private func show(_ id: String, value: String) {
        openWindow(id: id, value: value)
        NSApp.activate(ignoringOtherApps: true)
    }
}

/// The app stays in the menu bar when its last window is closed.
final class AmanaAppDelegate: NSObject, NSApplicationDelegate {
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }
}
