import Foundation

/// Whether a RAW came from a sensor without a colour filter array (Ricoh GR
/// IV Monochrome, Leica Monochrom, Pentax K-3 III Monochrome).
///
/// Such a DNG says so in its own structure, not in its model name: the raw
/// image is `LinearRaw` (PhotometricInterpretation 34892) with one sample per
/// pixel and no CFA pattern, where a Bayer DNG is `CFA` (32803) and a
/// demosaiced linear DNG has three samples. The same rule darktable uses.
/// Read from the TIFF directories alone, a few hundred bytes of the file
/// already in memory; no pixel is touched.
///
/// Measured on eleven GR IV Monochrome DNGs (2026-11-29): IFD0 is a 160×120
/// RGB thumbnail, the raw image is its first SubIFD.
public enum MonochromeSensor {
    public static func isMonochrome(dng data: Data) -> Bool {
        guard let reader = TIFFReader(data) else { return false }
        var pending = [reader.firstDirectory]
        var visited = 0
        // IFD0, its chain, and their SubIFDs; a real DNG has a handful.
        while let offset = pending.popLast(), visited < 16 {
            visited += 1
            guard let directory = reader.directory(at: offset) else { continue }
            if let next = directory.next { pending.append(next) }
            pending.append(contentsOf: directory.subDirectories)
            // The raw image is the one marked as the main image.
            guard directory.subFileType == 0 else { continue }
            if directory.photometric == 34892, directory.samplesPerPixel == 1, !directory.hasCFAPattern {
                return true
            }
        }
        return false
    }

    private struct Directory {
        var subFileType: UInt32 = 0
        var photometric: UInt32?
        var samplesPerPixel: UInt32 = 1
        var hasCFAPattern = false
        var subDirectories: [Int] = []
        var next: Int?
    }

    /// Just enough TIFF: classic (not BigTIFF) directories, SHORT and LONG values.
    private struct TIFFReader {
        let data: Data
        let littleEndian: Bool
        let firstDirectory: Int

        init?(_ data: Data) {
            guard data.count >= 8 else { return nil }
            let a = data[data.startIndex], b = data[data.startIndex + 1]
            if a == 0x49, b == 0x49 { littleEndian = true }
            else if a == 0x4D, b == 0x4D { littleEndian = false }
            else { return nil }
            self.data = data
            guard let magic = Self.read(data, at: 2, size: 2, littleEndian: littleEndian), magic == 42,
                  let first = Self.read(data, at: 4, size: 4, littleEndian: littleEndian) else { return nil }
            firstDirectory = Int(first)
        }

        static func read(_ data: Data, at offset: Int, size: Int, littleEndian: Bool) -> UInt32? {
            guard offset >= 0, size > 0, offset + size <= data.count else { return nil }
            var value: UInt32 = 0
            for i in 0..<size {
                let byte = UInt32(data[data.startIndex + offset + i])
                value |= littleEndian ? byte << (8 * UInt32(i)) : byte << (8 * UInt32(size - 1 - i))
            }
            return value
        }

        func read(at offset: Int, size: Int) -> UInt32? {
            Self.read(data, at: offset, size: size, littleEndian: littleEndian)
        }

        func directory(at offset: Int) -> Directory? {
            guard let count = read(at: offset, size: 2), count > 0, count < 1024 else { return nil }
            var directory = Directory()
            for index in 0..<Int(count) {
                let entry = offset + 2 + index * 12
                guard let tag = read(at: entry, size: 2), let type = read(at: entry + 2, size: 2),
                      let n = read(at: entry + 4, size: 4) else { return nil }
                // SHORT (3) or LONG (4, and IFD 13); anything else is not a tag read here.
                let size = type == 3 ? 2 : (type == 4 || type == 13) ? 4 : 0
                func values() -> [UInt32] {
                    guard size > 0, n > 0, n <= 64 else { return [] }
                    var at = entry + 8
                    if size * Int(n) > 4 {
                        guard let pointer = read(at: entry + 8, size: 4) else { return [] }
                        at = Int(pointer)
                    }
                    return (0..<Int(n)).compactMap { read(at: at + $0 * size, size: size) }
                }
                switch tag {
                case 254: directory.subFileType = values().first ?? 0
                case 262: directory.photometric = values().first
                case 277: directory.samplesPerPixel = values().first ?? 1
                case 330: directory.subDirectories = values().map(Int.init)
                case 33421, 33422: directory.hasCFAPattern = true
                default: break
                }
            }
            if let next = read(at: offset + 2 + Int(count) * 12, size: 4), next != 0 {
                directory.next = Int(next)
            }
            return directory
        }
    }
}
