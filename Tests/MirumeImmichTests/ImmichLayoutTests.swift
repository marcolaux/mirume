import Testing
@testable import MirumeImmich

@Suite struct ImmichLayoutTests {
    @Test func findsTheMediaRootAndOwnUploadFolder() {
        let root = ImmichLayout.mediaRoot(fromOriginalPath: "/data/upload/u-1/ab/cd/abcd.jpg", ownerID: "u-1")
        #expect(root == .init(root: "/data", ownFolder: "upload/u-1"))
    }

    /// The pre-1.130 container layout: the media root is itself called upload.
    @Test func findsTheRootInTheOldContainerLayout() {
        let root = ImmichLayout.mediaRoot(
            fromOriginalPath: "/usr/src/app/upload/upload/u-1/ab/cd/abcd.jpg", ownerID: "u-1"
        )
        #expect(root == .init(root: "/usr/src/app/upload", ownFolder: "upload/u-1"))
    }

    @Test func findsTheStorageTemplateLibraryFolder() {
        let root = ImmichLayout.mediaRoot(fromOriginalPath: "/data/library/admin/2024/2024-05-01/x.jpg", ownerID: "u-1")
        #expect(root == .init(root: "/data", ownFolder: "library/admin"))
    }

    @Test func anExternalPathHasNoMediaRoot() {
        #expect(ImmichLayout.mediaRoot(fromOriginalPath: "/mnt/photos/2024/x.jpg", ownerID: "u-1") == nil)
    }

    @Test func thePickedFolderCanBeTheRootOrItsUploadFolder() {
        let dirs: Set<String> = ["/Volumes/NAS/immich/upload", "/Volumes/NAS/immich/thumbs"]
        let isDir: (String) -> Bool = { dirs.contains($0) }
        #expect(ImmichLayout.localMediaRoot(forPicked: "/Volumes/NAS/immich/", isDirectory: isDir) == "/Volumes/NAS/immich")
        #expect(ImmichLayout.localMediaRoot(forPicked: "/Volumes/NAS/immich/upload", isDirectory: isDir) == "/Volumes/NAS/immich")
        #expect(ImmichLayout.localMediaRoot(forPicked: "/Volumes/NAS/Photos", isDirectory: isDir) == nil)
    }

    @Test func commonDirectoryIsByWholeComponents() {
        #expect(ImmichLayout.commonDirectory(of: ["/mnt/photos/2024/a.jpg", "/mnt/photos/2023/b.jpg"]) == "/mnt/photos")
        #expect(ImmichLayout.commonDirectory(of: ["/mnt/photos/a.jpg", "/mnt/photosets/b.jpg"]) == "/mnt")
        #expect(ImmichLayout.commonDirectory(of: ["/a/x.jpg", "/b/y.jpg"]) == nil)
    }
}
