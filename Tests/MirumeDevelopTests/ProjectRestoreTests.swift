import Foundation
import Testing
import MirumeDevelop

@Suite("Project restore across flavours")
struct ProjectRestoreTests {
    private static let own = URL(filePath: "/Users/x/Library/Application Support/Mirume Debug/Untitled.mirume")
    private static let releaseFolder = "/Users/x/Library/Application Support/Mirume"

    @Test("The flavour's own untitled session restores")
    func ownUntitled() {
        #expect(ProjectRestore.mayRestore(Self.own, ownUntitled: Self.own))
    }

    @Test("An untitled path that names another flavour's session is refused")
    func foreignUntitled() {
        // The leak this rule exists for: the defaults Debug wrote before the
        // folders split, still pointing at Release's working session.
        let release = URL(filePath: "\(Self.releaseFolder)/Untitled.mirume")
        #expect(!ProjectRestore.mayRestore(release, ownUntitled: Self.own))
        // And the same refusal through a `.` the path happens to carry —
        // the comparison is made on standardised paths, or a spell difference
        // is all it would take to walk right past the folder check.
        #expect(!ProjectRestore.mayRestore(URL(filePath: "\(Self.releaseFolder)/./Untitled.mirume"),
                                           ownUntitled: Self.own))
        // A different untitled-named file that is not in either flavour's
        // folder — some NAS project folder with an app-named document — is
        // the same shape as the leak and refused with it.
        #expect(!ProjectRestore.mayRestore(
            URL(filePath: "/Volumes/NAS/Projects/Untitled.mirume"), ownUntitled: Self.own))
    }

    @Test("A named project restores from anywhere, either flavour's folder included")
    func namedProjectsPass() {
        #expect(ProjectRestore.mayRestore(
            URL(filePath: "\(Self.releaseFolder)/Wedding 2025.mirume"), ownUntitled: Self.own))
        #expect(ProjectRestore.mayRestore(
            URL(filePath: "/Volumes/NAS/Projects/Wedding 2025.mirume"), ownUntitled: Self.own))
        #expect(ProjectRestore.mayRestore(
            URL(filePath: "\(Self.releaseFolder)/Untitled Session.mirume"), ownUntitled: Self.own))
    }
}