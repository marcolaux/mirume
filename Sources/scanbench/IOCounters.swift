import Darwin
import Foundation

/// Bytes this process pulled off local storage, from `proc_pid_rusage`.
///
/// **This does not see SMB traffic.** Network filesystem I/O is done by the
/// kernel on the mount's behalf and is not attributed to the calling process,
/// so on a NAS this counter stays near zero however much data crosses the wire.
/// That is what `InterfaceCounters` is for.
struct DiskIOSample: Sendable {
    var bytesRead: UInt64
    var bytesWritten: UInt64

    static func now() -> DiskIOSample? {
        var info = rusage_info_v4()
        let rc = withUnsafeMutablePointer(to: &info) { pointer -> Int32 in
            pointer.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) {
                proc_pid_rusage(getpid(), RUSAGE_INFO_V4, $0)
            }
        }
        guard rc == 0 else { return nil }
        return DiskIOSample(
            bytesRead: info.ri_diskio_bytesread,
            bytesWritten: info.ri_diskio_byteswritten
        )
    }

    func delta(since start: DiskIOSample) -> DiskIOSample {
        DiskIOSample(
            bytesRead: bytesRead &- start.bytesRead,
            bytesWritten: bytesWritten &- start.bytesWritten
        )
    }
}

/// Per-interface byte counters from `netstat -ibn`.
///
/// This is the number that actually answers "how much did this key set pull off
/// the NAS": SMB bytes show up on the interface even though they never appear in
/// the process's own I/O counters. It is machine-wide, so a run wants an
/// otherwise quiet network to be trustworthy — the report says so.
struct InterfaceCounters: Sendable {
    var bytesIn: [String: UInt64] = [:]
    var bytesOut: [String: UInt64] = [:]

    static func now() -> InterfaceCounters? {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/sbin/netstat")
        process.arguments = ["-ibn"]
        let pipe = Pipe()
        process.standardOutput = pipe
        process.standardError = FileHandle.nullDevice
        do { try process.run() } catch { return nil }
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        guard let text = String(data: data, encoding: .utf8) else { return nil }

        var counters = InterfaceCounters()
        for line in text.split(separator: "\n").dropFirst() {
            let fields = line.split(separator: " ", omittingEmptySubsequences: true)
            // Name Mtu Network Address Ipkts Ierrs Ibytes Opkts Oerrs Obytes …
            guard fields.count >= 10 else { continue }
            let name = String(fields[0])
            // netstat repeats an interface once per address family with the same
            // counters; the first row is enough.
            guard counters.bytesIn[name] == nil else { continue }
            guard let ibytes = UInt64(fields[6]), let obytes = UInt64(fields[9]) else { continue }
            counters.bytesIn[name] = ibytes
            counters.bytesOut[name] = obytes
        }
        return counters.bytesIn.isEmpty ? nil : counters
    }

    /// Interfaces that moved meaningfully between two samples, loopback aside.
    func delta(since start: InterfaceCounters, minimumBytes: UInt64 = 64 * 1024) -> [(name: String, bytesIn: UInt64, bytesOut: UInt64)] {
        bytesIn.keys.sorted().compactMap { name in
            guard !name.hasPrefix("lo"), let before = start.bytesIn[name] else { return nil }
            let inDelta = (bytesIn[name] ?? 0) &- before
            let outDelta = (bytesOut[name] ?? 0) &- (start.bytesOut[name] ?? 0)
            guard inDelta >= minimumBytes else { return nil }
            return (name, inDelta, outDelta)
        }
    }
}

func formatBytes(_ bytes: UInt64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"]
    var value = Double(bytes)
    var unit = 0
    while value >= 1024, unit < units.count - 1 { value /= 1024; unit += 1 }
    return unit == 0 ? "\(bytes) B" : String(format: "%.1f %@", value, units[unit])
}
