import AVFoundation
import CoreGraphics
import Foundation
import Testing
@testable import MirumeMedia

/// A Core Image chain runs per frame, so the size it runs at is the whole cost.
@Suite("Playback render size")
struct CompositionRenderSizeTests {

    /// The clip that prompted this: a Lumix S9 open-gate frame is 2.4× the
    /// pixels of UHD, through a colour cube, thirty times a second.
    @Test("A 6K open-gate frame is capped to UHD, aspect intact")
    func capsOpenGate() {
        let capped = LogCorrection.renderSize(
            CGSize(width: 5952, height: 3968), cappedTo: LogCorrection.playbackRenderLimit
        )
        #expect(capped.width == 3840)
        // 3968/5952 × 3840 = 2560.
        #expect(capped.height == 2560)
        let sourceAspect = 5952.0 / 3968.0
        #expect(abs(capped.width / capped.height - sourceAspect) < 0.001)
    }

    @Test("Anything at or under the limit is left exactly alone")
    func leavesSmallerAlone() {
        for size in [CGSize(width: 1920, height: 1080),
                     CGSize(width: 3840, height: 2160),
                     CGSize(width: 1080, height: 1920)] {
            #expect(LogCorrection.renderSize(size, cappedTo: 3840) == size)
        }
    }

    /// Several of the pixel formats a composition renders into are chroma
    /// subsampled, where an odd dimension is a green line down one edge waiting
    /// to happen.
    @Test("Both edges come out even")
    func edgesAreEven() {
        for size in [CGSize(width: 5952, height: 3968),
                     CGSize(width: 6144, height: 3240),
                     CGSize(width: 4001, height: 6001),
                     CGSize(width: 8192, height: 4321)] {
            let capped = LogCorrection.renderSize(size, cappedTo: 3840)
            #expect(capped.width.truncatingRemainder(dividingBy: 2) == 0)
            #expect(capped.height.truncatingRemainder(dividingBy: 2) == 0)
            #expect(max(capped.width, capped.height) <= 3840)
        }
    }

    @Test("A portrait clip is capped on its long edge, which is its height")
    func capsPortrait() {
        let capped = LogCorrection.renderSize(CGSize(width: 3968, height: 5952), cappedTo: 3840)
        #expect(capped.height == 3840)
        #expect(capped.width == 2560)
    }

    @Test("Degenerate sizes are passed through rather than divided by zero")
    func toleratesNonsense() {
        #expect(LogCorrection.renderSize(.zero, cappedTo: 3840) == .zero)
        let flat = CGSize(width: 4000, height: 0)
        #expect(LogCorrection.renderSize(flat, cappedTo: 3840) == flat)
    }
}
