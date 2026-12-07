import CoreImage
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

@Suite("Zone display")
struct ZoneDisplayTests {
    let helper = DetailOpticsTests()

    @Test("Eleven equal zones of display luminance, named 0 to X")
    func zones() {
        #expect(DevelopEngine.zone(forDisplayLuminance: 0) == 0)
        #expect(DevelopEngine.zone(forDisplayLuminance: 0.0908) == 0)
        #expect(DevelopEngine.zone(forDisplayLuminance: 0.0910) == 1)
        #expect(DevelopEngine.zone(forDisplayLuminance: 0.5) == 5)
        #expect(DevelopEngine.zone(forDisplayLuminance: 1) == 10)
        #expect(DevelopEngine.zone(forDisplayLuminance: 7) == 10 && DevelopEngine.zone(forDisplayLuminance: -1) == 0)
        #expect(DevelopEngine.zoneName(0) == "0" && DevelopEngine.zoneName(5) == "V" && DevelopEngine.zoneName(10) == "X")
        for zone in 0..<DevelopEngine.zoneCount {
            #expect(DevelopEngine.zone(forDisplayLuminance: DevelopEngine.displayLuminance(ofZone: zone)) == zone)
        }
    }

    @Test("Only the chosen zones are hatched, and only in stripes")
    func hatching() {
        // A ramp across the width: column x is level x.
        let ramp = helper.make(256, 32) { x, _ in
            let l = StructureTests.linear(Double(x))
            return SIMD3(l, l, l)
        }
        let plain = helper.read(ramp)
        func changed(_ p: DetailOpticsTests.Pixels, _ x: Int) -> Int {
            (0..<32).filter { abs(p[x, $0].x - plain[x, $0].x) > 0.02 || abs(p[x, $0].x - p[x, $0].z) > 0.02 }.count
        }
        let marked = helper.read(helper.engine.zoneDisplay(ramp, zones: [5, 9], stripe: 8))
        for x in stride(from: 2, to: 256, by: 5) {
            let zone = DevelopEngine.zone(forDisplayLuminance: Double(x) / 255)
            // Not at a zone's very border, where the encode's rounding decides.
            let edge = (Double(x) / 255 * 11).truncatingRemainder(dividingBy: 1)
            guard edge > 0.1, edge < 0.9 else { continue }
            if zone == 5 || zone == 9 {
                // Half the column, as stripes: neither none nor all.
                #expect((10...22).contains(changed(marked, x)), "level \(x), zone \(zone): \(changed(marked, x)) of 32 marked")
            } else {
                #expect(changed(marked, x) == 0, "level \(x), zone \(zone) was marked")
            }
        }
        // Nothing chosen, or zones that do not exist: the picture itself.
        let none = helper.read(helper.engine.zoneDisplay(ramp, zones: [], stripe: 8))
        let bogus = helper.read(helper.engine.zoneDisplay(ramp, zones: [11, -1, 40], stripe: 8))
        for x in stride(from: 0, to: 256, by: 17) { #expect(changed(none, x) == 0 && changed(bogus, x) == 0) }
        // Black and white have their zones too.
        let ends = helper.read(helper.engine.zoneDisplay(ramp, zones: [0, 10], stripe: 8))
        #expect(changed(ends, 3) > 8 && changed(ends, 252) > 8 && changed(ends, 128) == 0)
    }
}
