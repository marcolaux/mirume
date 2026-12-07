import Foundation

/// A text trace of thumbnail and viewer scheduling, off unless asked for.
///
/// Text only, on purpose: it is how the running app is debugged without anyone
/// looking at the user's pictures. Most lines name files by the first eight
/// characters of their id and by kind, but some carry a file or card name, so
/// Settings says so, and a log is worth reading before it is shared.
///
/// Turned on in Settings ▸ General, where it takes effect at once.
/// For one launch without touching the setting:  MIRUME_TRACE=1
/// Writes to ~/Library/Logs/Mirume-trace.log, and to the same name with
/// `-old` for the previous stretch once that reaches `sizeLimit`.
nonisolated enum Trace {
    private static let forcedByEnvironment = ProcessInfo.processInfo.environment["MIRUME_TRACE"] == "1"

    /// Read live rather than once, so the setting needs no relaunch. One
    /// defaults lookup per note, and the notes are not per pixel.
    static var isEnabled: Bool {
        forcedByEnvironment || UserDefaults.standard.bool(forKey: AppSettings.Key.debugLogs)
    }

    static let url = BuildFlavor.logFile("trace")
    private static let previousURL = BuildFlavor.logFile("trace-old")

    /// A setting can stay on for months. Two files of this size is the most
    /// disk it ever costs.
    private static let sizeLimit = 50 * 1024 * 1024

    /// Serial, so lines from every thread land whole and in order.
    private static let queue = DispatchQueue(label: "mirume.trace")
    private static let start = ContinuousClock.now
    /// Touched only on `queue`.
    nonisolated(unsafe) private static var bytesInFile: Int?

    static func note(_ message: @autoclosure () -> String) {
        guard isEnabled else { return }
        let elapsed = (ContinuousClock.now - start) / .milliseconds(1) / 1000
        let line = String(format: "%9.3f  %@\n", elapsed, message())
        queue.async {
            guard let data = line.data(using: .utf8) else { return }
            write(data)
        }
    }

    private static func write(_ data: Data) {
        let fm = FileManager.default
        if bytesInFile == nil {
            // The first line this launch: the elapsed times in every other
            // line count from here, and a log says little without the build.
            let attributes = try? fm.attributesOfItem(atPath: url.path(percentEncoded: false))
            bytesInFile = (attributes?[.size] as? Int) ?? 0
            append(header())
        }
        if let bytes = bytesInFile, bytes > sizeLimit {
            try? fm.removeItem(at: previousURL)
            try? fm.moveItem(at: url, to: previousURL)
            bytesInFile = 0
            append(header())
        }
        append(data)
    }

    private static func append(_ data: Data) {
        if let handle = try? FileHandle(forWritingTo: url) {
            defer { try? handle.close() }
            _ = try? handle.seekToEnd()
            try? handle.write(contentsOf: data)
        } else {
            try? data.write(to: url)
        }
        bytesInFile = (bytesInFile ?? 0) + data.count
    }

    private static func header() -> Data {
        let info = Bundle.main.infoDictionary
        let version = info?["CFBundleShortVersionString"] as? String ?? "?"
        let build = info?["CFBundleVersion"] as? String ?? "?"
        let system = ProcessInfo.processInfo.operatingSystemVersionString
        return Data("--- \(Date().ISO8601Format()) Mirume \(version) (\(build)), \(Bundle.main.bundleIdentifier ?? "?"), macOS \(system)\n".utf8)
    }

    static func ms(since start: ContinuousClock.Instant) -> String {
        String(format: "%.0fms", (ContinuousClock.now - start) / .milliseconds(1))
    }
}
