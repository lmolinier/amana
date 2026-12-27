import SwiftUI

struct ContentView: View {
    @StateObject private var model = AppModel()

    var body: some View {
        Group {
            if model.accounts.isEmpty || model.addingAccount {
                LoginView(model: model)
            } else {
                AccountsView(model: model)
            }
        }
        .frame(width: 480)
        .background(Theme.bg)
        .sheet(isPresented: $model.showAbout) { AboutView() }
        .sheet(isPresented: Binding(get: { model.recovery != nil }, set: { if !$0 { model.recovery = nil } })) {
            RecoveryView(account: model.recovery?.account ?? "", phrase: model.recovery?.phrase ?? "") { model.recovery = nil }
        }
        .sheet(isPresented: Binding(get: { model.invitation != nil }, set: { if !$0 { model.invitation = nil } })) {
            NewPassphraseView { model.enroll(passphrase: $0) } cancel: { model.invitation = nil }
        }
        .confirmationDialog("The node could not be told. Forget the account on this Mac anyway?",
                            isPresented: Binding(get: { model.pendingForce != nil }, set: { if !$0 { model.pendingForce = nil } })) {
            Button("Forget it anyway", role: .destructive) {
                if let a = model.pendingForce { model.logOut(a, force: true) }
                model.pendingForce = nil
            }
            Button("Cancel", role: .cancel) { model.pendingForce = nil }
        } message: { Text("The node will still list this Mac as a device.") }
    }
}

/// The login page: server, account, passphrase. A code (pairing or invitation) and the node's own
/// address are in the advanced connection.
struct LoginView: View {
    @ObservedObject var model: AppModel
    @State private var server = ""
    @State private var account = ""
    @State private var passphrase = ""
    @State private var showPassphrase = false
    @State private var advanced = false
    @State private var peer = ""
    @State private var code = ""

    var body: some View {
        VStack(spacing: 22) {
            Image("Logo").resizable().scaledToFit().frame(width: 190).padding(.top, 8)
                .onTapGesture { model.showAbout = true }
            VStack(alignment: .leading, spacing: 6) {
                HStack {
                    label("Server")
                    Spacer()
                    Button(advanced ? "Hide advanced" : "Advanced") { advanced.toggle() }
                        .buttonStyle(.plain).font(.caption).foregroundStyle(advanced ? Theme.accent : Theme.muted)
                }
                TextField("amana.example.org", text: $server).textFieldStyle(.roundedBorder)
                label("Account")
                TextField("", text: $account).textFieldStyle(.roundedBorder).textContentType(.username)
                label("Passphrase")
                HStack {
                    Group {
                        if showPassphrase { TextField("", text: $passphrase) } else { SecureField("", text: $passphrase) }
                    }.textFieldStyle(.roundedBorder).textContentType(.password)
                    Button { showPassphrase.toggle() } label: { Image(systemName: showPassphrase ? "eye.slash" : "eye") }
                        .buttonStyle(.plain).foregroundStyle(Theme.muted)
                        .help(showPassphrase ? "Hide the passphrase" : "Show the passphrase")
                }
                if advanced {
                    Text("The node’s own address, for a node without a web address. It replaces the server above.")
                        .font(.caption).foregroundStyle(Theme.muted).padding(.top, 10)
                    label("Node address")
                    TextField("amana-peer:…", text: $peer).textFieldStyle(.roundedBorder)
                    Text("Or a code: the one of “Connect a phone” (web page, Devices; or amana remote pair on the node), or an invitation to create your account. A code works once.")
                        .font(.caption).foregroundStyle(Theme.muted).padding(.top, 10)
                    label("Code")
                    TextField("Pairing code or invitation", text: $code).textFieldStyle(.roundedBorder)
                    Button("Use the code") { model.useCode(code) }.buttonStyle(PillButton())
                        .disabled(model.busy || code.trimmingCharacters(in: .whitespaces).isEmpty).padding(.top, 4)
                }
                HStack {
                    Button("Log in") {
                        let s = peer.trimmingCharacters(in: .whitespaces)
                        model.logIn(server: s.isEmpty ? server : s, account: account, passphrase: passphrase)
                    }
                    .buttonStyle(PillButton()).keyboardShortcut(.defaultAction).disabled(model.busy)
                    if model.busy { ProgressView().controlSize(.small) }
                    Spacer()
                    if !model.accounts.isEmpty { Button("Cancel") { model.addingAccount = false }.buttonStyle(.plain).foregroundStyle(Theme.muted) }
                }.padding(.top, 12)
                if !model.status.isEmpty { Text(model.status).font(.caption).foregroundStyle(Theme.muted).padding(.top, 2) }
            }
            .padding(20)
            .background(RoundedRectangle(cornerRadius: 22).fill(Theme.panel))
            .overlay(RoundedRectangle(cornerRadius: 22).stroke(Theme.muted.opacity(0.2)))
        }
        .padding(24)
    }

    private func label(_ s: String) -> some View {
        Text(s).font(.caption).foregroundStyle(Theme.muted).padding(.top, 6)
    }
}

/// The accounts of this Mac: each one is a folder in the Finder's sidebar.
struct AccountsView: View {
    @ObservedObject var model: AppModel
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Image("Logo").resizable().scaledToFit().frame(height: 30)
                    .onTapGesture { model.showAbout = true }
                Spacer()
                Button { model.showAbout = true } label: { Image(systemName: "info.circle") }
                    .buttonStyle(.plain).foregroundStyle(Theme.muted).help("About Amana")
            }
            ForEach(model.accounts) { a in AccountCard(model: model, account: a) }
            HStack {
                Button("Add an account") { model.status = ""; model.addingAccount = true }.buttonStyle(PillButton())
                Button("This Mac as a node…") { openWindow(id: "host") }
                if model.busy { ProgressView().controlSize(.small) }
            }
            if !model.status.isEmpty { Text(model.status).font(.caption).foregroundStyle(Theme.muted) }
        }
        .padding(24)
    }
}

struct AccountCard: View {
    @ObservedObject var model: AppModel
    let account: Account
    @State private var key = ""
    @State private var copied = false
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                ZStack {
                    Circle().fill(Theme.accent)
                    Text(String(account.name.prefix(1)).uppercased()).font(.callout.bold()).foregroundStyle(.white)
                }.frame(width: 34, height: 34)
                VStack(alignment: .leading, spacing: 1) {
                    Text(account.name).font(.headline).foregroundStyle(Theme.text)
                    Text(model.inFinder.contains(account.domainIdentifier) ? "In the Finder’s sidebar as “\(account.displayName)”" : "Not in the Finder yet")
                        .font(.caption).foregroundStyle(Theme.muted)
                }
                Spacer()
                Button("Gallery") { openWindow(id: "gallery", value: account.id) }
                Button("Log out") { model.logOut(account, force: false) }.disabled(model.busy)
            }
            HStack(spacing: 6) {
                Text("This Mac’s key").font(.caption).foregroundStyle(Theme.muted)
                Text(key.isEmpty ? "—" : key).font(.system(.caption2, design: .monospaced)).lineLimit(1).truncationMode(.middle)
                    .textSelection(.enabled).foregroundStyle(Theme.muted)
                Button(copied ? "Copied" : "Copy") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(key, forType: .string)
                    copied = true
                }.controlSize(.small).disabled(key.isEmpty)
            }
        }
        .padding(14)
        .background(RoundedRectangle(cornerRadius: 16).fill(Theme.panel))
        .overlay(RoundedRectangle(cornerRadius: 16).stroke(Theme.muted.opacity(0.2)))
        .task { key = (try? AmanaConfig.deviceKey(account)) ?? "" }
    }
}

/// The 24 words that recover a new account: shown once, the node keeps no copy.
struct RecoveryView: View {
    let account: String
    let phrase: String
    let done: () -> Void
    @State private var copied = false

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Your recovery phrase").font(.title3.bold()).foregroundStyle(Theme.text)
            Text("These 24 words recover the account “\(account)” if you lose your passphrase. The node keeps no copy: write them down and keep them safe. They are shown only once.")
                .font(.callout).foregroundStyle(Theme.muted)
            Text(phrase).font(.system(.body, design: .monospaced)).textSelection(.enabled)
                .padding(12).frame(maxWidth: .infinity, alignment: .leading)
                .background(RoundedRectangle(cornerRadius: 12).fill(Theme.bg))
            HStack {
                Button(copied ? "Copied" : "Copy") {
                    NSPasteboard.general.clearContents(); NSPasteboard.general.setString(phrase, forType: .string); copied = true
                }
                Spacer()
                Button("I have kept it") { done() }.buttonStyle(PillButton()).keyboardShortcut(.defaultAction)
            }
        }
        .padding(24).frame(width: 420).background(Theme.panel)
    }
}

/// The passphrase of a new account, asked twice.
struct NewPassphraseView: View {
    let create: (String) -> Void
    let cancel: () -> Void
    @State private var one = ""
    @State private var two = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Create your account").font(.title3.bold()).foregroundStyle(Theme.text)
            SecureField("Passphrase", text: $one).textFieldStyle(.roundedBorder)
            SecureField("Again", text: $two).textFieldStyle(.roundedBorder)
            if !two.isEmpty && one != two { Text("The two passphrases differ.").font(.caption).foregroundStyle(Theme.accent) }
            HStack {
                Button("Cancel", action: cancel)
                Spacer()
                Button("Create") { create(one) }.buttonStyle(PillButton()).keyboardShortcut(.defaultAction)
                    .disabled(one.isEmpty || one != two)
            }
        }
        .padding(24).frame(width: 360).background(Theme.panel)
    }
}
