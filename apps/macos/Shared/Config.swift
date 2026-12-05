import Foundation

/// What the app and the Finder extension share, through the app group container: the node's
/// ticket and this device's key.
enum AmanaConfig {
    static let appGroup = "group.fr.sentiens.amana"
    static let domainIdentifier = "amana"

    enum ConfigError: LocalizedError {
        case noContainer, noTicket
        var errorDescription: String? {
            switch self {
            case .noContainer: return "The app group container is unavailable: the app must be signed with a team (see README)."
            case .noTicket: return "No node configured: open the Amana app and paste the node's ticket."
            }
        }
    }

    static func directory() throws -> URL {
        guard let url = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: appGroup) else {
            throw ConfigError.noContainer
        }
        return url
    }

    static func keyPath() throws -> String { try directory().appendingPathComponent("client.key").path }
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
    static func deviceKey() throws -> String { try devicePublicKey(keyPath: keyPath(), relay: nil) }

    static func connect() throws -> AmanaClient {
        try AmanaClient.connect(ticket: loadTicket(), keyPath: keyPath())
    }
}
