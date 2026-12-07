import CoreGraphics
import Testing
import MirumeDevelop

@Suite("Histogram and Navigator layout")
struct EditOverviewLayoutTests {
    @Test("Open together, the two columns are one height")
    func together() throws {
        let layout = EditOverviewLayout(histogramOpen: true, navigatorOpen: true)
        let histogram = try #require(layout.histogramHeight)
        let canvas = try #require(layout.navigatorCanvasHeight)
        #expect(histogram + EditOverviewLayout.zoneStripGap + EditOverviewLayout.zoneStripHeight
            == canvas + EditOverviewLayout.navigatorControlsHeight)
    }

    @Test("The histogram alone keeps the height it always had")
    func histogramAlone() {
        let layout = EditOverviewLayout(histogramOpen: true, navigatorOpen: false)
        #expect(layout.histogramHeight == 70)
        #expect(layout.navigatorCanvasHeight == nil)
    }

    @Test("The Navigator alone keeps the height it always had")
    func navigatorAlone() {
        let layout = EditOverviewLayout(histogramOpen: false, navigatorOpen: true)
        #expect(layout.histogramHeight == nil)
        #expect(layout.navigatorCanvasHeight == 96)
    }

    @Test("Both folded takes no body at all")
    func neither() {
        let layout = EditOverviewLayout(histogramOpen: false, navigatorOpen: false)
        #expect(layout.histogramHeight == nil)
        #expect(layout.navigatorCanvasHeight == nil)
    }
}
