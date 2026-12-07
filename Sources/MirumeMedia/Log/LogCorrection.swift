import AVFoundation
import CoreImage
import Foundation
import MirumeCore

/// One correction object, used everywhere a clip is drawn.
///
/// The grid tile, the canvas preview and the player all go through this, so a
/// clip cannot look one way in the grid and another in the viewer — a disagreement
/// the user would read as a bug in the footage rather than in us.
///
/// **Display-only, per invariant 2.** This is a GPU stage between decode and
/// display. It produces no file, no proxy and no transcode; the only corrected
/// pixels that ever reach a disk are cached thumbnails inside our own cache
/// directory, keyed by `interpretation` so they cannot outlive a profile change.
///
/// ## Colour management
///
/// The cube is defined on **camera code values**, so the source image has to
/// reach it uncorrected. Core Image will otherwise have already applied the
/// clip's tagged transfer function, and the cube would be inverting a curve that
/// is no longer there — a subtly flat, washed-out picture that looks like a bad
/// LUT rather than like a plumbing error. `apply(to:sourceColorSpace:)` handles
/// both ends of that: it takes the image back out of the working space into the
/// samples the file actually holds, and tags the result Rec.709 on the way out
/// so the display transform happens once, downstream, where it belongs.
public struct LogCorrection: Sendable, Hashable {
    /// The cache token for anything rendered through this correction.
    public let interpretation: ColorInterpretationID
    /// Human-readable, for the badge a medium-confidence detection shows.
    public let displayName: String

    let dimension: Int
    let cubeData: Data
    let domainMin: SIMD3<Float>
    let domainMax: SIMD3<Float>
    /// The cube as the one object Core Image sees. `CIColorCube` caches the
    /// uploaded texture by the identity of its data object, and bridging a
    /// Swift `Data` to `NSData` per frame produced a fresh object per frame —
    /// a 4 MB upload thirty times a second. PLAN.md: "build filter once".
    private let cube: CubeBox

    /// Our neutral analytic conversion.
    public init(analytic conversion: LogToRec709, dimension: Int = 64) {
        self.interpretation = conversion.colorInterpretationID
        self.displayName = conversion.profile.displayName
        self.dimension = dimension
        self.cubeData = conversion.colorCubeData(dimension: dimension)
        self.domainMin = SIMD3(repeating: 0)
        self.domainMax = SIMD3(repeating: 1)
        self.cube = CubeBox(cubeData)
    }

    /// A vendor or user `.cube`, which overrides the analytic path.
    public init(lut: CubeLUT) {
        self.interpretation = lut.colorInterpretationID
        self.displayName = lut.name
        self.dimension = lut.dimension
        self.cubeData = lut.data
        self.domainMin = lut.domainMin
        self.domainMax = lut.domainMax
        self.cube = CubeBox(lut.data)
    }

    /// Immutable `NSData`, shared by every frame. Read-only after init, which
    /// is what makes handing it to Core Image from several threads safe.
    private final class CubeBox: @unchecked Sendable, Hashable {
        let data: NSData
        init(_ data: Data) { self.data = data as NSData }
        static func == (lhs: CubeBox, rhs: CubeBox) -> Bool { lhs.data == rhs.data }
        func hash(into hasher: inout Hasher) { hasher.combine(data.length) }
    }

    /// How a clip gets its correction: the user's LUT if they supplied one for
    /// this profile, our analytic conversion otherwise, and nothing at all for a
    /// profile we can neither convert nor find a table for.
    ///
    /// Returning nil is a real answer and not a failure — it is what puts an
    /// "Interpret as Log…" affordance in front of the user instead of a guess.
    /// `dimension` applies only to the analytic path — a user's LUT is whatever
    /// size they supplied. Worth lowering for a canvas full of small previews,
    /// where the shoulder's worst 1% is invisible and building a 4 MB table per
    /// profile is not.
    public static func correction(
        for profile: LogProfile,
        luts: LUTLibrary,
        dimension: Int = 64
    ) -> LogCorrection? {
        if let lut = try? luts.lut(for: profile) { return LogCorrection(lut: lut) }
        if let analytic = LogToRec709(profile: profile) {
            return LogCorrection(analytic: analytic, dimension: dimension)
        }
        return nil
    }

    // MARK: - Core Image

    /// Rec.709 out, camera code values in.
    ///
    /// `sourceColorSpace` is the clip's own tagged space. Pass it when you know
    /// it — a video composition's source image may arrive already matched into
    /// the working space, in which case its own `colorSpace` is no longer the
    /// answer.
    public func apply(to image: CIImage, sourceColorSpace: CGColorSpace? = nil) -> CIImage {
        // Back out of the working space, so what the cube sees is what the file
        // holds rather than what Core Image made of it.
        let raw = (sourceColorSpace ?? image.colorSpace)
            .flatMap { image.matchedFromWorkingSpace(to: $0) } ?? image

        var corrected = raw
        if !hasUnitDomain {
            corrected = corrected.applyingFilter("CIColorMatrix", parameters: domainParameters)
        }
        corrected = corrected.applyingFilter("CIColorCube", parameters: [
            "inputCubeDimension": dimension,
            "inputCubeData": cube.data,
        ])

        // The cube's output is a Rec.709 signal. Saying so is what lets the
        // display transform happen once, downstream, instead of being guessed at.
        guard let rec709 = CGColorSpace(name: CGColorSpace.itur_709),
              let matched = corrected.matchedToWorkingSpace(from: rec709)
        else { return corrected }
        return matched
    }

    var hasUnitDomain: Bool {
        domainMin == SIMD3<Float>(repeating: 0) && domainMax == SIMD3<Float>(repeating: 1)
    }

    /// Maps a LUT's declared domain onto the 0…1 the cube is sampled over.
    /// `CIColorCube` has no notion of a domain, so a LUT that declares one needs
    /// its input rescaled before the lookup rather than after it.
    private var domainParameters: [String: Any] {
        let range = domainMax - domainMin
        let scale = SIMD3<Float>(
            range.x == 0 ? 1 : 1 / range.x,
            range.y == 0 ? 1 : 1 / range.y,
            range.z == 0 ? 1 : 1 / range.z
        )
        let bias = -domainMin * scale
        return [
            "inputRVector": CIVector(x: CGFloat(scale.x), y: 0, z: 0, w: 0),
            "inputGVector": CIVector(x: 0, y: CGFloat(scale.y), z: 0, w: 0),
            "inputBVector": CIVector(x: 0, y: 0, z: CGFloat(scale.z), w: 0),
            "inputBiasVector": CIVector(x: CGFloat(bias.x), y: CGFloat(bias.y), z: CGFloat(bias.z), w: 0),
        ]
    }

    // MARK: - AVFoundation

    /// The composition to hand to an `AVPlayerItem`, and the same one to hand to
    /// `VideoThumbnailer` — that sharing is the point.
    ///
    /// `renderSize` exists because a Core Image chain is materially heavier than
    /// plain playback: 4K log with a filter chain will not sustain frame rate on
    /// every Mac, and the plan's instruction is to degrade resolution before
    /// dropping frames.
    public func videoComposition(
        for asset: AVAsset,
        sourceColorSpace: CGColorSpace? = nil,
        renderSize: CGSize? = nil,
        maxRenderDimension: CGFloat? = Self.playbackRenderLimit
    ) async throws -> AVVideoComposition {
        let composition = try await AVMutableVideoComposition.videoComposition(
            with: asset,
            applyingCIFiltersWithHandler: { request in
                request.finish(
                    with: self.apply(to: request.sourceImage, sourceColorSpace: sourceColorSpace),
                    context: nil
                )
            }
        )

        // **The composition's colour tags are left as the source's.** They
        // were set to Rec.709 for a while, on the reasoning that the cube's
        // output is a 709 signal — but AVFoundation documents those properties
        // as *converting source frames into that space* before the handler
        // sees them. Log footage is tagged with wide primaries and a 709
        // transfer (that pairing is the detector's own strongest signal), so
        // the conversion ran a 2020→709 primaries matrix through the wrong
        // curve on camera code values, and the cube then converted the gamut
        // a second time; measured on a solid (0.80, 0.20, 0.20) patch the
        // handler received (0.975, −0.19, 0.18), and the negative was clamped.
        // Inheriting the tags hands the handler the code values untouched;
        // `apply` tags its output 709 into the working space, and Core Image
        // renders that into the output buffer's own space. The black-frame
        // report that motivated the 709 tags turned out to be an unsized
        // document view, not colour.

        if let renderSize {
            composition.renderSize = renderSize
        } else if let maxRenderDimension {
            composition.renderSize = Self.renderSize(
                composition.renderSize, cappedTo: maxRenderDimension
            )
        }
        return composition
    }

    /// The longest edge a playback composition is rendered at.
    ///
    /// 3840, which is UHD. A Core Image chain is materially heavier than plain
    /// playback, and modern bodies shoot well past 4K — a Lumix S9 open-gate
    /// clip is 5952×3968, which is 2.4× the pixels of UHD *per frame*, through
    /// a colour cube, at 25 or 30 of them a second. PLAN.md's instruction for
    /// exactly this is to degrade resolution before dropping frames.
    ///
    /// It costs nothing visible: the viewer is showing the clip inside a window
    /// on a display that is 4K at best, so the pixels being discarded were
    /// never going to be seen. Someone inspecting a still frame at 100% is
    /// looking at a photograph, not a video.
    public static let playbackRenderLimit: CGFloat = 3840

    /// Scales a render size down to fit `limit` on its longest edge, preserving
    /// aspect and keeping both edges even.
    ///
    /// Even matters: several of the pixel formats a composition can render into
    /// are chroma-subsampled, and an odd dimension there is a rounding error
    /// waiting to become a green line down one edge.
    static func renderSize(_ size: CGSize, cappedTo limit: CGFloat) -> CGSize {
        let longest = max(size.width, size.height)
        guard longest > limit, longest > 0, size.width > 0, size.height > 0 else { return size }
        let scale = limit / longest
        func even(_ value: CGFloat) -> CGFloat { max(2, (value * scale / 2).rounded() * 2) }
        return CGSize(width: even(size.width), height: even(size.height))
    }
}
