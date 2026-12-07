import CryptoKit
import Foundation
import MirumeCore

public enum CubeLUTError: Error, Sendable, Equatable {
    case unreadable(URL)
    /// A 1D LUT — a curve, with no gamut in it. Loading one as a log conversion
    /// would apply the transfer function and silently skip the primaries, which
    /// is exactly the half-conversion this whole feature is careful to avoid.
    case oneDimensional(URL)
    case missingSize(URL)
    /// Guards against a malformed header claiming a size that would allocate
    /// gigabytes: 65³ is the widest standard size, and vendor LUTs are 17 or 33.
    case unsupportedSize(Int)
    case malformedEntry(line: Int)
    case wrongEntryCount(expected: Int, found: Int)
}

/// An Iridas/Adobe `.cube` 3D lookup table, loaded into the layout `CIColorCube`
/// wants.
///
/// This is how the two profiles without published maths get corrected, and how
/// anyone who prefers the vendor look over our neutral conversion overrides it.
/// A vendor's LUT is not merely a substitute for the analytic path: it carries a
/// display rendering — a tone shoulder and a look — that no inverse curve has.
public struct CubeLUT: Sendable, Hashable {
    public let dimension: Int
    /// `dimension³` RGBA float quadruples, red varying fastest — the same layout
    /// `LogToRec709.colorCubeData` produces, so the two are interchangeable
    /// downstream.
    public let data: Data
    /// The input range the table is defined over. Almost always `0...1`; a LUT
    /// with a wider domain needs its input scaled before the lookup, which is
    /// the filter stage's job rather than the parser's.
    public let domainMin: SIMD3<Float>
    public let domainMax: SIMD3<Float>
    /// SHA-256 of the file's bytes.
    ///
    /// The cache key is the *content*, not the filename: swapping one LUT for
    /// another under the same name has to invalidate every thumbnail rendered
    /// through it, and a user tidying their LUT folder should not.
    public let digestHex: String
    public let name: String
    /// The header's comment lines (text after `#`, trimmed), in file order,
    /// up to the first table row. Vendors and this app's own writer put the
    /// one thing the format has no field for there: what the table expects
    /// on its input (`#LUMIXPHOTOSTYLE`, `# Input domain: panasonicVLog`), so
    /// `LUTDomainDetector` reads them.
    public let comments: [String]

    /// `load` derives every field from a file; building a cube directly — the
    /// writer's round-trip tests, and the export path, which ships a baked
    /// table whose bytes never existed as a file — needs the memberwise shape
    /// spelled out. A `struct` gets one implicitly, but not public.
    public init(
        dimension: Int,
        data: Data,
        domainMin: SIMD3<Float>,
        domainMax: SIMD3<Float>,
        digestHex: String,
        name: String,
        comments: [String] = []
    ) {
        self.dimension = dimension
        self.data = data
        self.domainMin = domainMin
        self.domainMax = domainMax
        self.digestHex = digestHex
        self.name = name
        self.comments = comments
    }

    public var colorInterpretationID: ColorInterpretationID { .lut(digestHex: digestHex) }

    /// True for the ordinary case where the table can be handed straight to
    /// `CIColorCube` with no input remapping.
    public var hasUnitDomain: Bool {
        domainMin == SIMD3<Float>(repeating: 0) && domainMax == SIMD3<Float>(repeating: 1)
    }

    public static func load(contentsOf url: URL) throws -> CubeLUT {
        guard let bytes = try? Data(contentsOf: url),
              let text = String(data: bytes, encoding: .utf8)
                  ?? String(data: bytes, encoding: .isoLatin1)
        else { throw CubeLUTError.unreadable(url) }

        var dimension: Int?
        var domainMin = SIMD3<Float>(repeating: 0)
        var domainMax = SIMD3<Float>(repeating: 1)
        var title: String?
        var values = [Float]()
        var comments = [String]()

        // Split on `isNewline`, not on "\n": Swift treats CRLF as a single
        // grapheme, so splitting on the line feed alone leaves a Windows-written
        // LUT as one enormous line and every entry after the first silently
        // vanishes.
        for (index, rawLine) in text.split(whereSeparator: \.isNewline).enumerated() {
            // `.cube` is a text format that has been through a lot of hands:
            // CRLF endings, tabs, trailing comments and BOMs are all normal.
            let halves = rawLine.split(separator: "#", maxSplits: 1, omittingEmptySubsequences: false)
            let line = halves[0].trimmingCharacters(in: .whitespacesAndNewlines)
            if line.isEmpty {
                // A header comment, kept until the table starts (a comment
                // between rows is noise, and a 65³ file has many rows).
                if halves.count > 1, values.isEmpty {
                    let comment = halves[1].trimmingCharacters(in: .whitespacesAndNewlines)
                    if !comment.isEmpty { comments.append(comment) }
                }
                continue
            }

            let fields = line.split(whereSeparator: \.isWhitespace)
            switch fields[0].uppercased() {
            case "TITLE":
                title = line.dropFirst(fields[0].count)
                    .trimmingCharacters(in: CharacterSet(charactersIn: " \t\""))
            case "LUT_1D_SIZE":
                throw CubeLUTError.oneDimensional(url)
            case "LUT_3D_SIZE":
                guard fields.count >= 2, let size = Int(fields[1]) else {
                    throw CubeLUTError.malformedEntry(line: index + 1)
                }
                // 65 is the wide standard size (Resolve's, and the export
                // sheet's non-Lumix ceiling), so a look exported from here
                // at 65³ re-imports.
                guard (2...65).contains(size) else { throw CubeLUTError.unsupportedSize(size) }
                dimension = size
                values.reserveCapacity(size * size * size * 4)
            case "DOMAIN_MIN":
                domainMin = try Self.triple(fields.dropFirst(), line: index + 1)
            case "DOMAIN_MAX":
                domainMax = try Self.triple(fields.dropFirst(), line: index + 1)
            default:
                guard dimension != nil else {
                    // Data before the size header: not a cube we can trust.
                    throw CubeLUTError.missingSize(url)
                }
                let rgb = try Self.triple(fields[...], line: index + 1)
                values.append(rgb.x)
                values.append(rgb.y)
                values.append(rgb.z)
                values.append(1)
            }
        }

        guard let dimension else { throw CubeLUTError.missingSize(url) }
        let expected = dimension * dimension * dimension * 4
        guard values.count == expected else {
            throw CubeLUTError.wrongEntryCount(expected: expected / 4, found: values.count / 4)
        }

        return CubeLUT(
            dimension: dimension,
            data: values.withUnsafeBufferPointer { Data(buffer: $0) },
            domainMin: domainMin,
            domainMax: domainMax,
            digestHex: SHA256.hash(data: bytes).map { String(format: "%02x", $0) }.joined(),
            name: title ?? url.deletingPathExtension().lastPathComponent,
            comments: comments
        )
    }

    private static func triple(
        _ fields: ArraySlice<Substring>,
        line: Int
    ) throws -> SIMD3<Float> {
        let numbers = fields.compactMap { Float($0) }
        guard numbers.count >= 3 else { throw CubeLUTError.malformedEntry(line: line) }
        return SIMD3(numbers[0], numbers[1], numbers[2])
    }
}
