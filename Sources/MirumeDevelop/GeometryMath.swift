import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import MirumeCore

/// Rotation, flip, straighten and crop as Core Image transforms.
///
/// Order: quarter turns and flips orient the frame; the crop rectangle is
/// expressed in that oriented frame (normalised, origin top-left); straighten
/// rotates the picture about the oriented frame's centre; then the crop is
/// cut. With a straighten angle and no crop, the crop is the largest centred
/// rectangle of the frame's aspect that holds no empty corner; any explicit
/// non-full crop is constrained inside the rotated picture so rotating never
/// pushes the cut past the image's edges.
///
/// Keystone runs between orientation and straighten: it works inside the
/// oriented frame and hands back a picture of the same size, so crop
/// rectangles and `outputSize` mean what they always did.
public enum GeometryMath {
    public static func apply(_ geometry: EditRecipe.Geometry?, keystone: EditRecipe.Keystone? = nil,
                             to image: CIImage) -> CIImage {
        let keystone = keystone.flatMap { $0.isIdentity ? nil : $0 }
        guard keystone != nil || (geometry != nil && geometry != EditRecipe.Geometry()) else { return image }
        let geometry = geometry ?? EditRecipe.Geometry()
        var oriented = image.transformed(by: orientation(geometry, size: image.extent.size))
        oriented = atOrigin(oriented)
        if let keystone { oriented = corrected(oriented, keystone) }
        let size = oriented.extent.size

        let crop = effectiveCrop(geometry, size: size)
        let inward = geometry.angle != 0 && crop != .full
        let cropRect = ciRect(crop, in: size, inward: inward)

        var result = oriented
        if geometry.angle != 0 {
            let centre = CGPoint(x: size.width / 2, y: size.height / 2)
            // Clockwise positive in the recipe; Core Image rotates anticlockwise.
            let radians = -geometry.angle * .pi / 180
            let rotate = CGAffineTransform(translationX: centre.x, y: centre.y)
                .rotated(by: radians)
                .translatedBy(x: -centre.x, y: -centre.y)
            // Never clamp to extent before rotating: extending edge pixels to
            // infinity smears streak artifacts into the empty corners whenever
            // the full rotated frame is shown (Crop mode) or a crop touches
            // the border. Inward integer rounding (`inward`) keeps every pixel
            // of a real crop strictly inside the rotated image with alpha = 1.
            result = oriented.transformed(by: rotate)
        }
        return atOrigin(result.cropped(to: cropRect))
    }

    /// The output size for a given oriented input size, without building an image.
    public static func outputSize(_ geometry: EditRecipe.Geometry?, input: CGSize) -> CGSize {
        guard let geometry else { return input }
        let turned = geometry.quarterTurns % 2 == 1 ? CGSize(width: input.height, height: input.width) : input
        let crop = effectiveCrop(geometry, size: turned)
        let inward = geometry.angle != 0 && crop != .full
        return ciRect(crop, in: turned, inward: inward).size
    }

    /// The crop in effect for `geometry` on an oriented frame of `size`.
    ///
    /// - When `angle == 0`, returns `geometry.crop ?? .full`.
    /// - When `angle != 0` and `geometry.crop == nil`, returns `inscribed`.
    /// - When `angle != 0` and `geometry.crop == .full` (used exclusively by
    ///   the live Crop overlay so the user sees the full rotated picture behind
    ///   the crop box), returns `.full`.
    /// - Otherwise constrains `geometry.crop` inside the rotated image so the
    ///   cut never extends past the picture's edges.
    public static func effectiveCrop(_ geometry: EditRecipe.Geometry, size: CGSize) -> NormalizedRect {
        guard geometry.angle != 0 else { return geometry.crop ?? .full }
        guard let crop = geometry.crop else { return inscribed(angle: geometry.angle, size: size) }
        if crop == .full { return .full }
        return constrainCrop(crop, angle: geometry.angle, size: size)
    }

    /// Largest centred rectangle with the frame's aspect that fits inside the
    /// frame rotated by `angle`: the inner rectangle's projections onto the
    /// rotated axes must fit the frame's sides.
    public static func inscribed(angle: Double, size: CGSize) -> NormalizedRect {
        let theta = abs(angle) * .pi / 180
        let (w, h) = (Double(size.width), Double(size.height))
        guard w > 0, h > 0 else { return .full }
        let c = cos(theta), s = sin(theta)
        let scale = min(w / (w * c + h * s), h / (w * s + h * c), 1)
        let inset = (1 - scale) / 2
        return NormalizedRect(x: inset, y: inset, width: scale, height: scale)
    }

    /// Constrains `crop` so all four corners lie inside the oriented frame
    /// (`size`) rotated clockwise by `angle` about its centre.
    ///
    /// Leaves a crop already inside the rotated frame untouched; slides a
    /// fitting crop inward by the minimum Euclidean distance; shrinks an
    /// oversized crop uniformly (preserving its exact aspect ratio) to fit.
    public static func constrainCrop(_ crop: NormalizedRect, angle: Double, size: CGSize) -> NormalizedRect {
        let clampedW = min(max(crop.width, 1e-6), 1)
        let clampedH = min(max(crop.height, 1e-6), 1)
        let clampedX = min(max(crop.x, 0), 1 - clampedW)
        let clampedY = min(max(crop.y, 0), 1 - clampedH)
        let base = NormalizedRect(x: clampedX, y: clampedY, width: clampedW, height: clampedH)
        let w = Double(size.width), h = Double(size.height)
        guard abs(angle) > 1e-9, w > 0, h > 0 else { return base }

        let theta = angle * .pi / 180
        let cosT = cos(theta), sinT = sin(theta)
        let ac = abs(cosT), as_ = abs(sinT)

        let hw = base.width * w / 2
        let hh = base.height * h / 2
        let reachX = hw * ac + hh * as_
        let reachY = hw * as_ + hh * ac
        let k = min(1.0, (w / 2) / max(reachX, 1e-9), (h / 2) / max(reachY, 1e-9))
        let hw2 = hw * k
        let hh2 = hh * k

        // Centre in pixel coordinates relative to the frame's centre (y down).
        let cx = (base.x + base.width / 2 - 0.5) * w
        let cy = (base.y + base.height / 2 - 0.5) * h
        // Unrotate into the original axis-aligned frame, clamp, rotate back.
        let maxU = max(0, w / 2 - (hw2 * ac + hh2 * as_))
        let maxV = max(0, h / 2 - (hw2 * as_ + hh2 * ac))
        let u = min(max(cx * cosT + cy * sinT, -maxU), maxU)
        let v = min(max(-cx * sinT + cy * cosT, -maxV), maxV)
        let cx2 = u * cosT - v * sinT
        let cy2 = u * sinT + v * cosT

        let nw = min((2 * hw2) / w, 1)
        let nh = min((2 * hh2) / h, 1)
        let nx = min(max(0.5 + cx2 / w - nw / 2, 0), 1 - nw)
        let ny = min(max(0.5 + cy2 / h - nh / 2, 0), 1 - nh)
        return NormalizedRect(x: nx, y: ny, width: nw, height: nh)
    }

    /// Nearest normalised point (origin top-left) inside the frame rotated
    /// clockwise by `angle` about its centre.
    public static func clampPointToRotatedFrame(_ point: CGPoint, angle: Double, size: CGSize) -> CGPoint {
        let px = min(max(Double(point.x), 0), 1)
        let py = min(max(Double(point.y), 0), 1)
        let w = Double(size.width), h = Double(size.height)
        guard abs(angle) > 1e-9, w > 0, h > 0 else { return CGPoint(x: px, y: py) }

        let theta = angle * .pi / 180
        let cosT = cos(theta), sinT = sin(theta)
        let cx = (px - 0.5) * w
        let cy = (py - 0.5) * h
        let u = min(max(cx * cosT + cy * sinT, -w / 2), w / 2)
        let v = min(max(-cx * sinT + cy * cosT, -h / 2), h / 2)
        let cx2 = u * cosT - v * sinT
        let cy2 = u * sinT + v * cosT
        return CGPoint(x: min(max(0.5 + cx2 / w, 0), 1), y: min(max(0.5 + cy2 / h, 0), 1))
    }

    /// Scales `proposed` uniformly toward `anchor` (a normalised point already
    /// inside the rotated frame) by the largest factor `t ∈ (0, 1]` that keeps
    /// all four corners inside the rotated frame. Preserves both `anchor` and
    /// `proposed`'s aspect ratio.
    public static func clipCropToRotatedFrame(_ proposed: NormalizedRect, anchor: CGPoint,
                                              angle: Double, size: CGSize) -> NormalizedRect {
        let w = Double(size.width), h = Double(size.height)
        guard abs(angle) > 1e-9, w > 0, h > 0 else { return proposed }
        let theta = angle * .pi / 180
        let cosT = cos(theta), sinT = sin(theta)
        let limU = w / 2, limV = h / 2

        func unrotate(_ p: CGPoint) -> (Double, Double) {
            let cx = (Double(p.x) - 0.5) * w
            let cy = (Double(p.y) - 0.5) * h
            return (cx * cosT + cy * sinT, -cx * sinT + cy * cosT)
        }

        let (uA, vA) = unrotate(anchor)
        let corners = [
            CGPoint(x: proposed.x, y: proposed.y),
            CGPoint(x: proposed.x + proposed.width, y: proposed.y),
            CGPoint(x: proposed.x + proposed.width, y: proposed.y + proposed.height),
            CGPoint(x: proposed.x, y: proposed.y + proposed.height),
        ]
        var t = 1.0
        for corner in corners {
            let (uP, vP) = unrotate(corner)
            let du = uP - uA, dv = vP - vA
            if du > 1e-9, uP > limU { t = min(t, max(0, (limU - uA) / du)) }
            if du < -1e-9, uP < -limU { t = min(t, max(0, (-limU - uA) / du)) }
            if dv > 1e-9, vP > limV { t = min(t, max(0, (limV - vA) / dv)) }
            if dv < -1e-9, vP < -limV { t = min(t, max(0, (-limV - vA) / dv)) }
        }
        guard t < 1.0 else { return proposed }
        let nw = proposed.width * t
        let nh = proposed.height * t
        let nx = Double(anchor.x) + t * (proposed.x - Double(anchor.x))
        let ny = Double(anchor.y) + t * (proposed.y - Double(anchor.y))
        return NormalizedRect(x: nx, y: ny, width: nw, height: nh)
    }

    /// Clips a single moving edge of `proposed` back toward `origin` (which is
    /// already inside the rotated frame) so all four corners stay inside the
    /// rotated frame without shifting the three stationary edges.
    public static func clipEdgeCropToRotatedFrame(from origin: NormalizedRect, to proposed: NormalizedRect,
                                                  angle: Double, size: CGSize) -> NormalizedRect {
        let w = Double(size.width), h = Double(size.height)
        guard abs(angle) > 1e-9, w > 0, h > 0 else { return proposed }
        let theta = angle * .pi / 180
        let cosT = cos(theta), sinT = sin(theta)
        let limU = w / 2, limV = h / 2

        func unrotate(_ x: Double, _ y: Double) -> (Double, Double) {
            let cx = (x - 0.5) * w
            let cy = (y - 0.5) * h
            return (cx * cosT + cy * sinT, -cx * sinT + cy * cosT)
        }

        let oCorners = [
            (origin.x, origin.y),
            (origin.x + origin.width, origin.y),
            (origin.x + origin.width, origin.y + origin.height),
            (origin.x, origin.y + origin.height),
        ]
        let pCorners = [
            (proposed.x, proposed.y),
            (proposed.x + proposed.width, proposed.y),
            (proposed.x + proposed.width, proposed.y + proposed.height),
            (proposed.x, proposed.y + proposed.height),
        ]
        var t = 1.0
        for i in 0..<4 {
            let (uO, vO) = unrotate(oCorners[i].0, oCorners[i].1)
            let (uP, vP) = unrotate(pCorners[i].0, pCorners[i].1)
            let du = uP - uO, dv = vP - vO
            if du > 1e-9, uP > limU { t = min(t, max(0, (limU - uO) / du)) }
            if du < -1e-9, uP < -limU { t = min(t, max(0, (-limU - uO) / du)) }
            if dv > 1e-9, vP > limV { t = min(t, max(0, (limV - vO) / dv)) }
            if dv < -1e-9, vP < -limV { t = min(t, max(0, (-limV - vO) / dv)) }
        }
        guard t < 1.0 else { return proposed }
        return NormalizedRect(
            x: origin.x + t * (proposed.x - origin.x),
            y: origin.y + t * (proposed.y - origin.y),
            width: origin.width + t * (proposed.width - origin.width),
            height: origin.height + t * (proposed.height - origin.height)
        )
    }

    /// The visible polygon of the rotated picture clipped to the normalised
    /// unit square `[0, 1] × [0, 1]` (origin top-left), for dimming only the
    /// picture outside the crop box in Crop mode.
    public static func rotatedFramePolygon(angle: Double, size: CGSize) -> [CGPoint] {
        let w = Double(size.width), h = Double(size.height)
        let base = [CGPoint(x: 0, y: 0), CGPoint(x: 1, y: 0), CGPoint(x: 1, y: 1), CGPoint(x: 0, y: 1)]
        guard abs(angle) > 1e-9, w > 0, h > 0 else { return base }
        let theta = angle * .pi / 180
        let cosT = cos(theta), sinT = sin(theta)
        var poly = base.map { p -> CGPoint in
            let cx = (Double(p.x) - 0.5) * w
            let cy = (Double(p.y) - 0.5) * h
            let rx = cx * cosT - cy * sinT
            let ry = cx * sinT + cy * cosT
            return CGPoint(x: 0.5 + rx / w, y: 0.5 + ry / h)
        }
        // Sutherland-Hodgman clip against [0, 1] × [0, 1].
        func clip(_ points: [CGPoint], inside: (CGPoint) -> Bool,
                  intersect: (CGPoint, CGPoint) -> CGPoint) -> [CGPoint] {
            guard !points.isEmpty else { return [] }
            var out: [CGPoint] = []
            var prev = points[points.count - 1]
            var prevIn = inside(prev)
            for curr in points {
                let currIn = inside(curr)
                if currIn {
                    if !prevIn { out.append(intersect(prev, curr)) }
                    out.append(curr)
                } else if prevIn {
                    out.append(intersect(prev, curr))
                }
                prev = curr
                prevIn = currIn
            }
            return out
        }
        poly = clip(poly, inside: { $0.x >= 0 }) { a, b in
            let t = (0 - a.x) / (b.x - a.x); return CGPoint(x: 0, y: a.y + t * (b.y - a.y))
        }
        poly = clip(poly, inside: { $0.x <= 1 }) { a, b in
            let t = (1 - a.x) / (b.x - a.x); return CGPoint(x: 1, y: a.y + t * (b.y - a.y))
        }
        poly = clip(poly, inside: { $0.y >= 0 }) { a, b in
            let t = (0 - a.y) / (b.y - a.y); return CGPoint(x: a.x + t * (b.x - a.x), y: 0)
        }
        poly = clip(poly, inside: { $0.y <= 1 }) { a, b in
            let t = (1 - a.y) / (b.y - a.y); return CGPoint(x: a.x + t * (b.x - a.x), y: 1)
        }
        return poly
    }

    // MARK: Keystone

    /// How far a full-strength correction pulls an edge's corners in, as a
    /// fraction of the frame.
    static let keystoneReach = 0.2

    /// The quadrilateral of the oriented frame that a keystone correction
    /// stretches back to the full frame, corners in normalised coordinates
    /// (origin top-left, y down), as (topLeft, topRight, bottomRight, bottomLeft).
    ///
    /// Positive `vertical` pulls the top edge's corners inward (converging
    /// verticals, a building shot from below); negative pulls the bottom's.
    /// Positive `horizontal` pulls the left edge's, negative the right's.
    /// `aspect` decides how much of the picture is given up at the pulled
    /// edge: the quad is cut so the vertical stretch matches the horizontal
    /// one (natural proportions) at 100, and reaches the frame's edge at 0.
    public static func keystoneQuad(_ keystone: EditRecipe.Keystone) -> [CGPoint] {
        let aspect = min(max(keystone.aspect, 0), 100) / 100
        func clampUnit(_ v: Double) -> Double { min(max(v / 100, -1), 1) }

        // Vertical: a quad in the unit square.
        let kv = abs(clampUnit(keystone.vertical)) * keystoneReach
        let sv = kv * aspect
        var quad: [CGPoint] = [CGPoint(x: 0, y: 0), CGPoint(x: 1, y: 0), CGPoint(x: 1, y: 1), CGPoint(x: 0, y: 1)]
        if keystone.vertical > 0 {
            quad[0] = CGPoint(x: kv * (1 - sv), y: sv)
            quad[1] = CGPoint(x: 1 - kv * (1 - sv), y: sv)
        } else if keystone.vertical < 0 {
            quad[3] = CGPoint(x: kv * (1 - sv), y: 1 - sv)
            quad[2] = CGPoint(x: 1 - kv * (1 - sv), y: 1 - sv)
        }

        // Horizontal: a quad of the square the vertical step produced, so
        // the two compose into one projective map.
        let kh = abs(clampUnit(keystone.horizontal)) * keystoneReach
        let sh = kh * aspect
        var inner: [CGPoint] = [CGPoint(x: 0, y: 0), CGPoint(x: 1, y: 0), CGPoint(x: 1, y: 1), CGPoint(x: 0, y: 1)]
        if keystone.horizontal > 0 {
            inner[0] = CGPoint(x: sh, y: kh * (1 - sh))
            inner[3] = CGPoint(x: sh, y: 1 - kh * (1 - sh))
        } else if keystone.horizontal < 0 {
            inner[1] = CGPoint(x: 1 - sh, y: kh * (1 - sh))
            inner[2] = CGPoint(x: 1 - sh, y: 1 - kh * (1 - sh))
        }
        guard keystone.horizontal != 0 else { return quad }
        guard keystone.vertical != 0 else { return inner }
        // Corner i of the combined quad is where the vertical quad's map
        // sends `inner[i]` of the unit square.
        let toQuad = Homography(unitSquareTo: quad)
        return inner.map { toQuad.apply($0) }
    }

    /// Maps a point of the uncorrected (oriented) frame to where it lands in
    /// the corrected one, both normalised with the origin top-left. For
    /// drawing guide lines and carrying them through the correction.
    public static func keystoneMap(_ point: CGPoint, keystone: EditRecipe.Keystone) -> CGPoint {
        guard !keystone.isIdentity else { return point }
        return Homography(unitSquareTo: keystoneQuad(keystone)).inverse.apply(point)
    }

    /// The inverse: a point of the corrected frame → the uncorrected one.
    public static func keystoneUnmap(_ point: CGPoint, keystone: EditRecipe.Keystone) -> CGPoint {
        guard !keystone.isIdentity else { return point }
        return Homography(unitSquareTo: keystoneQuad(keystone)).apply(point)
    }

    /// The keystone as a warp kernel on the same homography `keystoneMap`
    /// uses: each output pixel samples the source where the quad says. Unlike
    /// `CIPerspectiveCorrection`, whose region of interest is the whole input
    /// whatever the crop, a warp kernel's is the bounding box of the four
    /// mapped corners of the rect asked for, so a viewport crop at 100% pulls
    /// only that part of the picture through the graph behind it.
    static func corrected(_ image: CIImage, _ keystone: EditRecipe.Keystone,
                          kernels: KernelLibrary = .shared) -> CIImage {
        let extent = image.extent
        let w = Double(extent.width), h = Double(extent.height)
        guard w > 1, h > 1 else { return image }
        // Output pixel → source pixel (both y-up, origin at zero: the oriented
        // frame always is):
        // pixel → normalised (y down), the unit-square-to-quad map, back.
        let toNormalised = Homography(rows: [1 / w, 0, 0, 0, -1 / h, 1, 0, 0, 1])
        let toPixels = Homography(rows: [w, 0, 0, 0, -h, h, 0, 0, 1])
        let map = toPixels.concatenating(Homography(unitSquareTo: keystoneQuad(keystone))).concatenating(toNormalised)
        let r = map.rows
        let bounds = CIVector(x: extent.minX, y: extent.minY, z: extent.maxX, w: extent.maxY)
        let roi: CIKernelROICallback = { _, rect in
            guard !rect.isInfinite, !rect.isNull else { return extent }
            var minX = Double.infinity, minY = Double.infinity, maxX = -Double.infinity, maxY = -Double.infinity
            for corner in [CGPoint(x: rect.minX, y: rect.minY), CGPoint(x: rect.maxX, y: rect.minY),
                           CGPoint(x: rect.maxX, y: rect.maxY), CGPoint(x: rect.minX, y: rect.maxY)] {
                let q = map.apply(corner)
                minX = min(minX, Double(q.x)); maxX = max(maxX, Double(q.x))
                minY = min(minY, Double(q.y)); maxY = max(maxY, Double(q.y))
            }
            let box = CGRect(x: minX - 2, y: minY - 2, width: maxX - minX + 4, height: maxY - minY + 4)
            return stableROI(box, within: extent)
        }
        return kernels.perspectiveWarp.apply(
            extent: extent, roiCallback: roi, image: image,
            arguments: [CIVector(x: r[0], y: r[1], z: r[2], w: 0),
                        CIVector(x: r[3], y: r[4], z: r[5], w: 0),
                        CIVector(x: r[6], y: r[7], z: r[8], w: 0), bounds]) ?? image
    }

    /// `rect` grown outward to a 256-pixel grid and cut to `extent`.
    ///
    /// A warp's region of interest moves by a few pixels with every step of
    /// the slider that drives it. Core Image caches an upstream result for the
    /// rect it was asked for, so a rect that differs by a pixel is a miss and
    /// the whole upstream (decoder, noise reduction, lens) ran again every
    /// frame of a drag. On a coarse grid it only changes a few times per drag.
    static func stableROI(_ rect: CGRect, within extent: CGRect, grid: Double = 256) -> CGRect {
        let minX = (Double(rect.minX) / grid).rounded(.down) * grid
        let minY = (Double(rect.minY) / grid).rounded(.down) * grid
        let maxX = (Double(rect.maxX) / grid).rounded(.up) * grid
        let maxY = (Double(rect.maxY) / grid).rounded(.up) * grid
        return CGRect(x: minX, y: minY, width: maxX - minX, height: maxY - minY).intersection(extent)
    }

    /// Normalised, origin top-left → Core Image pixels, origin bottom-left.
    ///
    /// When `inward` is true (a rotated crop), rounds inward to whole pixels
    /// (`ceil` min, `floor` max) so no pixel on the border pokes outside the
    /// rotated picture's boundary.
    static func ciRect(_ rect: NormalizedRect, in size: CGSize, inward: Bool = false) -> CGRect {
        let w = Double(size.width), h = Double(size.height)
        let raw = CGRect(x: rect.x * w, y: (1 - rect.y - rect.height) * h,
                         width: rect.width * w, height: rect.height * h)
        guard inward, w >= 1, h >= 1 else { return raw.integral }
        let minX = min(max(ceil(raw.minX), 0), w - 1)
        let minY = min(max(ceil(raw.minY), 0), h - 1)
        let maxX = max(min(floor(raw.maxX), w), minX + 1)
        let maxY = max(min(floor(raw.maxY), h), minY + 1)
        return CGRect(x: minX, y: minY, width: maxX - minX, height: maxY - minY)
    }

    static func orientation(_ geometry: EditRecipe.Geometry, size: CGSize) -> CGAffineTransform {
        var transform = CGAffineTransform.identity
        if geometry.flipHorizontal { transform = transform.concatenating(.init(scaleX: -1, y: 1)) }
        if geometry.flipVertical { transform = transform.concatenating(.init(scaleX: 1, y: -1)) }
        let turns = ((geometry.quarterTurns % 4) + 4) % 4
        // Clockwise on screen is a negative angle in Core Image's y-up space.
        transform = transform.concatenating(.init(rotationAngle: -Double(turns) * .pi / 2))
        return transform
    }

    static func atOrigin(_ image: CIImage) -> CIImage {
        image.transformed(by: .init(translationX: -image.extent.minX, y: -image.extent.minY))
    }
}

/// A 3×3 projective map in homogeneous coordinates.
struct Homography {
    /// Row-major.
    private let m: [Double]

    private init(_ m: [Double]) { self.m = m }

    init(rows: [Double]) {
        precondition(rows.count == 9)
        m = rows
    }

    var rows: [Double] { m }

    /// `self` applied after `other`: (self ∘ other).
    func concatenating(_ other: Homography) -> Homography {
        var out = [Double](repeating: 0, count: 9)
        for i in 0..<3 { for j in 0..<3 {
            out[i * 3 + j] = (0..<3).reduce(0) { $0 + m[i * 3 + $1] * other.m[$1 * 3 + j] }
        } }
        return Homography(out)
    }

    /// The map taking the unit square's corners (0,0), (1,0), (1,1), (0,1)
    /// to `quad` in that order (Heckbert's square-to-quad).
    init(unitSquareTo quad: [CGPoint]) {
        precondition(quad.count == 4)
        let (x0, y0) = (Double(quad[0].x), Double(quad[0].y))
        let (x1, y1) = (Double(quad[1].x), Double(quad[1].y))
        let (x2, y2) = (Double(quad[2].x), Double(quad[2].y))
        let (x3, y3) = (Double(quad[3].x), Double(quad[3].y))
        let dx1 = x1 - x2, dx2 = x3 - x2, dx3 = x0 - x1 + x2 - x3
        let dy1 = y1 - y2, dy2 = y3 - y2, dy3 = y0 - y1 + y2 - y3
        if abs(dx3) < 1e-12 && abs(dy3) < 1e-12 {
            m = [x1 - x0, x2 - x1, x0,
                 y1 - y0, y2 - y1, y0,
                 0, 0, 1]
        } else {
            let det = dx1 * dy2 - dx2 * dy1
            let g = (dx3 * dy2 - dx2 * dy3) / det
            let h = (dx1 * dy3 - dx3 * dy1) / det
            m = [x1 - x0 + g * x1, x3 - x0 + h * x3, x0,
                 y1 - y0 + g * y1, y3 - y0 + h * y3, y0,
                 g, h, 1]
        }
    }

    var inverse: Homography {
        let a = m[0], b = m[1], c = m[2], d = m[3], e = m[4], f = m[5], g = m[6], h = m[7], i = m[8]
        let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g)
        guard abs(det) > 1e-18 else { return self }
        return Homography([
            (e * i - f * h) / det, (c * h - b * i) / det, (b * f - c * e) / det,
            (f * g - d * i) / det, (a * i - c * g) / det, (c * d - a * f) / det,
            (d * h - e * g) / det, (b * g - a * h) / det, (a * e - b * d) / det,
        ])
    }

    func apply(_ p: CGPoint) -> CGPoint {
        let x = Double(p.x), y = Double(p.y)
        let w = m[6] * x + m[7] * y + m[8]
        guard abs(w) > 1e-18 else { return p }
        return CGPoint(x: (m[0] * x + m[1] * y + m[2]) / w, y: (m[3] * x + m[4] * y + m[5]) / w)
    }
}
