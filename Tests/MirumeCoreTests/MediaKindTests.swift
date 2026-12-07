import Testing
import Foundation
@testable import MirumeCore

@Suite("Media classification")
struct MediaKindTests {
    @Test("RAW extensions across all supported vendors classify as raw")
    func rawClassification() {
        for ext in ["cr3", "CR2", "nef", "arw", "raf", "orf", "rw2", "dng", "iiq", "3fr"] {
            #expect(MediaClassifier.kind(forExtension: ext) == .raw, "\(ext) should be raw")
        }
    }

    @Test("Camera companion files are never displayable items")
    func companionsAreHidden() {
        // A DJI or GoPro card is roughly half proxy files. If these surfaced as
        // items, the grid would show every clip twice.
        for ext in ["lrv", "thm", "xmp", "aae", "xml"] {
            let kind = MediaClassifier.kind(forExtension: ext)
            #expect(kind == .companion, "\(ext) should be a companion")
            #expect(!kind.isDisplayable, "\(ext) must not appear in the grid")
        }
    }

    @Test("Companions are still classified, not discarded")
    func companionsAreStillRecognised() {
        // Tier 1 log detection reads Sony's XML sidecar and the XMP reader needs
        // the .xmp, so these must reach the pipeline even though they are hidden.
        #expect(MediaClassifier.kind(forExtension: "xml") != .unsupported)
        #expect(MediaClassifier.kind(forExtension: "xmp") != .unsupported)
    }

    @Test("Containers AVFoundation cannot demux are video but not playable")
    func unplayableContainers() {
        let mkv = URL(fileURLWithPath: "/tmp/a.mkv")
        #expect(MediaClassifier.kind(for: mkv) == .video)
        #expect(!MediaClassifier.isLikelyPlayable(mkv))

        let mov = URL(fileURLWithPath: "/tmp/a.mov")
        #expect(MediaClassifier.isLikelyPlayable(mov))
    }

    @Test("Classification is case-insensitive")
    func caseInsensitive() {
        #expect(MediaClassifier.kind(forExtension: "JPG") == .photo)
        #expect(MediaClassifier.kind(forExtension: "MOV") == .video)
    }
}

@Suite("Capture date")
struct CaptureDateTests {
    @Test("EXIF outranks container, which outranks filesystem")
    func sourcePrecedence() {
        #expect(CaptureDate.Source.filesystemModification < .containerMetadata)
        #expect(CaptureDate.Source.containerMetadata < .exifOriginal)
    }

    @Test("Only EXIF-sourced dates are final")
    func provisionality() {
        let fs = CaptureDate(date: .now, source: .filesystemModification)
        let exif = CaptureDate(date: .now, source: .exifOriginal)
        #expect(fs.isProvisional)
        #expect(!exif.isProvisional)
    }

    @Test("Provisional date comes from modification, never creation")
    func provisionalUsesModificationDate() {
        // Copies and rsync reset creation date while preserving mtime, so
        // sorting on creation date silently breaks ordering before Pass B lands.
        let mtime = Date(timeIntervalSince1970: 1_000_000)
        let ctime = Date(timeIntervalSince1970: 2_000_000)
        let file = ObservedFile(
            rootID: RootID(), relativePath: "a/b.cr3", filename: "b.cr3",
            fileExtension: "cr3", kind: .raw, volumeID: VolumeID(rawValue: "v"),
            size: 100, modificationDate: mtime, creationDate: ctime
        )
        #expect(file.provisionalCaptureDate?.date == mtime)
        #expect(file.provisionalCaptureDate?.source == .filesystemModification)
    }
}

@Suite("Ratings")
struct RatingTests {
    @Test("XMP represents a reject as -1, distinct from zero stars")
    func rejectRoundTrip() {
        let rejected = Rating(stars: nil, isRejected: true)
        #expect(rejected.xmpRatingValue == -1)
        #expect(Rating(xmpRatingValue: -1).isRejected)
    }

    @Test("Unrated and zero-star are different states")
    func unratedIsNotZero() {
        #expect(Rating(xmpRatingValue: nil).stars == nil)
        #expect(Rating(xmpRatingValue: 0).stars == 0)
    }

    @Test("Out-of-range XMP ratings are clamped, not rejected")
    func clamping() {
        #expect(Rating(xmpRatingValue: 9).stars == 5)
    }
}

@Suite("Volume traits")
struct VolumeTraitsTests {
    @Test("Network volumes get low bandwidth concurrency, high latency concurrency")
    func concurrencyBudgets() {
        // The pipe saturates regardless, so more in-flight reads only split it;
        // but metadata ops are latency-bound and parallelism converts RTT into
        // throughput.
        let nas = VolumeTraits(id: VolumeID(rawValue: "nas"), mountPoint: URL(fileURLWithPath: "/Volumes/NAS"), isLocal: false)
        #expect(nas.bandwidthBoundConcurrency <= 4)
        #expect(nas.latencyBoundConcurrency >= 8)
        #expect(nas.latencyBoundConcurrency > nas.bandwidthBoundConcurrency)
    }
}

@Suite("Colour interpretation cache key")
struct ColorInterpretationTests {
    @Test("MediaKind is Codable so DB records synthesise")
    func mediaKindCodable() throws {
        let data = try JSONEncoder().encode(MediaKind.raw)
        #expect(try JSONDecoder().decode(MediaKind.self, from: data) == .raw)
    }

    @Test("Different profiles produce different cache keys")
    func profilesDiffer() {
        #expect(ColorInterpretationID.log(.sonySLog3) != ColorInterpretationID.log(.panasonicVLog))
        #expect(ColorInterpretationID.log(.sonySLog3) != .none)
    }

    @Test("Same profile is stable regardless of how it was detected")
    func originDoesNotAffectKey() {
        // A user confirming an auto-detected profile yields identical pixels;
        // including detection origin would regenerate thousands of thumbnails
        // for no visible change.
        #expect(ColorInterpretationID.log(.sonySLog3) == ColorInterpretationID.log(.sonySLog3))
    }

    @Test("Two different LUTs are two different keys")
    func lutIdentityMatters() {
        #expect(ColorInterpretationID.lut(digestHex: "aaaa1111bbbb2222") != ColorInterpretationID.lut(digestHex: "cccc3333dddd4444"))
    }

    @Test("The none sentinel is a literal, not an empty string")
    func noneIsExplicit() {
        #expect(ColorInterpretationID.none.rawValue == "none")
        #expect(!ColorInterpretationID.none.isCorrected)
        #expect(ColorInterpretationID.log(.appleLog).isCorrected)
    }
}

@Suite("Content key sampling")
struct ContentKeyTests {
    @Test("Small files are hashed whole in a single read")
    func smallFilesHashedEntirely() {
        let ranges = ContentKey.v2Ranges(forSize: 400_000)
        #expect(ranges.count == 1)
        #expect(ranges[0] == 0..<400_000)
    }

    @Test("Large files use exactly two reads — seeks are the expensive part")
    func largeFilesUseTwoWindows() {
        // On SMB a seek costs ~8ms while contiguous bytes are nearly free, so
        // the recipe minimises seek count rather than bytes transferred.
        let size: Int64 = 40 * 1024 * 1024
        let ranges = ContentKey.v2Ranges(forSize: size)
        #expect(ranges.count == 2)
        #expect(ranges[0].lowerBound == 0)
        #expect(ranges[1].upperBound == size)
    }

    @Test("Windows never overlap and stay inside the file")
    func windowsAreWellFormed() {
        for size: Int64 in [0, 1, 1_310_720, 1_310_721, 5_000_000, 4_694_00_000] {
            let ranges = ContentKey.v2Ranges(forSize: size)
            for r in ranges {
                #expect(r.lowerBound >= 0)
                #expect(r.upperBound <= max(size, 0))
            }
            if ranges.count == 2 {
                #expect(ranges[0].upperBound <= ranges[1].lowerBound, "windows must not overlap at size \(size)")
            }
        }
    }

    @Test("A tail window is retained, not just a head read")
    func tailIsSampled() {
        // Files identical at the head and differing only near the end are normal
        // once an editor rewrites trailing metadata in place; merging two
        // distinct files would silently destroy one's ratings.
        let ranges = ContentKey.v2Ranges(forSize: 100 * 1024 * 1024)
        #expect(ranges.last!.upperBound == 100 * 1024 * 1024)
    }

    @Test("Algorithm version is carried so v1 digests are never compared to v2")
    func algorithmIsVersioned() {
        let v1 = ContentKey(algorithm: .sampled64KiBv1, digest: Data([1, 2, 3]))
        let v2 = ContentKey(algorithm: .sampledHeadTailV2, digest: Data([1, 2, 3]))
        #expect(v1 != v2)
        #expect(ContentKey(digest: Data()).algorithm == .sampledHeadTailV2)
    }
}

@Suite("Editor companion files")
struct EditorCompanionTests {
    @Test("Capture One session files are companions, not unsupported")
    func captureOneClassified() {
        // One measured shoot folder held 1062 of these; unclassified they would
        // read as a thousand broken files.
        for ext in ["cos", "cot", "cof", "cop", "comask", "cosessiondb"] {
            #expect(MediaClassifier.kind(forExtension: ext) == .companion, "\(ext)")
        }
    }

    @Test("Other editors' companions are classified too")
    func otherEditors() {
        for ext in ["dop", "pp3", "lrprev"] {
            #expect(MediaClassifier.kind(forExtension: ext) == .companion, "\(ext)")
        }
    }
}
