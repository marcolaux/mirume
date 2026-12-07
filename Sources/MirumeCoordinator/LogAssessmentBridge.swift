import MirumeCore
import MirumeDB
import MirumeMedia

/// Where a detection becomes something storable.
///
/// The two types are deliberately different and live in different modules:
/// `LogDetectionOutcome` has three cases and `LogAssessment` has two, because
/// "looked, could not tell" must not persist. An inconclusive answer usually
/// means a tier could not run — the volume was away, the poster frame never
/// decoded — and freezing that would turn a transient failure into a permanent
/// verdict.
///
/// Keeping them separate makes that a fact the compiler enforces rather than a
/// convention a call site can forget: there is nowhere for `.unknown` to go, and
/// every caller has to say what it does about nil. This is the only bridge, and
/// it lives here because the Coordinator is the one layer that sees both sides.
public extension LogDetectionOutcome {
    var assessment: LogAssessment? {
        switch self {
        case let .log(detection):
            return .log(detection)
        // Everything that reaches `.notLog` in the detector is definitive: a
        // camera stating its own gamma, or a transfer function that cannot be
        // log. Stored at high confidence so ordinary footage is examined once
        // in the life of the library.
        case let .notLog(origin):
            return .notLog(origin: origin, confidence: .high)
        case .unknown:
            return nil
        }
    }
}
