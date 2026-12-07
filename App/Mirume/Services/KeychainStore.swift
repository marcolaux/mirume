import Foundation
import Security

/// One secret per account, in the login keychain.
///
/// The Immich API key is the first secret this app holds, and it does not go in
/// `UserDefaults`: a plist in Application Support is readable by anything
/// running as the user, and backed up in the clear. A generic-password item is
/// the ordinary place for it and costs one call each way.
///
/// `service` is fixed per kind of secret; `account` is what distinguishes
/// servers, so two Immich instances never overwrite each other's key.
struct KeychainStore: Sendable {
    let service: String

    /// Per build flavour: a Debug build signed in to Immich never reads or
    /// replaces the Release app's key.
    static let immich = KeychainStore(service: BuildFlavor.keychainPrefix + ".immich")

    enum Failure: Error, Equatable {
        case unexpectedStatus(OSStatus)
        case notUTF8
    }

    func secret(forAccount account: String) throws -> String? {
        var query = baseQuery(account: account)
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne

        var result: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        switch status {
        case errSecSuccess:
            guard let data = result as? Data else { return nil }
            guard let string = String(data: data, encoding: .utf8) else { throw Failure.notUTF8 }
            return string
        case errSecItemNotFound:
            return nil
        default:
            throw Failure.unexpectedStatus(status)
        }
    }

    /// Writes, or replaces — an existing item is updated in place rather than
    /// deleted and re-added, so its access control stays what the user set.
    func setSecret(_ secret: String, forAccount account: String) throws {
        let data = Data(secret.utf8)
        let query = baseQuery(account: account)
        let update: [String: Any] = [kSecValueData as String: data]

        let status = SecItemUpdate(query as CFDictionary, update as CFDictionary)
        switch status {
        case errSecSuccess:
            return
        case errSecItemNotFound:
            var insert = query
            insert[kSecValueData as String] = data
            insert[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlocked
            let added = SecItemAdd(insert as CFDictionary, nil)
            guard added == errSecSuccess else { throw Failure.unexpectedStatus(added) }
        default:
            throw Failure.unexpectedStatus(status)
        }
    }

    func removeSecret(forAccount account: String) throws {
        let status = SecItemDelete(baseQuery(account: account) as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else {
            throw Failure.unexpectedStatus(status)
        }
    }

    private func baseQuery(account: String) -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
    }
}
