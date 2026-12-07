// The on-picture chrome's wake rule (the app's ViewerView). The app
// classifies a pointer movement's window region and the state it happens in;
// this file alone decides what that movement is allowed to do to the chrome,
// and the app applies the answer. The app has no test target, which is why
// the rule lives here beside `DocumentSizing` and `FrameFollow` — the same
// arrangement about a different sort of geometry.

/// Which part of the window one pointer movement happened over.
public enum ChromeWakeRegion: Sendable, Equatable, Hashable, CaseIterable {
    /// Over the picture itself — the only place movement may wake the chrome.
    case picture
    /// Over the metadata panel, pinned or peeked.
    case inspector
    /// Over the film strip, pinned or peeked, at any edge it may sit.
    case filmstrip
    /// In the title-bar band, above the content, where the traffic lights
    /// live. The band has its own rules — it keeps the traffic lights and the
    /// cursor alive — and is not an answer to what is over the picture.
    case titleStrip
    /// Off this window's content entirely, or not yet classified.
    case outside
}

/// The state one pointer movement happens in, as the rule reads it.
public struct ChromeWakeInput: Sendable, Equatable {
    public var region: ChromeWakeRegion
    /// An on-canvas tool owns the mouse: crop, keystone, mask, white-balance
    /// eyedropper, pick range — anything but the none tool.
    public var toolEngaged: Bool
    /// A brush stroke or gradient is being dragged onto the picture right now.
    public var isPainting: Bool
    /// A crop drag or handle grip is under way.
    public var isCropping: Bool
    /// The window is being live-resized (true for the whole drag). Nothing
    /// should appear over the frame mid-drag: the picture is moving under the
    /// pointer through no gesture of its own.
    public var isResizing: Bool

    public init(region: ChromeWakeRegion,
                toolEngaged: Bool,
                isPainting: Bool = false,
                isCropping: Bool = false,
                isResizing: Bool = false) {
        self.region = region
        self.toolEngaged = toolEngaged
        self.isPainting = isPainting
        self.isCropping = isCropping
        self.isResizing = isResizing
    }
}

/// What one pointer movement may do to the chrome laid over the picture.
public struct ChromeWakeDecision: Sendable, Equatable {
    /// The movement may summon the chrome.
    public var mayWake: Bool
    /// Anything already visible must come down at once. A tool took the
    /// mouse, and controls that take clicks while somebody crops or paints
    /// are taking clicks meant for the frame — the bug this gate exists for.
    public var mustHide: Bool

    public init(mayWake: Bool, mustHide: Bool) {
        self.mayWake = mayWake
        self.mustHide = mustHide
    }
}

public enum ChromeWake {
    /// The rule. Edit state first, whichever region: a tool that owns the
    /// mouse is louder than anything the pointer's position says, and a move
    /// over the picture mid-crop must not resummon what entering the tool
    /// took away. Then the region: only the picture asks; the panels, the
    /// strip, the title band and the void each have their own ways of being
    /// useful, and the chrome over the picture is not one of them.
    public static func decide(_ input: ChromeWakeInput) -> ChromeWakeDecision {
        if input.toolEngaged || input.isPainting || input.isCropping {
            return ChromeWakeDecision(mayWake: false, mustHide: true)
        }
        if input.isResizing {
            return ChromeWakeDecision(mayWake: false, mustHide: false)
        }
        switch input.region {
        case .picture:
            return ChromeWakeDecision(mayWake: true, mustHide: false)
        case .inspector, .filmstrip, .titleStrip, .outside:
            return ChromeWakeDecision(mayWake: false, mustHide: false)
        }
    }

    /// How long revealed chrome stays without another move, which is not a
    /// question about this movement but about what is on screen: a paused
    /// clip keeps its transport — the pointer summoned it and `space` is
    /// still the way to work it — while a playing one's must leave, because a
    /// bar over moving footage is exactly what the user put it away to
    /// escape.
    ///
    /// The hold is a paused clip's prerogative, and a regional one: it stands
    /// only while the pointer works the *picture* that summoned the
    /// transport. Culling in the strip with the transport still up is not the
    /// thing the hold was keeping chrome alive for — the strip's moves are
    /// not the transport's business, and the viewer hears "not the picture"
    /// as the ordinary countdown resuming.
    public static func holdsWhilePaused(isVideo: Bool, isPlaying: Bool,
                                        over region: ChromeWakeRegion) -> Bool {
        isVideo && !isPlaying && region == .picture
    }

    /// Whether the countdown the hold displaced now resumes: only when a hold
    /// in fact stands, only for a paused clip, and only when the pointer has
    /// stopped working the picture.
    ///
    /// `holdStanding` is the viewer's ledger, not a derivation — whether the
    /// last reveal granted a hold is state the app keeps, and the setting of
    /// it is not this function's question. Re-testing is-video and paused
    /// *is* its question: a hold's standing outlives nothing, and the clip's
    /// state at the move's moment is what the transport is standing for. The
    /// nil-region and unmeasured-viewport moves arrive here through the
    /// viewer's `.outside`, as not-the-picture as any other.
    public static func pausedCountdownArms(
        holdStanding: Bool, isVideo: Bool, isPlaying: Bool,
        over region: ChromeWakeRegion) -> Bool {
        guard holdStanding, isVideo, !isPlaying else { return false }
        return region != .picture
    }
}