import AVFoundation
import CoreMedia
import Foundation
import MirumeCore

/// Pass B for clips.
public struct VideoMetadataReader: Sendable {
    public init() {}

    public struct Outcome: Sendable {
        public var metadata: FileMetadata
        public var colorEvidence: ClipColorEvidence?
        /// True when the container carried no creation date and the filesystem
        /// date was used. Very common — most cinema cameras write nothing.
        public var usedFilesystemDate = false
    }

    public func read(url: URL, filesystemDate: Date? = nil) async throws -> Outcome {
        // Precise timing requires scanning the whole file to build an exact
        // sample table. We are showing a duration badge, not cutting a sequence,
        // so approximate timing is correct here and is the difference between
        // one read and a full-file read per clip.
        let asset = AVURLAsset(url: url, options: [
            AVURLAssetPreferPreciseDurationAndTimingKey: false,
        ])

        var metadata = FileMetadata()
        var outcome = Outcome(metadata: metadata)

        let (creationItem, duration, isPlayable) = try await asset.load(
            .creationDate, .duration, .isPlayable
        )
        try Task.checkCancellation()

        metadata.isPlayable = isPlayable
        if duration.isNumeric {
            metadata.durationSeconds = CMTimeGetSeconds(duration)
        }

        if let creationItem, let date = try? await creationItem.load(.dateValue) {
            metadata.captureDate = CaptureDate(date: date, source: .containerMetadata)
        } else if let filesystemDate {
            metadata.captureDate = CaptureDate(date: filesystemDate, source: .filesystemModification)
            outcome.usedFilesystemDate = true
        }

        if let track = try await asset.loadTracks(withMediaType: .video).first {
            try Task.checkCancellation()
            let (descriptions, frameRate, naturalSize) = try await track.load(
                .formatDescriptions, .nominalFrameRate, .naturalSize
            )
            metadata.frameRate = frameRate > 0 ? Double(frameRate) : nil
            metadata.pixelWidth = Int(abs(naturalSize.width))
            metadata.pixelHeight = Int(abs(naturalSize.height))

            if let description = descriptions.first {
                metadata.codecFourCC = Self.fourCCString(
                    CMFormatDescriptionGetMediaSubType(description)
                )
                var evidence = Self.colorEvidence(from: description)
                metadata.bitsPerComponent = evidence.bitsPerComponent
                await Self.addVendorMetadata(from: asset, to: &evidence)
                outcome.colorEvidence = evidence
            }
        }

        outcome.metadata = metadata
        return outcome
    }

    /// The colour facts the format description states about itself.
    ///
    /// Facts only. Every reading of them — "this is log", "this is not" — is
    /// policy and lives in `LogDetector.evaluate`. Ingest reports what the
    /// container says and does not interpret it: the obvious interpretation
    /// ("the transfer function says Rec.709, so this is not log") is wrong on a
    /// large fraction of real log footage, and a conclusion drawn here would be
    /// a second implementation of a policy that must have exactly one.
    static func colorEvidence(from description: CMFormatDescription) -> ClipColorEvidence {
        let extensions = CMFormatDescriptionGetExtensions(description) as? [String: Any] ?? [:]
        func string(_ key: CFString) -> String? { extensions[key as String] as? String }

        return ClipColorEvidence(
            logTransferFunction: string(kCMFormatDescriptionExtension_LogTransferFunction),
            transferFunction: string(kCMFormatDescriptionExtension_TransferFunction),
            colorPrimaries: string(kCMFormatDescriptionExtension_ColorPrimaries),
            ycbcrMatrix: string(kCMFormatDescriptionExtension_YCbCrMatrix),
            bitsPerComponent: extensions[kCMFormatDescriptionExtension_BitsPerComponent as String] as? Int
        )
    }

    /// Make, model, and the vendor atoms that name a gamma outright — DJI's
    /// `udta` `D-Log`, Canon's `CNCV`.
    ///
    /// Matched on what the identifier *contains* rather than an exhaustive list
    /// of keys, because identifiers vary by container and by vendor and a fixed
    /// list would silently miss the next camera. This mirrors the gathering in
    /// `LogDetector.evidence(for:)` deliberately: the two must produce the same
    /// facts for the same clip, or a scan and a viewer would disagree.
    ///
    /// **Not free, and worth it.** Unlike the `colr` triple this is an added
    /// metadata load — on an asset already open, so no reopen, but a real cost
    /// once per clip. It buys the only thing that turns a `colr` mismatch into a
    /// named profile: without make and model there is nothing to guess, so Tier
    /// 0 would settle Apple-tagged clips and little else, and every Sony and
    /// Panasonic clip would still need reopening from the app later — over the
    /// network, one clip at a time.
    static func addVendorMetadata(from asset: AVAsset, to evidence: inout ClipColorEvidence) async {
        var items = (try? await asset.load(.metadata)) ?? []
        for format in (try? await asset.load(.availableMetadataFormats)) ?? [] {
            items += (try? await asset.loadMetadata(for: format)) ?? []
        }
        for item in items {
            guard let value = try? await item.load(.stringValue), !value.isEmpty else { continue }
            let identifier = item.identifier?.rawValue.lowercased() ?? ""
            if identifier.contains("make") { evidence.make = value }
            if identifier.contains("model") { evidence.model = value }
            evidence.metadataStrings.append(value.lowercased())
        }
    }

    static func fourCCString(_ code: FourCharCode) -> String {
        let bytes = [
            UInt8((code >> 24) & 0xFF), UInt8((code >> 16) & 0xFF),
            UInt8((code >> 8) & 0xFF), UInt8(code & 0xFF),
        ]
        let scalars = bytes.map { Character(UnicodeScalar($0)) }
        return String(scalars).trimmingCharacters(in: .whitespacesAndNewlines)
    }
}
