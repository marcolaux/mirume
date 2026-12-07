import Foundation
import MirumeCore
import MirumeMedia

// developbench --bake-film-luts — the built-in film simulations' offline arm
// (COMPARE-LUT-PLAN C2). spektrafilm's own pipeline runs offline on this
// machine (GPLv3 code, scratch venv, nothing shipped; docs/FILM-SIM-BAKE.md
// holds the exact commands and the stock–print pairings). This mode consumes
// the bundles that pipeline produced and ships each bundle's combined cube
// verbatim — display-encoded sRGB in, sRGB out, matching the `.cube` domain
// header it is written under — digest-named beside `manifest.json` (name,
// digest, attribution) ready to be committed into
// `App/Mirume/Resources/FilmLuts/`, which xcodegen bundles. The
// working-linear adaptation is LUTCatalog's warm bake's job, the same path
// every custom LUT takes; bundling nothing pre-adapted keeps one flow for
// both and keeps the file's domain header truthful.
//
//   swift run -c release developbench --bake-film-luts --spektra DIR --out DIR
//
// Nothing here touches the user's LUT library: the CLI writes only into
// `--out`, and the artifacts are committed after review, not by this run.

enum FilmBakeError: Error, CustomStringConvertible {
    /// `--spektra` missing, or holding no bundle directories.
    case spektraNotFound(URL)
    /// The bundle directory lacks `bundle.json`, or its combined cube.
    case malformedBundle(URL, String)
    /// Non-1-LUT bundles carry intermediate wire LUTs this mode does not
    /// collapse; the bake must be re-run with the plain 1-LUT topology.
    case unsupportedTopology(URL, String)
    /// Tranche 1 ships display-referred sRGB→sRGB tables only.
    case unsupportedColorSpace(URL, String)
    /// The bundle was baked with an input exposure gain away from 1: the
    /// upstream default for sRGB input (`stops_above_midgray = 4`) lifts
    /// mid-grey about 1.5 stops, which is what made every stock look
    /// overexposed on a well-exposed photo (2026-11-08). A shipped table
    /// keeps mid-grey where the photo had it; exposure is the user's slider.
    case exposureGain(URL, Double)
    /// White comes out darker than black: the table inverts. spektrafilm's
    /// LUT creator prints every stock on paper, and a *positive* (slide)
    /// film printed on paper is a negative — the four slide stocks did this.
    case invertedTable(URL)

    var description: String {
        switch self {
        case .spektraNotFound(let url):
            return "no spektrafilm bundles under \(url.path) (see docs/FILM-SIM-BAKE.md for the offline bake)"
        case .malformedBundle(let url, let why):
            return "not a usable bundle: \(url.path) — \(why)"
        case .unsupportedTopology(let url, let topology):
            return "\(url.path): topology \(topology) — ship combined 1-LUT tables; rebuild with the default topology"
        case .unsupportedColorSpace(let url, let why):
            return "\(url.path): \(why) — tranche 1 ships sRGB→sRGB display tables"
        case .exposureGain(let url, let gain):
            return "\(url.path): input exposure gain \(gain) — bake with stops_above_midgray = 2.47 "
                + "(identity on sRGB input; the CLI flag is ignored upstream, use a TOML spec)"
        case .invertedTable(let url):
            return "\(url.path): the table inverts (white darker than black) — a positive film printed "
                + "on paper; the LUT creator cannot render slide film as a scan"
        }
    }
}

/// One manifest entry: what the runtime needs (name, digest) beside what
/// provenance requires (the stock, the upstream version, the source table's
/// own identity).
struct BakedFilmLUT {
    let name: String
    let digest: String
    let film: String
    let resolution: Int
    let inputSpace: String
    let outputSpace: String
    let spektrafilmVersion: String
    let sourceDigest: String
    /// Where the bake put source white in the film's frame, and the linear
    /// gain that implies — ≈1 for every shipped table (see `exposureGain`).
    let stopsAboveMidgray: Double
    let inputGain: Double
    /// From the bake script's side-car (`mirume.json`), when the bundle
    /// has one: the scan-style shadow lift applied ahead of the film (knee in
    /// stops under mid-grey, slope below it), and whether a positive was
    /// scanned instead of printed. Nil / false for a plain upstream bundle.
    let shadowLift: (kneeStops: Double, slope: Double)?
    /// The scanner white step: the paper's curve kept to `kneeStops` over
    /// mid-grey, then a designed shoulder (easing power `shoulder`) to
    /// `targetDisplay` at white.
    let whitePoint: (targetDisplay: Double, kneeStops: Double, shoulder: Double)?
    /// The scanner black step: the film's curve kept down to `kneeStops`
    /// under mid-grey, below it the digital render's shadow shape scaled to
    /// meet it, so black is the render's black.
    let blackKneeStops: Double?
    let scanned: Bool
}

/// The side-car `scripts/film-sims/bake_bundles.py` writes beside
/// `bundle.json`: the darkroom settings the creator's LUT mode hides, and the
/// shadow lift (docs/FILM-SIM-BAKE.md, "The darkroom bake"). Optional —
/// an upstream bundle has none and ships as before.
private struct FilmBakeSidecar {
    let shadowLift: (kneeStops: Double, slope: Double)?
    let whitePoint: (targetDisplay: Double, kneeStops: Double, shoulder: Double)?
    let blackKneeStops: Double?
    let scanned: Bool

    init?(bundleDir: URL) {
        guard let data = try? Data(contentsOf: bundleDir.appending(path: "mirume.json")),
              let root = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return nil }
        if let lift = root["shadowLift"] as? [String: Any],
           let knee = lift["kneeStops"] as? Double, let slope = lift["slope"] as? Double {
            shadowLift = (knee, slope)
        } else {
            shadowLift = nil
        }
        if let white = root["whitePoint"] as? [String: Any],
           let target = white["targetDisplay"] as? Double, let knee = white["kneeStops"] as? Double {
            whitePoint = (target, knee, white["shoulder"] as? Double ?? 1)
        } else {
            whitePoint = nil
        }
        blackKneeStops = (root["blackPoint"] as? [String: Any])?["kneeStops"] as? Double
        scanned = root["scanFilm"] as? Bool ?? false
    }
}

/// The fields developbench reads out of a bundle's `bundle.json` — decoded
/// tolerantly, the same philosophy as `LUTStore.readIndex`: an upstream
/// metadata change costs only the entries it breaks.
private struct FilmBundleMeta {
    let name: String
    let topology: String
    let film: String
    let inputSpace: String
    let outputSpace: String
    /// spektrafilm's own license/attribution sentence, carried verbatim.
    let license: String
    let spektrafilmVersion: String
    /// The combined cube's path, relative to the bundle root — the bundle's
    /// own record, never a filename convention pasted here.
    let combinedCube: String
    /// `input_exposure`: `stops_above_midgray` and the linear `gain` it
    /// resolved to. Older bundle metadata without the block reads as the
    /// upstream default for sRGB input (4 stops, gain ≈ 2.9) so the guard
    /// below refuses it rather than trusting silence.
    let stopsAboveMidgray: Double
    let inputGain: Double

    init(_ data: Data) throws {
        guard let root = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let name = root["name"] as? String, !name.isEmpty,
              let stocks = root["stocks"] as? [String: Any],
              let film = stocks["film"] as? String, !film.isEmpty
        else { throw CocoaError(.propertyListReadCorrupt) }
        self.name = name
        self.topology = root["topology"] as? String ?? "1lut"
        self.film = film
        let spaces = root["color_spaces"] as? [String: [String: Any]]
        self.inputSpace = spaces?["input"]?["name"] as? String ?? "sRGB"
        self.outputSpace = spaces?["output"]?["name"] as? String ?? "sRGB"
        let provenance = root["provenance"] as? [String: Any]
        self.license = provenance?["license"] as? String ?? ""
        self.spektrafilmVersion = provenance?["spektrafilm_version"] as? String ?? ""
        let fileEntries = (root["luts"] as? [[String: Any]]) ?? []
        let combined = fileEntries.first { $0["role"] as? String == "combined" } ?? fileEntries.first
        self.combinedCube = combined?["path"] as? String ?? ""
        let exposure = root["input_exposure"] as? [String: Any]
        self.stopsAboveMidgray = exposure?["stops_above_midgray"] as? Double ?? 4
        self.inputGain = exposure?["gain"] as? Double ?? (0.18 * pow(2, 4))
    }
}

/// The mode's body. Every source of truth for these files is the bundle's
/// own metadata — spektrafilm names its fields, this only reads them — so an
/// upstream version bump shows up as data, not as a table pasted in here.
func bakeFilmLuts(spektra: URL, out: URL) throws {
    guard FileManager.default.fileExists(atPath: spektra.path) else {
        throw FilmBakeError.spektraNotFound(spektra)
    }
    let bundleDirs = (try? FileManager.default.contentsOfDirectory(
        at: spektra, includingPropertiesForKeys: [.isDirectoryKey], options: [.skipsHiddenFiles]))?
        .filter { (try? $0.resourceValues(forKeys: [.isDirectoryKey]).isDirectory) ?? false }
        .sorted { $0.lastPathComponent < $1.lastPathComponent } ?? []
    guard !bundleDirs.isEmpty else { throw FilmBakeError.spektraNotFound(spektra) }
    try FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)

    var luts: [BakedFilmLUT] = []
    // The manifest's license sentence: the first bundle's own, carried verbatim.
    var license = ""
    for bundleDir in bundleDirs {
        let (lut, bundleLicense) = try bakeBundle(bundleDir, out: out)
        luts.append(lut)
        if license.isEmpty { license = bundleLicense }
        print(String(format: "  %-26@ %5d³  %@", lut.name as NSString, lut.resolution,
                     lut.digest.prefix(12) + "…"))
    }

    try writeManifest(out: out, license: license,
                      luts: luts.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending })
    try shipLicense(from: bundleDirs, out: out)
    print("wrote \(luts.count) film LUTs + manifest.json to \(out.path)")
}

/// One bundle → one runtime cube + manifest entry. The loaded cube ships
/// unchanged — same table, same dimension, same domain range — so the bytes
/// on disk describe exactly what spektrafilm baked; only the header story
/// (TITLE, domain) is this repo's. The catalog adapts to working-linear at
/// warm, the custom-LUT path, so nothing here special-cases bundled LUTs.
private func bakeBundle(_ bundleDir: URL, out: URL) throws
    -> (lut: BakedFilmLUT, license: String) {
    let metaURL = bundleDir.appending(path: "bundle.json")
    guard let metaData = try? Data(contentsOf: metaURL) else {
        throw FilmBakeError.malformedBundle(bundleDir, "no bundle.json")
    }
    let meta = try FilmBundleMeta(metaData)
    guard meta.topology == "1lut" else {
        throw FilmBakeError.unsupportedTopology(bundleDir, meta.topology)
    }
    guard meta.inputSpace == "sRGB", meta.outputSpace == "sRGB" else {
        throw FilmBakeError.unsupportedColorSpace(
            bundleDir, "color spaces \(meta.inputSpace) → \(meta.outputSpace)")
    }
    let cubeFile = bundleDir.appending(path: meta.combinedCube)
    guard !meta.combinedCube.isEmpty, FileManager.default.fileExists(atPath: cubeFile.path) else {
        throw FilmBakeError.malformedBundle(bundleDir, "combined cube not at \(meta.combinedCube)")
    }
    // Mid-grey must stay put: a gain away from 1 is the upstream default's
    // 1.5-stop lift, not a look. 1 % covers the rounding of 2.47 stops.
    guard abs(meta.inputGain - 1) < 0.01 else {
        throw FilmBakeError.exposureGain(bundleDir, meta.inputGain)
    }
    let source = try CubeLUT.load(contentsOf: cubeFile)
    // The neutral axis has to climb: a positive film printed on paper is a
    // negative, and the creator prints every stock.
    guard neutralLuminance(source, corner: source.dimension - 1) > neutralLuminance(source, corner: 0) else {
        throw FilmBakeError.invertedTable(bundleDir)
    }

    let name = filmDisplayName(meta.film)
    let sidecar = FilmBakeSidecar(bundleDir: bundleDir)
    // The header carries what spektrafilm's license asks of every copy —
    // author, canonical source, license, and the note that the file was
    // re-headered (the table itself is what spektrafilm baked, byte for
    // byte) — and the bake parameters that change what the table means.
    var comments = [
        "Derived from spektrafilm \(meta.spektrafilmVersion) by Andrea Volpato",
        "https://github.com/andreavolpato/spektrafilm",
        "Licensed CC BY-SA 4.0 (SPEKTRAFILM_LICENSE.txt beside this file)",
        "Film \(meta.film); table unmodified, header rewritten by Mirume",
        String(format: "Baked at stops_above_midgray %.2f (input gain %.4f): mid-grey stays mid-grey",
               meta.stopsAboveMidgray, meta.inputGain),
    ]
    if let lift = sidecar?.shadowLift {
        comments.append(String(format: "Scan-style shadow lift ahead of the film: knee %.1f stops under mid-grey, slope %.2f below it",
                               lift.kneeStops, lift.slope))
    }
    if let white = sidecar?.whitePoint {
        comments.append(String(format: "Scanner white point: paper curve kept to +%.1f stops over mid-grey, then a designed shoulder to %.2f at white",
                               white.kneeStops, white.targetDisplay))
    }
    if let knee = sidecar?.blackKneeStops {
        comments.append(String(format: "Scanner black point: film curve kept to %.1f stops under mid-grey, then the render's own shadow shape to its black",
                               knee))
    }
    if sidecar?.scanned == true {
        comments.append("Positive film, scanned (no print)")
    }
    let cubeData = CubeLUTWriter.write(
        cube: source, title: name, domain: .displaySRGB, lumixStyle: false, comments: comments)

    // Write, then re-read what landed: the digest must be the runtime's own
    // hash of the exact bytes shipped — the panel's digest path keys on it.
    let staging = out.appending(path: "staging-\(ProcessInfo.processInfo.globallyUniqueString).cube")
    try cubeData.write(to: staging)
    let shipped = try CubeLUT.load(contentsOf: staging)
    let finalURL = out.appending(path: "\(shipped.digestHex).cube")
    _ = try? FileManager.default.removeItem(at: finalURL) // a re-run replaces its own table
    try FileManager.default.moveItem(at: staging, to: finalURL)

    return (BakedFilmLUT(
        name: name, digest: shipped.digestHex, film: meta.film,
        resolution: source.dimension, inputSpace: meta.inputSpace, outputSpace: meta.outputSpace,
        spektrafilmVersion: meta.spektrafilmVersion, sourceDigest: source.digestHex,
        stopsAboveMidgray: meta.stopsAboveMidgray, inputGain: meta.inputGain,
        shadowLift: sidecar?.shadowLift, whitePoint: sidecar?.whitePoint,
        blackKneeStops: sidecar?.blackKneeStops, scanned: sidecar?.scanned ?? false), meta.license)
}

/// The mean of the table's RGB at the neutral lattice point `corner` along
/// the grey diagonal (0 is black in, `dimension - 1` is white in). The
/// table is RGBA floats, red fastest — the layout `CubeLUT.load` produces
/// and `LUTAdapter` walks.
private func neutralLuminance(_ cube: CubeLUT, corner: Int) -> Float {
    let n = cube.dimension
    let base = ((corner * n + corner) * n + corner) * 4
    return cube.data.withUnsafeBytes { raw -> Float in
        let floats = raw.bindMemory(to: Float.self)
        return (floats[base] + floats[base + 1] + floats[base + 2]) / 3
    }
}

/// The license text every bundle ships, copied unmodified beside the
/// manifest: the license asks that a copy or a link travel with the tables,
/// and the cubes' headers point at this file. The bundles all carry the same
/// text, so the first one found is the one shipped.
private func shipLicense(from bundleDirs: [URL], out: URL) throws {
    let fileName = "SPEKTRAFILM_LICENSE.txt"
    guard let source = bundleDirs.map({ $0.appending(path: fileName) })
        .first(where: { FileManager.default.fileExists(atPath: $0.path) })
    else { return }
    let target = out.appending(path: fileName)
    _ = try? FileManager.default.removeItem(at: target)
    try FileManager.default.copyItem(at: source, to: target)
}

/// From "kodak_portra_400" to "Kodak Portra 400" — the panel shows the
/// manifest's name while the slug keeps the stock stable underneath. The
/// box names that plain capitalisation gets wrong are spelled out; every
/// other slug takes the generic rule, so a new upstream stock still gets a
/// readable name without a line here.
func filmDisplayName(_ slug: String) -> String {
    let spelled: [String: String] = [
        "fujifilm_pro_400h": "Fujifilm Pro 400H",
        "fujifilm_provia_100f": "Fujifilm Provia 100F",
        "fujifilm_xtra_400": "Fujifilm Superia X-Tra 400",
        "kodak_ultramax_400": "Kodak UltraMax 400",
        "kodak_portra_800_push1": "Kodak Portra 800 Push 1",
        "kodak_portra_800_push2": "Kodak Portra 800 Push 2",
        "kodak_verita_200d": "Kodak Verita 200D",
        "kodak_vision3_50d": "Kodak Vision3 50D",
        "kodak_vision3_200t": "Kodak Vision3 200T",
        "kodak_vision3_250d": "Kodak Vision3 250D",
        "kodak_vision3_500t": "Kodak Vision3 500T",
    ]
    if let name = spelled[slug] { return name }
    return slug.split(separator: "_").map { word -> String in
        guard let first = word.first else { return String(word) }
        return first.uppercased() + word.dropFirst()
    }.joined(separator: " ")
}

private func writeManifest(out: URL, license: String, luts: [BakedFilmLUT]) throws {
    let manifest: [String: Any] = [
        "schema": 1,
        "attribution": [
            "license": license.isEmpty
                ? "spektrafilm LUT by Andrea Volpato, licensed under CC BY-SA 4.0." : license,
            "source": "spektrafilm",
            "url": "https://github.com/andreavolpato/spektrafilm",
            "citation": "Andrea Volpato, spektrafilm: spectral simulation of analog photography; "
                + "cite per upstream CITATION.cff (Zenodo DOI pending upstream).",
            "terms": "Profiles and derivatives CC BY-SA 4.0; LUTs under spektrafilm's custom license: "
                + "commercial use OK, free share, no resale.",
        ],
        "luts": luts.map { lut -> [String: Any] in
            var entry: [String: Any] = [
                "name": lut.name, "digest": lut.digest, "film": lut.film, "resolution": lut.resolution,
                "inputSpace": lut.inputSpace, "outputSpace": lut.outputSpace,
                "spektrafilmVersion": lut.spektrafilmVersion, "sourceDigest": lut.sourceDigest,
                "stopsAboveMidgray": lut.stopsAboveMidgray, "inputGain": lut.inputGain,
                "scanned": lut.scanned,
            ]
            if let lift = lut.shadowLift {
                entry["shadowLift"] = ["kneeStops": lift.kneeStops, "slope": lift.slope]
            }
            if let white = lut.whitePoint {
                entry["whitePoint"] = ["targetDisplay": white.targetDisplay, "kneeStops": white.kneeStops,
                                       "shoulder": white.shoulder]
            }
            if let knee = lut.blackKneeStops {
                entry["blackPoint"] = ["kneeStops": knee, "followsBase": true]
            }
            return entry
        },
    ]
    let data = try JSONSerialization.data(withJSONObject: manifest, options: [.prettyPrinted, .sortedKeys])
    try data.write(to: out.appending(path: "manifest.json"), options: [.atomic])
}