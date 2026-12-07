import Testing
@testable import MirumeImmich

@Suite struct ImmichPathMapperTests {
    private let mapper = ImmichPathMapper(mappings: [
        ("/usr/src/app/upload", "/Volumes/immich"),
        ("/mnt/photos", "/Volumes/nas/Photos/"),
        ("/mnt/photos/2024", "/Volumes/fast/2024"),
    ])

    @Test func mapsUploadsAndExternalLibraries() {
        #expect(mapper.localPath(forServerPath: "/usr/src/app/upload/upload/u1/ab/cd/x.jpg")
            == "/Volumes/immich/upload/u1/ab/cd/x.jpg")
        #expect(mapper.localPath(forServerPath: "/mnt/photos/2023/a.cr3") == "/Volumes/nas/Photos/2023/a.cr3")
    }

    @Test func longestPrefixWins() {
        #expect(mapper.localPath(forServerPath: "/mnt/photos/2024/b.nef") == "/Volumes/fast/2024/b.nef")
    }

    @Test func matchesWholeComponentsOnly() {
        #expect(mapper.localPath(forServerPath: "/mnt/photos2/a.jpg") == nil)
        #expect(mapper.localPath(forServerPath: "/mnt/photo") == nil)
    }

    @Test func unmappedPathIsNil() {
        #expect(mapper.localPath(forServerPath: "/somewhere/else.jpg") == nil)
        #expect(ImmichPathMapper(mappings: []).localPath(forServerPath: "/a") == nil)
    }

    @Test func trailingAndDoubledSlashesAreIgnored() {
        let m = ImmichPathMapper(mappings: [("/mnt/photos///", "/Volumes/nas//")])
        #expect(m.localPath(forServerPath: "/mnt//photos/a/b.jpg") == "/Volumes/nas/a/b.jpg")
        #expect(m.localPath(forServerPath: "/mnt/photos") == "/Volumes/nas")
        #expect(m.localPath(forServerPath: "/mnt/photos/") == "/Volumes/nas")
    }

    @Test func rootLocalPrefix() {
        let m = ImmichPathMapper(mappings: [("/data", "/")])
        #expect(m.localPath(forServerPath: "/data/a.jpg") == "/a.jpg")
        #expect(m.localPath(forServerPath: "/data") == "/")
    }

    @Test func prefixComparisonIsNFCSafeAndRemainderIsPreserved() {
        let decomposedPrefix = "/mnt/Fotos/Caf\u{65}\u{301}"        // NFD "Café"
        let composedPath = "/mnt/Fotos/Caf\u{E9}/Ur\u{61}\u{308}laub/x.jpg"   // NFC prefix, NFD "Ä"-style remainder
        let m = ImmichPathMapper(mappings: [(decomposedPrefix, "/Volumes/nas")])
        let result = m.localPath(forServerPath: composedPath)
        // The remainder keeps the server's exact bytes, so it equals what the volume enumerates.
        #expect(result == "/Volumes/nas/Ur\u{61}\u{308}laub/x.jpg")
        #expect(result?.unicodeScalars.contains("\u{308}") == true)
    }

    @Test func comparisonIsCaseSensitive() {
        #expect(ImmichPathMapper(mappings: [("/mnt/Photos", "/v")]).localPath(forServerPath: "/mnt/photos/a") == nil)
    }
}
