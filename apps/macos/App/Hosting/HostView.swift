import AppKit
import SwiftUI

/// This Mac as a node of the community: hosts the others' encrypted backups, keeps local copies of shared spaces.
struct HostView: View {
    @StateObject private var model = HostModel()
    @State private var timer: Timer?

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                header
                switch model.state {
                case .unknown: ProgressView().frame(maxWidth: .infinity)
                case .noNode: CreateNodeCard(model: model)
                case .stopped: StoppedCard(model: model)
                case .running: RunningView(model: model)
                }
                if !model.message.isEmpty { Text(model.message).font(.caption).foregroundStyle(Theme.muted) }
            }.padding(24)
        }
        .frame(minWidth: 560, minHeight: 520).background(Theme.bg)
        .task { await model.refresh() }
        .onAppear { timer = Timer.scheduledTimer(withTimeInterval: 20, repeats: true) { _ in Task { @MainActor in await model.refresh() } } }
        .onDisappear { timer?.invalidate() }
        .sheet(isPresented: Binding(get: { model.mnemonic != nil }, set: { if !$0 { model.mnemonic = nil } })) {
            RecoveryView(account: "this Mac’s node", phrase: model.mnemonic ?? "") { model.mnemonic = nil }
        }
        .sheet(isPresented: Binding(get: { model.token != nil }, set: { if !$0 { model.token = nil } })) {
            TokenSheet(title: model.token?.title ?? "", text: model.token?.text ?? "") { model.token = nil }
        }
        .sheet(isPresented: Binding(get: { model.joinRequest != nil }, set: { if !$0 { model.joinRequest = nil } })) {
            if let j = model.joinRequest { JoinRequestSheet(request: j) { model.joinRequest = nil } }
        }
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text("This Mac as a node").font(.title2.bold()).foregroundStyle(Theme.text)
            Text("It keeps encrypted copies of the other members’ spaces (it cannot read them), and a full readable copy of the spaces shared with you.")
                .font(.callout).foregroundStyle(Theme.muted)
        }
    }
}

private struct Card<Content: View>: View {
    let title: String
    @ViewBuilder let content: Content
    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(title).font(.headline).foregroundStyle(Theme.text)
            content
        }
        .padding(16).frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 16).fill(Theme.panel))
        .overlay(RoundedRectangle(cornerRadius: 16).stroke(Theme.muted.opacity(0.2)))
    }
}

private struct CreateNodeCard: View {
    @ObservedObject var model: HostModel
    @State private var one = ""
    @State private var two = ""
    @State private var quota = 50
    @State private var dir = NodeCLI.dataDir

    var body: some View {
        Card(title: "Make this Mac a node") {
            if !model.available {
                Text("The node programs are not in this build of the app. Install them with Homebrew (brew install amana), then reopen this window.")
                    .font(.callout).foregroundStyle(Theme.muted)
            } else {
                Text("Choose a passphrase. It protects the node’s identity; it is kept in a file only you can read, so that the node starts when you log in.")
                    .font(.callout).foregroundStyle(Theme.muted)
                SecureField("Passphrase", text: $one).textFieldStyle(.roundedBorder)
                SecureField("Again", text: $two).textFieldStyle(.roundedBorder)
                Stepper("Space offered to each member: \(quota) GiB", value: $quota, in: 1...10_000, step: 10)
                HStack {
                    Text("Data: \(dir.isEmpty ? "~/.amana" : dir)").font(.caption).foregroundStyle(Theme.muted).lineLimit(1).truncationMode(.middle)
                    Button("Choose a folder…") { if let p = chooseFolder() { dir = p; NodeCLI.dataDir = p } }.controlSize(.small)
                }
                Button("Create the node") { Task { await model.create(passphrase: one, quotaGiB: quota) } }
                    .buttonStyle(PillButton()).disabled(model.busy || one.count < 8 || one != two)
                if !one.isEmpty && one.count < 8 { Text("At least 8 characters.").font(.caption).foregroundStyle(Theme.accent) }
            }
        }
    }
}

private struct StoppedCard: View {
    @ObservedObject var model: HostModel
    var body: some View {
        Card(title: "The node is stopped") {
            Text("It starts when you log in. Start it now to host and synchronize.").font(.callout).foregroundStyle(Theme.muted)
            HStack {
                Button("Start") { Task { await model.start() } }.buttonStyle(PillButton()).disabled(model.busy)
                Button("Remove the service") { Task { await model.remove() } }.disabled(model.busy)
            }
        }
    }
}

private struct RunningView: View {
    @ObservedObject var model: HostModel
    @State private var quota = 50
    @State private var invitation = ""
    @State private var welcome = ""
    @State private var admitCommunity = ""
    @State private var request = ""
    @State private var fingerprint = ""
    @State private var newCommunity = ""
    @State private var peer = ""

    var body: some View {
        Card(title: "The node") {
            row("Running", model.peers == 1 ? "1 peer" : "\(model.peers) peers")
            row("Fingerprint", model.fingerprint)
            HStack {
                Button("Synchronize now") { Task { await model.syncNow() } }.disabled(model.busy)
                Button("Copy my address") { copy(model.ticket) }.disabled(model.ticket.isEmpty)
                Button("Stop") { Task { await model.stop() } }.disabled(model.busy)
            }.controlSize(.small)
        }

        Card(title: "Communities") {
            if model.communities.isEmpty { Text("None yet: found one, or answer an invitation.").font(.callout).foregroundStyle(Theme.muted) }
            ForEach(model.communities) { c in
                HStack {
                    VStack(alignment: .leading) {
                        Text(c.name).foregroundStyle(Theme.text)
                        Text("\(c.members) members · \(c.role)").font(.caption).foregroundStyle(Theme.muted)
                    }
                    Spacer()
                    if c.role == "admin" { Button("Invite") { Task { await model.invite(c.name) } }.disabled(model.busy) }
                }
            }
            Divider()
            HStack {
                TextField("Found a community: its name", text: $newCommunity).textFieldStyle(.roundedBorder)
                Button("Create") { Task { await model.createCommunity(newCommunity); newCommunity = "" } }
                    .disabled(model.busy || newCommunity.trimmingCharacters(in: .whitespaces).isEmpty)
            }
            HStack {
                TextField("Join: paste the invitation (amana-invite:…)", text: $invitation).textFieldStyle(.roundedBorder)
                Button("Join") { Task { await model.join(invitation); invitation = "" } }
                    .disabled(model.busy || invitation.trimmingCharacters(in: .whitespaces).isEmpty)
            }
            HStack {
                TextField("Certificate received (amana-welcome:…)", text: $welcome).textFieldStyle(.roundedBorder)
                Button("Complete") { Task { await model.accept(welcome); welcome = "" } }
                    .disabled(model.busy || welcome.trimmingCharacters(in: .whitespaces).isEmpty)
            }
            if model.communities.contains(where: { $0.role == "admin" }) {
                Divider()
                Text("Admit someone").font(.subheadline.bold()).foregroundStyle(Theme.text)
                Text("Paste their request, and the fingerprint they told you through another channel (voice, message).")
                    .font(.caption).foregroundStyle(Theme.muted)
                Picker("Community", selection: $admitCommunity) {
                    ForEach(model.communities.filter { $0.role == "admin" }) { Text($0.name).tag($0.name) }
                }
                TextField("Request (amana-join:…)", text: $request).textFieldStyle(.roundedBorder)
                TextField("Their fingerprint", text: $fingerprint).textFieldStyle(.roundedBorder)
                Button("Admit") { Task { await model.admit(community: admitCommunity, request: request, fingerprint: fingerprint); request = ""; fingerprint = "" } }
                    .disabled(model.busy || admitCommunity.isEmpty || request.isEmpty || fingerprint.isEmpty)
            }
        }

        Card(title: "Local copies") {
            Text("A full, readable copy of a space shared with you, kept on this Mac and kept up to date. The other spaces are read on demand.")
                .font(.callout).foregroundStyle(Theme.muted)
            let shared = model.spaces.filter { !$0.owned }
            if shared.isEmpty { Text("No space is shared with this node yet.").font(.caption).foregroundStyle(Theme.muted) }
            ForEach(shared) { s in
                HStack { Text(s.name).foregroundStyle(Theme.text); Spacer(); Button("Copy here") { Task { await model.pull(s.name) } }.disabled(model.busy) }
            }
            HStack {
                TextField("Add a peer: its address (amana-peer:…)", text: $peer).textFieldStyle(.roundedBorder)
                Button("Connect") { Task { await model.addPeer(peer); peer = "" } }.disabled(model.busy || peer.isEmpty)
            }
        }

        Card(title: "Hosting for the others") {
            HStack {
                Stepper("Offered to each member: \(quota) GiB", value: $quota, in: 1...10_000, step: 10)
                Button("Apply") { Task { await model.setQuota(gib: quota) } }.disabled(model.busy)
            }
            if model.hosted.isEmpty { Text("Nothing hosted yet.").font(.caption).foregroundStyle(Theme.muted) }
            ForEach(model.hosted) { h in
                row(String(h.id.prefix(12)) + "…", byteString(h.used) + " of " + byteString(model.quota))
            }
        }
        .onAppear { if model.quota > 0 { quota = Int(model.quota >> 30) } }
    }

    private func row(_ a: String, _ b: String) -> some View {
        HStack { Text(a).font(.caption).foregroundStyle(Theme.muted); Spacer(); Text(b).font(.system(.caption, design: .monospaced)).foregroundStyle(Theme.text).textSelection(.enabled) }
    }
}

private func copy(_ s: String) { NSPasteboard.general.clearContents(); NSPasteboard.general.setString(s, forType: .string) }

private func chooseFolder() -> String? {
    let p = NSOpenPanel()
    p.canChooseDirectories = true; p.canChooseFiles = false; p.canCreateDirectories = true
    p.message = "Where the node keeps its data (an external disk, for instance)"
    return p.runModal() == .OK ? p.url?.path : nil
}

/// A token to hand over (an invitation, a certificate), copied.
struct TokenSheet: View {
    let title: String
    let text: String
    let done: () -> Void
    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(title).font(.title3.bold()).foregroundStyle(Theme.text)
            Text("Pass it on through a safe channel. It works once.").font(.callout).foregroundStyle(Theme.muted)
            Text(text).font(.system(.caption, design: .monospaced)).textSelection(.enabled).lineLimit(8)
                .padding(10).frame(maxWidth: .infinity, alignment: .leading).background(RoundedRectangle(cornerRadius: 10).fill(Theme.bg))
            HStack { Button("Copy") { copy(text) }; Spacer(); Button("Done") { done() }.buttonStyle(PillButton()).keyboardShortcut(.defaultAction) }
        }.padding(24).frame(width: 460).background(Theme.panel)
    }
}

/// What to send back to the administrator after answering an invitation.
struct JoinRequestSheet: View {
    let request: (token: String, fingerprint: String, community: String)
    let done: () -> Void
    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Request to join “\(request.community)”").font(.title3.bold()).foregroundStyle(Theme.text)
            Text("1. Send this request to the administrator.").font(.callout).foregroundStyle(Theme.muted)
            Text(request.token).font(.system(.caption, design: .monospaced)).textSelection(.enabled).lineLimit(6)
                .padding(10).frame(maxWidth: .infinity, alignment: .leading).background(RoundedRectangle(cornerRadius: 10).fill(Theme.bg))
            Button("Copy the request") { copy(request.token) }
            Text("2. Tell them this fingerprint through another channel (voice, message): it proves the request comes from you.")
                .font(.callout).foregroundStyle(Theme.muted)
            Text(request.fingerprint).font(.system(.body, design: .monospaced)).textSelection(.enabled)
            Text("3. Paste the certificate they send back under “Certificate received”.").font(.callout).foregroundStyle(Theme.muted)
            HStack { Spacer(); Button("Done") { done() }.buttonStyle(PillButton()).keyboardShortcut(.defaultAction) }
        }.padding(24).frame(width: 460).background(Theme.panel)
    }
}
