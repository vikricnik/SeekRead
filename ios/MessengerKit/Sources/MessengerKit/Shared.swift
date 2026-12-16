import Foundation
import Security
@_exported import MessengerFFI

/// What the app and its notification extension share, from their Info.plist:
/// the relay, and the App Group folder holding the database and its lock.
public struct Config: Sendable {
    public let relayURL: URL
    public let relayKey: Data
    let group: String
    let folder: URL

    public init(bundle: Bundle = .main) throws {
        func value(_ key: String) throws -> String {
            guard let value = bundle.object(forInfoDictionaryKey: key) as? String, !value.isEmpty else {
                throw SetupError("\(key) is missing: set it in the Xcode build settings.")
            }
            return value
        }
        guard let url = URL(string: try value("RelayURL")) else { throw SetupError("RelayURL is not a URL.") }
        guard let key = Data(base64Encoded: try value("RelayKey")), key.count == 32 else {
            throw SetupError("RelayKey must be the relay's base64 public key.")
        }
        let group = try value("AppGroup")
        guard let container = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group) else {
            throw SetupError("The App Group \(group) is not in the entitlements.")
        }
        var folder = container.appending(path: "Database", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        var noBackup = URLResourceValues()
        noBackup.isExcludedFromBackup = true
        try folder.setResourceValues(noBackup)
        (relayURL, relayKey, self.group, self.folder) = (url, key, group, folder)
    }
}

public struct SetupError: LocalizedError, Sendable {
    public let errorDescription: String?
    init(_ message: String) { errorDescription = message }
}

extension MessengerError {
    /// The core's own wording, e.g. "not a valid pairing code".
    public var message: String {
        switch self {
        case .Core(let message), .BadKey(let message), .BadFrame(let message): message
        }
    }
}

enum Keychain {
    /// The database key: made once, readable by the app and the extension after the first unlock,
    /// never synced or restored to another device.
    static func databaseKey(group: String) throws -> Data {
        let item: [CFString: Any] = [
            kSecClass: kSecClassGenericPassword,
            kSecAttrService: "messenger",
            kSecAttrAccount: "database",
            kSecAttrAccessGroup: group,
        ]
        var query = item
        query[kSecReturnData] = true
        var found: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &found)
        if status == errSecSuccess, let key = found as? Data { return key }
        guard status == errSecItemNotFound else { throw SetupError("Keychain read failed (\(status)).") }

        var key = Data(count: 32)
        let random = key.withUnsafeMutableBytes { SecRandomCopyBytes(kSecRandomDefault, 32, $0.baseAddress!) }
        guard random == errSecSuccess else { throw SetupError("No random bytes (\(random)).") }
        var add = item
        add[kSecValueData] = key
        add[kSecAttrAccessible] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        let added = SecItemAdd(add as CFDictionary, nil)
        guard added == errSecSuccess else { throw SetupError("Keychain write failed (\(added)).") }
        return key
    }
}

/// An exclusive `flock` on a file in the shared folder, so only one process has the database open
/// and the relay connection up. Released when this is freed.
final class FileLock: Sendable {
    private let fd: Int32

    /// The lock, or nil while the other process holds it.
    static func acquire(_ url: URL) throws -> FileLock? {
        let fd = Darwin.open(url.path(percentEncoded: false), O_CREAT | O_RDWR | O_CLOEXEC, 0o600)
        guard fd >= 0 else { throw SetupError("Can't open the lock file (errno \(errno)).") }
        guard flock(fd, LOCK_EX | LOCK_NB) == 0 else {
            close(fd)
            return nil
        }
        return FileLock(fd)
    }

    private init(_ fd: Int32) { self.fd = fd }

    deinit { close(fd) }
}
