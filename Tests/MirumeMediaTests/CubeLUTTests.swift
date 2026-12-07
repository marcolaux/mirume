import Testing
import Foundation
import MirumeCore
@testable import MirumeMedia

/// Writes a `.cube` whose entries are a plain identity ramp, so a parse error
/// shows up as a wrong number rather than as a plausible-looking image.
private func writeCube(
    dimension: Int = 2,
    header: String = "",
    body: String? = nil,
    extension ext: String = "cube",
    in directory: URL? = nil,
    named name: String = "test-\(UUID().uuidString)"
) throws -> URL {
    var text = "# a test LUT\nTITLE \"Ramp\"\n\(header)LUT_3D_SIZE \(dimension)\n\n"
    if let body {
        text += body
    } else {
        let step = 1.0 / Double(dimension - 1)
        for blue in 0..<dimension {
            for green in 0..<dimension {
                for red in 0..<dimension {
                    text += "\(Double(red) * step) \(Double(green) * step) \(Double(blue) * step)\n"
                }
            }
        }
    }

    let base = directory ?? URL(fileURLWithPath: NSTemporaryDirectory())
    let url = base.appending(path: "\(name).\(ext)")
    try text.write(to: url, atomically: true, encoding: .utf8)
    return url
}

@Suite("Cube LUT parsing")
struct CubeLUTTests {
    @Test("An identity ramp parses into the layout CIColorCube expects")
    func identityRamp() throws {
        let url = try writeCube(dimension: 4)
        defer { try? FileManager.default.removeItem(at: url) }

        let lut = try CubeLUT.load(contentsOf: url)
        #expect(lut.dimension == 4)
        #expect(lut.name == "Ramp")
        #expect(lut.hasUnitDomain)
        #expect(lut.data.count == 4 * 4 * 4 * 4 * MemoryLayout<Float>.size)

        let floats = lut.data.withUnsafeBytes { Array($0.bindMemory(to: Float.self)) }
        // Red varies fastest, and alpha is 1 throughout — the same layout the
        // analytic path produces, so the two are interchangeable downstream.
        #expect(floats[0...3] == [0, 0, 0, 1])
        #expect(floats[4...7] == [1.0 / 3, 0, 0, 1])
        #expect(floats[16...19] == [0, 1.0 / 3, 0, 1])
    }

    @Test("Comments, CRLF endings and stray whitespace survive")
    func messyFormatting() throws {
        let body = "0 0 0\r\n1 0 0   # red\r\n\t0 1 0\r\n1 1 0\r\n0 0 1\r\n1 0 1\r\n0 1 1\r\n1 1 1\r\n"
        let url = try writeCube(dimension: 2, body: body)
        defer { try? FileManager.default.removeItem(at: url) }

        let lut = try CubeLUT.load(contentsOf: url)
        #expect(lut.dimension == 2)
        let floats = lut.data.withUnsafeBytes { Array($0.bindMemory(to: Float.self)) }
        #expect(floats[4...7] == [1, 0, 0, 1])
    }

    @Test("A non-unit domain is reported rather than silently applied")
    func domain() throws {
        let url = try writeCube(dimension: 2, header: "DOMAIN_MIN 0 0 0\nDOMAIN_MAX 2 2 2\n")
        defer { try? FileManager.default.removeItem(at: url) }

        let lut = try CubeLUT.load(contentsOf: url)
        #expect(!lut.hasUnitDomain)
        #expect(lut.domainMax == SIMD3<Float>(2, 2, 2))
    }

    @Test("A 1D LUT is refused — it is a curve with no gamut in it")
    func refusesOneDimensional() throws {
        let url = URL(fileURLWithPath: NSTemporaryDirectory())
            .appending(path: "onedim-\(UUID().uuidString).cube")
        try "LUT_1D_SIZE 2\n0 0 0\n1 1 1\n".write(to: url, atomically: true, encoding: .utf8)
        defer { try? FileManager.default.removeItem(at: url) }

        #expect(throws: CubeLUTError.oneDimensional(url)) {
            try CubeLUT.load(contentsOf: url)
        }
    }

    @Test("A truncated table is refused rather than half-applied")
    func refusesTruncated() throws {
        let url = try writeCube(dimension: 2, body: "0 0 0\n1 0 0\n0 1 0\n")
        defer { try? FileManager.default.removeItem(at: url) }

        #expect(throws: CubeLUTError.wrongEntryCount(expected: 8, found: 3)) {
            try CubeLUT.load(contentsOf: url)
        }
    }

    @Test("A header claiming an enormous table is refused before it allocates")
    func refusesAbsurdSize() throws {
        let url = try writeCube(dimension: 2, body: "0 0 0\n")
        defer { try? FileManager.default.removeItem(at: url) }
        let huge = try writeCube(dimension: 4096, body: "0 0 0\n")
        defer { try? FileManager.default.removeItem(at: huge) }

        #expect(throws: CubeLUTError.unsupportedSize(4096)) {
            try CubeLUT.load(contentsOf: huge)
        }
    }

    @Test("A 65-point table — the export sheet's wide size — loads, so an export re-imports")
    func loadsWideStandardSize() throws {
        let url = try writeCube(dimension: 65)
        defer { try? FileManager.default.removeItem(at: url) }
        let cube = try CubeLUT.load(contentsOf: url)
        #expect(cube.dimension == 65)
        #expect(cube.data.count == 65 * 65 * 65 * 4 * MemoryLayout<Float>.size)

        let over = try writeCube(dimension: 66, body: "0 0 0\n")
        defer { try? FileManager.default.removeItem(at: over) }
        #expect(throws: CubeLUTError.unsupportedSize(66)) {
            try CubeLUT.load(contentsOf: over)
        }
    }

    @Test("The cache token follows the bytes, not the filename")
    func digestFollowsContent() throws {
        let first = try writeCube(dimension: 2)
        let copy = try writeCube(dimension: 2)
        let different = try writeCube(dimension: 4)
        defer { for url in [first, copy, different] { try? FileManager.default.removeItem(at: url) } }

        // Two identical LUTs under different names are one cache entry; a
        // different LUT under the same name would be a different one, which is
        // the case a filename-keyed cache gets silently wrong.
        #expect(try CubeLUT.load(contentsOf: first).digestHex == CubeLUT.load(contentsOf: copy).digestHex)
        #expect(try CubeLUT.load(contentsOf: first).digestHex != CubeLUT.load(contentsOf: different).digestHex)
        #expect(try CubeLUT.load(contentsOf: first).colorInterpretationID.isCorrected)
    }
}

@Suite("LUT library")
struct LUTLibraryTests {
    private func makeDirectory() throws -> URL {
        let url = URL(fileURLWithPath: NSTemporaryDirectory())
            .appending(path: "luts-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        return url
    }

    @Test("A vendor's own filename matches the profile it is for")
    func vendorNames() throws {
        let directory = try makeDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }

        for name in [
            "S-Gamut3.Cine_S-Log3_to_LC-709TypeA",
            "DJI_Mavic3_DLogM_to_Rec709",
            "VLog_to_V709",
        ] {
            _ = try writeCube(dimension: 2, in: directory, named: name)
        }

        let library = LUTLibrary(directory: directory)
        #expect(library.lutURL(for: .sonySLog3Cine)?.lastPathComponent == "S-Gamut3.Cine_S-Log3_to_LC-709TypeA.cube")
        #expect(library.lutURL(for: .djiDLogM)?.lastPathComponent == "DJI_Mavic3_DLogM_to_Rec709.cube")
        #expect(library.lutURL(for: .panasonicVLog)?.lastPathComponent == "VLog_to_V709.cube")
    }

    @Test("D-Log M is never read as D-Log")
    func longestMatchWins() throws {
        let directory = try makeDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        _ = try writeCube(dimension: 2, in: directory, named: "DJI_DLogM_to_709")

        // "dlogm" contains "dlog", so a plain substring match would grade every
        // D-Log clip through the D-Log M table — two different curves, and a
        // visible mis-grade rather than a near miss.
        let library = LUTLibrary(directory: directory)
        #expect(library.lutURL(for: .djiDLogM) != nil)
        #expect(library.lutURL(for: .djiDLog) == nil)
    }

    @Test("A plain S-Log3 LUT is not used for the .Cine variant, and vice versa")
    func gamutVariantsAreNotInterchangeable() throws {
        let directory = try makeDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        _ = try writeCube(dimension: 2, in: directory, named: "SGamut3_SLog3_to_709")

        let library = LUTLibrary(directory: directory)
        #expect(library.lutURL(for: .sonySLog3) != nil)
        #expect(library.lutURL(for: .sonySLog3Cine) == nil)
    }

    @Test("Only .cube files count, and a missing folder is not an error")
    func ignoresEverythingElse() throws {
        let directory = try makeDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        _ = try writeCube(dimension: 2, extension: "txt", in: directory, named: "VLog_notes")

        #expect(LUTLibrary(directory: directory).availableLUTs().isEmpty)
        #expect(LUTLibrary(directory: directory).lutURL(for: .panasonicVLog) == nil)

        // The ordinary state for a user who has never dropped a LUT in.
        let absent = directory.appending(path: "does-not-exist")
        #expect(LUTLibrary(directory: absent).availableLUTs().isEmpty)
    }

    @Test("The user-LUT profile is never matched by guessing at a name")
    func userLUTIsChosenNotGuessed() throws {
        let directory = try makeDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        _ = try writeCube(dimension: 2, in: directory, named: "userLUT")

        #expect(LUTLibrary(directory: directory).lutURL(for: .userLUT) == nil)
    }

    @Test("Loading through the library yields a usable table")
    func loads() throws {
        let directory = try makeDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        _ = try writeCube(dimension: 4, in: directory, named: "Apple_Log_2_to_Rec709")

        let lut = try #require(try LUTLibrary(directory: directory).lut(for: .appleLog2))
        #expect(lut.dimension == 4)
        #expect(lut.colorInterpretationID != .none)
    }
}
