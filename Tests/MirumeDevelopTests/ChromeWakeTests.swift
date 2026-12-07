import Testing
import MirumeDevelop

@Suite("On-picture chrome wake")
struct ChromeWakeTests {
    private func input(
        region: ChromeWakeRegion,
        tool: Bool = false,
        painting: Bool = false,
        cropping: Bool = false,
        resizing: Bool = false
    ) -> ChromeWakeInput {
        ChromeWakeInput(
            region: region,
            toolEngaged: tool,
            isPainting: painting,
            isCropping: cropping,
            isResizing: resizing
        )
    }

    @Test("A picture move wakes")
    func pictureWakes() {
        // Every input the rule has left is set in the other tests; here just
        // the plain case.
        #expect(ChromeWake.decide(input(region: .picture)).mayWake)
        #expect(!ChromeWake.decide(input(region: .picture)).mustHide)
        // A still, not a clip: revealed chrome times out.
        #expect(!ChromeWake.holdsWhilePaused(isVideo: false, isPlaying: false, over: .picture))
    }

    @Test("Panel, filmstrip, title band and outside moves never wake")
    func otherRegionsStayQuiet() {
        for region in ChromeWakeRegion.allCases where region != .picture {
            let decision = ChromeWake.decide(input(region: region))
            #expect(!decision.mayWake, "\(region) woke the chrome")
            #expect(!decision.mustHide) // they must not *take* chrome away either
        }
    }

    @Test("Each way a tool takes the mouse suppresses, on its own")
    func toolsSuppress() {
        // The app maps its tool enum to `toolEngaged`, so a true here stands
        // for every tool; the other two can arise on their own (a stroke
        // between tool changes, a crop gesture mid-entry).
        for editing in [
            (tool: true, painting: false, cropping: false),
            (tool: false, painting: true, cropping: false),
            (tool: false, painting: false, cropping: true),
        ] {
            let decision = ChromeWake.decide(input(
                region: .picture,
                tool: editing.tool,
                painting: editing.painting,
                cropping: editing.cropping))
            #expect(!decision.mayWake)
            #expect(decision.mustHide, "\(editing) did not hide what is already up")
        }
    }

    @Test("Edit state wins over the picture, and a resize never wakes")
    func editAndResize() {
        // Editing during a live resize is both; taking the mouse still wins,
        // because hidden is what a tool needs.
        #expect(ChromeWake.decide(input(region: .picture, tool: true,
                                        resizing: true)).mustHide)
        #expect(!ChromeWake.decide(input(region: .picture, tool: false,
                                         resizing: true)).mayWake)
        #expect(!ChromeWake.decide(input(region: .picture, tool: false,
                                         resizing: true)).mustHide)
    }

    @Test("A paused clip keeps its transport; a playing one loses it")
    func pausedHolds() {
        #expect(ChromeWake.holdsWhilePaused(isVideo: true, isPlaying: false, over: .picture))
        #expect(!ChromeWake.holdsWhilePaused(isVideo: true, isPlaying: true, over: .picture))
        #expect(!ChromeWake.holdsWhilePaused(isVideo: false, isPlaying: true, over: .picture))
        #expect(!ChromeWake.holdsWhilePaused(isVideo: false, isPlaying: false, over: .picture))
    }

    @Test("A paused hold stands only under the picture")
    func pausedHoldIsRegional() {
        // The transport is the picture's chrome; working the strip, the
        // panel or the band is not what the hold was keeping it up for —
        // the viewer there hears the ordinary countdown resuming.
        for region in ChromeWakeRegion.allCases where region != .picture {
            #expect(!ChromeWake.holdsWhilePaused(isVideo: true, isPlaying: false, over: region),
                    "\(region) held a paused clip's transport")
        }
    }

    @Test("A standing hold's countdown arms once the pointer leaves the picture")
    func pausedCountdownArmsForEveryWayOfLeaving() {
        // The shape of the reviewed scenario, reduced to the flag the
        // viewer's ledger keeps: reveal, pause, reveal — the hold stands,
        // and now any move that is not the picture's resumes the countdown,
        // wherever the pointer went.
        for region in ChromeWakeRegion.allCases where region != .picture {
            #expect(ChromeWake.pausedCountdownArms(
                holdStanding: true, isVideo: true, isPlaying: false, over: region),
                "\(region) left a standing hold's countdown unarmed")
        }
        // Still over the picture is the one thing that keeps it.
        #expect(!ChromeWake.pausedCountdownArms(
            holdStanding: true, isVideo: true, isPlaying: false, over: .picture))
    }

    @Test("The countdown arms nothing when no hold is standing")
    func pausedCountdownNeedsAHold() {
        // The bug this pins: `idle`'s nil-ness said "hold standing" and
        // nothing ever earned that back, so *any* earlier reveal would have
        // kept a dead hold alive forever. Standing or paused or still, the
        // ledger says no — no arm.
        #expect(!ChromeWake.pausedCountdownArms(
            holdStanding: false, isVideo: true, isPlaying: false, over: .filmstrip))
        #expect(!ChromeWake.pausedCountdownArms(
            holdStanding: true, isVideo: true, isPlaying: true, over: .filmstrip))
        #expect(!ChromeWake.pausedCountdownArms(
            holdStanding: true, isVideo: false, isPlaying: false, over: .filmstrip))
    }
}