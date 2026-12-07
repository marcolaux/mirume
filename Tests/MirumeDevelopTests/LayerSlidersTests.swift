import CoreGraphics
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

@Suite("Layer sliders")
struct LayerSlidersTests {
    private func midValue(_ slider: LayerSlider) -> Double {
        slider == .exposure ? 1.5 : 37
    }

    // MARK: LayerSlider

    @Test("Every slider reads back what was set, and leaves the others at 0")
    func roundTrip() {
        for slider in LayerSlider.allCases {
            var recipe = EditRecipe()
            #expect(slider.value(in: recipe) == 0)
            let value = midValue(slider)
            slider.set(value, in: &recipe)
            #expect(abs(slider.value(in: recipe) - value) < 1e-9, "\(slider)")
            for other in LayerSlider.allCases where other != slider {
                #expect(other.value(in: recipe) == 0, "\(other) moved by \(slider)")
            }
        }
    }

    @Test("Set clamps to the slider's range")
    func clamps() {
        for slider in LayerSlider.allCases {
            var recipe = EditRecipe()
            slider.set(1000, in: &recipe)
            #expect(slider.value(in: recipe) == slider.range.upperBound, "\(slider)")
            slider.set(-1000, in: &recipe)
            #expect(slider.value(in: recipe) == slider.range.lowerBound, "\(slider)")
        }
        #expect(LayerSlider.exposure.range == -4...4)
        #expect(LayerSlider.contrast.range == -100...100)
    }

    @Test("Only saturation needs colour; exposure shows decimals")
    func traits() {
        #expect(LayerSlider.allCases.filter(\.needsColor) == [.saturation])
        #expect(LayerSlider.exposure.precision == 2)
        #expect(LayerSlider.dehaze.precision == 0)
    }

    // MARK: Defaults and rows

    @Test("Defaults: the dodge-and-burn four, then structure or saturation")
    func defaults() {
        #expect(LayerSliderStack.defaults(monochrome: true) == [.exposure, .contrast, .highlights, .shadows, .structure])
        #expect(LayerSliderStack.defaults(monochrome: false) == [.exposure, .contrast, .highlights, .shadows, .saturation])
    }

    @Test("An empty layer shows the defaults and no overflow")
    func emptyRows() {
        for mono in [false, true] {
            let rows = LayerSliderStack.rows(adjustments: EditRecipe(), monochrome: mono)
            #expect(rows.sliders == LayerSliderStack.defaults(monochrome: mono))
            #expect(rows.overflow == 0)
        }
    }

    @Test("A moved slider outside the defaults is appended after them")
    func movedExtra() {
        var recipe = EditRecipe()
        LayerSlider.dehaze.set(30, in: &recipe)
        let rows = LayerSliderStack.rows(adjustments: recipe, monochrome: false)
        #expect(rows.sliders == LayerSliderStack.defaults(monochrome: false) + [.dehaze])
        #expect(rows.overflow == 0)
    }

    @Test("A sticky slider is shown at zero")
    func sticky() {
        let rows = LayerSliderStack.rows(adjustments: EditRecipe(), monochrome: false, sticky: [.clarity])
        #expect(rows.sliders.last == .clarity)
        #expect(rows.sliders.count == 6)
    }

    @Test("Saturation never shows on a monochrome file")
    func monochromeHidesSaturation() {
        var recipe = EditRecipe()
        LayerSlider.saturation.set(40, in: &recipe)
        // Moved off neutral.
        #expect(!LayerSliderStack.rows(adjustments: recipe, monochrome: true).sliders.contains(.saturation))
        // Sticky.
        #expect(!LayerSliderStack.rows(adjustments: EditRecipe(), monochrome: true, sticky: [.saturation])
            .sliders.contains(.saturation))
        // Pinned.
        var pins = LayerSliderPins()
        pins.setPinned(true, .saturation, monochrome: true)
        #expect(!LayerSliderStack.rows(adjustments: recipe, monochrome: true, pins: pins, sticky: [.saturation])
            .sliders.contains(.saturation))
        // On colour it is a default and shows.
        #expect(LayerSliderStack.rows(adjustments: recipe, monochrome: false).sliders.contains(.saturation))
    }

    @Test("Rows beyond the cap are counted as overflow")
    func overflow() {
        var recipe = EditRecipe()
        LayerSlider.dehaze.set(10, in: &recipe)
        LayerSlider.clarity.set(10, in: &recipe)
        // Five defaults plus two extras: seven candidates.
        let rows = LayerSliderStack.rows(adjustments: recipe, monochrome: false, cap: 6)
        #expect(rows.sliders.count == 6)
        #expect(rows.overflow == 1)
        #expect(rows.sliders == LayerSliderStack.defaults(monochrome: false) + [.clarity])
        // The default cap is 8, so seven fit.
        let roomy = LayerSliderStack.rows(adjustments: recipe, monochrome: false)
        #expect(roomy.sliders.count == 7)
        #expect(roomy.overflow == 0)
        // A cap below one still shows a row.
        let tiny = LayerSliderStack.rows(adjustments: recipe, monochrome: false, cap: 0)
        #expect(tiny.sliders.count == 1)
        #expect(tiny.overflow == 6)
    }

    @Test("Extras follow the sliders' own order, not the order they were set")
    func extrasOrder() {
        var recipe = EditRecipe()
        LayerSlider.dehaze.set(10, in: &recipe)
        LayerSlider.blacks.set(-10, in: &recipe)
        LayerSlider.brightness.set(5, in: &recipe)
        let rows = LayerSliderStack.rows(adjustments: recipe, monochrome: false, sticky: [.clarity], cap: 20)
        #expect(rows.sliders == LayerSliderStack.defaults(monochrome: false) + [.brightness, .blacks, .clarity, .dehaze])
    }

    // MARK: Pins

    @Test("Pinning an extra puts it after the defaults")
    func pinExtra() {
        var pins = LayerSliderPins()
        #expect(!pins.isPinned(.dehaze, monochrome: false))
        pins.setPinned(true, .dehaze, monochrome: false)
        #expect(pins.isPinned(.dehaze, monochrome: false))
        #expect(LayerSliderStack.pinned(pins: pins, monochrome: false)
            == LayerSliderStack.defaults(monochrome: false) + [.dehaze])
        // A pinned row shows on an empty layer.
        #expect(LayerSliderStack.rows(adjustments: EditRecipe(), monochrome: false, pins: pins).sliders.last == .dehaze)
        pins.setPinned(false, .dehaze, monochrome: false)
        #expect(!pins.isPinned(.dehaze, monochrome: false))
        #expect(pins == LayerSliderPins())
    }

    @Test("Unpinning a default removes it; pinning it again restores its place")
    func unpinDefault() {
        var pins = LayerSliderPins()
        pins.setPinned(false, .contrast, monochrome: false)
        #expect(!pins.isPinned(.contrast, monochrome: false))
        #expect(LayerSliderStack.pinned(pins: pins, monochrome: false) == [.exposure, .highlights, .shadows, .saturation])
        pins.setPinned(true, .dehaze, monochrome: false)
        pins.setPinned(true, .contrast, monochrome: false)
        #expect(pins.isPinned(.contrast, monochrome: false))
        #expect(LayerSliderStack.pinned(pins: pins, monochrome: false)
            == [.exposure, .contrast, .highlights, .shadows, .saturation, .dehaze])
        #expect(pins.removed.isEmpty)
        // A default is never recorded as an addition.
        #expect(pins.added == [.dehaze])
    }

    // What the code does: `removed` is one set for both kinds of file, but
    // each kind's defaults hold only one of structure / saturation, so a
    // removal of one never touches the other's list. Saturation stays in
    // the colour defaults after structure is unpinned on a monochrome file.
    @Test("Unpinning structure on mono leaves colour's saturation alone, and vice versa")
    func unpinAcrossKinds() {
        var pins = LayerSliderPins()
        pins.setPinned(false, .structure, monochrome: true)
        #expect(pins.removed == [.structure])
        #expect(!pins.isPinned(.structure, monochrome: true))
        #expect(LayerSliderStack.pinned(pins: pins, monochrome: true) == [.exposure, .contrast, .highlights, .shadows])
        #expect(LayerSliderStack.pinned(pins: pins, monochrome: false)
            == [.exposure, .contrast, .highlights, .shadows, .saturation])
        #expect(pins.isPinned(.saturation, monochrome: false))

        var colour = LayerSliderPins()
        colour.setPinned(false, .saturation, monochrome: false)
        #expect(!colour.isPinned(.saturation, monochrome: false))
        #expect(LayerSliderStack.pinned(pins: colour, monochrome: true)
            == LayerSliderStack.defaults(monochrome: true))
    }

    @Test("Pinning a non-default records an addition that is ignored where it does not apply")
    func pinSaturationOnMono() {
        var pins = LayerSliderPins()
        pins.setPinned(true, .saturation, monochrome: true)
        // Saturation is not a monochrome default, so it is recorded as added...
        #expect(pins.added == [.saturation])
        // ...but never listed, and so never reported as pinned, on mono.
        #expect(!pins.isPinned(.saturation, monochrome: true))
        #expect(LayerSliderStack.pinned(pins: pins, monochrome: true) == LayerSliderStack.defaults(monochrome: true))
    }

    // MARK: Chips

    @Test("Chips: none for an empty recipe or for a single number")
    func chipsEmpty() {
        #expect(LayerSliderStack.chips(adjustments: EditRecipe()).isEmpty)
        var recipe = EditRecipe()
        LayerSlider.exposure.set(1, in: &recipe)
        #expect(LayerSliderStack.chips(adjustments: recipe).isEmpty)
    }

    @Test("A non-identity curve shows as a curves chip")
    func chipsCurves() {
        var recipe = EditRecipe()
        var curves = EditRecipe.Curves()
        curves.rgb = [.init(0, 0), .init(0.5, 0.6), .init(1, 1)]
        recipe.curves = curves
        #expect(LayerSliderStack.chips(adjustments: recipe) == [.curves])
    }

    // MARK: Outline

    private let frame = CGSize(width: 4000, height: 3000)

    private func extent(_ points: [NormalizedPoint]) -> (x: ClosedRange<Double>, y: ClosedRange<Double>)? {
        guard let minX = points.map(\.x).min(), let maxX = points.map(\.x).max(),
              let minY = points.map(\.y).min(), let maxY = points.map(\.y).max() else { return nil }
        return (minX...maxX, minY...maxY)
    }

    @Test("A linear gradient's outline is its two points")
    func outlineLinear() {
        let gradient = EditRecipe.LinearGradient(start: NormalizedPoint(x: 0.1, y: 0.2), end: NormalizedPoint(x: 0.7, y: 0.9))
        let points = LayerSliderPlacement.outline(of: .linear(gradient), frame: frame)
        #expect(points == [gradient.start, gradient.end])
    }

    @Test("A radial's box uses radii as fractions of the long edge")
    func outlineRadial() throws {
        let gradient = EditRecipe.RadialGradient(center: NormalizedPoint(x: 0.5, y: 0.5), radiusX: 0.25, radiusY: 0.1)
        let points = try #require(LayerSliderPlacement.outline(of: .radial(gradient), frame: frame))
        let box = try #require(extent(points))
        #expect(abs(box.x.lowerBound - 0.25) < 1e-9)
        #expect(abs(box.x.upperBound - 0.75) < 1e-9)
        let halfHeight = 0.1 * 4000 / 3000
        #expect(abs(box.y.lowerBound - (0.5 - halfHeight)) < 1e-9)
        #expect(abs(box.y.upperBound - (0.5 + halfHeight)) < 1e-9)
    }

    @Test("A radial turned 90 degrees swaps the half extents in pixels")
    func outlineRadialTurned() throws {
        var gradient = EditRecipe.RadialGradient(center: NormalizedPoint(x: 0.5, y: 0.5), radiusX: 0.25, radiusY: 0.1)
        gradient.angle = 90
        let points = try #require(LayerSliderPlacement.outline(of: .radial(gradient), frame: frame))
        let box = try #require(extent(points))
        let halfWidth = (box.x.upperBound - box.x.lowerBound) / 2 * 4000
        let halfHeight = (box.y.upperBound - box.y.lowerBound) / 2 * 3000
        #expect(abs(halfWidth - 0.1 * 4000) < 1e-6)
        #expect(abs(halfHeight - 0.25 * 4000) < 1e-6)
    }

    @Test("Masks without their own geometry have no outline")
    func outlineNone() {
        #expect(LayerSliderPlacement.outline(of: .subject, frame: frame) == nil)
        #expect(LayerSliderPlacement.outline(of: .full, frame: frame) == nil)
        #expect(LayerSliderPlacement.outline(of: .brush(EditRecipe.BrushStrokes(strokes: [])), frame: frame) == nil)
        #expect(LayerSliderPlacement.outline(of: .select(EditRecipe.AISelection()), frame: frame) == nil)
        // A zero-sized frame has none either.
        let radial = EditRecipe.RadialGradient(center: NormalizedPoint(x: 0.5, y: 0.5), radiusX: 0.2, radiusY: 0.1)
        #expect(LayerSliderPlacement.outline(of: .radial(radial), frame: .zero) == nil)
    }

    @Test("A brush's box covers its painted points, padded by the widest radius; erasers are ignored")
    func outlineBrush() throws {
        let strokes = EditRecipe.BrushStrokes(strokes: [
            .init(points: [NormalizedPoint(x: 0.4, y: 0.4), NormalizedPoint(x: 0.6, y: 0.5)], radius: 0.05),
            .init(points: [NormalizedPoint(x: 0.0, y: 0.0)], radius: 0.2, isEraser: true),
        ])
        let points = try #require(LayerSliderPlacement.outline(of: .brush(strokes), frame: frame))
        let box = try #require(extent(points))
        let padX = 0.05 * 4000 / 4000, padY = 0.05 * 4000 / 3000
        #expect(abs(box.x.lowerBound - (0.4 - padX)) < 1e-9)
        #expect(abs(box.x.upperBound - (0.6 + padX)) < 1e-9)
        #expect(abs(box.y.lowerBound - (0.4 - padY)) < 1e-9)
        #expect(abs(box.y.upperBound - (0.5 + padY)) < 1e-9)
    }

    // MARK: Origin

    private let bounds = CGRect(x: 0, y: 0, width: 1000, height: 800)
    private let size = CGSize(width: 200, height: 160)
    private var docked: CGPoint { CGPoint(x: 1000 - 12 - 200, y: 800 - 56 - 160) }

    private func origin(_ selection: CGRect?) -> CGPoint {
        LayerSliderPlacement.origin(selection: selection, size: size, bounds: bounds)
    }

    @Test("A selection mid-left puts the stack to its right, level with its middle")
    func originRight() {
        let selection = CGRect(x: 100, y: 300, width: 200, height: 200)
        let point = origin(selection)
        #expect(point.x == selection.maxX + 16)
        #expect(abs((point.y + size.height / 2) - selection.midY) < 1e-9)
    }

    @Test("A selection at the right edge puts the stack on its left")
    func originLeft() {
        let selection = CGRect(x: 800, y: 300, width: 190, height: 200)
        let point = origin(selection)
        #expect(point.x == selection.minX - 16 - size.width)
        #expect(abs((point.y + size.height / 2) - selection.midY) < 1e-9)
    }

    @Test("A full-width selection puts the stack above it (y is up)")
    func originAbove() {
        let selection = CGRect(x: 0, y: 350, width: 1000, height: 100)
        let point = origin(selection)
        #expect(point.y == selection.maxY + 16)
    }

    @Test("A full-width selection high in the picture puts the stack below it")
    func originBelow() {
        let selection = CGRect(x: 0, y: 600, width: 1000, height: 150)
        let point = origin(selection)
        #expect(point.y == selection.minY - 16 - size.height)
    }

    @Test("No selection, one out of sight, or one that covers everything docks in the corner")
    func originDocked() {
        #expect(origin(nil) == docked)
        #expect(origin(CGRect(x: 2000, y: 2000, width: 100, height: 100)) == docked)
        #expect(origin(CGRect(x: 0, y: 0, width: 1000, height: 800)) == docked)
        #expect(origin(CGRect(x: -100, y: -100, width: 1200, height: 1000)) == docked)
    }

    @Test("The stack always lies inside the bounds")
    func originInside() {
        let selections: [CGRect?] = [
            nil,
            CGRect(x: 0, y: 0, width: 50, height: 50),
            CGRect(x: 950, y: 750, width: 50, height: 50),
            CGRect(x: 100, y: 300, width: 200, height: 200),
            CGRect(x: 800, y: 300, width: 190, height: 200),
            CGRect(x: 0, y: 350, width: 1000, height: 100),
            CGRect(x: 400, y: 0, width: 200, height: 800),
            CGRect(x: -50, y: 300, width: 100, height: 100),
            CGRect(x: 2000, y: 2000, width: 10, height: 10),
            CGRect(x: 0, y: 0, width: 1000, height: 800),
        ]
        for selection in selections {
            let point = origin(selection)
            let stack = CGRect(origin: point, size: size)
            #expect(bounds.contains(stack), "selection \(String(describing: selection)) gave \(stack)")
        }
    }
}
