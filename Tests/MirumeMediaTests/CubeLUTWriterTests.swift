import Testing
import Foundation
import MirumeCore
@testable import MirumeMedia

/// Values chosen to be awkward for a decimal formatter: an exact binary value
/// (0.25), a repeating fraction (1/3), a small non-power (0.1), and values
/// outside 0…1 that a well-meaning writer would clamp away — the export path
/// treats an edited value as a lie about the look, so the writer must not.
private let awkwardLevels: [Float] = [0, 0.1, 0.25, 1.0 / 3, 0.97, 1, 1.5, -0.1]

/// Builds RGBA table data with red varying fastest — the layout `CubeLUT`
/// loads and `CIColorCube` consumes — where each channel steps through the
/// awkward levels independently of the others.
private func tableData(dimension: Int) throws -> Data {
    var floats = [Float]()
    floats.reserveCapacity(dimension * dimension * dimension * 4)
    for blue in 0..<dimension {
        for green in 0..<dimension {
            for red in 0..<dimension {
                floats.append(awkwardLevels[red % awkwardLevels.count])
                floats.append(awkwardLevels[green % awkwardLevels.count] * 0.5)
                floats.append(awkwardLevels[blue % awkwardLevels.count])
                floats.append(1)
            }
        }
    }
    return floats.withUnsafeBufferPointer { Data(buffer: $0) }
}

private func floats(_ data: Data) -> [Float] {
    data.withUnsafeBytes { Array($0.bindMemory(to: Float.self)) }
}

/// Writes the bytes to a temp `.cube` and loads them back through the real
/// parser: the writer is only as good as what `CubeLUT.load` — and therefore
/// `CIColorCube`'s loading path — reads out of its output.
private func writeAndLoad(_ bytes: Data, name: String = "writer-\(UUID().uuidString)") throws -> CubeLUT {
    let url = URL(fileURLWithPath: NSTemporaryDirectory())
        .appending(path: "\(name).cube")
    try bytes.write(to: url, options: [.atomic])
    defer { try? FileManager.default.removeItem(at: url) }
    return try CubeLUT.load(contentsOf: url)
}

@Suite("Cube LUT writing")
struct CubeLUTWriterTests {
    private func makeCube(
        dimension: Int = 2,
        name: String = "Test Look",
        domainMin: SIMD3<Float> = SIMD3<Float>(repeating: 0),
        domainMax: SIMD3<Float> = SIMD3<Float>(repeating: 1)
    ) throws -> CubeLUT {
        CubeLUT(
            dimension: dimension,
            data: try tableData(dimension: dimension),
            domainMin: domainMin,
            domainMax: domainMax,
            digestHex: "feedface",
            name: name
        )
    }

    @Test("A hand-built cube round-trips through the writer and the parser")
    func roundTrip() throws {
        let cube = try makeCube(dimension: 2)
        let loaded = try writeAndLoad(CubeLUTWriter.write(
            cube: cube, title: "Test Look", domain: .displaySRGB, lumixStyle: false
        ))

        #expect(loaded.dimension == 2)
        #expect(loaded.hasUnitDomain)
        // `name` comes back from the TITLE line, not the temp filename.
        #expect(loaded.name == "Test Look")

        // %.9g round-trips Float32 exactly; the tolerance only pads against a
        // parser that is correct but parses through a different decimal path.
        let written = floats(cube.data)
        let read = floats(loaded.data)
        #expect(written.count == read.count)
        for (before, after) in zip(written, read) {
            #expect(abs(after - before) <= 1e-6)
        }
    }

    @Test("A non-unit domain is written and read back exactly")
    func nonUnitDomain() throws {
        // Asymmetric, so any per-axis mixup shows as a wrong axis rather than
        // as a plausible cube.
        let cube = try makeCube(
            domainMin: SIMD3(-1, 0, 2),
            domainMax: SIMD3(1, 4, 3.5)
        )
        let loaded = try writeAndLoad(CubeLUTWriter.write(
            cube: cube, title: "Dom", domain: .panasonicVLog, lumixStyle: false
        ))

        #expect(!loaded.hasUnitDomain)
        #expect(loaded.domainMin == SIMD3(-1, 0, 2))
        #expect(loaded.domainMax == SIMD3(1, 4, 3.5))
    }

    @Test("The Lumix header is the very first line, and the file still loads")
    func lumixStyleHeader() throws {
        let cube = try makeCube(dimension: 2)
        let bytes = CubeLUTWriter.write(
            cube: cube, title: "Lumix Look", domain: .panasonicVLog, lumixStyle: true
        )

        // Lumix's loader looks at the first line of the file; the parser here
        // reads it as an ordinary comment.
        let text = try #require(String(data: bytes, encoding: .utf8))
        #expect(text.split(whereSeparator: \.isNewline).first == "#LUMIXPHOTOSTYLE")

        let loaded = try writeAndLoad(bytes)
        #expect(loaded.dimension == 2)
        #expect(loaded.name == "Lumix Look")
        let written = floats(cube.data)
        let read = floats(loaded.data)
        for (before, after) in zip(written, read) {
            #expect(abs(after - before) <= 1e-6)
        }
    }

    @Test("A unit-domain cube omits the DOMAIN lines entirely")
    func omitsDomainLines() throws {
        let cube = try makeCube(dimension: 2)
        let text = try #require(String(data: CubeLUTWriter.write(
            cube: cube, title: "Plain", domain: .appleLog, lumixStyle: false
        ), encoding: .utf8))

        // The parser defaults an absent DOMAIN pair to the unit domain, so
        // pinning the lines in would be noise; their presence here would mean
        // the writer stopped trusting the cube's own domain.
        #expect(!text.contains("DOMAIN_MIN"))
        #expect(!text.contains("DOMAIN_MAX"))
        #expect(text.contains("# Input domain: appleLog"))
    }

    @Test("No title, no TITLE line — and the domain comment still names it")
    func noTitle() throws {
        let cube = try makeCube(dimension: 2)
        let text = try #require(String(data: CubeLUTWriter.write(
            cube: cube, title: nil, domain: .sonySLog3, lumixStyle: false
        ), encoding: .utf8))

        #expect(!text.contains("TITLE"))
        #expect(text.contains("# Input domain: sonySLog3"))
        // The parser falls back to the filename stem without a TITLE line.
        #expect(try writeAndLoad(CubeLUTWriter.write(
            cube: cube, title: nil, domain: .sonySLog3, lumixStyle: false
        ), name: "no-title").name == "no-title")
    }

    @Test("Header comments land one per line, flattened, and the file still loads")
    func headerComments() throws {
        let cube = try makeCube(dimension: 2)
        let bytes = CubeLUTWriter.write(
            cube: cube, title: "Credited", domain: .displaySRGB, lumixStyle: false,
            comments: ["Derived from spektrafilm by Andrea Volpato", "  ", "two\nlines\r\nhere"]
        )
        let text = try #require(String(data: bytes, encoding: .utf8))
        let lines = text.split(whereSeparator: \.isNewline).map(String.init)

        #expect(lines.contains("# Derived from spektrafilm by Andrea Volpato"))
        // A line break inside a comment cannot start a line of its own.
        #expect(lines.contains("# two lines here"))
        // Blank comments are dropped rather than written as a bare "#".
        #expect(!lines.contains("#"))
        // Comments sit in the header, before the table's size line.
        let sizeLine = try #require(lines.firstIndex(of: "LUT_3D_SIZE 2"))
        let creditLine = try #require(lines.firstIndex(of: "# Derived from spektrafilm by Andrea Volpato"))
        #expect(creditLine < sizeLine)

        let loaded = try writeAndLoad(bytes)
        #expect(loaded.dimension == 2)
        #expect(loaded.name == "Credited")
        let before = floats(cube.data), after = floats(loaded.data)
        #expect(before.count == after.count)
        for (a, b) in zip(before, after) {
            #expect(abs(a - b) <= 1e-6)
        }
    }
}