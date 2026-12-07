import Testing
@testable import MirumeDevelop

/// What `image(scale:recipe:)` will apply, asked without a decode. The
/// canvas keys its held-graph cache on this answer; keying on the request
/// instead misses on every tick inside a bucket (the live-resize trace of
/// 2026-10-13), so the two must agree exactly.
@Suite("Develop source applied scale")
struct DevelopSourceScaleTests {
    // A RAW snaps up to the decoder's power-of-two buckets, but never past
    // the clamp's floor.
    @Test func rawSnapsUpWithinBuckets() {
        #expect(DevelopSource.appliedScale(forRequested: 0.2904, isRAW: true) == 0.5)
        #expect(DevelopSource.appliedScale(forRequested: 0.25, isRAW: true) == 0.25)
        // The bucket is half-open on the left: just above a boundary snaps
        // up to it, exactly on it stays.
        #expect(DevelopSource.appliedScale(forRequested: 0.2500001, isRAW: true) == 0.5)
        #expect(DevelopSource.appliedScale(forRequested: 0.6, isRAW: true) == 1)
        #expect(DevelopSource.appliedScale(forRequested: 0.9, isRAW: true) == 1)
        #expect(DevelopSource.appliedScale(forRequested: 1, isRAW: true) == 1)
    }

    // A still scales exactly — only the clamp applies.
    @Test func stillScalesExactly() {
        #expect(DevelopSource.appliedScale(forRequested: 0.2904, isRAW: false) == 0.2904)
        #expect(DevelopSource.appliedScale(forRequested: 0.2904, isRAW: false) != 0.5)
        #expect(DevelopSource.appliedScale(forRequested: 1, isRAW: false) == 1)
    }

    // The clamp bounds both kinds: nothing below the decoder's floor,
    // nothing above the full decode.
    @Test func clampsBeforeAnythingElse() {
        #expect(DevelopSource.appliedScale(forRequested: 2, isRAW: true) == 1)
        #expect(DevelopSource.appliedScale(forRequested: 2, isRAW: false) == 1)
        #expect(DevelopSource.appliedScale(forRequested: 0, isRAW: true) == 1.0 / 64)
        #expect(DevelopSource.appliedScale(forRequested: -1, isRAW: false) == 1.0 / 64)
    }

    // The whole point: a tick inside a bucket asks a new scale and gets
    // the same answer, so a cache keyed on the answer keeps hitting.
    @Test func ticksInsideOneBucketAgree() {
        let first = DevelopSource.appliedScale(forRequested: 0.2904, isRAW: true)
        #expect(DevelopSource.appliedScale(forRequested: 0.2913, isRAW: true) == first)
        #expect(DevelopSource.appliedScale(forRequested: 0.2947, isRAW: true) == first)
    }
}