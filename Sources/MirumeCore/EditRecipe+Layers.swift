import Foundation

// Layers and masks (Phase 5): local adjustments, as Capture One's Layers &
// Masks. See docs/DEVELOP.md, "Phase 5 design".
//
// Every point is normalised (0…1, origin top-left) in the source's oriented,
// lens-corrected frame *before any recipe geometry* (quarter turns, flips,
// keystone, straighten, crop), so reframing never moves a mask. Radii are
// fractions of that frame's long edge. `GeometryMath.sourcePoint` /
// `outputPoint` map between this space and the picture as shown.

extension EditRecipe {
    /// A local adjustment: its own tools, seen through a mask.
    public struct Layer: Sendable, Hashable, Codable, Identifiable {
        public var id = UUID()
        public var name: String
        public var isEnabled = true
        /// 0…100.
        public var opacity: Double = 100
        public var mask = Mask()
        /// The layer's tools. Only `Tool.layerTools` count; anything else in
        /// here is ignored (and dropped by `normalized`).
        public var adjustments = EditRecipe()
        /// Set for a heal or clone layer: the mask says where to repair,
        /// this says where the replacement comes from. Its adjustments
        /// still apply on top.
        public var retouch: Retouch?

        public init(name: String, mask: Mask = Mask(), adjustments: EditRecipe = EditRecipe()) {
            self.name = name
            self.mask = mask
            self.adjustments = adjustments
        }

        /// Whether the layer can change the picture at all.
        public var isEffective: Bool {
            isEnabled && opacity > 0 && !mask.components.isEmpty
                && (retouch != nil || !adjustments.layerAdjustments.isIdentity)
        }
    }

    /// Heal or clone: copy picture from `offset` away into the mask.
    public struct Retouch: Sendable, Hashable, Codable {
        public enum Mode: String, Sendable, Hashable, Codable, CaseIterable {
            /// Texture from the source, tone and colour from around the
            /// target: blemishes, dust, small distractions.
            case heal
            /// A straight copy of the source.
            case clone
        }

        public var mode: Mode
        /// From the repaired area to its source, in mask space (normalised,
        /// x and y in their own axes).
        public var offset: NormalizedPoint

        public init(mode: Mode, offset: NormalizedPoint) {
            self.mode = mode
            self.offset = offset
        }
    }

    /// The combined shape of a layer: components in order, each adding to,
    /// subtracting from or intersecting what came before.
    public struct Mask: Sendable, Hashable, Codable {
        public var components: [MaskComponent] = []
        /// Softens the combined mask, 0…100.
        public var feather: Double = 0

        public init(components: [MaskComponent] = [], feather: Double = 0) {
            self.components = components
            self.feather = feather
        }
    }

    public struct MaskComponent: Sendable, Hashable, Codable, Identifiable {
        public enum Mode: String, Sendable, Hashable, Codable, CaseIterable {
            case add, subtract, intersect
        }

        public var id = UUID()
        public var mode: Mode = .add
        public var isInverted = false
        public var shape: MaskShape
        /// Softens this component's edge before it joins the others,
        /// 0…100, so a brush can go soft beside a subject that stays sharp.
        /// The mask-wide `Mask.feather` softens the combined result after.
        public var feather: Double = 0

        public init(_ shape: MaskShape, mode: Mode = .add, isInverted: Bool = false, feather: Double = 0) {
            self.shape = shape
            self.mode = mode
            self.isInverted = isInverted
            self.feather = feather
        }
    }

    public enum MaskShape: Sendable, Hashable, Codable {
        /// Everything: the starting point for "adjust all but…".
        case full
        case brush(BrushStrokes)
        case linear(LinearGradient)
        case radial(RadialGradient)
        /// Vision's foreground instances, all of them.
        case subject
        /// Vision's people, all of them.
        case people
        /// Vision's iterative segmentation from seed points.
        case select(AISelection)
        case colorRange(ColorRange)
        case luminanceRange(LuminanceRange)
        /// A part of a face, from Vision's landmarks (portrait retouching).
        case face(FaceRegion)
    }

    /// A part of one face, or of every face, found by Vision's face
    /// landmarks: what the portrait tools adjust.
    public struct FaceRegion: Sendable, Hashable, Codable {
        public enum Part: String, Sendable, Hashable, Codable, CaseIterable {
            /// The face without eyes, brows and mouth: what smoothing works on.
            case skin
            case eyes
            /// The iris and pupil only.
            case irises
            /// Inside the lips: teeth (and tongue).
            case teeth
            case lips
        }

        public var part: Part
        /// Which face, in Vision's order; nil is every face in the picture.
        public var face: Int?

        public init(part: Part, face: Int? = nil) {
            self.part = part
            self.face = face
        }
    }

    /// Skin smoothing: frequency separation, softening the low frequencies
    /// (blotches, uneven tone) while keeping texture (pores). Layers only.
    public struct Smoothing: Sendable, Hashable, Codable {
        /// 0…100.
        public var amount: Double = 0
        /// How much fine texture survives, 0…100.
        public var texture: Double = 50

        public init(amount: Double = 0, texture: Double = 50) {
            self.amount = amount
            self.texture = texture
        }
    }

    public struct BrushStrokes: Sendable, Hashable, Codable {
        public struct Stroke: Sendable, Hashable, Codable {
            public var points: [NormalizedPoint]
            /// Fraction of the frame's long edge.
            public var radius: Double
            /// 0…100: 100 is a hard edge.
            public var hardness: Double = 50
            /// 0…100: how much one pass deposits.
            public var flow: Double = 100
            public var isEraser = false
            /// Pen pressure at each point, 0…1, one per entry of `points`;
            /// nil for a stroke whose device reported none (a mouse), which
            /// paints at `radius` and `flow` throughout. Stored raw: what
            /// it drove is `pressureSizes` / `pressureFlows`, fixed at
            /// painting time so the stroke renders the same forever.
            public var pressures: [Double]?
            /// Pressure scales the radius, between `BrushPressure.sizeFloor`
            /// × `radius` and `radius`.
            public var pressureSizes = true
            /// Pressure scales the flow, between `BrushPressure.flowFloor`
            /// × `flow` and `flow`.
            public var pressureFlows = true

            public init(points: [NormalizedPoint], radius: Double, hardness: Double = 50,
                        flow: Double = 100, isEraser: Bool = false, pressures: [Double]? = nil,
                        pressureSizes: Bool = true, pressureFlows: Bool = true) {
                self.points = points
                self.radius = radius
                self.hardness = hardness
                self.flow = flow
                self.isEraser = isEraser
                self.pressures = pressures
                self.pressureSizes = pressureSizes
                self.pressureFlows = pressureFlows
            }

            /// The pressure at a point, 1 when the stroke has none.
            public func pressure(at index: Int) -> Double {
                guard let pressures, index < pressures.count else { return 1 }
                return min(max(pressures[index], 0), 1)
            }

            /// The radius the brush had at a point, as a fraction of the
            /// frame's long edge.
            public func radius(at index: Int) -> Double {
                pressureSizes ? radius * BrushPressure.size(pressure(at: index)) : radius
            }

            /// The flow, 0…100, the brush had at a point.
            public func flow(at index: Int) -> Double {
                pressureFlows ? flow * BrushPressure.flow(pressure(at: index)) : flow
            }
        }

        public var strokes: [Stroke] = []
        public init(strokes: [Stroke] = []) { self.strokes = strokes }
    }

    /// How pen pressure maps to the brush. A light touch still paints: the
    /// floors keep a stroke from vanishing at the start and end, where a
    /// pen's pressure is near zero. Linear in between; the tablet driver's
    /// own curve is applied before the value reaches the app.
    public enum BrushPressure {
        /// The radius at zero pressure, as a share of the set radius.
        public static let sizeFloor = 0.2
        /// The flow at zero pressure, as a share of the set flow.
        public static let flowFloor = 0.05

        /// 0…1 pressure → the share of the set radius.
        public static func size(_ pressure: Double) -> Double {
            sizeFloor + (1 - sizeFloor) * min(max(pressure, 0), 1)
        }

        /// 0…1 pressure → the share of the set flow.
        public static func flow(_ pressure: Double) -> Double {
            flowFloor + (1 - flowFloor) * min(max(pressure, 0), 1)
        }
    }

    /// Full effect at `start`, none at `end`, a straight ramp between.
    ///
    /// With `tone` or `color` above zero it is a control line: of what the
    /// ramp covers, only the tones (colours) like the one under `start` are
    /// selected.
    public struct LinearGradient: Sendable, Hashable, Codable {
        public var start: NormalizedPoint
        public var end: NormalizedPoint
        /// 0…100, see `RadialGradient.tone`.
        public var tone: Double = 0
        /// 0…100, see `RadialGradient.color`.
        public var color: Double = 0
        public init(start: NormalizedPoint, end: NormalizedPoint, tone: Double = 0, color: Double = 0) {
            self.start = start
            self.end = end
            self.tone = tone
            self.color = color
        }

        public var isSelective: Bool { tone > 0 || color > 0 }
    }

    /// Full effect inside the ellipse, fading to none over `feather`.
    public struct RadialGradient: Sendable, Hashable, Codable {
        public var center: NormalizedPoint
        /// Fractions of the frame's long edge.
        public var radiusX: Double
        public var radiusY: Double
        /// Degrees, clockwise.
        public var angle: Double = 0
        /// 0…100 of the radius. For the bell: 100 is the full bell, 0 a hard
        /// disc at the radius.
        public var feather: Double = 50
        /// How the effect falls off from the centre.
        public var falloff: Falloff = .plain
        /// Tone selectivity, 0…100: of what the shape covers, only tones
        /// like the one under the centre are selected. 0 is off, 50 broad
        /// (0.9 of the weight 25 levels away, 0.4 a hundred away), 100
        /// narrow (half 13 levels away, nothing 50 away).
        public var tone: Double = 0
        /// Colour selectivity, 0…100, on the picture's unedited colours and
        /// independent of brightness. Nothing to compare on a picture
        /// without colour.
        public var color: Double = 0

        public enum Falloff: String, Sendable, Hashable, Codable, CaseIterable {
            /// Full inside `1 − feather` of the radius, none at the radius.
            case plain
            /// A control point's bell: full at the centre, 0.65 at the
            /// radius, half at 1.1 × the radius, 0.10 at 2.2 ×.
            case bell
        }

        public init(center: NormalizedPoint, radiusX: Double, radiusY: Double, angle: Double = 0, feather: Double = 50,
                    falloff: Falloff = .plain, tone: Double = 0, color: Double = 0) {
            self.center = center
            self.radiusX = radiusX
            self.radiusY = radiusY
            self.angle = angle
            self.feather = feather
            self.falloff = falloff
            self.tone = tone
            self.color = color
        }

        public var isSelective: Bool { tone > 0 || color > 0 }

        public static let selectivityRange: ClosedRange<Double> = 0...100
    }

    public struct AISelection: Sendable, Hashable, Codable {
        public var include: [NormalizedPoint] = []
        public var exclude: [NormalizedPoint] = []
        public init(include: [NormalizedPoint] = [], exclude: [NormalizedPoint] = []) {
            self.include = include
            self.exclude = exclude
        }
    }

    /// Picks pixels by hue, as the colour editor's ranges do (OKLCh degrees).
    public struct ColorRange: Sendable, Hashable, Codable {
        public var hue: Double
        public var width: Double = 30
        public var smoothness: Double = 20
        public init(hue: Double, width: Double = 30, smoothness: Double = 20) {
            self.hue = hue
            self.width = width
            self.smoothness = smoothness
        }
    }

    /// Picks pixels by display luminance, 0…1, with soft shoulders.
    public struct LuminanceRange: Sendable, Hashable, Codable {
        public var low: Double = 0
        public var high: Double = 1
        public var softness: Double = 0.1
        public init(low: Double = 0, high: Double = 1, softness: Double = 0.1) {
            self.low = low
            self.high = high
            self.softness = softness
        }
    }

    /// The tools a layer may carry.
    public var layerAdjustments: EditRecipe {
        var adjustments = extracting(Tool.layerTools)
        adjustments.layers = nil
        // Structure is local; a toning is the whole print's.
        adjustments.monochrome = adjustments.monochrome?.structureOnly
        return adjustments.normalized
    }
}

/// A point in normalised picture coordinates, origin top-left.
public struct NormalizedPoint: Sendable, Hashable, Codable {
    public var x: Double
    public var y: Double
    public init(x: Double, y: Double) {
        self.x = x
        self.y = y
    }
}

extension EditRecipe.Tool {
    /// What a layer may adjust: tone and colour, and the local contrast
    /// tools (of `.monochrome` the structure sliders, never the toning).
    /// Not the decoder's (white balance is a relative shift inside a
    /// layer), not geometry or detail, and no layers within layers.
    public static let layerTools: Set<EditRecipe.Tool> = [
        .whiteBalance, .exposure, .highDynamicRange, .levels, .curves,
        .colorBalance, .colorEditor, .clarity, .dehaze, .smoothing, .monochrome, .adaptiveTone,
    ]
}

// MARK: - Tolerant decoding (see EditRecipe.swift)

extension KeyedDecodingContainer {
    fileprivate func value<T: Decodable>(_ key: Key, or fallback: T) throws -> T {
        try decodeIfPresent(T.self, forKey: key) ?? fallback
    }
}

extension EditRecipe.Layer {
    private enum CodingKeys: String, CodingKey { case id, name, isEnabled, opacity, mask, adjustments, retouch }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.value(.id, or: UUID())
        name = try c.value(.name, or: "")
        isEnabled = try c.value(.isEnabled, or: true)
        opacity = try c.value(.opacity, or: 100)
        mask = try c.value(.mask, or: EditRecipe.Mask())
        adjustments = try c.value(.adjustments, or: EditRecipe())
        retouch = try? c.decodeIfPresent(EditRecipe.Retouch.self, forKey: .retouch)
    }
}

extension EditRecipe.BrushStrokes.Stroke {
    private enum CodingKeys: String, CodingKey {
        case points, radius, hardness, flow, isEraser, pressures, pressureSizes, pressureFlows
    }

    /// Strokes written before pressure existed have none of its keys and
    /// paint as they always did.
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        points = try c.value(.points, or: [])
        radius = try c.decode(Double.self, forKey: .radius)
        hardness = try c.value(.hardness, or: 50)
        flow = try c.value(.flow, or: 100)
        isEraser = try c.value(.isEraser, or: false)
        pressures = try c.decodeIfPresent([Double].self, forKey: .pressures)
        pressureSizes = try c.value(.pressureSizes, or: true)
        pressureFlows = try c.value(.pressureFlows, or: true)
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(points, forKey: .points)
        try c.encode(radius, forKey: .radius)
        try c.encode(hardness, forKey: .hardness)
        try c.encode(flow, forKey: .flow)
        try c.encode(isEraser, forKey: .isEraser)
        // Only a pressure stroke carries the extra keys; a mouse stroke's
        // JSON is unchanged, byte for byte.
        if let pressures {
            try c.encode(pressures, forKey: .pressures)
            try c.encode(pressureSizes, forKey: .pressureSizes)
            try c.encode(pressureFlows, forKey: .pressureFlows)
        }
    }
}

extension EditRecipe.Mask {
    private enum CodingKeys: String, CodingKey { case components, feather }

    /// A component whose shape this version does not know (written by a later
    /// one) is dropped rather than failing the whole recipe.
    private struct Lenient: Decodable {
        let component: EditRecipe.MaskComponent?
        init(from decoder: any Decoder) throws {
            component = try? EditRecipe.MaskComponent(from: decoder)
        }
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        components = try c.value(.components, or: [Lenient]()).compactMap(\.component)
        feather = try c.value(.feather, or: 0)
    }
}

extension EditRecipe.LinearGradient {
    private enum CodingKeys: String, CodingKey { case start, end, tone, color }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        start = try c.decode(NormalizedPoint.self, forKey: .start)
        end = try c.decode(NormalizedPoint.self, forKey: .end)
        tone = try c.value(.tone, or: 0)
        color = try c.value(.color, or: 0)
    }
}

extension EditRecipe.RadialGradient {
    private enum CodingKeys: String, CodingKey { case center, radiusX, radiusY, angle, feather, falloff, tone, color }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        center = try c.decode(NormalizedPoint.self, forKey: .center)
        radiusX = try c.decode(Double.self, forKey: .radiusX)
        radiusY = try c.decode(Double.self, forKey: .radiusY)
        angle = try c.value(.angle, or: 0)
        feather = try c.value(.feather, or: 50)
        // A falloff this version does not know is the plain one.
        falloff = (try? c.value(.falloff, or: Falloff.plain)) ?? .plain
        tone = try c.value(.tone, or: 0)
        color = try c.value(.color, or: 0)
    }
}

extension EditRecipe.MaskShape {
    /// Whether the shape is measured on the picture (a range, or a gradient
    /// with tone or colour selectivity), not drawn from geometry alone.
    public var readsPicture: Bool {
        switch self {
        case .colorRange, .luminanceRange: true
        case .radial(let gradient): gradient.isSelective
        case .linear(let gradient): gradient.isSelective
        case .full, .brush, .subject, .people, .select, .face: false
        }
    }

    /// A radial gradient with the bell falloff: what Silver Efex calls a
    /// control point.
    public var isControlPoint: Bool {
        if case .radial(let gradient) = self { return gradient.falloff == .bell }
        return false
    }
}

extension EditRecipe.MaskComponent {
    private enum CodingKeys: String, CodingKey { case id, mode, isInverted, shape, feather }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.value(.id, or: UUID())
        mode = (try? c.value(.mode, or: Mode.add)) ?? .add
        isInverted = try c.value(.isInverted, or: false)
        shape = try c.decode(EditRecipe.MaskShape.self, forKey: .shape)
        feather = try c.value(.feather, or: 0)
    }
}
