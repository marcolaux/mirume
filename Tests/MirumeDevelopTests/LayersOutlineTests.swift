import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

@Suite("Layers outline")
struct LayersOutlineTests {
    let sky = EditRecipe.Layer(name: "Sky", mask: .init(components: [
        .init(.linear(.init(start: .init(x: 0, y: 0), end: .init(x: 0, y: 1)))),
        .init(.brush(.init()), mode: .subtract),
    ]))
    let face = EditRecipe.Layer(name: "Face", mask: .init(components: [.init(.subject)]))

    @Test("Topmost first, every layer's masks beneath it, the picture last")
    func rows() {
        let rows = LayersOutline.rows(layers: [sky, face])
        #expect(rows == [
            .layer(face.id),
            .mask(layer: face.id, component: face.mask.components[0].id),
            .layer(sky.id),
            .mask(layer: sky.id, component: sky.mask.components[0].id),
            .mask(layer: sky.id, component: sky.mask.components[1].id),
            .image,
        ])
        #expect(LayersOutline.rows(layers: []) == [.image])
    }

    @Test("Row ids are stable and distinct")
    func ids() {
        let rows = LayersOutline.rows(layers: [sky, face])
        #expect(Set(rows.map(\.id)).count == rows.count)
        #expect(LayersOutline.Row.image.id == "image")
    }

    @Test("Names count up past what is taken")
    func names() {
        #expect(LayersOutline.nextName(base: "Layer", taken: []) == "Layer")
        #expect(LayersOutline.nextName(base: "Layer", taken: ["Layer"]) == "Layer 2")
        #expect(LayersOutline.nextName(base: "Layer", taken: ["Layer", "Layer 2", "Layer 4"]) == "Layer 3")
        #expect(LayersOutline.nextName(base: "Layer", taken: ["Layer 2"]) == "Layer")
    }

    @Test("Kind keys tell the cases apart, payload aside")
    func kinds() {
        #expect(LayersOutline.kindKey(.brush(.init())) == LayersOutline.kindKey(.brush(.init(strokes: [
            .init(points: [.init(x: 0, y: 0)], radius: 0.1),
        ]))))
        #expect(LayersOutline.kindKey(.subject) != LayersOutline.kindKey(.people))
    }
}
