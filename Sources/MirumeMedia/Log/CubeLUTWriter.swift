import Foundation
import MirumeCore

/// Writes `.cube` files — the counterpart to `CubeLUT.load`, used by exporting
/// a recipe as a LUT (COMPARE-LUT-PLAN C4) and by the Lumix camera round-trip.
///
/// The format is Iridas' `.cube`, which the parser reads in its full messy
/// variety (CRLF, tabs, BOMs, comments anywhere). The writer goes the other
/// way and emits the plainest legal spelling: LF endings, one space between
/// fields, no trailing comments — but it does keep one comment of its own,
/// recording the input domain the table assumes. Parsers ignore it; a human
/// opening the file in three years does not, and a display-referred table fed
/// to a log-input host (or the reverse) is the mis-grade `LUTDomain` exists to
/// name.
///
/// The header `#LUMIXPHOTOSTYLE` looks like a comment to everyone except a
/// Lumix: their photo-style system loads `.cube` files natively (up to 33
/// points) and this exact first line marks such a file, so a look exported in
/// Lumix style can be carried on the camera itself. Round-trip rule of the
/// export path: the bytes coming in are display-referred values the caller
/// already baked — this writer formats them, it never clamps or rescales them.
public enum CubeLUTWriter {
    /// `.cube` bytes for the table. `title` becomes the TITLE line and the
    /// loaded cube's display name; omit it (or pass an empty string) and the
    /// file has none, so a parser will fall back to the filename. `comments`
    /// are extra header lines for a human reader — the bundled film
    /// simulations carry their attribution this way, as their license asks
    /// of every copy — written one per line behind `#`, with any line
    /// breaks inside them flattened so none can escape its comment.
    public static func write(
        cube: CubeLUT,
        title: String?,
        domain: EditRecipe.LUTDomain,
        lumixStyle: Bool,
        comments: [String] = []
    ) -> Data {
        var lines: [String] = []

        // Must be the very first line of the file — before the TITLE line,
        // before anything else. To every other parser it is just a comment.
        if lumixStyle {
            lines.append("#LUMIXPHOTOSTYLE")
        }
        // The parser's TITLE reader trims `"` wholesale rather than parsing
        // quoting, so a title containing one would come back mangled (and a
        // newline would corrupt the file). Titles come from the export sheet
        // and the catalog; neither gets to break the format.
        let safeTitle = title?
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .replacingOccurrences(of: "\"", with: "'")
            .replacingOccurrences(of: "\n", with: " ")
            .replacingOccurrences(of: "\r", with: " ")
        if let safeTitle, !safeTitle.isEmpty {
            lines.append("TITLE \"\(safeTitle)\"")
        }
        lines.append("# Input domain: \(domain.rawValue)")
        for comment in comments {
            let flat = comment
                .replacingOccurrences(of: "\r\n", with: " ")
                .replacingOccurrences(of: "\n", with: " ")
                .replacingOccurrences(of: "\r", with: " ")
                .trimmingCharacters(in: .whitespaces)
            if !flat.isEmpty { lines.append("# \(flat)") }
        }
        lines.append("LUT_3D_SIZE \(cube.dimension)")

        // The parser defaults an absent DOMAIN line pair to the unit domain,
        // so omit them in the ordinary `0...1` case rather than pin a line
        // to a default the format already implies.
        if !cube.hasUnitDomain {
            let min = cube.domainMin
            let max = cube.domainMax
            lines.append(
                "DOMAIN_MIN \(formatted(min.x)) \(formatted(min.y)) \(formatted(min.z))"
            )
            lines.append(
                "DOMAIN_MAX \(formatted(max.x)) \(formatted(max.y)) \(formatted(max.z))"
            )
        }

        // The cube's table is RGBA quadruples with red varying fastest — the
        // layout the parser loads and `CIColorCube` consumes. `.cube` has no
        // alpha, so the trailing 1 of every quadruple is dropped; the values
        // themselves are written verbatim, clamping here would lie about a
        // look the recipe deliberately allowed out of range.
        let floats = cube.data.withUnsafeBytes {
            Array($0.bindMemory(to: Float.self))
        }
        let quadruples = floats.count / 4
        for index in 0..<quadruples {
            lines.append(
                "\(formatted(floats[index * 4]))"
                + " \(formatted(floats[index * 4 + 1]))"
                + " \(formatted(floats[index * 4 + 2]))"
            )
        }

        return Data(lines.joined(separator: "\n").appending("\n").utf8)
    }

    /// Nine significant decimal digits uniquely identify a Float32 value (the
    /// longest shortest-round-trip decimal needs exactly this many), so a
    /// table that leaves through `%.9g` comes back bit-identical through any
    /// correct parser. `%g`'s short spellings ("1", "2.5", "1e-07") are all
    /// accepted by `Float.init`.
    private static func formatted(_ value: Float) -> String {
        String(format: "%.9g", value)
    }
}