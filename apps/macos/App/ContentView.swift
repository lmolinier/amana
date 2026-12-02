import FileProvider
import SwiftUI

struct ContentView: View {
    @State private var ticket = (try? AmanaConfig.loadTicket()) ?? ""
    @State private var deviceKey = ""
    @State private var message = ""
    @State private var enabled = false

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Amana in the Finder").font(.title2.bold())

            VStack(alignment: .leading, spacing: 4) {
                Text("Node ticket").font(.headline)
                TextField("amana-peer:…", text: $ticket).textFieldStyle(.roundedBorder)
            }

            VStack(alignment: .leading, spacing: 4) {
                Text("This Mac's key").font(.headline)
                Text("Authorize it on the node: amana remote authorize <key> --label mac")
                    .font(.caption).foregroundStyle(.secondary)
                HStack {
                    Text(deviceKey.isEmpty ? "—" : deviceKey)
                        .font(.system(.caption, design: .monospaced)).textSelection(.enabled).lineLimit(2)
                    Button("Copy") {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(deviceKey, forType: .string)
                    }.disabled(deviceKey.isEmpty)
                }
            }

            HStack {
                Button(enabled ? "Update" : "Add to the Finder") { enable() }
                    .disabled(ticket.trimmingCharacters(in: .whitespaces).isEmpty)
                Button("Remove from the Finder") { disable() }.disabled(!enabled)
            }
            if !message.isEmpty { Text(message).font(.caption).foregroundStyle(.secondary) }
        }
        .padding(20).frame(width: 480)
        .task { await refresh() }
    }

    private func refresh() async {
        do { deviceKey = try AmanaConfig.deviceKey() } catch { message = error.localizedDescription }
        let domains = (try? await NSFileProviderManager.domains()) ?? []
        enabled = domains.contains { $0.identifier.rawValue == AmanaConfig.domainIdentifier }
    }

    private func enable() {
        Task {
            do {
                try AmanaConfig.saveTicket(ticket)
                if !enabled {
                    let domain = NSFileProviderDomain(
                        identifier: NSFileProviderDomainIdentifier(AmanaConfig.domainIdentifier),
                        displayName: "Amana")
                    try await NSFileProviderManager.add(domain)
                }
                message = "Done: Amana is in the Finder's sidebar."
            } catch { message = error.localizedDescription }
            await refresh()
        }
    }

    private func disable() {
        Task {
            do {
                let domains = try await NSFileProviderManager.domains()
                for d in domains where d.identifier.rawValue == AmanaConfig.domainIdentifier {
                    try await NSFileProviderManager.remove(d)
                }
                message = "Removed."
            } catch { message = error.localizedDescription }
            await refresh()
        }
    }
}
