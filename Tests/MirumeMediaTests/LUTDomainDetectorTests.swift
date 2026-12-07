import Foundation
import MirumeCore
import Testing
@testable import MirumeMedia

/// A `.cube` whose grey axis follows `curve` (input 0…1 → output 0…1, applied
/// per channel), with optional header comments and title.
private func cubeText(title: String? = nil, comments: [String] = [], dimension: Int = 17,
                      curve: (Double) -> Double = { $0 }) -> String {
    var text = comments.map { "#\($0)\n" }.joined()
    if let title { text += "TITLE \"\(title)\"\n" }
    text += "LUT_3D_SIZE \(dimension)\n"
    let step = 1.0 / Double(dimension - 1)
    for blue in 0..<dimension {
        for green in 0..<dimension {
            for red in 0..<dimension {
                let r = curve(Double(red) * step), g = curve(Double(green) * step), b = curve(Double(blue) * step)
                text += String(format: "%.6f %.6f %.6f\n", r, g, b)
            }
        }
    }
    return text
}

private func load(_ text: String, named name: String) throws -> CubeLUT {
    let directory = URL(fileURLWithPath: NSTemporaryDirectory()).appending(path: "lutdomain-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    let url = directory.appending(path: name)
    try text.write(to: url, atomically: true, encoding: .utf8)
    return try CubeLUT.load(contentsOf: url)
}

/// A log conversion's shape: code 0.125 is black, mid-grey code ≈0.42 comes
/// out mid, and code 0.6 is already white — the same bones as V-Log → 709.
private func logShaped(_ v: Double) -> Double {
    min(1, max(0, pow(max(0, (v - 0.125) / 0.5), 1.3)))
}

@Test func headerLineWinsOverEverything() throws {
    let lut = try load(cubeText(title: "Look", comments: [" Input domain: sonySLog3", "LUMIXPHOTOSTYLE"]),
                       named: "vlog_something.cube")
    #expect(lut.comments == ["Input domain: sonySLog3", "LUMIXPHOTOSTYLE"])
    let detected = LUTDomainDetector.detect(lut, filename: "vlog_something")
    #expect(detected.domain == .sonySLog3)
    #expect(detected.evidence == .header)
}

@Test func lumixMarkerMeansVLog() throws {
    let lut = try load(cubeText(comments: ["LUMIXPHOTOSTYLE"]), named: "MyStyle.cube")
    let detected = LUTDomainDetector.detect(lut, filename: "MyStyle")
    #expect(detected.domain == .panasonicVLog)
    #expect(detected.evidence == .lumixHeader)
}

@Test func filenameNamesTheProfile() throws {
    let lut = try load(cubeText(), named: "S-Gamut3.Cine_S-Log3_to_LC-709TypeA.cube")
    let detected = LUTDomainDetector.detect(lut, filename: "S-Gamut3.Cine_S-Log3_to_LC-709TypeA")
    #expect(detected.domain == .sonySLog3)
    #expect(detected.evidence == .filename)
    // The title speaks when the filename does not.
    let titled = try load(cubeText(title: "DJI Mavic DLogM to Rec709"), named: "look.cube")
    #expect(LUTDomainDetector.detect(titled, filename: "look").domain == .djiDLogM)
    #expect(LUTDomainDetector.detect(titled, filename: "look").evidence == .title)
}

@Test func identityAndFilmLooksReadAsDisplay() throws {
    let identity = try load(cubeText(), named: "plain.cube")
    #expect(LUTDomainDetector.detect(identity, filename: "plain").domain == .displaySRGB)
    #expect(LUTDomainDetector.detect(identity, filename: "plain").evidence == .display)
    // A contrasty film-style S-curve on display values is still a display look.
    let film = try load(cubeText(curve: { v in
        let s = v * v * (3 - 2 * v)          // smoothstep contrast
        return 0.02 + 0.9 * s                 // lifted toe, white a touch under 1
    }), named: "film.cube")
    #expect(LUTDomainDetector.detect(film, filename: "film").domain == .displaySRGB)
}

@Test func logShapedTableAsksRatherThanGuesses() throws {
    let lut = try load(cubeText(curve: logShaped), named: "camera_look.cube")
    let detected = LUTDomainDetector.detect(lut, filename: "camera_look")
    #expect(detected.domain == nil)
    #expect(detected.evidence == .logUnknown)
}

@Test func storeRemembersDetectionAndTheUsersOverride() throws {
    let directory = URL(fileURLWithPath: NSTemporaryDirectory()).appending(path: "lutstore-domain-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    let store = LUTStore(directory: directory)
    let source = directory.appending(path: "incoming")
    try FileManager.default.createDirectory(at: source, withIntermediateDirectories: true)

    let vlogURL = source.appending(path: "Lumix_VLog_to_709.cube")
    try cubeText(curve: logShaped).write(to: vlogURL, atomically: true, encoding: .utf8)
    let vlog = try store.importLUT(at: vlogURL)
    #expect(vlog.inputDomain == .panasonicVLog)
    #expect(vlog.domainEvidence == .filename)

    let unknownURL = source.appending(path: "mystery.cube")
    try cubeText(title: "Mystery", curve: logShaped).write(to: unknownURL, atomically: true, encoding: .utf8)
    let unknown = try store.importLUT(at: unknownURL)
    #expect(unknown.inputDomain == nil)
    #expect(unknown.domainNeedsChoice)

    try store.setInputDomain(unknown.digest, to: .canonCLog3)
    let listed = try store.list()
    let chosen = try #require(listed.first { $0.digest == unknown.digest })
    #expect(chosen.inputDomain == .canonCLog3)
    #expect(chosen.domainEvidence == .user)
    #expect(!chosen.domainNeedsChoice)
    // The other entry survived the rewrite with its detection intact.
    #expect(listed.first { $0.digest == vlog.digest }?.inputDomain == .panasonicVLog)
}
