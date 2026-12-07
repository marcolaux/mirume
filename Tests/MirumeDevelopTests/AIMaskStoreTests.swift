import CoreImage
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

@Suite("AI mask store")
struct AIMaskStoreTests {
    @Test("Seed points flip to Vision's bottom-left origin")
    func flips() {
        let p = AIMaskStore.visionPoint(.init(x: 0.25, y: 0.1))
        #expect(abs(p.x - 0.25) < 1e-9 && abs(p.y - 0.9) < 1e-9)
    }

    @Test("A mask is stretched over the frame, origin zero")
    func scales() {
        let small = CIImage(color: .white).cropped(to: CGRect(x: 3, y: 5, width: 64, height: 48))
        let full = AIMaskStore.scaled(small, to: CGSize(width: 6000, height: 4500))
        #expect(full.extent.origin == .zero)
        #expect(abs(full.extent.width - 6000) < 0.5 && abs(full.extent.height - 4500) < 0.5)
    }

    @Test("Only AI shapes are prepared; none asked, none computed")
    func onlyAI() async {
        #expect(EditRecipe.MaskShape.subject.isAI && EditRecipe.MaskShape.select(.init()).isAI)
        #expect(!EditRecipe.MaskShape.full.isAI)
        var recipe = EditRecipe()
        recipe.layers = [.init(name: "Grad", mask: .init(components: [
            .init(.linear(.init(start: .init(x: 0, y: 0), end: .init(x: 0, y: 1)))),
        ]))]
        let source = DevelopSource(stillImage: CIImage(color: .gray).cropped(to: CGRect(x: 0, y: 0, width: 32, height: 32)))
        #expect(await AIMaskStore().prepare(for: source, recipe: recipe) == false)
        #expect(AIMaskStore().mask(for: source, shape: .subject, lens: nil) == nil)
    }
}
