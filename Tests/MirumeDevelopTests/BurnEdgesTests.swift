import CoreImage
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

/// Burn Edges and the vignette's movable centre: the finish stage's two
/// additions of 2026-11-30. The burn's one measured row is Silver Efex's
/// (`research_notes/Silver Efex hands-on/measurements.md`, "Vignette and
/// Burn Edges").
@Suite("Burn edges and vignette centre")
struct BurnEdgesTests {
    let helper = DetailOpticsTests()
    static let width = 1400, height = 600

    var grey: CIImage {
        helper.make(Self.width, Self.height) { _, _ in
            let l = StructureTests.linear(128)
            return SIMD3(l, l, l)
        }
    }

    /// Output over input on the display scale, at a share of the width and height.
    func gain(_ p: DetailOpticsTests.Pixels, _ x: Double, _ y: Double) -> Double {
        let px = min(Int(x * Double(Self.width)), Self.width - 1), py = min(Int(y * Double(Self.height)), Self.height - 1)
        return StructureTests.level(p.luma(px, py)) / 128
    }

    func burned(_ edit: (inout EditRecipe.BurnEdges) -> Void) -> DetailOpticsTests.Pixels {
        helper.render(grey) { $0.burnEdges = .init(); edit(&$0.burnEdges!) }
    }

    @Test("Left border at strength 100, size 50, transition 50 follows the measured row")
    func measured() {
        let p = burned { $0.left = .init(strength: 100) }
        // x of 1400: 8, 100, 200, 350, 700, 1050, 1392.
        let theirs: [(Double, Double)] = [(8, 0.00), (100, 0.00), (200, 0.02), (350, 0.40), (700, 1.00), (1050, 1.00), (1392, 1.00)]
        for (x, target) in theirs {
            #expect(abs(gain(p, x / 1400, 0.5) - target) < 0.04, "x \(x): \(gain(p, x / 1400, 0.5)) against \(target)")
        }
        // The same down the whole border.
        #expect(abs(gain(p, 0.25, 0.05) - gain(p, 0.25, 0.95)) < 0.01)
    }

    @Test("Each border burns its own side")
    func sides() {
        let probes: [(String, (inout EditRecipe.BurnEdges) -> Void, (Double, Double), (Double, Double))] = [
            ("left", { $0.left = .init(strength: 100) }, (0.02, 0.5), (0.98, 0.5)),
            ("right", { $0.right = .init(strength: 100) }, (0.98, 0.5), (0.02, 0.5)),
            ("top", { $0.top = .init(strength: 100) }, (0.5, 0.02), (0.5, 0.98)),
            ("bottom", { $0.bottom = .init(strength: 100) }, (0.5, 0.98), (0.5, 0.02)),
        ]
        for (name, edit, dark, light) in probes {
            let p = burned(edit)
            #expect(gain(p, dark.0, dark.1) < 0.02, "\(name) border is not black")
            #expect(abs(gain(p, light.0, light.1) - 1) < 0.01, "\(name) reaches the far side")
        }
    }

    @Test("Strength scales the border, size moves the line, transition 0 is a hard line")
    func controls() {
        let half = burned { $0.left = .init(strength: 50) }
        #expect(abs(gain(half, 0.02, 0.5) - 0.5) < 0.02)
        #expect(abs(gain(half, 0.6, 0.5) - 1) < 0.01)
        // Size 100: half-way at 54% of the width; size 20: at 10.8%.
        let wide = burned { $0.left = .init(strength: 100, size: 100) }
        #expect(abs(gain(wide, 0.54, 0.5) - 0.5) < 0.05)
        let narrow = burned { $0.left = .init(strength: 100, size: 20) }
        #expect(abs(gain(narrow, 0.108, 0.5) - 0.5) < 0.05)
        #expect(abs(gain(narrow, 0.3, 0.5) - 1) < 0.01)
        let hard = burned { $0.left = .init(strength: 100, size: 50, transition: 0) }
        #expect(gain(hard, 0.26, 0.5) < 0.02)
        #expect(abs(gain(hard, 0.28, 0.5) - 1) < 0.01)
        // Full transition: from the border to twice the distance.
        let soft = burned { $0.left = .init(strength: 100, size: 50, transition: 100) }
        #expect(gain(soft, 0.1, 0.5) > 0.05)
        #expect(gain(soft, 0.5, 0.5) < 0.99)
        #expect(abs(gain(soft, 0.56, 0.5) - 1) < 0.01)
    }

    @Test("Two borders multiply; nothing set is nothing done")
    func combined() {
        let both = burned { $0.left = .init(strength: 60); $0.top = .init(strength: 60) }
        #expect(abs(gain(both, 0.02, 0.02) - 0.16) < 0.02)
        #expect(abs(gain(both, 0.02, 0.9) - 0.4) < 0.02)
        let none = burned { $0.left = .init(strength: 0, size: 80); $0.right = .init(strength: 100, size: 0) }
        for x in [0.01, 0.3, 0.7, 0.99] { #expect(abs(gain(none, x, 0.5) - 1) < 0.005) }
        var recipe = EditRecipe()
        recipe.burnEdges = .init()
        recipe.burnEdges?.left.size = 80
        #expect(recipe.normalized.burnEdges == nil)
        recipe.burnEdges?.left.strength = 10
        #expect(recipe.normalized.burnEdges != nil)
        #expect(recipe.tools == [.burnEdges])
    }

    @Test("The vignette follows its centre")
    func vignetteCentre() {
        func vignetted(_ x: Double, _ y: Double) -> DetailOpticsTests.Pixels {
            helper.render(grey) {
                $0.vignette = .init(); $0.vignette?.amount = -60
                $0.vignette?.centerX = x; $0.vignette?.centerY = y
            }
        }
        let middle = vignetted(0, 0)
        #expect(abs(gain(middle, 0.02, 0.5) - gain(middle, 0.98, 0.5)) < 0.01)
        #expect(abs(gain(middle, 0.5, 0.5) - 1) < 0.01)
        // Centre on the left border: clear there, and what was the clear
        // middle is now well into the falloff.
        let left = vignetted(-100, 0)
        #expect(abs(gain(left, 0.01, 0.5) - 1) < 0.01)
        #expect(gain(left, 0.6, 0.5) < gain(middle, 0.6, 0.5) - 0.1)
        // Positive Y is up.
        let up = vignetted(0, 100)
        #expect(abs(gain(up, 0.5, 0.01) - 1) < 0.01)
        #expect(gain(up, 0.5, 0.98) < gain(middle, 0.5, 0.98) - 0.02)
        // Moved by a quarter of the frame, the same picture a quarter along.
        let quarter = vignetted(50, 0)
        for x in [0.3, 0.5, 0.7] { #expect(abs(gain(quarter, x + 0.25, 0.5) - gain(middle, x, 0.5)) < 0.01) }
    }

    @Test("A recipe from before these fields reads as it did")
    func decoding() throws {
        let old = #"{"vignette":{"amount":-30,"midpoint":40},"burnEdges":{"left":{"strength":70}}}"#
        let recipe = try JSONDecoder().decode(EditRecipe.self, from: Data(old.utf8))
        #expect(recipe.vignette?.centerX == 0 && recipe.vignette?.centerY == 0 && recipe.vignette?.midpoint == 40)
        #expect(recipe.burnEdges?.left == .init(strength: 70, size: 50, transition: 50))
        #expect(recipe.burnEdges?.top == .init())
    }
}
