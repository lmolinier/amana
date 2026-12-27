import FileProvider
import SwiftUI

/// What the window shows: the accounts of this Mac, which of them are in the Finder, and what a
/// login in progress says. The calls to the node run off the main thread.
@MainActor
final class AppModel: ObservableObject {
    @Published private(set) var accounts: [Account] = []
    @Published private(set) var inFinder = Set<String>()
    @Published var status = ""
    @Published var busy = false
    /// An account was just created: its 24 recovery words are shown once.
    @Published var recovery: (account: String, phrase: String)?
    /// An invitation waits for the passphrase the person chooses.
    @Published var invitation: String?
    @Published var addingAccount = false
    @Published var showAbout = false

    init() { Task { await refresh() } }

    func refresh() async {
        accounts = Accounts.list()
        let domains = (try? await NSFileProviderManager.domains()) ?? []
        // A domain whose account is gone leaves the Finder; an account without one enters it.
        for d in domains where !accounts.contains(where: { $0.domainIdentifier == d.identifier.rawValue }) {
            try? await NSFileProviderManager.remove(d)
        }
        for a in accounts where !domains.contains(where: { $0.identifier.rawValue == a.domainIdentifier }) {
            let domain = NSFileProviderDomain(identifier: NSFileProviderDomainIdentifier(a.domainIdentifier), displayName: a.displayName)
            do { try await NSFileProviderManager.add(domain) } catch { status = error.localizedDescription }
        }
        inFinder = Set(((try? await NSFileProviderManager.domains()) ?? []).map { $0.identifier.rawValue })
    }

    // MARK: adding an account

    func logIn(server: String, account: String, passphrase: String) {
        let s = server.trimmingCharacters(in: .whitespacesAndNewlines)
        // A code pasted in the server field is a code all the same.
        if isCode(s) { useCode(s); return }
        if s.isEmpty { status = "Give the server: the web address of your node."; return }
        if account.trimmingCharacters(in: .whitespaces).isEmpty || passphrase.isEmpty {
            status = "Give the account and its passphrase."; return
        }
        attempt("Logging in…", byCode: false) {
            let ticket = try await AmanaConfig.resolveServer(s)
            return try AmanaConfig.addWithLogin(ticket: ticket, name: account, passphrase: passphrase)
        }
    }

    /// A pairing code, or an invitation to create the account.
    func useCode(_ text: String) {
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if let token = invitationToken(text: t) { invitation = token }
        else if t.hasPrefix("amana-pair:") { attempt("Connecting…", byCode: true) { try AmanaConfig.addWithCode(t) } }
        else { status = "That is not a code: it starts with amana-pair: or is an invitation link." }
    }

    func enroll(passphrase: String) {
        guard let token = invitation else { return }
        invitation = nil
        attempt("Creating the account…", byCode: true) { try AmanaConfig.addWithInvitation(token, passphrase: passphrase) }
    }

    func isCode(_ t: String) -> Bool { t.hasPrefix("amana-pair:") || invitationToken(text: t) != nil }

    private func attempt(_ busyText: String, byCode: Bool, _ work: @escaping @Sendable () async throws -> Added) {
        if busy { return }
        busy = true; status = busyText
        Task {
            do {
                let added = try await Task.detached { try await work() }.value
                status = ""; addingAccount = false
                await refresh()
                if let phrase = added.recoveryPhrase { recovery = (added.account.name, phrase) }
                else { status = "Logged in as “\(added.account.name)”." }
            } catch AmanaError.NotAuthorized {
                status = byCode ? "The node refused: the code may have expired, or it is not for this node." : "Wrong account or passphrase."
            } catch {
                status = "Failed: \(error.localizedDescription)"
            }
            busy = false
        }
    }

    // MARK: leaving an account

    func logOut(_ account: Account, force: Bool) {
        if busy { return }
        busy = true; status = "Logging out…"
        Task {
            do {
                try await Task.detached { try AmanaConfig.logout(account, force: force) }.value
                status = ""
            } catch {
                status = "Could not log out: \(error.localizedDescription)"
                pendingForce = account
            }
            await refresh()
            busy = false
        }
    }

    /// An account the node could not be told about: offered to be forgotten anyway.
    @Published var pendingForce: Account?
}
