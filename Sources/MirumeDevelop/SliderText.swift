import Foundation

/// Reading a number back out of a slider's text field.
///
/// The field shows what a number formatter wrote, "5,500" or "5.500" for a
/// colour temperature, and takes what a person types, who may use either
/// decimal mark whatever the Mac is set to. Reading "5,500" as 5.5 put the
/// white balance at its 2000 K floor on a click in and out of the field.
public enum SliderText {
    /// The number `text` means, or nil when it is not one.
    ///
    /// With both marks present the last one is the decimal. A lone mark is
    /// the locale's decimal when it is that character. Otherwise it is a
    /// thousands separator only where it reads as one — exactly three digits
    /// after it and something other than zero before — and a decimal typed
    /// from habit everywhere else: "5.500" is 5500 in German, "0.5" is a half.
    public static func value(_ text: String, locale: Locale = .current) -> Double? {
        var cleaned = text.replacingOccurrences(of: "\u{2212}", with: "-")
        cleaned.removeAll { $0.isWhitespace || $0 == "'" || $0 == "\u{2019}" }
        guard !cleaned.isEmpty else { return nil }

        let dots = cleaned.count(where: { $0 == "." })
        let commas = cleaned.count(where: { $0 == "," })
        let decimal: Character?
        if dots > 0, commas > 0 {
            decimal = cleaned.lastIndex(of: ".").flatMap { dot in
                cleaned.lastIndex(of: ",").map { dot > $0 ? "." : "," }
            }
        } else if dots + commas == 1 {
            let mark: Character = dots == 1 ? "." : ","
            if String(mark) == (locale.decimalSeparator ?? ".") {
                decimal = mark
            } else {
                let parts = cleaned.split(separator: mark, omittingEmptySubsequences: false)
                let whole = parts.first.map { $0.filter(\.isNumber) } ?? ""
                let groups = parts.count == 2 && parts[1].count == 3 && whole.contains { $0 != "0" }
                decimal = groups ? nil : mark
            }
        } else {
            // None, or one mark several times over: "1,234,567".
            decimal = nil
        }

        var normalized = ""
        for character in cleaned {
            switch character {
            case ".", ",":
                if character == decimal { normalized.append(".") }
            default:
                normalized.append(character)
            }
        }
        // With both marks, only the last of the decimal's kind is the decimal.
        guard normalized.count(where: { $0 == "." }) <= 1 else { return nil }
        guard let value = Double(normalized), value.isFinite else { return nil }
        return value
    }
}
