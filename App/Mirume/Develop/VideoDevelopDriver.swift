import AVFoundation
import MirumeCore
import MirumeDB
import MirumeDevelop
import MirumeMedia
import Observation

/// Keeps a playing clip's composition in step with its recipe.
///
/// The composition reads its recipe from a box, so a look change (exposure,
/// curves…) reaches the next frame by itself; this only has to push the box,
/// ask a paused clip for a fresh frame, and rebuild the composition when the
/// *framing* changes, because that sets its render size. Nothing here writes a
/// file, and a clip's recipe is the same recipe a still has, stored the same
/// way; the player just ignores the groups a clip can't take
/// (`EditRecipe.videoSubset`).
@MainActor
final class VideoDevelopDriver {
    private let viewer: ViewerModel
    private let box = VideoRecipeBox()
    /// One engine for every composition this clip builds, wired to the shared
    /// catalog so a LUT in the recipe plays in video as it shows in stills.
    private let engine = DevelopEngine(luts: LUTCatalog.shared)

    private var target: Asset?
    private var recipe = EditRecipe()
    private var lastSubset = EditRecipe()
    private var isEditing = false

    /// What the composition on the item was built for.
    private struct Signature: Equatable {
        var id: AssetID
        var framing: EditRecipe.Geometry?
        var log: Int?
    }

    private var built: Signature?
    private var building: Signature?
    private var buildTask: Task<Void, Never>?
    private var observing = false

    init(viewer: ViewerModel) {
        self.viewer = viewer
    }

    /// Called whenever the target, its recipe or the Edit panel's state
    /// changes. Cheap for a look change: a box write and a frame request.
    func update(target: Asset?, recipe: EditRecipe, isEditing: Bool, force: Bool = false) {
        // Fast exit when neither old nor new target is a video and nothing is built.
        if !force, target?.kind != .video, self.target?.kind != .video, built == nil, building == nil {
            self.target = target
            self.isEditing = isEditing
            return
        }
        // The model calls this on every library change as well; only a
        // different clip, recipe or panel state is news.
        if !force, target?.id == self.target?.id, recipe == self.recipe, isEditing == self.isEditing { return }
        let targetChanged = target?.id != self.target?.id
        let editingChanged = isEditing != self.isEditing
        self.target = target
        self.recipe = recipe
        self.isEditing = isEditing
        guard let target, target.kind == .video else {
            lastSubset = EditRecipe()
            clear()
            return
        }
        let subset = recipe.videoSubset
        if !force, !targetChanged, !editingChanged, subset == lastSubset, built?.id == target.id {
            return
        }
        if targetChanged || subset != lastSubset {
            lastSubset = subset
            box.set(subset)
        }
        observeLog()

        // A composition is worth having once there is something to develop,
        // or the panel is open and the first slider move should not wait for
        // one to be built. Until then the clip plays as it always did.
        guard isEditing || subset != EditRecipe() else {
            if built?.id == target.id { viewer.playback.refreshFrame() }
            return
        }
        // The log correction is part of the composition, and the treatment
        // arrives after the clip does: building before it would flash the
        // uncorrected clip.
        guard let treatment = viewer.logTreatment else { return }
        // Always the clip's correction: whether a frame gets it is the
        // recipe's choice (or, on automatic, the viewer switch's), read per
        // frame from the box.
        box.setViewerCorrects(viewer.appliesLogCorrection)
        let log = treatment.correction
        let wanted = Signature(id: target.id, framing: Self.framing(of: subset.geometry), log: log?.hashValue)

        if wanted == built {
            viewer.playback.refreshFrame()
        } else if wanted != building {
            build(wanted, log: log, for: target)
        }
    }

    /// The part of the geometry that changes the render size.
    private static func framing(of geometry: EditRecipe.Geometry?) -> EditRecipe.Geometry? {
        guard var geometry else { return nil }
        geometry.flipHorizontal = false
        geometry.flipVertical = false
        return geometry
    }

    private func build(_ signature: Signature, log: LogCorrection?, for target: Asset) {
        building = signature
        buildTask?.cancel()
        let delay: Duration = built?.id == target.id ? .milliseconds(250) : .zero
        let asset = viewer.asset(for: target)
        let box = self.box
        let engine = self.engine
        buildTask = Task { [weak self] in
            if delay > .zero { try? await Task.sleep(for: delay) }
            guard !Task.isCancelled else { return }
            let composition = try? await VideoDevelop.composition(for: asset, log: log, box: box, engine: engine)
            guard let self, !Task.isCancelled, self.building == signature else { return }
            self.building = nil
            guard let composition, self.target?.id == signature.id else { return }
            self.built = signature
            self.viewer.setDevelopComposition(composition, for: signature.id)
        }
    }

    /// Back to the clip's own playback: not a video, or no clip.
    private func clear() {
        buildTask?.cancel()
        building = nil
        guard built != nil else { return }
        built = nil
        viewer.setDevelopComposition(nil, for: nil)
    }

    /// The log treatment resolves after the clip loads, and the user can
    /// switch the correction off; both change what the composition contains.
    private func observeLog() {
        guard !observing else { return }
        observing = true
        withObservationTracking {
            _ = viewer.logTreatment?.correction
            _ = viewer.appliesLogCorrection
        } onChange: { [weak self] in
            Task { @MainActor in
                guard let self else { return }
                self.observing = false
                guard self.target?.kind == .video else { return }
                self.update(target: self.target, recipe: self.recipe, isEditing: self.isEditing, force: true)
            }
        }
    }
}
