import MirumeCore
import MirumeDevelop

/// A look the recipe names that the catalog could not load: a missing file
/// or a table that will not bake.
struct LookUnavailable: Error {
    let name: String
}

extension LUTCatalog {
    /// Bakes every look `recipe` draws and pins the cubes for one render.
    ///
    /// An engine reads the catalog's cache only and skips a miss, which after
    /// a relaunch is every LUT but the inspected photo's. Whatever renders
    /// away from the canvas (an export, a grid tile, a publish to Immich)
    /// pins first, and decides for itself what a look that will not load
    /// means.
    func pinned(for recipe: EditRecipe) async -> Result<PinnedLUTs, LookUnavailable> {
        var cubes: [PinnedLUTs.Key: LUTCube] = [:]
        for lut in PinnedLUTs.required(by: recipe) {
            let status = warm(digest: lut.digest, domain: lut.inputDomain)
            guard status == .ready, let cube = lutCube(for: lut.digest, domain: lut.inputDomain) else {
                Trace.note("lut \(lut.digest.prefix(8)) unavailable: \(status)")
                return .failure(LookUnavailable(name: lut.name.isEmpty ? String(lut.digest.prefix(8)) : lut.name))
            }
            cubes[PinnedLUTs.Key(digest: lut.digest, domain: lut.inputDomain)] = cube
        }
        return .success(PinnedLUTs(cubes))
    }
}
