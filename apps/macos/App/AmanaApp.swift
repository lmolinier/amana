import SwiftUI

@main
struct AmanaApp: App {
    @NSApplicationDelegateAdaptor(AmanaAppDelegate.self) private var delegate
    @StateObject private var tray = TrayModel()

    init() {
        // Before anything reads the accounts: those of the earlier identifiers are copied over.
        AmanaConfig.migrateEarlierData()
    }

    var body: some Scene {
        Window("Amana", id: "main") { ContentView() }
            .windowResizability(.contentSize)
        // The icon of the menu bar.
        MenuBarExtra {
            TrayMenu(tray: tray)
        } label: {
            Image("TrayIcon")
        }
        // The gallery of an account, opened from its card.
        WindowGroup("Gallery", id: "gallery", for: String.self) { $id in
            if let id, let account = Accounts.find(id) { GalleryView(account: account) }
            else { Text("This account is gone.").padding(40) }
        }
        .defaultSize(width: 1000, height: 720)
        // This Mac as a node of the community (hosting, local copies).
        Window("This Mac as a node", id: "host") { HostView() }
    }
}
