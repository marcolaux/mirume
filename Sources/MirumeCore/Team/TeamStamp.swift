import Foundation

/// A hybrid logical clock reading: the order every team device agrees on
/// (docs/TEAM-SYNC.md, "Operations").
///
/// Wall-clock milliseconds first, so "later" means what a person means by it
/// when the clocks are roughly right; a counter for several changes within one
/// millisecond and to carry causality when a clock lags behind one it has
/// heard from; the device id last, so two devices never produce equal stamps.
///
/// The text form sorts like the value — fixed-width decimal milliseconds,
/// fixed-width hex counter, then the device — so the database can compare
/// stamps as strings.
public struct TeamStamp: Sendable, Hashable, Comparable, Codable, CustomStringConvertible {
    public var wallMilliseconds: Int64
    public var counter: Int
    public var device: TeamDeviceID

    public static let maxCounter = 0xFFFF

    public init(wallMilliseconds: Int64, counter: Int = 0, device: TeamDeviceID) {
        self.wallMilliseconds = max(0, wallMilliseconds)
        self.counter = min(max(0, counter), Self.maxCounter)
        self.device = device
    }

    /// The stamp a value made at `date` gets when it is first published: what
    /// joining a team uses for what this library already held.
    public init(date: Date, device: TeamDeviceID) {
        self.init(wallMilliseconds: Int64((date.timeIntervalSince1970 * 1000).rounded(.down)), device: device)
    }

    public static func < (lhs: TeamStamp, rhs: TeamStamp) -> Bool {
        if lhs.wallMilliseconds != rhs.wallMilliseconds { return lhs.wallMilliseconds < rhs.wallMilliseconds }
        if lhs.counter != rhs.counter { return lhs.counter < rhs.counter }
        return lhs.device.rawValue < rhs.device.rawValue
    }

    /// `0001765540000123-0000-d-5b1e…`
    public var description: String {
        let wall = String(wallMilliseconds)
        let counterHex = String(counter, radix: 16)
        return String(repeating: "0", count: max(0, 16 - wall.count)) + wall
            + "-" + String(repeating: "0", count: max(0, 4 - counterHex.count)) + counterHex
            + "-" + device.rawValue
    }

    public init?(_ text: String) {
        let parts = text.split(separator: "-", maxSplits: 2, omittingEmptySubsequences: false)
        guard parts.count == 3,
              parts[0].count == 16, let wall = Int64(parts[0]),
              parts[1].count == 4, let counter = Int(parts[1], radix: 16),
              !parts[2].isEmpty
        else { return nil }
        self.init(wallMilliseconds: wall, counter: counter, device: TeamDeviceID(rawValue: String(parts[2])))
    }

    public init(from decoder: any Decoder) throws {
        let text = try decoder.singleValueContainer().decode(String.self)
        guard let stamp = TeamStamp(text) else {
            throw DecodingError.dataCorrupted(.init(codingPath: decoder.codingPath, debugDescription: "not a team stamp: \(text)"))
        }
        self = stamp
    }

    public func encode(to encoder: any Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(description)
    }
}

/// One device's hybrid logical clock. A value, so the database can keep it in
/// the same transaction as the changes it stamps.
public struct TeamClock: Sendable, Hashable {
    public private(set) var wallMilliseconds: Int64
    public private(set) var counter: Int
    public let device: TeamDeviceID

    public init(device: TeamDeviceID, wallMilliseconds: Int64 = 0, counter: Int = 0) {
        self.device = device
        self.wallMilliseconds = wallMilliseconds
        self.counter = counter
    }

    /// The stamp for a change made now.
    public mutating func tick(now: Date) -> TeamStamp {
        let physical = Self.milliseconds(now)
        if physical > wallMilliseconds {
            wallMilliseconds = physical
            counter = 0
        } else {
            advanceCounter()
        }
        return TeamStamp(wallMilliseconds: wallMilliseconds, counter: counter, device: device)
    }

    /// Takes in a stamp heard from another device, so the next local change
    /// orders after it even when this machine's clock is behind.
    public mutating func receive(_ stamp: TeamStamp, now: Date) {
        let physical = Self.milliseconds(now)
        let wall = max(wallMilliseconds, stamp.wallMilliseconds, physical)
        if wall == wallMilliseconds, wall == stamp.wallMilliseconds {
            counter = max(counter, stamp.counter)
            advanceCounter()
        } else if wall == wallMilliseconds {
            advanceCounter()
        } else if wall == stamp.wallMilliseconds {
            wallMilliseconds = wall
            counter = stamp.counter
            advanceCounter()
        } else {
            wallMilliseconds = wall
            counter = 0
        }
    }

    private mutating func advanceCounter() {
        if counter >= TeamStamp.maxCounter {
            wallMilliseconds += 1
            counter = 0
        } else {
            counter += 1
        }
    }

    static func milliseconds(_ date: Date) -> Int64 {
        Int64((date.timeIntervalSince1970 * 1000).rounded(.down))
    }
}
