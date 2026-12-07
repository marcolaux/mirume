import Network
import Observation

/// What the system thinks of the network path: expensive (a personal
/// hotspot, tethering) or constrained (Low Data Mode). The system refuses
/// to fetch Vision's models on either: the connections its downloader
/// opens are created with "no expensive, no constrained" and never find a
/// path they may use (nsurlsessiond's log, 2026-11-05, 48 MB model, zero
/// bytes on a hotspot for an hour, VPN exit nodes included since the
/// interface underneath keeps the flags). The panel can only say so if
/// something watches.
@MainActor
@Observable
final class NetworkPathWatch {
    static let shared = NetworkPathWatch()

    private(set) var isExpensive = false
    private(set) var isConstrained = false

    @ObservationIgnored private let monitor = NWPathMonitor()

    private init() {
        monitor.pathUpdateHandler = { [weak self] path in
            let expensive = path.isExpensive, constrained = path.isConstrained
            Task { @MainActor [weak self] in
                guard let self else { return }
                if isExpensive != expensive { isExpensive = expensive }
                if isConstrained != constrained { isConstrained = constrained }
            }
        }
        monitor.start(queue: DispatchQueue(label: "wtf.laux.Mirume.networkPath"))
    }

    /// Whether the system will refuse a model download on this path.
    var refusesModelDownloads: Bool { isExpensive || isConstrained }
}
