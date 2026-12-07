import CoreGraphics
import CoreImage
import Foundation
import MirumeCore
import Synchronization
import Vision

/// Face-part masks for portrait retouching, from Vision's face landmarks.
///
/// Like `AIMaskStore`: the app `prepare`s (Vision is async), the engine
/// reads `mask(for:shape:lens:)` synchronously and treats a missing mask as
/// empty. Landmarks are found once per picture on the same ≤ 1024 px render
/// of the oriented, lens-corrected frame; each part is then drawn as filled
/// polygons on the CPU and softened in proportion to the face.
public final class FaceMaskStore: Sendable {
    public static let shared = FaceMaskStore()

    /// One face's outlines, normalised to the frame, origin top-left.
    public struct Face: Sendable, Hashable {
        public var bounds: CGRect
        public var leftEye: [CGPoint]
        public var rightEye: [CGPoint]
        public var leftBrow: [CGPoint]
        public var rightBrow: [CGPoint]
        public var outerLips: [CGPoint]
        public var innerLips: [CGPoint]
        public var leftPupil: CGPoint?
        public var rightPupil: CGPoint?
    }

    private struct FacesKey: Hashable {
        let source: UInt64
        let lens: EditRecipe.LensCorrection?
    }

    private struct MaskKey: Hashable {
        let faces: FacesKey
        let region: EditRecipe.FaceRegion
    }

    private let faces = Mutex<[FacesKey: (faces: [Face], size: CGSize)]>([:])
    private let masks = Mutex<[MaskKey: CIImage]>([:])
    /// Sources currently undergoing face landmark detection: concurrent calls
    /// to `detect` for the same picture skip duplicate Vision work.
    private let inFlight = Mutex<Set<FacesKey>>([])

    public init() {}

    /// The faces found in a picture, once prepared; nil before.
    public func faces(in source: DevelopSource, lens: EditRecipe.LensCorrection?) -> [Face]? {
        faces.withLock { $0[FacesKey(source: source.instanceID, lens: lens)]?.faces }
    }

    /// A face-part mask at the oriented frame's scale-1 size, or nil while
    /// the faces are not found yet (or the shape is not a face part).
    public func mask(for source: DevelopSource, shape: EditRecipe.MaskShape, lens: EditRecipe.LensCorrection?) -> CIImage? {
        guard case .face(let region) = shape else { return nil }
        let facesKey = FacesKey(source: source.instanceID, lens: lens)
        let key = MaskKey(faces: facesKey, region: region)
        if let hit = masks.withLock({ $0[key] }) { return hit }
        guard let found = faces.withLock({ $0[facesKey] }) else { return nil }
        let chosen = region.face.map { index in found.faces.indices.contains(index) ? [found.faces[index]] : [] } ?? found.faces
        let image = Self.draw(region.part, of: chosen, size: found.size, frame: source.orientedSize)
        masks.withLock { masks in
            if masks.count > 64 { masks.removeAll() }
            masks[key] = image
        }
        return image
    }

    /// A box (normalised, origin top-left) outside which the part's mask is
    /// empty, from the outlines: the union over the chosen faces, grown by
    /// the softening and a margin. `.zero` while faces are not found, or when
    /// there are none to choose.
    public func bounds(for source: DevelopSource, shape: EditRecipe.MaskShape,
                       lens: EditRecipe.LensCorrection?) -> CGRect {
        guard case .face(let region) = shape,
              let found = faces.withLock({ $0[FacesKey(source: source.instanceID, lens: lens)] })
        else { return .zero }
        let chosen = region.face.map { found.faces.indices.contains($0) ? [found.faces[$0]] : [] } ?? found.faces
        var box: CGRect?
        for face in chosen {
            var part: CGRect?
            func add(_ points: [CGPoint]) {
                guard let first = points.first else { return }
                var r = CGRect(origin: first, size: .zero)
                for p in points { r = r.union(CGRect(origin: p, size: .zero)) }
                part = part.map { $0.union(r) } ?? r
            }
            switch region.part {
            case .skin:
                part = face.bounds.insetBy(dx: -face.bounds.width * 0.04, dy: -face.bounds.height * 0.06)
            case .eyes:
                add(face.leftEye); add(face.rightEye)
            case .irises:
                // Pupil ± the iris radius `draw` uses, an eye's height × 0.55.
                for (pupil, eye) in [(face.leftPupil, face.leftEye), (face.rightPupil, face.rightEye)] {
                    guard let pupil, let top = eye.map(\.y).min(), let bottom = eye.map(\.y).max() else { continue }
                    let r = (bottom - top) * 0.55
                    let ry = r * Double(found.size.height) / Double(found.size.width)
                    add([CGPoint(x: pupil.x - ry, y: pupil.y - r), CGPoint(x: pupil.x + ry, y: pupil.y + r)])
                }
            case .teeth:
                add(face.innerLips)
            case .lips:
                add(face.outerLips)
            }
            guard var r = part else { continue }
            // The softening (σ is up to 2% of the face) reaches 3σ; plus a margin.
            let margin = max(face.bounds.height * 0.02 * 3, 4 / found.size.height)
            r = r.insetBy(dx: -margin * Double(found.size.height) / Double(found.size.width), dy: -margin)
            box = box.map { $0.union(r) } ?? r
        }
        return (box ?? .zero).intersection(CGRect(x: 0, y: 0, width: 1, height: 1))
    }

    /// Finds the faces of a picture whose recipe uses face parts. Returns
    /// true if faces were newly found (so the caller renders again).
    public func prepare(for source: DevelopSource, recipe: EditRecipe) async -> Bool {
        let usesFaces = (recipe.layers ?? []).contains { layer in
            layer.mask.components.contains { if case .face = $0.shape { true } else { false } }
        }
        guard usesFaces else { return false }
        return await detect(in: source, lens: recipe.normalized.lens)
    }

    /// Finds faces regardless of the recipe, for the portrait tool's "faces
    /// found" before any layer exists. True if newly found.
    @discardableResult
    public func detect(in source: DevelopSource, lens: EditRecipe.LensCorrection?) async -> Bool {
        let key = FacesKey(source: source.instanceID, lens: lens)
        guard faces.withLock({ $0[key] }) == nil else { return false }
        guard inFlight.withLock({ $0.insert(key).inserted }) else { return false }
        defer { inFlight.withLock { _ = $0.remove(key) } }
        guard faces.withLock({ $0[key] }) == nil, let proxy = AIMaskStore.proxy(source, lens: lens) else { return false }
        let size = CGSize(width: proxy.width, height: proxy.height)
        let observations = (try? await DetectFaceLandmarksRequest().perform(on: proxy)) ?? []
        let found = observations.compactMap { Self.face($0, size: size) }
        setFaces(found, size: size, key: key)
        return true
    }

    private func setFaces(_ found: [Face], size: CGSize, key: FacesKey) {
        faces.withLock { faces in
            if faces.count > 8 { faces.removeAll() }
            faces[key] = (found, size)
        }
    }

    /// For tests: the faces of a source, as if Vision had found them on a
    /// proxy of `size` pixels.
    func setFaces(_ found: [Face], size: CGSize, for source: DevelopSource, lens: EditRecipe.LensCorrection?) {
        setFaces(found, size: size, key: FacesKey(source: source.instanceID, lens: lens))
    }

    // MARK: - Landmarks → outlines

    static func face(_ observation: FaceObservation, size: CGSize) -> Face? {
        guard let landmarks = observation.landmarks else { return nil }
        func points(_ region: FaceObservation.Landmarks2D.Region) -> [CGPoint] {
            region.pointsInImageCoordinates(size, origin: .upperLeft).map {
                CGPoint(x: $0.x / size.width, y: $0.y / size.height)
            }
        }
        let box = observation.boundingBox.toImageCoordinates(size, origin: .upperLeft)
        return Face(
            bounds: CGRect(x: box.minX / size.width, y: box.minY / size.height,
                           width: box.width / size.width, height: box.height / size.height),
            leftEye: points(landmarks.leftEye), rightEye: points(landmarks.rightEye),
            leftBrow: points(landmarks.leftEyebrow), rightBrow: points(landmarks.rightEyebrow),
            outerLips: points(landmarks.outerLips), innerLips: points(landmarks.innerLips),
            leftPupil: points(landmarks.leftPupil).first, rightPupil: points(landmarks.rightPupil).first)
    }

    // MARK: - Outlines → mask

    /// Draws a part of these faces as a soft grey mask (single channel in
    /// red), `size` pixels, stretched to the frame's scale-1 size.
    static func draw(_ part: EditRecipe.FaceRegion.Part, of faces: [Face], size: CGSize, frame: CGSize) -> CIImage {
        let (w, h) = (Int(size.width), Int(size.height))
        guard w > 0, h > 0, let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0,
                                                 space: CGColorSpaceCreateDeviceGray(),
                                                 bitmapInfo: CGImageAlphaInfo.none.rawValue) else { return CIImage.empty() }
        // Normalised, top-left → this bitmap (Core Graphics is bottom-left).
        func pixel(_ p: CGPoint) -> CGPoint { CGPoint(x: p.x * size.width, y: (1 - p.y) * size.height) }
        func fill(_ outline: [CGPoint], white: Bool, grow: CGFloat = 0) {
            guard outline.count > 2 else { return }
            ctx.beginPath()
            ctx.addLines(between: outline.map(pixel))
            ctx.closePath()
            ctx.setFillColor(gray: white ? 1 : 0, alpha: 1)
            if grow > 0 {
                ctx.setStrokeColor(gray: white ? 1 : 0, alpha: 1)
                ctx.setLineWidth(grow * 2)
                ctx.setLineJoin(.round)
                ctx.drawPath(using: .fillStroke)
            } else {
                ctx.fillPath()
            }
        }
        ctx.setFillColor(gray: 0, alpha: 1)
        ctx.fill(CGRect(x: 0, y: 0, width: w, height: h))
        var softness = 2.0
        for face in faces {
            let faceSize = Double(face.bounds.height * size.height)
            softness = max(softness, faceSize * 0.02)
            switch part {
            case .skin:
                // The face's oval, grown a little up for the forehead, less
                // the eyes, brows and mouth (grown, so lashes and lip edges stay).
                let r = face.bounds.insetBy(dx: -face.bounds.width * 0.04, dy: -face.bounds.height * 0.06)
                let oval = CGRect(origin: pixel(CGPoint(x: r.minX, y: r.maxY)),
                                  size: CGSize(width: r.width * size.width, height: r.height * size.height))
                ctx.setFillColor(gray: 1, alpha: 1)
                ctx.fillEllipse(in: oval)
                let grow = CGFloat(faceSize * 0.025)
                for feature in [face.leftEye, face.rightEye, face.leftBrow, face.rightBrow, face.outerLips] {
                    fill(feature, white: false, grow: grow)
                }
            case .eyes:
                fill(face.leftEye, white: true)
                fill(face.rightEye, white: true)
            case .irises:
                for (pupil, eye) in [(face.leftPupil, face.leftEye), (face.rightPupil, face.rightEye)] {
                    guard let pupil, let top = eye.map(\.y).min(), let bottom = eye.map(\.y).max() else { continue }
                    let radius = (bottom - top) * size.height * 0.55
                    let c = pixel(pupil)
                    ctx.setFillColor(gray: 1, alpha: 1)
                    ctx.fillEllipse(in: CGRect(x: c.x - radius, y: c.y - radius, width: radius * 2, height: radius * 2))
                }
                softness *= 0.5
            case .teeth:
                fill(face.innerLips, white: true)
                softness *= 0.5
            case .lips:
                fill(face.outerLips, white: true)
                fill(face.innerLips, white: false)
                softness *= 0.5
            }
        }
        guard let cg = ctx.makeImage() else { return CIImage.empty() }
        let image = CIImage(cgImage: cg)
        let soft = image.clampedToExtent().applyingGaussianBlur(sigma: softness).cropped(to: image.extent)
        return soft.transformed(by: CGAffineTransform(scaleX: frame.width / size.width, y: frame.height / size.height))
    }
}
