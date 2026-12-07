import Foundation
import Testing
import MirumeDevelop

@Suite("Slider text")
struct SliderTextTests {
    let english = Locale(identifier: "en_US")
    let german = Locale(identifier: "de_DE")

    @Test("What the formatter wrote reads back as the same number")
    func roundTrips() {
        for locale in [english, german, Locale(identifier: "fr_FR"), Locale(identifier: "de_CH"), Locale(identifier: "sv_SE")] {
            for (value, places) in [(5500.0, 0), (15000.0, 0), (2000.0, 0), (-0.35, 2), (1.5, 1), (-100.0, 0), (0.0, 1), (1234.5, 1)] {
                let text = value.formatted(.number.precision(.fractionLength(places)).locale(locale))
                #expect(SliderText.value(text, locale: locale) == value, "\(text) in \(locale.identifier)")
            }
        }
    }

    @Test("Either decimal mark is taken, whatever the Mac is set to")
    func eitherDecimalMark() {
        #expect(SliderText.value("0,5", locale: english) == 0.5)
        #expect(SliderText.value("0.5", locale: german) == 0.5)
        #expect(SliderText.value("-1,25", locale: english) == -1.25)
        #expect(SliderText.value("1.5", locale: german) == 1.5)
        #expect(SliderText.value("0.500", locale: german) == 0.5)
        #expect(SliderText.value(".5", locale: german) == 0.5)
    }

    @Test("A thousands separator is not a decimal")
    func thousands() {
        #expect(SliderText.value("5,500", locale: english) == 5500)
        #expect(SliderText.value("5.500", locale: german) == 5500)
        #expect(SliderText.value("1,234.5", locale: english) == 1234.5)
        #expect(SliderText.value("1.234,5", locale: german) == 1234.5)
        #expect(SliderText.value("12,345,678", locale: english) == 12_345_678)
        #expect(SliderText.value("5 500", locale: german) == 5500)
    }

    @Test("What is not a number is nil")
    func rejects() {
        #expect(SliderText.value("", locale: english) == nil)
        #expect(SliderText.value("warm", locale: english) == nil)
        #expect(SliderText.value("1.2.3,4,5", locale: english) == nil)
        #expect(SliderText.value("nan", locale: english) == nil)
    }
}
