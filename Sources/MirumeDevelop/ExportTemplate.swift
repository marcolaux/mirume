import Foundation

/// The tokens an export's file name and subfolder are written with.
///
/// - `{name}`: the original's name without its extension (a virtual copy's
///   carries `_copyN`).
/// - `{preset}`: the preset's file tag (`web`, `full-85`).
/// - `{date}`, `{year}`, `{month}`: the capture date, in the Mac's time zone
///   as the grid shows it; `undated` when the file has none.
/// - `{today}`: the day of the export.
/// - `{counter}`: the photo's position in this export, from 001, the same in
///   every preset.
public enum ExportTemplate {
    public struct Values: Sendable {
        public var name: String
        public var preset: String
        public var captureDate: Date?
        public var today: Date
        public var counter: Int

        public init(name: String, preset: String = "", captureDate: Date? = nil, today: Date = Date(),
                    counter: Int = 1) {
            self.name = name
            self.preset = preset
            self.captureDate = captureDate
            self.today = today
            self.counter = counter
        }
    }

    public static let nameTokens = ["{name}", "{preset}", "{date}", "{counter}"]
    public static let folderTokens = ["{date}", "{year}", "{month}", "{today}", "{preset}"]

    /// A file name without extension. Separators become dashes, leading dots
    /// go (no hidden files), and an empty result falls back to the name.
    public static func expandName(_ template: String, _ values: Values) -> String {
        let result = component(substitute(template, values))
        return result.isEmpty ? component(values.name) : result
    }

    /// Why a subfolder template can't be used, for the editor to say inline.
    public enum FolderProblem: Sendable, Equatable {
        /// Starts with `/`: a subfolder is always inside its base.
        case absolute
        /// A `..` or `.` part: it would leave the base or mean nothing.
        case relativeStep
        /// `a//b`: a folder without a name.
        case emptyPart
    }

    public static func problem(inFolder template: String) -> FolderProblem? {
        let trimmed = template.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        if trimmed.hasPrefix("/") || trimmed.hasPrefix("~") { return .absolute }
        var parts = trimmed.components(separatedBy: "/")
        if parts.last?.isEmpty == true { parts.removeLast() }   // a trailing slash is harmless
        for part in parts {
            let name = part.trimmingCharacters(in: .whitespaces)
            if name.isEmpty { return .emptyPart }
            if name == ".." || name == "." { return .relativeStep }
        }
        return nil
    }

    /// The subfolder's path components, expanded and made safe; empty for no
    /// subfolder, nil when the template has a `problem(inFolder:)`.
    public static func expandFolder(_ template: String, _ values: Values) -> [String]? {
        guard problem(inFolder: template) == nil else { return nil }
        let trimmed = template.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return [] }
        return trimmed.components(separatedBy: "/")
            .filter { !$0.isEmpty }
            .map { part in
                let expanded = component(substitute(part, values))
                return expanded.isEmpty ? "_" : expanded
            }
    }

    // MARK: - Pieces

    private static func substitute(_ template: String, _ values: Values) -> String {
        let capture = values.captureDate.map(parts(of:))
        let today = parts(of: values.today)
        return template
            .replacingOccurrences(of: "{name}", with: values.name)
            .replacingOccurrences(of: "{preset}", with: values.preset)
            .replacingOccurrences(of: "{date}", with: capture?.day ?? "undated")
            .replacingOccurrences(of: "{year}", with: capture?.year ?? "undated")
            .replacingOccurrences(of: "{month}", with: capture?.month ?? "undated")
            .replacingOccurrences(of: "{today}", with: today.day)
            .replacingOccurrences(of: "{counter}", with: String(format: "%03d", values.counter))
    }

    /// One path component: no separators, no leading dots, no outer spaces.
    private static func component(_ text: String) -> String {
        var result = String(text.map { $0 == "/" || $0 == ":" ? "-" : $0 })
        result = result.trimmingCharacters(in: .whitespacesAndNewlines)
        while result.hasPrefix(".") { result.removeFirst() }
        return result.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private static func parts(of date: Date) -> (day: String, year: String, month: String) {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = .current
        let c = calendar.dateComponents([.year, .month, .day], from: date)
        let year = String(format: "%04d", c.year ?? 0), month = String(format: "%02d", c.month ?? 0)
        return ("\(year)-\(month)-" + String(format: "%02d", c.day ?? 0), year, month)
    }

    /// A tag as the user typed it, made safe for a file or folder name (no
    /// separators, no leading dots) but otherwise kept: `IG_web` stays.
    public static func cleanTag(_ text: String) -> String {
        component(text)
    }

    /// A file-name-safe tag made from a preset's name: lower-case ASCII
    /// letters and digits joined by dashes ("Full 85%" → `full-85`).
    public static func tag(from name: String) -> String {
        // ICU's Latin-ASCII spells ß as ss and æ as ae, where stripping
        // diacritics would leave them out.
        let folded = name.applyingTransform(StringTransform("Any-Latin; Latin-ASCII"), reverse: false) ?? name
        var result = ""
        var pendingDash = false
        for scalar in folded.lowercased().unicodeScalars {
            if scalar.isASCII, CharacterSet.alphanumerics.contains(scalar) {
                if pendingDash, !result.isEmpty { result.append("-") }
                result.unicodeScalars.append(scalar)
                pendingDash = false
            } else {
                pendingDash = true
            }
        }
        return result.isEmpty ? "export" : result
    }
}

extension ExportOptions {
    /// The file name (without extension) a template yields. See
    /// `ExportTemplate.expandName`, which this keeps the old spelling of.
    public static func expand(template: String, name: String, date: Date?, counter: Int) -> String {
        ExportTemplate.expandName(template, .init(name: name, captureDate: date, counter: counter))
    }
}
