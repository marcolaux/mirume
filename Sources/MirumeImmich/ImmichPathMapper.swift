import Foundation

/// Maps an absolute path on the Immich server to the same file on this Mac,
/// using one or more `serverPrefix → localPrefix` mappings. The longest
/// matching prefix wins; a path that matches none maps to nil.
///
/// Matching is by whole path component (`/mnt/photos` does not match
/// `/mnt/photos2/x`), ignores trailing and doubled slashes, and compares
/// components in NFC. The part of the path *after* the prefix is returned
/// byte-for-byte as the server reported it, so the result equals what the
/// mounted volume enumerates for that file.
public struct ImmichPathMapper: Sendable {
    private struct Mapping: Sendable {
        let serverComponents: [String]   // NFC, for comparison
        let localPrefix: String          // no trailing slash; "" means "/"
    }

    private let mappings: [Mapping]

    public init(mappings: [(serverPrefix: String, localPrefix: String)]) {
        self.mappings = mappings.map { pair in
            var local = pair.localPrefix
            while local.count > 1, local.hasSuffix("/") { local.removeLast() }
            if local == "/" { local = "" }
            return Mapping(serverComponents: Self.components(pair.serverPrefix).map(Self.nfc), localPrefix: local)
        }
    }

    public func localPath(forServerPath serverPath: String) -> String? {
        let parts = Self.components(serverPath)
        var best: (mapping: Mapping, depth: Int)?
        for mapping in mappings {
            let depth = mapping.serverComponents.count
            guard depth <= parts.count, depth >= (best?.depth ?? 0) else { continue }
            if depth == best?.depth, best != nil { continue }   // first mapping wins a tie
            let matches = zip(mapping.serverComponents, parts).allSatisfy { Self.nfc($1) == $0 }
            if matches { best = (mapping, depth) }
        }
        guard let best else { return nil }
        let rest = parts[best.depth...].joined(separator: "/")
        if rest.isEmpty { return best.mapping.localPrefix.isEmpty ? "/" : best.mapping.localPrefix }
        return best.mapping.localPrefix + "/" + rest
    }

    /// The inverse: where a path on this Mac is on the server, by the longest
    /// matching local prefix. Nil when no mapping covers it. Used to ask the
    /// server whether a local folder is one of its library paths.
    public func serverPath(forLocalPath localPath: String) -> String? {
        let parts = Self.components(localPath)
        var best: (mapping: Mapping, locals: [String])?
        for mapping in mappings {
            let locals = Self.components(mapping.localPrefix).map(Self.nfc)
            guard locals.count <= parts.count, locals.count >= (best?.locals.count ?? 0) else { continue }
            if best != nil, locals.count == best?.locals.count { continue }
            if zip(locals, parts).allSatisfy({ Self.nfc($1) == $0 }) { best = (mapping, locals) }
        }
        guard let best else { return nil }
        let rest = parts[best.locals.count...].joined(separator: "/")
        let prefix = "/" + best.mapping.serverComponents.joined(separator: "/")
        if rest.isEmpty { return prefix }
        return (prefix == "/" ? "" : prefix) + "/" + rest
    }

    private static func components(_ path: String) -> [String] {
        path.split(separator: "/", omittingEmptySubsequences: true).map(String.init)
    }

    private static func nfc(_ text: String) -> String {
        text.precomposedStringWithCanonicalMapping
    }
}
