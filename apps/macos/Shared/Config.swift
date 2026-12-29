import Foundation
import Security

/// What was added: the account, and the recovery phrase when the account was just created.
struct Added {
    let account: Account
    let recoveryPhrase: String?
}

/// What the app and the Finder extension share, through the app group container: the accounts,
/// and this Mac's key for each. Connecting a Mac to a node's accounts is here too.
enum AmanaConfig {
    /// Begins with the team: macOS accepts such a group for an app signed with a Developer ID, without a profile.
    static let appGroup = "JV4S7D5867.eu.molinier.amana"

    enum ConfigError: LocalizedError {
        case noContainer, noAccount, badKey, serverMissing, httpPublic, notANode(Int), unexpectedAnswer
        case unreachable(String, String)
        var errorDescription: String? {
            switch self {
            case .noContainer: return "No folder to keep the accounts in (neither the app group nor Application Support)."
            case .noAccount: return "No account on this Mac: open the Amana app and log in."
            case .badKey: return "The device key file is not valid."
            case .serverMissing: return "Give the server’s web address (or its amana-peer: address)."
            case .httpPublic: return "Plain http is only for a node on your own network: use https."
            case .notANode(let code): return "this is not an Amana node (HTTP \(code))"
            case .unexpectedAnswer: return "unexpected answer"
            case .unreachable(let host, let why):
                return "Could not reach “\(host)”: \(why). A node without a web address: use Advanced, Node address."
            }
        }
    }

    /// Where the accounts and keys live: the app group container, which the Finder extension shares.
    /// An app that is not signed with its team does not have that group: macOS then refuses it the
    /// container's folder (reading or writing). The app keeps its data in its own folder of
    /// Application Support instead, which is enough until the app is signed (the Finder extension
    /// cannot be loaded without a signature anyway).
    static func directory() throws -> URL {
        if let cached = chosenDirectory { return cached }
        let fm = FileManager.default
        if let group = fm.containerURL(forSecurityApplicationGroupIdentifier: appGroup), writable(group) {
            chosenDirectory = group
            return group
        }
        guard let support = fm.urls(for: .applicationSupportDirectory, in: .userDomainMask).first else {
            throw ConfigError.noContainer
        }
        let own = support.appendingPathComponent("eu.molinier.amana", isDirectory: true)
        do {
            try fm.createDirectory(at: own, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        } catch {
            throw ConfigError.noContainer
        }
        chosenDirectory = own
        return own
    }

    private static var chosenDirectory: URL?

    // MARK: data of the earlier identifiers

    /// The app was first published under `fr.sentiens.amana` (group `group.fr.sentiens.amana`, and,
    /// when it was not signed, a folder of Application Support). The accounts, the keys and the
    /// settings kept there are copied to where this version keeps them, once: nothing is moved, so
    /// the earlier copy stays as it was. Only the app does this (the Finder extension is sandboxed).
    static func migrateEarlierData() {
        let fm = FileManager.default
        guard let target = try? directory() else { return }
        let marker = target.appendingPathComponent(".earlier-data-copied")
        if fm.fileExists(atPath: marker.path) { return }
        // What the new place already holds wins: nothing is overwritten.
        let home = fm.homeDirectoryForCurrentUser
        let earlier = [
            home.appendingPathComponent("Library/Group Containers/group.fr.sentiens.amana", isDirectory: true),
            home.appendingPathComponent("Library/Application Support/fr.sentiens.amana", isDirectory: true),
        ]
        for dir in earlier where dir != target {
            guard let names = try? fm.contentsOfDirectory(atPath: dir.path) else { continue }
            for name in names where name == "accounts.json" || name.hasSuffix(".key") || name.hasSuffix(".relay") {
                let to = target.appendingPathComponent(name)
                if fm.fileExists(atPath: to.path) { continue }
                guard (try? fm.copyItem(at: dir.appendingPathComponent(name), to: to)) != nil else { continue }
                try? fm.setAttributes([.posixPermissions: 0o600], ofItemAtPath: to.path)
            }
        }
        // The settings of the app (the node's data folder, the space shown in each gallery).
        if let old = UserDefaults(suiteName: "fr.sentiens.amana.app") {
            for (key, value) in old.dictionaryRepresentation() where key == "node.dataDir" || key.hasPrefix("space.") {
                if UserDefaults.standard.object(forKey: key) == nil { UserDefaults.standard.set(value, forKey: key) }
            }
        }
        // Only a folder that could be read counts as done: a refused read is tried again at the next launch.
        if earlier.contains(where: { (try? fm.contentsOfDirectory(atPath: $0.path)) != nil }) || !earlier.contains(where: { fm.fileExists(atPath: $0.path) }) {
            try? Data().write(to: marker)
        }
    }

    /// Whether a file can really be written in `dir` (an unentitled app is refused there, though
    /// the folder exists and belongs to the user).
    private static func writable(_ dir: URL) -> Bool {
        let probe = dir.appendingPathComponent(".probe-\(UUID().uuidString)")
        do {
            try Data().write(to: probe)
            try? FileManager.default.removeItem(at: probe)
            return true
        } catch {
            return false
        }
    }

    // MARK: keys

    /// The key kept in `file`: the 32 bytes as hexadecimal.
    static func readKey(_ file: String) throws -> Data {
        let text = try String(contentsOf: directory().appendingPathComponent(file), encoding: .utf8)
        let hex = text.trimmingCharacters(in: .whitespacesAndNewlines)
        var bytes = Data()
        var i = hex.startIndex
        while i < hex.endIndex {
            guard let j = hex.index(i, offsetBy: 2, limitedBy: hex.endIndex), let b = UInt8(hex[i..<j], radix: 16) else {
                throw ConfigError.badKey
            }
            bytes.append(b)
            i = j
        }
        guard bytes.count == 32 else { throw ConfigError.badKey }
        return bytes
    }

    private static func writeSecretFile(_ text: String, _ file: String) throws {
        let url = try directory().appendingPathComponent(file)
        try text.write(to: url, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
    }

    private static func hex(_ data: Data) -> String { data.map { String(format: "%02x", $0) }.joined() }

    /// This Mac's public key for an account, to authorize on the node (`amana remote authorize <key>`).
    static func deviceKey(_ a: Account) throws -> String { try devicePublicKey(key: readKey(a.keyFile)) }

    private static func label() -> String {
        let name = Host.current().localizedName ?? "Mac"
        return String(name.filter { !$0.isNewline }.trimmingCharacters(in: .whitespaces).prefix(40))
    }

    // MARK: finding the node

    /// The node's address (`amana-peer:…`) for what was typed: the address itself, or the web address
    /// of the node (a domain name, `host:port`, or a URL), which tells it at `/.well-known/amana`.
    /// Without a scheme https comes first; plain http is tried only for a node of the local network.
    static func resolveServer(_ text: String) async throws -> String {
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if t.hasPrefix("amana-peer:") { return t }
        let lower = t.lowercased()
        let explicit = lower.hasPrefix("https://") ? "https" : lower.hasPrefix("http://") ? "http" : nil
        let rest = explicit.map { String(t.dropFirst($0.count + 3)) } ?? t
        let host = rest.split(separator: "/", maxSplits: 1, omittingEmptySubsequences: false).first.map(String.init) ?? ""
        if host.isEmpty { throw ConfigError.serverMissing }
        let hostname = host.split(separator: ":", maxSplits: 1).first.map(String.init)?
            .trimmingCharacters(in: CharacterSet(charactersIn: "[]")) ?? host
        let schemes: [String]
        switch explicit {
        case "http": if isLocal(hostname) { schemes = ["http"] } else { throw ConfigError.httpPublic }
        case "https": schemes = ["https"]
        default: schemes = isLocal(hostname) ? ["https", "http"] : ["https"]
        }
        var last: Error?
        for scheme in schemes {
            do { return try await fetchTicket("\(scheme)://\(host)/.well-known/amana") } catch { last = error }
        }
        throw ConfigError.unreachable(host, last?.localizedDescription ?? "no answer")
    }

    private static func fetchTicket(_ url: String) async throws -> String {
        guard let u = URL(string: url) else { throw ConfigError.unexpectedAnswer }
        var request = URLRequest(url: u)
        request.timeoutInterval = 6
        let (data, response) = try await URLSession(configuration: .ephemeral, delegate: NoRedirect(), delegateQueue: nil).data(for: request)
        let code = (response as? HTTPURLResponse)?.statusCode ?? 0
        if code != 200 { throw ConfigError.notANode(code) }
        guard let json = try JSONSerialization.jsonObject(with: data.prefix(65536)) as? [String: Any],
              let ticket = json["ticket"] as? String, ticket.hasPrefix("amana-peer:") else { throw ConfigError.unexpectedAnswer }
        return ticket
    }

    private final class NoRedirect: NSObject, URLSessionTaskDelegate {
        func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                        newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
            completionHandler(nil)
        }
    }

    /// A name or address that only the local network can have: private ranges, `.local`, localhost.
    private static func isLocal(_ host: String) -> Bool {
        let h = host.lowercased()
        if h == "localhost" || h.hasSuffix(".local") || h.hasSuffix(".lan") || h.hasSuffix(".home.arpa") { return true }
        if h == "::1" || h.hasPrefix("fe80:") || h.hasPrefix("fc") && h.contains(":") || h.hasPrefix("fd") && h.contains(":") { return true }
        let p = h.split(separator: ".").compactMap { Int($0) }
        guard p.count == 4, p.allSatisfy({ (0...255).contains($0) }) else { return false }
        return p[0] == 10 || p[0] == 127 || (p[0] == 192 && p[1] == 168) || (p[0] == 172 && (16...31).contains(p[1])) || (p[0] == 169 && p[1] == 254)
    }

    // MARK: adding an account

    /// Adds an account from a new key of this Mac: `connect` pairs, logs in or enrolls with the key's
    /// seed and gives the account, its node and the recovery phrase if the node made one. The key is
    /// written only once it worked.
    private static func addWithNewKey(_ connect: (Data) throws -> (name: String, ticket: String, recovery: String?)) throws -> Added {
        let id = Accounts.newId()
        let seed = generateDeviceKey()
        let (name, ticket, recovery) = try connect(seed)
        let account = Account(id: id, name: name, ticket: ticket, keyFile: "client-\(id).key", relayFile: "node-\(id).relay", secret: nil)
        try writeSecretFile(hex(seed), account.keyFile)
        return Added(account: try finish(account), recoveryPhrase: recovery)
    }

    /// Connects this Mac with the pairing code of an account (web page: Devices, Connect a phone).
    static func addWithCode(_ token: String) throws -> Added {
        try addWithNewKey { seed in
            let p = try pair(token: token.trimmingCharacters(in: .whitespacesAndNewlines), key: seed, label: label())
            return (p.account, p.ticket, nil)
        }
    }

    /// Connects this Mac to an account with its name and passphrase, on the node at `ticket`.
    static func addWithLogin(ticket: String, name: String, passphrase: String) throws -> Added {
        try addWithNewKey { seed in
            let p = try login(ticket: ticket.trimmingCharacters(in: .whitespacesAndNewlines), key: seed,
                              account: name.trimmingCharacters(in: .whitespacesAndNewlines), passphrase: passphrase, label: label())
            return (p.account, p.ticket, nil)
        }
    }

    /// Creates the account the invitation was issued for; the node's address is kept.
    static func addWithInvitation(_ invitation: String, passphrase: String) throws -> Added {
        try addWithNewKey { seed in
            let e = try enroll(token: invitation, key: seed, passphrase: passphrase)
            return (e.account, e.ticket, e.recoveryPhrase)
        }
    }

    /// Gives the node a secret of this Mac, with which it unlocks the account after a restart, and
    /// keeps the account. A node that does not take it (an older one) leaves the account without:
    /// it asks for the passphrase after a restart.
    private static func finish(_ account: Account) throws -> Account {
        var done = account
        var bytes = [UInt8](repeating: 0, count: 32)
        if SecRandomCopyBytes(kSecRandomDefault, bytes.count, &bytes) == errSecSuccess {
            let secret = bytes.map { String(format: "%02x", $0) }.joined()
            if let client = try? AmanaClient.connect(ticket: account.ticket, key: readKey(account.keyFile), relay: nil),
               (try? client.setDeviceSecret(secret: secret)) != nil {
                done.secret = secret
            }
        }
        try Accounts.add(done)
        return done
    }

    // MARK: using an account

    /// Connects to an account. It may be locked (the node restarted): its unlock secret, if this
    /// Mac has one, is given first, so no passphrase is needed.
    static func connect(_ a: Account) throws -> AmanaClient {
        let client = try AmanaClient.connectUnlocking(ticket: a.ticket, key: readKey(a.keyFile), relay: loadRelay(a), deviceSecret: a.secret)
        learnRelay(a, client)
        return client
    }

    static func connect(domain id: String) throws -> AmanaClient {
        guard let a = Accounts.find(id) else { throw ConfigError.noAccount }
        return try connect(a)
    }

    /// Logs out of an account: the node is told to forget this Mac (its authorization and its unlock
    /// secret), then this Mac forgets the account. With `force`, it forgets it even when the node
    /// cannot be reached (the node then still lists this Mac as a device).
    static func logout(_ a: Account, force: Bool) throws {
        do { try connect(a).logout() } catch { if !force { throw error } }
        try Accounts.remove(a.id)
    }

    // The relay of the node, learned over a first connection: with it, this Mac can still reach the
    // node when no direct path exists. Only devices the node's owner authorized on the node itself
    // are given it; the others keep an empty marker so they do not ask each time.
    private static let relayRefresh: TimeInterval = 24 * 3600

    private static func loadRelay(_ a: Account) -> RelayConfig? {
        guard let url = try? directory().appendingPathComponent(a.relayFile),
              let data = try? Data(contentsOf: url), !data.isEmpty,
              let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let relayURL = json["url"] as? String else { return nil }
        return RelayConfig(
            url: relayURL,
            quicPort: (json["quic_port"] as? Int).flatMap { UInt16(exactly: $0) },
            authToken: json["auth_token"] as? String,
            caPem: (json["ca_pem"] as? String).flatMap { Data(base64Encoded: $0) })
    }

    private static func learnRelay(_ a: Account, _ client: AmanaClient) {
        guard let url = try? directory().appendingPathComponent(a.relayFile) else { return }
        if let modified = (try? url.resourceValues(forKeys: [.contentModificationDateKey]))?.contentModificationDate,
           Date().timeIntervalSince(modified) < relayRefresh { return }
        let info: RelayConfig?
        do { info = try client.relayInfo() } catch { return }  // not allowed, or an older node: later
        var json: [String: Any] = [:]
        if let info {
            json["url"] = info.url
            if let p = info.quicPort { json["quic_port"] = Int(p) }
            if let t = info.authToken { json["auth_token"] = t }
            if let ca = info.caPem { json["ca_pem"] = ca.base64EncodedString() }
        }
        let data = json.isEmpty ? Data() : ((try? JSONSerialization.data(withJSONObject: json)) ?? Data())
        try? data.write(to: url, options: .atomic)
    }
}
