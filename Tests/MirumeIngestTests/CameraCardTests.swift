import Foundation
import Testing
@testable import MirumeIngest

@Suite struct CameraCardTests {
    private func withVolume(containing folders: [String], _ body: (URL) throws -> Void) throws {
        let volume = FileManager.default.temporaryDirectory.appending(path: "card-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: volume) }
        try FileManager.default.createDirectory(at: volume, withIntermediateDirectories: true)
        for folder in folders {
            try FileManager.default.createDirectory(
                at: volume.appending(path: folder), withIntermediateDirectories: true)
        }
        try body(volume)
    }

    @Test(arguments: ["DCIM", "PRIVATE/M4ROOT", "PRIVATE/AVCHD", "AVCHD"])
    func cameraLayoutsAreRecognised(layout: String) throws {
        try withVolume(containing: [layout]) { #expect(CameraCard.hasCameraLayout(at: $0)) }
    }

    @Test func anOrdinaryDriveIsNotACard() throws {
        try withVolume(containing: ["Photos/DCIM", "PRIVATE"]) {
            #expect(!CameraCard.hasCameraLayout(at: $0))
        }
    }

    @Test func aFileNamedLikeTheLayoutIsNotACard() throws {
        try withVolume(containing: []) { volume in
            try Data().write(to: volume.appending(path: "DCIM"))
            #expect(!CameraCard.hasCameraLayout(at: volume))
        }
    }

    @Test func onlyLocalRemovableVolumesQualify() {
        #expect(CameraCard.canBeACard(isLocal: true, isRemovable: true, isEjectable: false))
        #expect(CameraCard.canBeACard(isLocal: true, isRemovable: false, isEjectable: true))
        #expect(!CameraCard.canBeACard(isLocal: true, isRemovable: false, isEjectable: false))
        #expect(!CameraCard.canBeACard(isLocal: false, isRemovable: true, isEjectable: true))
    }
}
