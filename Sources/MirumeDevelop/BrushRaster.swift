import CoreImage
import Foundation
import MirumeCore
import Synchronization

/// Brush strokes as a mask image.
///
/// Strokes are stamped on the CPU into a single-channel buffer at most
/// `maxLongEdge` pixels on the long edge (a mask is a smooth field: more
/// resolution buys nothing the edge-aware refinement doesn't), then handed to
/// Core Image stretched over the frame. Cached incrementally: appending points
/// to the active stroke or starting a new stroke stamps only the newly added
/// dab segments onto the existing coverage buffer, while completed stroke sets
/// stay in a bounded LRU cache without being evicted by transient mid-stroke
/// snapshots.
public enum BrushRaster {
    public static let maxLongEdge = 2048

    private static let committedCapacity = 16
    private static let cache = Mutex(CacheState())

    private struct Key: Hashable, Sendable {
        let strokes: EditRecipe.BrushStrokes
        let width: Int
        let height: Int
        let frameWidth: Double
        let frameHeight: Double
    }

    private struct CommittedEntry: Sendable {
        let image: CIImage
        var lastUse: UInt64
    }

    private struct StrokeTail: Sendable {
        var lastPoint: Dab
        var due: Double
        var pointCount: Int
    }

    private struct ActiveState: Sendable {
        var strokes: [EditRecipe.BrushStrokes.Stroke]
        var width: Int
        var height: Int
        var frameSize: CGSize
        var buffer: [Float]
        var lastStrokeTail: StrokeTail?
        var image: CIImage
    }

    private struct CacheState: Sendable {
        var committed: [Key: CommittedEntry] = [:]
        var active: ActiveState?
        var clock: UInt64 = 0

        mutating func insertCommitted(_ key: Key, image: CIImage) {
            clock &+= 1
            committed[key] = CommittedEntry(image: image, lastUse: clock)
            while committed.count > BrushRaster.committedCapacity,
                  let oldest = committed.min(by: { $0.value.lastUse < $1.value.lastUse })?.key {
                committed[oldest] = nil
            }
        }

        mutating func promoteActive() {
            guard let previous = active else { return }
            let key = Key(strokes: EditRecipe.BrushStrokes(strokes: previous.strokes),
                          width: previous.width, height: previous.height,
                          frameWidth: Double(previous.frameSize.width),
                          frameHeight: Double(previous.frameSize.height))
            insertCommitted(key, image: previous.image)
        }
    }

    /// Clears both the active slot and committed cache (for tests).
    static func clearCache() {
        cache.withLock { $0 = CacheState() }
    }

    private enum LookupResult: Sendable {
        case hit(CIImage)
        case extendPoints(ActiveState)
        case extendStrokes(ActiveState)
        case miss
    }

    /// The strokes as a mask at the oriented frame's scale-1 size (origin
    /// zero, white painted), for a frame of `size` pixels.
    public static func mask(_ strokes: EditRecipe.BrushStrokes, frame size: CGSize) -> CIImage {
        let long = max(size.width, size.height)
        guard long > 0 else { return CIImage.empty() }
        let factor = min(Double(maxLongEdge) / Double(long), 1)
        let width = max(Int((Double(size.width) * factor).rounded()), 1)
        let height = max(Int((Double(size.height) * factor).rounded()), 1)
        let key = Key(strokes: strokes, width: width, height: height,
                      frameWidth: Double(size.width), frameHeight: Double(size.height))
        let incoming = strokes.strokes

        let lookup = cache.withLock { state -> LookupResult in
            if let active = state.active,
               active.width == width, active.height == height,
               active.strokes == incoming {
                if active.frameSize == size {
                    return .hit(active.image)
                }
                let rescaled = makeImage(from: active.buffer, width: width, height: height, frameSize: size)
                state.active?.frameSize = size
                state.active?.image = rescaled
                return .hit(rescaled)
            }
            if var entry = state.committed[key] {
                state.clock &+= 1
                entry.lastUse = state.clock
                state.committed[key] = entry
                return .hit(entry.image)
            }
            if let active = state.active, active.width == width, active.height == height {
                let oldCount = active.strokes.count
                if incoming.count == oldCount, oldCount > 0,
                   incoming.dropLast().elementsEqual(active.strokes.dropLast()),
                   extendsStroke(active.strokes[oldCount - 1], to: incoming[oldCount - 1]) {
                    state.active = nil
                    return .extendPoints(active)
                }
                if incoming.count > oldCount,
                   incoming.prefix(oldCount).elementsEqual(active.strokes) {
                    state.promoteActive()
                    state.active = nil
                    return .extendStrokes(active)
                }
            }
            return .miss
        }

        switch lookup {
        case .hit(let image):
            return image

        case .extendPoints(var work):
            let lastIndex = incoming.count - 1
            work.lastStrokeTail = stampStroke(incoming[lastIndex], into: &work.buffer,
                                              width: width, height: height,
                                              continuing: work.lastStrokeTail)
            work.strokes = incoming
            work.frameSize = size
            work.image = makeImage(from: work.buffer, width: width, height: height, frameSize: size)
            let image = work.image
            cache.withLock { state in
                if state.active == nil {
                    state.active = work
                }
            }
            return image

        case .extendStrokes(var work):
            let oldCount = work.strokes.count
            var tail = work.lastStrokeTail
            for i in oldCount..<incoming.count {
                tail = stampStroke(incoming[i], into: &work.buffer, width: width, height: height)
            }
            work.strokes = incoming
            work.frameSize = size
            work.lastStrokeTail = tail
            work.image = makeImage(from: work.buffer, width: width, height: height, frameSize: size)
            let image = work.image
            cache.withLock { state in
                if state.active == nil {
                    state.active = work
                }
            }
            return image

        case .miss:
            var buffer = [Float](repeating: 0, count: width * height)
            var tail: StrokeTail?
            for stroke in incoming {
                tail = stampStroke(stroke, into: &buffer, width: width, height: height)
            }
            let image = makeImage(from: buffer, width: width, height: height, frameSize: size)
            let nextActive = ActiveState(strokes: incoming, width: width, height: height,
                                         frameSize: size, buffer: buffer,
                                         lastStrokeTail: tail, image: image)
            cache.withLock { state in
                state.promoteActive()
                state.active = nextActive
            }
            return image
        }
    }

    private static func makeImage(from buffer: [Float], width: Int, height: Int, frameSize: CGSize) -> CIImage {
        let data = buffer.withUnsafeBufferPointer { Data(buffer: $0) }
        return CIImage(bitmapData: data, bytesPerRow: width * MemoryLayout<Float>.size,
                       size: CGSize(width: width, height: height), format: .Rf, colorSpace: nil)
            .transformed(by: CGAffineTransform(scaleX: frameSize.width / CGFloat(width),
                                               y: frameSize.height / CGFloat(height)))
    }

    private static func extendsStroke(_ prev: EditRecipe.BrushStrokes.Stroke,
                                      to curr: EditRecipe.BrushStrokes.Stroke) -> Bool {
        guard prev.radius == curr.radius,
              prev.hardness == curr.hardness,
              prev.flow == curr.flow,
              prev.isEraser == curr.isEraser,
              prev.pressureSizes == curr.pressureSizes,
              prev.pressureFlows == curr.pressureFlows,
              curr.points.count > prev.points.count,
              curr.points.prefix(prev.points.count).elementsEqual(prev.points)
        else { return false }
        if prev.pressures == nil && curr.pressures == nil { return true }
        for i in 0..<prev.points.count {
            if prev.pressure(at: i) != curr.pressure(at: i) { return false }
        }
        return true
    }

    /// Stamps one stroke (or its newly appended tail when `continuing` is set)
    /// into `coverage`, returning the continuation state after the last point.
    @discardableResult
    private static func stampStroke(_ stroke: EditRecipe.BrushStrokes.Stroke,
                                    into coverage: inout [Float],
                                    width: Int, height: Int,
                                    continuing tail: StrokeTail? = nil) -> StrokeTail? {
        let count = stroke.points.count
        guard count > 0 else { return nil }
        let long = Double(max(width, height))
        let hard = min(max(stroke.hardness / 100, 0), 0.98)
        func radius(_ pressure: Double) -> Double {
            max((stroke.pressureSizes ? stroke.radius * EditRecipe.BrushPressure.size(pressure) : stroke.radius) * long, 0.75)
        }
        func spacing(_ pressure: Double) -> Double {
            max(radius(pressure) / 4, 0.5)
        }
        func stampDab(_ dab: Dab) {
            let flow = stroke.pressureFlows ? stroke.flow * EditRecipe.BrushPressure.flow(dab.pressure) : stroke.flow
            stamp(&coverage, width: width, height: height, at: (dab.x, dab.y), radius: radius(dab.pressure),
                  hardness: hard, flow: Float(min(max(flow / 100, 0), 1)), erase: stroke.isEraser)
        }
        func point(at i: Int) -> Dab {
            let p = stroke.points[i]
            return Dab(x: p.x * Double(width), y: p.y * Double(height), pressure: stroke.pressure(at: i))
        }

        var last: Dab
        var due: Double
        let startIndex: Int
        if let tail, tail.pointCount > 0, tail.pointCount <= count {
            last = tail.lastPoint
            due = tail.due
            startIndex = tail.pointCount
        } else {
            let first = point(at: 0)
            stampDab(first)
            last = first
            due = spacing(first.pressure)
            startIndex = 1
        }

        for i in startIndex..<count {
            let next = point(at: i)
            let dx = next.x - last.x, dy = next.y - last.y, dp = next.pressure - last.pressure
            let length = (dx * dx + dy * dy).squareRoot()
            var t = due
            while t <= length {
                let f = t / length
                let dab = Dab(x: last.x + dx * f, y: last.y + dy * f, pressure: last.pressure + dp * f)
                stampDab(dab)
                t += spacing(dab.pressure)
            }
            due = t - length
            last = next
        }
        return StrokeTail(lastPoint: last, due: due, pointCount: count)
    }

    /// Coverage 0…1 per pixel, rows top-down: bitmap memory is, whatever
    /// Core Image's y axis says (docs/DEVELOP-HANDOVER.md, rule 2), so the
    /// buffer is bitmap data as it stands.
    static func rasterize(_ strokes: EditRecipe.BrushStrokes, width: Int, height: Int) -> [Float] {
        var coverage = [Float](repeating: 0, count: width * height)
        for stroke in strokes.strokes {
            stampStroke(stroke, into: &coverage, width: width, height: height)
        }
        return coverage
    }

    /// A position along a stroke with the pressure there.
    struct Dab: Equatable, Sendable {
        var x: Double
        var y: Double
        var pressure: Double = 1
    }

    /// Positions along the polyline, each `spacing(pressure)` from the last
    /// along the path, with the pressure interpolated between the points
    /// around it; one for a single point.
    static func dabs(_ points: [Dab], spacing: (Double) -> Double) -> [Dab] {
        guard var last = points.first else { return [] }
        var out = [last]
        // Path distance still to cover before the next dab lands.
        var due = spacing(last.pressure)
        for next in points.dropFirst() {
            let dx = next.x - last.x, dy = next.y - last.y, dp = next.pressure - last.pressure
            let length = (dx * dx + dy * dy).squareRoot()
            var t = due
            while t <= length {
                let f = t / length
                let dab = Dab(x: last.x + dx * f, y: last.y + dy * f, pressure: last.pressure + dp * f)
                out.append(dab)
                t += spacing(dab.pressure)
            }
            due = t - length
            last = next
        }
        return out
    }

    /// Evenly spaced positions along the polyline; one for a single point.
    static func dabs(_ points: [(x: Double, y: Double)], spacing: Double) -> [(x: Double, y: Double)] {
        dabs(points.map { Dab(x: $0.x, y: $0.y) }, spacing: { _ in spacing }).map { ($0.x, $0.y) }
    }

    /// One soft round dab: full inside `hardness × radius`, a smoothstep to
    /// nothing at `radius`. Painting composites "over" (repeated passes build
    /// up, never past 1); erasing takes away in proportion.
    static func stamp(_ coverage: inout [Float], width: Int, height: Int, at c: (x: Double, y: Double),
                      radius: Double, hardness: Double, flow: Float, erase: Bool) {
        let x0 = max(Int(c.x - radius), 0), x1 = min(Int(c.x + radius) + 1, width - 1)
        let y0 = max(Int(c.y - radius), 0), y1 = min(Int(c.y + radius) + 1, height - 1)
        guard x0 <= x1, y0 <= y1 else { return }
        let r2 = radius * radius
        let inner = radius * hardness
        let inner2 = inner * inner
        let span = max(radius - inner, 1e-6)
        for y in y0...y1 {
            let dy = Double(y) + 0.5 - c.y
            let dy2 = dy * dy
            if dy2 >= r2 { continue }
            let row = y * width
            for x in x0...x1 {
                let dx = Double(x) + 0.5 - c.x
                let d2 = dx * dx + dy2
                guard d2 < r2 else { continue }
                var a: Double
                if d2 <= inner2 {
                    a = 1.0
                } else {
                    let d = d2.squareRoot()
                    a = 1 - (d - inner) / span
                    a = a * a * (3 - 2 * a)
                }
                let amount = Float(a) * flow
                let i = row + x
                coverage[i] = erase ? coverage[i] * (1 - amount) : coverage[i] + (1 - coverage[i]) * amount
            }
        }
    }
}
