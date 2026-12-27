import SwiftUI

@main
struct AmanaApp: App {
    var body: some Scene {
        WindowGroup("Amana") { ContentView() }
            .windowResizability(.contentSize)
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
