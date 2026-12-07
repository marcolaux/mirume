import Foundation

/// A minimal uncompressed 16-bit Bayer DNG, enough for `CIRAWFilter` to
/// decode: a gradient with a faint checker, D65, identity-ish colour matrix.
enum SyntheticDNG {
    static func make(width: Int, height: Int) -> Data {
        precondition(width % 2 == 0 && height % 2 == 0)
        var pixels = Data(count: width * height * 2)
        pixels.withUnsafeMutableBytes { raw in
            let p = raw.bindMemory(to: UInt16.self)
            for y in 0..<height {
                for x in 0..<width {
                    let ramp = 4000 + (x * 30000) / width
                    let checker = ((x / 16 + y / 16) % 2 == 0) ? 3000 : 0
                    // A bright block in the bottom-right corner, a dark one
                    // top-right: where a decode puts them says whether the
                    // frame is the whole picture.
                    let corner = x >= width * 7 / 8
                    let marker = corner && y >= height * 7 / 8 ? 26000 : 0
                    let hole = corner && y < height / 8 ? -3500 : 0
                    p[y * width + x] = UInt16(max(1000, min(ramp + checker + marker + hole, 62000))).littleEndian
                }
            }
        }

        struct Entry { var tag: UInt16; var type: UInt16; var count: UInt32; var value: Data }
        func le16(_ v: UInt16) -> Data { withUnsafeBytes(of: v.littleEndian) { Data($0) } }
        func le32(_ v: UInt32) -> Data { withUnsafeBytes(of: v.littleEndian) { Data($0) } }
        func shorts(_ v: [UInt16]) -> Data { v.reduce(Data()) { $0 + le16($1) } }
        func rationals(_ v: [(Int32, Int32)], signed: Bool) -> Data {
            v.reduce(Data()) { $0 + le32(UInt32(bitPattern: $1.0)) + le32(UInt32(bitPattern: $1.1)) }
        }
        let model = Data("Synthetic Mono\0".utf8)
        // Offsets are filled in once the layout is known.
        let ifdCount = 17
        let ifdSize = 2 + ifdCount * 12 + 4
        let extraStart = 8 + ifdSize
        var extra = Data()
        func place(_ d: Data) -> UInt32 {
            let at = UInt32(extraStart + extra.count)
            extra += d
            if extra.count % 2 == 1 { extra.append(0) }
            return at
        }
        let colorMatrix = place(rationals(
            [(1, 1), (0, 1), (0, 1), (0, 1), (1, 1), (0, 1), (0, 1), (0, 1), (1, 1)], signed: true))
        let neutral = place(rationals([(1, 1), (1, 1), (1, 1)], signed: false))
        let modelAt = place(model)
        let pixelsAt = UInt32(extraStart + extra.count)

        func inline(_ d: Data) -> Data { d + Data(count: 4 - d.count) }
        let entries: [Entry] = [
            .init(tag: 254, type: 4, count: 1, value: le32(0)),
            .init(tag: 256, type: 4, count: 1, value: le32(UInt32(width))),
            .init(tag: 257, type: 4, count: 1, value: le32(UInt32(height))),
            .init(tag: 258, type: 3, count: 1, value: inline(le16(16))),
            .init(tag: 259, type: 3, count: 1, value: inline(le16(1))),
            .init(tag: 262, type: 3, count: 1, value: inline(le16(32803))),
            .init(tag: 273, type: 4, count: 1, value: le32(pixelsAt)),
            .init(tag: 277, type: 3, count: 1, value: inline(le16(1))),
            .init(tag: 278, type: 4, count: 1, value: le32(UInt32(height))),
            .init(tag: 279, type: 4, count: 1, value: le32(UInt32(pixels.count))),
            .init(tag: 33421, type: 3, count: 2, value: shorts([2, 2])),
            .init(tag: 33422, type: 1, count: 4, value: Data([0, 1, 1, 2])),
            .init(tag: 50706, type: 1, count: 4, value: Data([1, 4, 0, 0])),
            .init(tag: 50708, type: 2, count: UInt32(model.count), value: le32(modelAt)),
            .init(tag: 50721, type: 10, count: 9, value: le32(colorMatrix)),
            .init(tag: 50728, type: 5, count: 3, value: le32(neutral)),
            .init(tag: 50778, type: 3, count: 1, value: inline(le16(21))),
        ]
        precondition(entries.count == ifdCount)

        var file = Data("II".utf8) + le16(42) + le32(8)
        file += le16(UInt16(entries.count))
        for e in entries { file += le16(e.tag) + le16(e.type) + le32(e.count) + e.value }
        file += le32(0)
        precondition(file.count == extraStart)
        file += extra
        precondition(file.count == Int(pixelsAt))
        return file + pixels
    }
}
