import Foundation

/// The node of this Mac (`amanad`), driven through the `amana` command line, with `--json`.
/// The programs are the ones shipped in the app (`Contents/Helpers`), else Homebrew's.
enum NodeCLI {
    struct Failure: LocalizedError {
        let message: String
        let code: Int32
        var errorDescription: String? { message }
        /// `amana` exits with 3 when the daemon does not answer.
        var daemonDown: Bool { code == 3 }
    }

    /// Where the node keeps its data; empty: its default (`~/.amana`).
    static var dataDir: String {
        get { UserDefaults.standard.string(forKey: "node.dataDir") ?? "" }
        set { UserDefaults.standard.set(newValue, forKey: "node.dataDir") }
    }

    static var effectiveDataDir: String {
        dataDir.isEmpty ? (NSHomeDirectory() as NSString).appendingPathComponent(".amana") : dataDir
    }

    static func program(_ name: String) -> URL? {
        let candidates = [
            Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/\(name)").path,
            "/opt/homebrew/bin/\(name)", "/usr/local/bin/\(name)",
        ]
        return candidates.first { FileManager.default.isExecutableFile(atPath: $0) }.map { URL(fileURLWithPath: $0) }
    }

    static var available: Bool { program("amana") != nil }

    /// The passphrase file the service reads (see `amana service install`).
    static var passphraseFile: String { NSHomeDirectory() + "/.config/amana/passphrase" }

    /// Runs `amana` with the arguments; gives what it printed. Off the main thread.
    @discardableResult
    static func run(_ args: [String], input: String? = nil, json: Bool = true) async throws -> Data {
        guard let exe = program("amana") else {
            throw Failure(message: "The Amana node programs are not in this app (and not installed with Homebrew).", code: 127)
        }
        return try await Task.detached {
            let p = Process()
            p.executableURL = exe
            p.arguments = (json ? ["--json"] : []) + args
            var env = ProcessInfo.processInfo.environment
            if !dataDir.isEmpty { env["AMANA_DATA_DIR"] = dataDir }
            p.environment = env
            let out = Pipe(), err = Pipe(), inp = Pipe()
            p.standardOutput = out; p.standardError = err; p.standardInput = inp
            try p.run()
            if let input { inp.fileHandleForWriting.write(Data(input.utf8)) }
            try? inp.fileHandleForWriting.close()
            // Read both pipes before waiting: a full pipe would block the program.
            var errData = Data()
            let errThread = Thread { errData = err.fileHandleForReading.readDataToEndOfFile() }
            errThread.start()
            let data = out.fileHandleForReading.readDataToEndOfFile()
            while !errThread.isFinished { usleep(1000) }
            p.waitUntilExit()
            if p.terminationStatus != 0 {
                let text = String(decoding: errData, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
                let line = text.split(separator: "\n").first.map(String.init) ?? "exit \(p.terminationStatus)"
                throw Failure(message: line.hasPrefix("error: ") ? String(line.dropFirst(7)) : line, code: p.terminationStatus)
            }
            return data
        }.value
    }

    static func object(_ args: [String], input: String? = nil) async throws -> [String: Any] {
        let data = try await run(args, input: input)
        return (try JSONSerialization.jsonObject(with: data) as? [String: Any]) ?? [:]
    }

    /// `launchctl`, for the agent of the node (stopping it: `amana stop` alone would see it restarted).
    static func launchctl(_ args: [String]) async throws {
        try await Task.detached {
            let p = Process()
            p.executableURL = URL(fileURLWithPath: "/bin/launchctl")
            p.arguments = args
            let err = Pipe(); p.standardError = err; p.standardOutput = Pipe()
            try p.run()
            let text = String(decoding: err.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
            p.waitUntilExit()
            if p.terminationStatus != 0 { throw Failure(message: text.trimmingCharacters(in: .whitespacesAndNewlines), code: p.terminationStatus) }
        }.value
    }

    /// Writes the passphrase file the service reads, readable by this user only.
    static func writePassphrase(_ passphrase: String) throws {
        let url = URL(fileURLWithPath: passphraseFile)
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true,
                                                attributes: [.posixPermissions: 0o700])
        try (passphrase + "\n").write(to: url, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
    }
}
