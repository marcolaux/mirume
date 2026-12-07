import CoreGraphics
import Foundation
import Testing
@testable import MirumeDevelop

@Suite("Export names, folders and sizes")
struct ExportTemplateTests {
    let capture = Calendar(identifier: .gregorian).date(from: DateComponents(year: 2026, month: 3, day: 7, hour: 12))
    let today = Calendar(identifier: .gregorian).date(from: DateComponents(year: 2026, month: 11, day: 16, hour: 12))!

    func values(_ name: String = "IMG_123", preset: String = "web", counter: Int = 4) -> ExportTemplate.Values {
        .init(name: name, preset: preset, captureDate: capture, today: today, counter: counter)
    }

    @Test("File names: the default is the original's name and the preset's tag")
    func names() {
        #expect(ExportTemplate.expandName("{name}-{preset}", values()) == "IMG_123-web")
        #expect(ExportTemplate.expandName("{name}-{preset}", values(preset: "full-85")) == "IMG_123-full-85")
        #expect(ExportTemplate.expandName("{date}_{counter}", values()) == "2026-03-07_004")
        #expect(ExportTemplate.expandName("a/b:c", values()) == "a-b-c")
        #expect(ExportTemplate.expandName("..{name}", values()) == "IMG_123", "no hidden files")
        #expect(ExportTemplate.expandName("  ", values()) == "IMG_123")
        var undated = values()
        undated.captureDate = nil
        #expect(ExportTemplate.expandName("{date}", undated) == "undated")
    }

    @Test("Folders: tokens per part, the capture date or the export's day")
    func folders() {
        #expect(ExportTemplate.expandFolder("export", values()) == ["export"])
        #expect(ExportTemplate.expandFolder("", values()) == [])
        #expect(ExportTemplate.expandFolder("{year}/{month}", values()) == ["2026", "03"])
        #expect(ExportTemplate.expandFolder("export/{today}", values()) == ["export", "2026-11-16"])
        #expect(ExportTemplate.expandFolder("export/{date} {preset}/", values()) == ["export", "2026-03-07 web"])
        #expect(ExportTemplate.expandFolder("export/.hidden", values()) == ["export", "hidden"])
    }

    @Test("A subfolder never leaves its base", arguments: [
        ("/Users/me", ExportTemplate.FolderProblem.absolute), ("~/x", .absolute),
        ("../x", .relativeStep), ("export/../..", .relativeStep), ("./export", .relativeStep),
        ("a//b", .emptyPart),
    ])
    func refusedFolders(template: String, problem: ExportTemplate.FolderProblem) {
        #expect(ExportTemplate.problem(inFolder: template) == problem)
        #expect(ExportTemplate.expandFolder(template, values()) == nil)
    }

    @Test("A preset's tag from its name")
    func tags() {
        #expect(ExportTemplate.tag(from: "Full 85%") == "full-85")
        #expect(ExportTemplate.tag(from: "Web copy") == "web-copy")
        #expect(ExportTemplate.tag(from: "Größe 2") == "grosse-2")
        #expect(ExportTemplate.tag(from: "%%") == "export")
        #expect(ExportTemplate.cleanTag(" IG_web/x ") == "IG_web-x")
    }

    @Test("Sizes: fit in a box as written, don't enlarge, and the pixel cap", arguments: [
        (CGSize(width: 6000, height: 4000), ExportOptions.Size.fit(width: 1080, height: 1350), true, CGSize(width: 1080, height: 720)),
        (CGSize(width: 4000, height: 6000), .fit(width: 1080, height: 1350), true, CGSize(width: 900, height: 1350)),
        (CGSize(width: 4000, height: 5000), .fit(width: 1080, height: 1350), true, CGSize(width: 1080, height: 1350)),
        (CGSize(width: 1200, height: 800), .longEdge(2048), true, CGSize(width: 1200, height: 800)),
        (CGSize(width: 1200, height: 800), .longEdge(2048), false, CGSize(width: 2048, height: 1365)),
        (CGSize(width: 6000, height: 4000), .longEdge(1920), true, CGSize(width: 1920, height: 1280)),
        (CGSize(width: 6000, height: 4000), .shortEdge(1080), true, CGSize(width: 1620, height: 1080)),
        (CGSize(width: 1000, height: 1000), .percent(400), true, CGSize(width: 1000, height: 1000)),
    ])
    func sizes(output: CGSize, size: ExportOptions.Size, dontEnlarge: Bool, expected: CGSize) {
        let scale = ExportRenderer.scale(for: output, size, dontEnlarge: dontEnlarge)
        let result = CGSize(width: (output.width * scale).rounded(), height: (output.height * scale).rounded())
        #expect(result == expected, "\(size) on \(output): \(result)")
    }

    @Test("An enormous enlargement stops at the pixel cap")
    func pixelCap() {
        let scale = ExportRenderer.scale(for: CGSize(width: 10_000, height: 10_000), .percent(400), dontEnlarge: false)
        #expect((10_000 * scale) * (10_000 * scale) <= Double(ExportRenderer.maximumPixels) + 1)
    }

    @Test("Switching size kinds never turns a percentage into pixels or back")
    func sizeKinds() {
        #expect(ExportOptions.Size.percent(50).converted(to: .longEdge) == .longEdge(2048))
        #expect(ExportOptions.Size.longEdge(1600).converted(to: .percent) == .percent(50))
        #expect(ExportOptions.Size.longEdge(1600).converted(to: .shortEdge) == .shortEdge(1600))
        #expect(ExportOptions.Size.fit(width: 1080, height: 1350).converted(to: .longEdge) == .longEdge(1350))
        #expect(ExportOptions.Size.fit(width: 1080, height: 1350).converted(to: .shortEdge) == .shortEdge(1080))
        #expect(ExportOptions.Size.original.converted(to: .fit) == .fit(width: 1920, height: 1080))
        #expect(ExportOptions.Size.longEdge(2048).converted(to: .longEdge) == .longEdge(2048))
        #expect(ExportOptions.Size.Kind.allCases.allSatisfy { ExportOptions.Size.original.converted(to: $0).kind == $0 })
    }
}
