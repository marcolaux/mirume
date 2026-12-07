import MirumeCore

/// The cubes one export renders with, looked up before it starts and held
/// for the whole job.
///
/// The app's catalog answers renders from a small cache and renders a miss
/// as passthrough, by design: a tile must never wait. An export must not
/// pass a look through silently, so it warms every entry `required(by:)`
/// names first and fails the job if one will not load. Pinning also keeps
/// the cubes steady through a clip that renders for minutes while the
/// panel warms and evicts others.
public struct PinnedLUTs: LUTDomainResolving {
    public struct Key: Hashable, Sendable {
        public let digest: String
        public let domain: EditRecipe.LUTDomain

        public init(digest: String, domain: EditRecipe.LUTDomain) {
            self.digest = digest
            self.domain = domain
        }
    }

    public let cubes: [Key: LUTCube]

    public init(_ cubes: [Key: LUTCube] = [:]) {
        self.cubes = cubes
    }

    public func lutCube(for digest: String, domain: EditRecipe.LUTDomain) -> LUTCube? {
        cubes[Key(digest: digest, domain: domain)]
    }

    /// Without a domain only an unambiguous answer: the engine asks by
    /// domain, and a digest pinned in two domains has two cubes.
    public func lutCube(for digest: String) -> LUTCube? {
        let matches = cubes.filter { $0.key.digest == digest }
        return matches.count == 1 ? matches.first?.value : nil
    }

    /// The entries of `recipe`'s stack a render draws, once per digest and
    /// domain: the engine's LUT stage skips anything past `LUT.maxStack`,
    /// switched off, at zero intensity or unnamed, so those need no cube.
    public static func required(by recipe: EditRecipe) -> [EditRecipe.LUT] {
        var seen = Set<Key>()
        return (recipe.luts ?? []).prefix(EditRecipe.LUT.maxStack).filter { lut in
            lut.isEnabled && lut.intensity > 0 && !lut.digest.isEmpty
                && seen.insert(Key(digest: lut.digest, domain: lut.inputDomain)).inserted
        }
    }
}
