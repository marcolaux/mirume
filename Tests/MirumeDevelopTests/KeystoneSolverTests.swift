import CoreGraphics
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

@Suite("Keystone solver")
struct KeystoneSolverTests {
    let frame = CGSize(width: 6000, height: 4000)

    /// Lines that are upright in the corrected picture, carried back into the
    /// uncorrected frame through a known keystone: what a user would trace.
    func traced(_ xs: [Double], through keystone: EditRecipe.Keystone) -> [KeystoneSolver.Line] {
        xs.map { x in
            KeystoneSolver.Line(GeometryMath.keystoneUnmap(CGPoint(x: x, y: 0.15), keystone: keystone),
                                GeometryMath.keystoneUnmap(CGPoint(x: x, y: 0.85), keystone: keystone))
        }
    }

    @Test("Two converging verticals recover the vertical keystone", arguments: [30.0, -45, 12])
    func verticals(truth: Double) throws {
        var keystone = EditRecipe.Keystone()
        keystone.vertical = truth
        let solved = try #require(KeystoneSolver.solve(traced([0.25, 0.75], through: keystone), frame: frame))
        #expect(abs(solved.keystone.vertical - truth) < 1, "\(solved)")
        #expect(abs(solved.angle) < 0.2, "\(solved)")
        #expect(solved.keystone.horizontal == 0)
    }

    @Test("One tilted vertical only straightens")
    func oneLine() throws {
        // Bottom 2° to the right of the top: needs an anticlockwise turn,
        // a negative (clockwise-positive) angle.
        let dx = tan(2 * Double.pi / 180) * 0.8 * frame.height / frame.width
        let line = KeystoneSolver.Line(CGPoint(x: 0.5, y: 0.1), CGPoint(x: 0.5 + dx, y: 0.9))
        let solved = try #require(KeystoneSolver.solve([line], frame: frame))
        #expect(solved.keystone.isIdentity)
        #expect(abs(solved.angle + 2) < 0.05, "\(solved)")
    }

    @Test("A level horizontal changes nothing; degenerate lines give no answer")
    func trivial() throws {
        let level = KeystoneSolver.Line(CGPoint(x: 0.1, y: 0.5), CGPoint(x: 0.9, y: 0.5))
        let solved = try #require(KeystoneSolver.solve([level], frame: frame))
        #expect(solved.keystone.isIdentity && abs(solved.angle) < 0.01)
        let dot = KeystoneSolver.Line(CGPoint(x: 0.5, y: 0.5), CGPoint(x: 0.5, y: 0.5))
        #expect(KeystoneSolver.solve([dot], frame: frame) == nil)
    }
}
