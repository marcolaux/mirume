import AVFoundation
import AppKit
import SwiftUI

/// One `AVPlayer`, reused for every clip.
///
/// Allocating a player per clip is what makes arrowing through a folder of video
/// stutter and leak decoders; the plan asks for a small pool, and one instance
/// is the low end of it. Replacing the item on the existing player also makes
/// "arrowing away stops audio instantly" trivially true — there is only ever one
/// thing that can be audible.
@MainActor
@Observable
final class VideoPlaybackController {
    @ObservationIgnored let player = AVPlayer()
    @ObservationIgnored private(set) var currentURL: URL?
    /// Observed stand-in for `currentURL`, which is deliberately not: the
    /// controls need to know *whether* a clip is loaded, and reading an
    /// ignored property from a view body only works by accident.
    private(set) var hasItem = false
    /// Held so that a composition arriving *after* the clip started playing
    /// replaces the item rather than being dropped: detection is async, and on a
    /// NAS it can easily land a beat behind the first frame.
    @ObservationIgnored private(set) var currentComposition: AVVideoComposition?

    // MARK: - What the controls read
    //
    // Observed rather than polled: a scrubber that redraws on a timer redraws
    // when nothing has moved, and a paused clip should cost nothing at all.

    private(set) var isPlaying = false
    private(set) var currentTime: Double = 0
    /// Zero until the asset reports one. Unplayable and still-loading clips both
    /// look like this, and a scrubber over an unknown duration is meaningless,
    /// so the controls hide the track rather than draw a lying one.
    private(set) var duration: Double = 0
    /// Rate the user asked for, which is not `player.rate` — that drops to zero
    /// on a stall. `1` is normal, `2`/`4`/`8` shuttle, negative is reverse.
    private(set) var shuttleRate: Float = 1

    /// The clip that AVFoundation said cannot play — an offline share, a
    /// broken header, a codec it refuses. Nil while it loads or plays. Its
    /// URL rather than a flag, so the viewer can tell it belongs to the
    /// frame on screen; `stop()` and every `load` clear it.
    private(set) var failedURL: URL?

    /// True while a drag owns the playhead. Ticks are ignored for its duration,
    /// or the knob fights the player over where it is.
    private var isScrubbing = false
    /// The clip ran out and paused there (`actionAtItemEnd = .pause`). Play
    /// starts it over from the top, the way every player does; anything that
    /// moves the playhead first clears it, so a clip walked back with `J` or
    /// the scrubber plays on from where it was put.
    @ObservationIgnored private var reachedEnd = false
    @ObservationIgnored private var timeObserver: Any?
    @ObservationIgnored private var endObserver: (any NSObjectProtocol)?
    /// The current item's `status`, watched for `.failed`. Replaced with the
    /// item, so a late answer about the last clip has nothing to land on.
    @ObservationIgnored private var statusObservation: NSKeyValueObservation?

    init() {
        player.actionAtItemEnd = .pause
        // The viewer decides when sound starts; nothing plays until navigation
        // settles, so autoplay-on-load would defeat the debounce entirely.
        player.automaticallyWaitsToMinimizeStalling = true
    }

    /// Registers the observers. Paired with `invalidate()` by the viewer's
    /// appear/disappear, so a controller that outlives one viewing session —
    /// it is owned by the model — costs nothing between sessions.
    func activate() {
        guard timeObserver == nil else { return }
        // 0.1s: fine enough that the playhead does not visibly step, coarse
        // enough that it is not a per-frame main-thread wake-up. The observer
        // is already delivered on the main queue, so no hop is needed.
        timeObserver = player.addPeriodicTimeObserver(
            forInterval: CMTime(seconds: 0.1, preferredTimescale: 600), queue: .main
        ) { [weak self] time in
            MainActor.assumeIsolated { self?.tick(time) }
        }
        // `actionAtItemEnd = .pause` stops the clip without a rate change we
        // would otherwise see: without this the controls stay hidden on a
        // finished clip, showing a playhead parked at the end and no way back.
        // Scoped to our own player's item, not every player in the process.
        endObserver = NotificationCenter.default.addObserver(
            forName: AVPlayerItem.didPlayToEndTimeNotification, object: nil, queue: .main
        ) { [weak self] note in
            // Compared by identity only, and pulled out before the hop: the
            // notification is not `Sendable`, and the item pointer is all
            // that is needed to tell our player's clip from any other.
            let finished = ObjectIdentifier(note.object as AnyObject)
            MainActor.assumeIsolated {
                guard let self, let current = self.player.currentItem,
                      ObjectIdentifier(current) == finished else { return }
                self.isPlaying = false
                self.reachedEnd = true
            }
        }
    }

    /// Torn down explicitly rather than in `deinit`: both observers belong to
    /// the player, which is main-actor state, and a nonisolated `deinit` cannot
    /// touch it. The viewer calls this when it closes.
    func invalidate() {
        if let timeObserver { player.removeTimeObserver(timeObserver) }
        timeObserver = nil
        if let endObserver { NotificationCenter.default.removeObserver(endObserver) }
        endObserver = nil
    }

    private func tick(_ time: CMTime) {
        if duration == 0, let itemDuration = player.currentItem?.duration,
           itemDuration.isNumeric, itemDuration.seconds.isFinite {
            duration = itemDuration.seconds
        }
        guard !isScrubbing else { return }
        currentTime = time.seconds.isFinite ? time.seconds : 0
        isPlaying = player.timeControlStatus == .playing
    }

    /// - Parameter composition: the log correction, when the clip has one. It is
    ///   the same object the grid's poster frame goes through, so a corrected
    ///   clip looks identical in both — which is the whole reason there is one
    ///   correction object rather than two code paths.
    /// - Parameter asset: created and kept by the viewer, and shared with
    ///   whatever built `composition`. Letting `AVPlayerItem` mint its own from
    ///   a URL meant the file's tracks were loaded twice per clip.
    func load(_ asset: AVURLAsset, muted: Bool, composition: AVVideoComposition? = nil) {
        guard currentURL != asset.url || currentComposition !== composition else { return }
        stop()
        // `stop()` cleared `failedURL` and `reachedEnd`: a fresh item is
        // owed a fresh verdict.
        currentURL = asset.url
        hasItem = true
        currentComposition = composition
        let item = AVPlayerItem(asset: asset)
        // Set before the item ever reaches the player, so a corrected clip is
        // corrected from its first frame. Attaching it afterwards needs a seek
        // to take effect, and that seek re-buffers everything already fetched.
        item.videoComposition = composition
        watchStatus(of: item, url: asset.url)
        player.replaceCurrentItem(with: item)
        player.isMuted = muted
        // Seeded from the asset when it is already known, so the scrubber has a
        // track to draw on the first frame rather than appearing a beat later.
        duration = item.duration.isNumeric ? item.duration.seconds : 0
        currentTime = 0
    }

    /// Answers `.failed` on the item, on the main actor, and only while that
    /// item is still the player's: the observation is replaced on every load
    /// and dropped on `stop()`, and the identity test covers a change already
    /// in flight when that happened.
    private func watchStatus(of item: AVPlayerItem, url: URL) {
        statusObservation = item.observe(\.status, options: [.initial, .new]) { [weak self] observed, _ in
            guard observed.status == .failed else { return }
            let failed = ObjectIdentifier(observed)
            Task { @MainActor [weak self] in
                guard let self, let current = self.player.currentItem,
                      ObjectIdentifier(current) == failed else { return }
                self.failedURL = url
                self.isPlaying = false
                self.shuttleRate = 1
            }
        }
    }

    func play(muted: Bool) {
        // A clip that cannot play has nothing to start; claiming it plays
        // would put up a pause button over a poster frame.
        guard failedURL == nil else { return }
        player.isMuted = muted
        shuttleRate = 1
        if reachedEnd {
            reachedEnd = false
            player.seek(to: CMTime.zero)
            currentTime = 0
        }
        player.play()
        isPlaying = true
    }

    func pause() {
        player.pause()
        shuttleRate = 1
        isPlaying = false
    }

    func togglePlayback(muted: Bool) {
        if isPlaying {
            pause()
        } else {
            play(muted: muted)
        }
    }

    // MARK: - Shuttle and scrub

    /// `J`/`L`: 1×, 2×, 4×, 8× in the named direction, and pressing the
    /// opposite key steps back down through the ladder before reversing — the
    /// editorial behaviour the plan's key map asks for.
    func shuttle(forward: Bool) {
        guard let item = player.currentItem else { return }
        reachedEnd = false
        let target: Float = forward ? 1 : -1
        if shuttleRate.sign != target.sign || !isPlaying {
            shuttleRate = target
        } else {
            shuttleRate = min(abs(shuttleRate) * 2, 8) * target
        }
        // A rate the item cannot honour silently drops to zero while the
        // controls say 8×. Long-GOP clips streamed off a NAS routinely cannot
        // play in reverse; ask before pretending.
        let supported = shuttleRate < 0
            ? (abs(shuttleRate) > 1 ? item.canPlayFastReverse : item.canPlayReverse)
            : (abs(shuttleRate) > 1 ? item.canPlayFastForward : true)
        guard supported else {
            shuttleRate = 1
            return
        }
        player.rate = shuttleRate
        isPlaying = true
    }

    /// One frame either way. Falls back to a twenty-fifth of a second when the
    /// track will not say what its frame rate is, which is better than refusing
    /// to step at all.
    func step(frames: Int) {
        guard let item = player.currentItem else { return }
        pause()
        reachedEnd = false
        if item.canStepForward, item.canStepBackward {
            item.step(byCount: frames)
        } else {
            let nominal = item.tracks.first?.currentVideoFrameRate ?? 0
            let frameDuration = nominal > 0 ? 1 / Double(nominal) : 1.0 / 25
            seek(to: currentTime + Double(frames) * frameDuration, precise: true)
        }
        currentTime = item.currentTime().seconds
    }

    private var refreshPending = false

    /// Makes a paused clip show its composition's current output. The
    /// composition reads its recipe live, but a paused frame is cached: a
    /// zero-distance seek to the same time does not re-run it (measured),
    /// assigning the item's composition again does, without a seek. At most
    /// one assignment per 30 ms, whatever the slider rate.
    func refreshFrame() {
        guard !isPlaying, !refreshPending, player.currentItem != nil else { return }
        refreshPending = true
        Task { @MainActor [weak self] in
            try? await Task.sleep(for: .milliseconds(30))
            guard let self else { return }
            self.refreshPending = false
            guard !self.isPlaying, let item = self.player.currentItem else { return }
            item.videoComposition = self.currentComposition
        }
    }

    /// Swaps a correction onto the clip that is *already playing*.
    ///
    /// Detection is async and on a NAS the composition can land seconds after
    /// the first frame. Rebuilding the player item at that point — which is
    /// what routing this through `load` did — threw away a loaded, buffered
    /// clip and started the network read again from zero, so a log clip took
    /// those seconds twice and appeared not to be ready to play. Setting the
    /// composition on the live item keeps every byte already fetched.
    ///
    /// - Returns: false when there is no item to apply it to, so the caller can
    ///   fall back to a full load.
    @discardableResult
    func applyComposition(_ composition: AVVideoComposition?) -> Bool {
        guard let item = player.currentItem else { return false }
        guard currentComposition !== composition else { return true }
        currentComposition = composition

        // Read *before* anything moves. `currentTime()` is a sample of a clock
        // that is still running: taken after the swap, or relied on to still be
        // true when the seek is set up, it is already behind by however long
        // that took — which is why the clip came back a moment earlier than it
        // went away.
        let resumeAt = player.currentTime()
        let wasPlaying = isPlaying
        let wantedRate = shuttleRate

        // Stopped for the duration of the swap, deliberately. A zero-tolerance
        // seek on long-GOP footage decodes from the previous keyframe, and over
        // a NAS that is a real read; doing it under a running clock left the
        // player somewhere between playing and stalled, which is the state that
        // took two presses of Space to leave — the first one only cancelling a
        // `isPlaying` that was already wrong.
        player.pause()
        item.videoComposition = composition
        // A composition swapped in mid-playback does not take effect until the
        // pipeline is nudged (PLAN.md, "parameter changes need a NEW
        // composition + seek nudge"). This seek is that nudge and the restore
        // of position in one, which is why it is exact rather than cheap.
        player.seek(to: resumeAt, toleranceBefore: .zero, toleranceAfter: .zero) { [weak self] finished in
            // The callback arrives on whatever queue `AVPlayer` chooses, and
            // everything it touches is main-actor state.
            Task { @MainActor [weak self] in
                guard let self, finished, wasPlaying else { return }
                // The rate the *user* asked for, not `player.rate`, which is
                // zero right now because we just paused — and which drops to
                // zero on a stall anyway. Restoring it this way keeps a shuttle
                // shuttling across the switch instead of dropping to 1×.
                self.player.rate = wantedRate
                self.isPlaying = true
            }
        }
        return true
    }

    /// `,`/`.` and `⌘←`/`⌘→`: jump either way through the clip.
    ///
    /// Five seconds, or a tenth of a short clip — a fixed jump would take a
    /// four-second take from its head to its end in one press, which is not a
    /// review of anything.
    ///
    /// Approximate rather than exact, for the reason `seek` gives: an exact
    /// position costs a decode from the previous keyframe, and on a NAS that
    /// is a real read for a spot the user is about to move past again.
    /// Skimming a clip is looking for roughly where something happens.
    func skip(backward: Bool) {
        guard duration > 0 else { return }
        let interval = min(5, max(0.5, duration / 10))
        seek(to: currentTime + (backward ? -interval : interval), precise: false)
    }

    func beginScrubbing() { isScrubbing = true }

    /// - Parameter precise: zero tolerance costs a real seek on a NAS, so a
    ///   drag in progress asks for approximate frames and only the release
    ///   pays for the exact one.
    func seek(to seconds: Double, precise: Bool) {
        guard duration > 0 else { return }
        let clamped = min(max(seconds, 0), duration)
        reachedEnd = false
        currentTime = clamped
        let time = CMTime(seconds: clamped, preferredTimescale: 600)
        let tolerance = precise ? CMTime.zero : CMTime(seconds: 0.25, preferredTimescale: 600)
        player.seek(to: time, toleranceBefore: tolerance, toleranceAfter: tolerance)
    }

    func endScrubbing(at seconds: Double) {
        seek(to: seconds, precise: true)
        isScrubbing = false
    }

    /// Called before the next item is shown, never after: two clips must never
    /// be audible at once, including across the visual cross-fade.
    func stop() {
        player.pause()
        statusObservation = nil
        player.replaceCurrentItem(with: nil)
        currentURL = nil
        hasItem = false
        failedURL = nil
        reachedEnd = false
        currentComposition = nil
        isPlaying = false
        isScrubbing = false
        currentTime = 0
        duration = 0
        shuttleRate = 1
    }

    /// The level, kept across clips. `AVPlayer.volume` is per player and this
    /// viewer has one, so it survives navigation for free — it is set on load
    /// as well so a clip that arrives after a change does not start at the old
    /// level for the instant before the next update lands.
    func setVolume(_ volume: Double) {
        player.volume = Float(min(max(volume, 0), 1))
    }

    func setMuted(_ muted: Bool) {
        player.isMuted = muted
    }
}
