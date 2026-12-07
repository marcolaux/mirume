import Foundation
import MirumeCore
import MirumeDevelop

extension DevelopModel {
    /// Moves a gradient component by whole output pixels: the arrow keys
    /// while a gradient is being edited on the picture. Up is up on screen,
    /// whatever the recipe's geometry has done to the frame, because the
    /// step is taken in output space and mapped back to the mask's. One undo
    /// step per press. Nothing happens for a shape with no position to move.
    func nudgeMaskShape(layerID: UUID, componentID: UUID, dx: Int, dy: Int) {
        guard let source, dx != 0 || dy != 0 else { return }
        let geometry = recipe.geometry, keystone = recipe.keystone
        let frame = source.orientedSize
        let output = GeometryMath.outputSize(geometry, input: frame)
        guard output.width > 0, output.height > 0 else { return }
        func moved(_ p: NormalizedPoint) -> NormalizedPoint {
            var out = GeometryMath.outputPoint(p, geometry: geometry, keystone: keystone, frame: frame)
            out.x += Double(dx) / output.width
            out.y += Double(dy) / output.height
            return GeometryMath.sourcePoint(out, geometry: geometry, keystone: keystone, frame: frame)
        }
        updateLayer(layerID, name: String(localized: "Move Gradient")) { layer in
            guard let index = layer.mask.components.firstIndex(where: { $0.id == componentID }) else { return }
            switch layer.mask.components[index].shape {
            case .linear(var g):
                g.start = moved(g.start)
                g.end = moved(g.end)
                layer.mask.components[index].shape = .linear(g)
            case .radial(var g):
                g.center = moved(g.center)
                layer.mask.components[index].shape = .radial(g)
            default:
                break
            }
        }
    }
}
