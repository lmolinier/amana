import Foundation

/// An account of a node, kept on this Mac: where the node is, this Mac's key for it, and the
/// secret the node unlocks the account with after a restart (never the passphrase).
struct Account: Codable, Identifiable, Equatable {
    /// Also the identifier of the account's File Provider domain.
    let id: String
    /// The account's name on the node.
    var name: String
    /// The node's address (`amana-peer:…`): it carries the node's key, required on every connection.
    var ticket: String
    /// File names, in the app group container.
    var keyFile: String
    var relayFile: String
    var secret: String?

    var domainIdentifier: String { id }
    /// The Finder's sidebar name. The account of before there were several keeps the plain "Amana".
    var displayName: String { id == Accounts.legacyId ? "Amana" : "Amana (\(name))" }
}

/// The accounts of this Mac, kept in the app group container so that the Finder extension reads
/// them too. Only the app writes.
enum Accounts {
    /// The id of the single account of the first versions: its key and ticket files keep their names.
    static let legacyId = "amana"

    private struct Stored: Codable { var accounts: [Account] }

    private static func fileURL() throws -> URL {
        try AmanaConfig.directory().appendingPathComponent("accounts.json")
    }

    static func list() -> [Account] {
        guard let url = try? fileURL() else { return [] }
        if let data = try? Data(contentsOf: url), let stored = try? JSONDecoder().decode(Stored.self, from: data) {
            return stored.accounts
        }
        return migrateLegacy()
    }

    static func find(_ id: String) -> Account? { list().first { $0.id == id } }

    private static func write(_ accounts: [Account]) throws {
        let url = try fileURL()
        if FileManager.default.fileExists(atPath: url.path) {
            try? FileManager.default.removeItem(at: url.appendingPathExtension("bak"))
            try? FileManager.default.copyItem(at: url, to: url.appendingPathExtension("bak"))
        }
        let data = try JSONEncoder().encode(Stored(accounts: accounts))
        try data.write(to: url, options: .atomic)
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
    }

    /// Adds an account; one of the same node and name is replaced (its key is dropped: this Mac has a new one).
    /// Gives the accounts that were replaced, for the caller to drop what it kept for them.
    @discardableResult
    static func add(_ account: Account) throws -> [Account] {
        let (same, others) = list().reduce(into: ([Account](), [Account]())) { acc, a in
            if a.ticket == account.ticket && a.name == account.name { acc.0.append(a) } else { acc.1.append(a) }
        }
        same.forEach(dropFiles)
        try write(others + [account])
        return same
    }

    static func update(_ account: Account) throws {
        try write(list().map { $0.id == account.id ? account : $0 })
    }

    static func remove(_ id: String) throws {
        let all = list()
        all.filter { $0.id == id }.forEach(dropFiles)
        try write(all.filter { $0.id != id })
    }

    static func newId() -> String { String(UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased().prefix(8)) }

    private static func dropFiles(_ a: Account) {
        guard let dir = try? AmanaConfig.directory() else { return }
        try? FileManager.default.removeItem(at: dir.appendingPathComponent(a.keyFile))
        try? FileManager.default.removeItem(at: dir.appendingPathComponent(a.relayFile))
    }

    /// The single node of the first versions (`node.ticket`, `client.key`) becomes the first account,
    /// under the domain it already has in the Finder.
    private static func migrateLegacy() -> [Account] {
        guard let dir = try? AmanaConfig.directory(),
              let text = try? String(contentsOf: dir.appendingPathComponent("node.ticket"), encoding: .utf8) else { return [] }
        let ticket = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !ticket.isEmpty else { return [] }
        let account = Account(id: legacyId, name: "node", ticket: ticket, keyFile: "client.key", relayFile: "node-\(legacyId).relay", secret: nil)
        try? write([account])
        return [account]
    }
}
