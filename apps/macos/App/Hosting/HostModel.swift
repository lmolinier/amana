import SwiftUI

struct HostedOwner: Identifiable { let id: String; let used: UInt64 }
struct CommunityRow: Identifiable { let id: String; let name: String; let members: Int; let role: String }
struct SpaceRow: Identifiable { let id: String; let name: String; let owned: Bool }

/// This Mac as a node of the community: it hosts the others' encrypted backups, and keeps full
/// local copies of the spaces shared with it. The node runs as a launchd agent of the user.
@MainActor
final class HostModel: ObservableObject {
    enum State { case unknown, noNode, stopped, running }

    @Published private(set) var state = State.unknown
    @Published private(set) var fingerprint = ""
    @Published private(set) var ticket = ""
    @Published private(set) var peers = 0
    @Published private(set) var communities: [CommunityRow] = []
    @Published private(set) var spaces: [SpaceRow] = []
    @Published private(set) var hosted: [HostedOwner] = []
    @Published private(set) var quota: UInt64 = 0
    @Published var busy = false
    @Published var message = ""
    /// The recovery phrase of a node just created: shown once.
    @Published var mnemonic: String?
    /// What `community join` answered: the request to send to the administrator, and the fingerprint to tell.
    @Published var joinRequest: (token: String, fingerprint: String, community: String)?
    /// What `community invite` or `admit` made, to hand over.
    @Published var token: (title: String, text: String)?
    @Published private(set) var dataDirChanged = false

    var available: Bool { NodeCLI.available }

    func refresh() async {
        guard available else { state = .noNode; return }
        do {
            let s = try await NodeCLI.object(["status"])
            fingerprint = s["fingerprint"] as? String ?? ""
            state = .running
            await readDetails()
        } catch let e as NodeCLI.Failure where e.daemonDown {
            state = FileManager.default.fileExists(atPath: NodeCLI.effectiveDataDir + "/identity.vault") ? .stopped : .noNode
        } catch {
            state = .unknown; message = error.localizedDescription
        }
    }

    private func readDetails() async {
        if let n = try? await NodeCLI.object(["net", "info"]) {
            ticket = n["ticket"] as? String ?? ""
            peers = (n["peers"] as? [Any])?.count ?? 0
        }
        if let c = try? await NodeCLI.object(["community", "list"]) {
            communities = (c["communities"] as? [[String: Any]] ?? []).map {
                CommunityRow(id: $0["id"] as? String ?? "", name: $0["name"] as? String ?? "", members: $0["members"] as? Int ?? 0, role: $0["my_role"] as? String ?? "")
            }
        }
        if let s = try? await NodeCLI.object(["space", "list"]) {
            spaces = (s["spaces"] as? [[String: Any]] ?? []).map {
                SpaceRow(id: $0["id"] as? String ?? "", name: $0["name"] as? String ?? "", owned: $0["owned"] as? Bool ?? false)
            }
        }
        if let h = try? await NodeCLI.object(["hosting"]) {
            quota = (h["quota"] as? NSNumber)?.uint64Value ?? 0
            hosted = (h["owners"] as? [[String: Any]] ?? []).map { HostedOwner(id: $0["member"] as? String ?? "", used: ($0["used"] as? NSNumber)?.uint64Value ?? 0) }
        }
    }

    /// Runs one action, with the busy flag and the error shown.
    private func act(_ text: String, _ work: () async throws -> Void) async {
        if busy { return }
        busy = true; message = text
        do { try await work(); message = "" } catch { message = error.localizedDescription }
        busy = false
        await refresh()
    }

    // MARK: the node

    /// Creates the node (its passphrase kept for the service in a file only this user reads), then runs it as an agent.
    func create(passphrase: String, quotaGiB: Int) async {
        await act("Creating the node…") {
            try NodeCLI.writePassphrase(passphrase)
            let r = try await NodeCLI.object(["init", "--passphrase-file", NodeCLI.passphraseFile])
            mnemonic = r["mnemonic"] as? String
            try await NodeCLI.run(["service", "install", "--user", "--yes", "--passphrase-file", NodeCLI.passphraseFile,
                                   "--hosting-quota-gib", String(quotaGiB)], json: false)
        }
    }

    func start() async {
        await act("Starting the node…") {
            try await NodeCLI.run(["service", "install", "--user", "--yes", "--passphrase-file", NodeCLI.passphraseFile], json: false)
        }
    }

    func stop() async {
        await act("Stopping the node…") { try await NodeCLI.launchctl(["bootout", "gui/\(getuid())/org.amana.amanad"]) }
    }

    func remove() async {
        await act("Removing the service…") {
            try await NodeCLI.run(["service", "uninstall", "--user", "--yes"], json: false)
        }
    }

    // MARK: community

    func createCommunity(_ name: String) async {
        await act("Creating the community…") { try await NodeCLI.run(["community", "create", name]) }
    }

    func invite(_ community: String) async {
        await act("Inviting…") {
            let r = try await NodeCLI.object(["community", "invite", community])
            token = ("Invitation to “\(community)”", r["token"] as? String ?? "")
        }
    }

    /// Answers an invitation: gives the request to send back, and the fingerprint to tell the administrator by another channel.
    func join(_ invitation: String) async {
        await act("Answering the invitation…") {
            let r = try await NodeCLI.object(["community", "join", invitation.trimmingCharacters(in: .whitespacesAndNewlines)])
            joinRequest = (r["token"] as? String ?? "", r["fingerprint"] as? String ?? "", r["community"] as? String ?? "")
        }
    }

    /// Checks the applicant's fingerprint (told by another channel) and admits them: gives the certificate to hand back.
    func admit(community: String, request: String, fingerprint: String) async {
        await act("Admitting…") {
            let r = try await NodeCLI.object(["community", "admit", community, request.trimmingCharacters(in: .whitespacesAndNewlines),
                                              "--fingerprint", fingerprint])
            token = ("Certificate for the new member", r["token"] as? String ?? "")
        }
    }

    func accept(_ welcome: String) async {
        await act("Completing the membership…") {
            try await NodeCLI.run(["community", "accept", welcome.trimmingCharacters(in: .whitespacesAndNewlines)])
        }
    }

    // MARK: peers, copies, quota

    func addPeer(_ ticket: String) async {
        await act("Connecting…") { try await NodeCLI.run(["net", "add", ticket.trimmingCharacters(in: .whitespacesAndNewlines)]) }
    }

    func syncNow() async { await act("Synchronizing…") { try await NodeCLI.run(["net", "sync"]) } }

    /// A full local copy of a space shared with this node.
    func pull(_ space: String) async {
        await act("Copying “\(space)”…") { try await NodeCLI.run(["space", "pull", space]) }
    }

    func setQuota(gib: Int) async {
        await act("Setting the quota…") { try await NodeCLI.run(["quota", "set", "--hosting-member", "\(gib)G"]) }
    }

    func setDataDir(_ path: String) {
        NodeCLI.dataDir = path
        dataDirChanged = true
        Task { await refresh() }
    }
}

func byteString(_ n: UInt64) -> String { ByteCountFormatter.string(fromByteCount: Int64(n), countStyle: .file) }
