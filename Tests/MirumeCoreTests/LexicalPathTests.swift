import Foundation
import Testing
@testable import MirumeCore

@Suite("Lexical path")
struct LexicalPathTests {
    @Test func agreesWithStandardizedFileURLOnLocalPaths() {
        for text in ["/", "/tmp", "/tmp/", "/tmp/./a/../b", "/Volumes/NAS/", "/a//b"] {
            let url = URL(filePath: text)
            var expected = url.standardizedFileURL.path(percentEncoded: false)
            while expected.count > 1, expected.hasSuffix("/") { expected.removeLast() }
            #expect(url.lexicalPath == expected, "\(text)")
        }
    }

    @Test func mountPointsWithAndWithoutTrailingSlashMatch() {
        #expect(URL(filePath: "/Volumes/NAS/", directoryHint: .isDirectory).lexicalPath
            == URL(filePath: "/Volumes/NAS").lexicalPath)
    }

    @Test func componentsHaveTheShapeOfPathComponents() {
        let url = URL(filePath: "/Volumes/NAS/./Photos/../Photos/2024/")
        #expect(url.lexicalPathComponents == ["/", "Volumes", "NAS", "Photos", "2024"])
        #expect(URL(filePath: "/").lexicalPathComponents == ["/"])
    }
}
