import Foundation
import Testing
@testable import MirumeDevelop

@Suite("Reading a file for developing")
struct DevelopFileReadTests {
    private func makeFile(bytes: Int) throws -> (url: URL, contents: Data, directory: URL) {
        let directory = FileManager.default.temporaryDirectory
            .appending(path: "develop-read-\(UUID().uuidString)", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let contents = Data((0..<bytes).map { UInt8(truncatingIfNeeded: $0 &* 31 &+ $0 >> 8) })
        let url = directory.appending(path: "photo.rw2")
        try contents.write(to: url)
        return (url, contents, directory)
    }

    @Test("Returns exactly the file's bytes, across chunk boundaries", arguments: [0, 1, 1023, 1024, 1025, 5632])
    func bytes(count: Int) throws {
        let file = try makeFile(bytes: count)
        defer { try? FileManager.default.removeItem(at: file.directory) }
        #expect(try DevelopFileRead.read(file.url, chunkSize: 1024) == file.contents)
    }

    @Test("Reports progress after each chunk")
    func progress() throws {
        let file = try makeFile(bytes: 2500)
        defer { try? FileManager.default.removeItem(at: file.directory) }
        var seen: [Int] = []
        _ = try DevelopFileRead.read(file.url, chunkSize: 1000) { seen.append($0) }
        #expect(seen == [1000, 2000, 2500])
    }

    /// The whole point: moving on from a photo must stop its read, not leave it
    /// running to the end on a link that takes half a minute over one file.
    @Test("Cancelling mid-read stops within one chunk")
    func cancelMidRead() async throws {
        let file = try makeFile(bytes: 100_000)
        defer { try? FileManager.default.removeItem(at: file.directory) }
        let url = file.url
        let outcome = await Task { () -> (threwCancellation: Bool, chunks: Int) in
            var chunks = 0
            do {
                _ = try DevelopFileRead.read(url, chunkSize: 1000) { _ in
                    chunks += 1
                    withUnsafeCurrentTask { $0?.cancel() }
                }
                return (false, chunks)
            } catch is CancellationError {
                return (true, chunks)
            } catch {
                return (false, chunks)
            }
        }.value
        #expect(outcome.threwCancellation)
        #expect(outcome.chunks == 1)
    }

    @Test("A task already cancelled reads nothing")
    func cancelledBeforeStarting() async throws {
        let file = try makeFile(bytes: 5000)
        defer { try? FileManager.default.removeItem(at: file.directory) }
        let url = file.url
        let task = Task { () -> Int in
            withUnsafeCurrentTask { $0?.cancel() }
            var chunks = 0
            _ = try? DevelopFileRead.read(url, chunkSize: 1000) { _ in chunks += 1 }
            return chunks
        }
        #expect(await task.value == 0)
    }

    @Test("A missing file throws rather than returning nothing")
    func missing() {
        let url = FileManager.default.temporaryDirectory.appending(path: "no-such-\(UUID().uuidString).rw2")
        #expect(throws: (any Error).self) { try DevelopFileRead.read(url) }
    }

    /// Invariant 1, for the one function here that touches a media file.
    @Test("Reading leaves the file byte-identical, with its modification date")
    func leavesTheFileAlone() throws {
        let file = try makeFile(bytes: 3000)
        defer { try? FileManager.default.removeItem(at: file.directory) }
        let old = Date(timeIntervalSince1970: 1_700_000_000)
        try FileManager.default.setAttributes([.modificationDate: old], ofItemAtPath: file.url.path(percentEncoded: false))
        _ = try DevelopFileRead.read(file.url, chunkSize: 1000)
        #expect(try Data(contentsOf: file.url) == file.contents)
        let attributes = try FileManager.default.attributesOfItem(atPath: file.url.path(percentEncoded: false))
        #expect(attributes[.modificationDate] as? Date == old)
    }

    @Test("Only a network volume waits the long rest; a local viewer does not wait")
    func rests() {
        #expect(DevelopFileRead.rest(inGrid: false, isLocal: true) == .zero)
        #expect(DevelopFileRead.rest(inGrid: true, isLocal: true) == .milliseconds(250))
        #expect(DevelopFileRead.rest(inGrid: false, isLocal: false) == .milliseconds(700))
        #expect(DevelopFileRead.rest(inGrid: true, isLocal: false) == .milliseconds(700))
    }
}
