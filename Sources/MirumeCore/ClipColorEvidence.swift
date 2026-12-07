import Foundation

/// The colour facts a clip's format description states about itself.
///
/// **Facts, never conclusions.** Pass B can fill this for free — it is already
/// parsing the format description for duration and creation date — and a scan
/// that fills it lets most clips be settled without anything reopening the file.
/// What it must not do is decide: every conclusion drawn from these fields,
/// positive *or* negative, is policy, and policy has exactly one implementation
/// (`LogDetector.evaluate` in `MirumeMedia`).
///
/// The distinction is not pedantry. The obvious negative — "the transfer
/// function says Rec.709, so this is not log" — is wrong often enough to be
/// dangerous: Sony, Panasonic and Canon routinely tag log footage that way, and
/// a 709 transfer paired with wide primaries is in fact the *strongest positive*
/// signal available. A conclusion drawn in the wrong module would mark real log
/// footage as ordinary and store a verdict that stops anything looking again.
///
/// Every field is independently optional. Fill what the file states and leave
/// the rest nil; absence is treated as absence, never as evidence.
public struct ClipColorEvidence: Sendable, Equatable, Codable {
    /// `kCMFormatDescriptionExtension_LogTransferFunction`. Present only for
    /// Apple Log and Apple Log 2, and a certainty when it is.
    public var logTransferFunction: String?
    /// The `colr` atom's transfer function and primaries, as their raw
    /// `kCMFormatDescription*` string values.
    ///
    /// Raw strings rather than an enum, so that this type — and therefore
    /// `MirumeCore` — needs no CoreMedia import. The comparisons against
    /// those constants live in `MirumeMedia`, where the framework that
    /// defines them is already in scope, and where a constant can never be
    /// mistyped into a Swift literal.
    public var transferFunction: String?
    public var colorPrimaries: String?
    public var ycbcrMatrix: String?
    public var bitsPerComponent: Int?
    public var make: String?
    public var model: String?
    /// Every string-valued metadata item, lowercased — where DJI's `udta` gamma
    /// name and Canon's `CNCV` live.
    public var metadataStrings: [String]

    public init(
        logTransferFunction: String? = nil,
        transferFunction: String? = nil,
        colorPrimaries: String? = nil,
        ycbcrMatrix: String? = nil,
        bitsPerComponent: Int? = nil,
        make: String? = nil,
        model: String? = nil,
        metadataStrings: [String] = []
    ) {
        self.logTransferFunction = logTransferFunction
        self.transferFunction = transferFunction
        self.colorPrimaries = colorPrimaries
        self.ycbcrMatrix = ycbcrMatrix
        self.bitsPerComponent = bitsPerComponent
        self.make = make
        self.model = model
        self.metadataStrings = metadataStrings
    }

    public var isTenBitOrDeeper: Bool { (bitsPerComponent ?? 8) >= 10 }

    /// Make and model together, lowercased, for matching a body to the log it
    /// shoots.
    public var vendor: String {
        ((make ?? "") + " " + (model ?? "")).lowercased()
    }

    /// Whether anything was actually gathered. An empty structure means Pass B
    /// has not run or the clip has no video track — not that the clip is plain.
    public var isEmpty: Bool {
        self == ClipColorEvidence()
    }
}
