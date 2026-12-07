import Foundation
import MirumeCore

/// A style as a file, to share between libraries and machines.
///
/// `.mirumestyle`: one style per file, JSON:
/// `{"kind": "style", "name": "Warm Portrait", "recipe": {…}, "version": 1}`,
/// the recipe in its canonical encoding. Reading is tolerant the way the
/// recipe is: a tool this version doesn't know is ignored, a missing kind
/// is a style, and a file that isn't a style at all is refused rather than
/// guessed at.
public enum StyleFile {
    public static let fileExtension = "mirumestyle"
    public static let currentVersion = 1

    public enum Failure: Error, Equatable {
        /// Not JSON, or not an object with a name and a recipe.
        case notAStyle
        case emptyName
    }

    private struct Document: Codable {
        var version: Int?
        var kind: String?
        var name: String
        var recipe: EditRecipe
    }

    /// The file's bytes: stable keys, human-readable.
    public static func encode(_ style: EditStyle) throws -> Data {
        let document = Document(version: currentVersion, kind: style.kind.rawValue, name: style.name,
                                recipe: style.recipe.normalized)
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .prettyPrinted]
        return try encoder.encode(document)
    }

    /// A style from file bytes. The result has a fresh id: importing the same
    /// file twice yields two styles, not one overwritten.
    public static func decode(_ data: Data) throws -> EditStyle {
        guard let document = try? JSONDecoder().decode(Document.self, from: data) else { throw Failure.notAStyle }
        let name = document.name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else { throw Failure.emptyName }
        let kind = document.kind.flatMap(EditStyle.Kind.init(rawValue:)) ?? .style
        return EditStyle(name: name, kind: kind, recipe: document.recipe.normalized)
    }

    /// `name`, or `name 2`, `name 3`… when `taken` already has it.
    public static func uniqueName(_ name: String, among taken: Set<String>) -> String {
        guard taken.contains(name) else { return name }
        var number = 2
        while taken.contains("\(name) \(number)") { number += 1 }
        return "\(name) \(number)"
    }

    /// A file name for a style: its name with path characters replaced.
    public static func fileName(for style: EditStyle) -> String {
        let cleaned = style.name.map { "/:\\".contains($0) ? "-" : String($0) }.joined()
            .trimmingCharacters(in: .whitespacesAndNewlines)
        return (cleaned.isEmpty ? "Style" : cleaned) + "." + fileExtension
    }
}
