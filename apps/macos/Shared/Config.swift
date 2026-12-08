import Foundation

/// What the app and the Finder extension share, through the app group container: the node's
/// ticket and this device's key.
enum AmanaConfig {
    static let appGroup = "group.fr.sentiens.amana"
    static let domainIdentifier = "amana"

    enum ConfigError: LocalizedError {
        case noContainer, noTicket, badKey
        var errorDescription: String? {
            switch self {
            case .noContainer: return "The app group container is unavailable: the app must be signed with a team (see README)."
            case .noTicket: return "No node configured: open the Amana app and paste the node's ticket."
            case .badKey: return "The device key file is not valid."
            }
        }
    }

    static func directory() throws -> URL {
        guard let url = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: appGroup) else {
            throw ConfigError.noContainer
        }
        return url
    }

    private static func keyURL() throws -> URL { try directory().appendingPathComponent("client.key") }

    /// This device's key: the 32 bytes kept as hexadecimal in the shared container (created on first use).
    static func deviceKeyBytes() throws -> Data {
        let url = try keyURL()
        if let text = try? String(contentsOf: url, encoding: .utf8) {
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
        let key = generateDeviceKey()
        try key.map { String(format: "%02x", $0) }.joined()
            .write(to: url, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
        return key
    }
    private static func ticketURL() throws -> URL { try directory().appendingPathComponent("node.ticket") }

    static func loadTicket() throws -> String {
        guard let text = try? String(contentsOf: ticketURL(), encoding: .utf8) else { throw ConfigError.noTicket }
        let ticket = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if ticket.isEmpty { throw ConfigError.noTicket }
        return ticket
    }

    static func saveTicket(_ ticket: String) throws {
        try ticket.trimmingCharacters(in: .whitespacesAndNewlines).write(to: ticketURL(), atomically: true, encoding: .utf8)
    }

    /// This device's public key, to authorize on the node (`amana remote authorize <key>`).
    static func deviceKey() throws -> String { try devicePublicKey(key: deviceKeyBytes()) }

    static func connect() throws -> AmanaClient {
        try AmanaClient.connect(ticket: loadTicket(), key: deviceKeyBytes(), relay: nil)
    }
}
