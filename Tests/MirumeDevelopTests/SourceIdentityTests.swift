import CoreImage
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

/// What is known about one picture must never be handed to another.
///
/// These caches once keyed on `ObjectIdentifier(source)`, which is a memory
/// address. When a source was freed, the next one allocated at that address
/// inherited its AI masks: a photo edited with another photo's subject mask, and
/// `prepare` then saw a mask present and never computed the right one. It showed
/// up as a test failing now and then, only when tests ran in parallel.
@Suite("Source identity")
struct SourceIdentityTests {
    private func picture() -> CIImage {
        CIImage(color: .init(red: 0.3, green: 0.3, blue: 0.3)).cropped(to: CGRect(x: 0, y: 0, width: 64, height: 48))
    }

    /// Frees a source that has a mask, then allocates a batch held alive until
    /// one lands on its address, over as many rounds as that takes. The allocator
    /// reuses an address sooner or later; holding the batch is what stops a
    /// candidate's own freeing from taking the address straight back.
    private func sourceAtFreedAddress(in store: AIMaskStore) -> DevelopSource? {
        let shared = picture()
        let block = CIImage(color: .white).cropped(to: CGRect(x: 0, y: 0, width: 16, height: 12))
        for _ in 0..<5_000 {
            let freed: ObjectIdentifier = {
                let first = DevelopSource(stillImage: shared)
                store.store(block, source: first, shape: .subject, lens: nil)
                return ObjectIdentifier(first)
            }()
            var batch: [DevelopSource] = []
            for _ in 0..<64 {
                let candidate = DevelopSource(stillImage: shared)
                if ObjectIdentifier(candidate) == freed { return candidate }
                batch.append(candidate)
            }
        }
        return nil
    }

    @Test("A new source at a freed address inherits no AI mask")
    func aiMask() throws {
        let store = AIMaskStore()
        let source = try #require(
            sourceAtFreedAddress(in: store),
            "the allocator never reused the address, so this proved nothing"
        )
        #expect(store.mask(for: source, shape: .subject, lens: nil) == nil)
        #expect(store.bounds(for: source, shape: .subject, lens: nil) == .zero)
    }

    @Test("Each source is its own picture, however alike")
    func distinct() {
        let shared = picture()
        let a = DevelopSource(stillImage: shared), b = DevelopSource(stillImage: shared)
        #expect(a.instanceID != b.instanceID)
    }
}
