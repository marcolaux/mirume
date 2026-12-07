import AppKit
import CoreGraphics
import CoreImage
import Foundation
import ImageIO
import MirumeCore
import MirumeDB
import MirumeDevelop
import MirumeIngest
import UniformTypeIdentifiers

/// Match a Look (docs/MATCH-LOOK-PLAN.md): drops/pastes/picks a reference
/// photograph, runs the local 1.27 MB Candidate 2B v3 model on-device, and
/// presents three selectable Takes (*Balanced (Editable)*, *Balanced + LUT*,
/// *Expressive + LUT*) as live canvas previews.
///
/// Only when the user clicks **Apply** is the chosen Take committed to the
/// photo's `EditRecipe` (as one undo step) and saved to `library.sqlite`; the
/// unchosen Takes are discarded. Clicking **Discard** or navigating to another
/// photo drops the proposal with zero DB writes and zero undo entries.
extension DevelopModel {
    /// An in-flight match computation.
    struct MatchRun: Equatable {
        var name: String
        var target: AssetID
    }

    /// An uncommitted 3-Take proposal held in memory until the user commits
    /// one Take or discards all three.
    struct MatchProposalState {
        let targetID: AssetID
        let proposal: LookMatchProposal
        var selectedTake: LookMatchTakeKind
        /// Live 240 px preview thumbnails of the current photo in each Take.
        var takeThumbnails: [LookMatchTakeKind: CGImage]

        var selectedRecipe: EditRecipe? {
            proposal.take(selectedTake)?.recipe
        }
    }

    /// Most recently committed Match a Look on the current photo, hydrated from
    /// `recipe.lookMatchProvenance` and `ReferenceLookStore`'s applied-match
    /// cache so the card and its "Save to Looks" button survive photo switches
    /// and app restarts (including `.balancedEdit`, which has no `recipe.lookMatch`).
    struct AppliedMatchState {
        let provenanceID: UUID
        let targetID: AssetID
        let referenceName: String
        let take: LookMatchTakeKind
        var referenceImage: CGImage?
        var referenceProfile: LookMatchReferenceProfile?
        var savedID: UUID?
        var isSaving: Bool = false
    }

    /// Live preview recipe while the user compares the 3 Takes (nil otherwise).
    var matchPreviewRecipe: EditRecipe? {
        guard let state = matchProposal, state.targetID == target?.id else { return nil }
        return state.selectedRecipe
    }

    /// The Edit face can take a reference for the photo it edits.
    var canTakeReference: Bool {
        target != nil && !isVideo && isEditFaceShown && !isMonochromeSensor && canEditTarget
    }

    /// ⌘V's validation: true when the clipboard holds a picture or image file.
    var canPasteReference: Bool {
        guard canTakeReference else { return false }
        let pasteboard = NSPasteboard.general
        if pasteboard.changeCount == clipboardChangeCount { return clipboardHasPicture }
        return pasteboard.availableType(from: [.fileURL] + Self.imageDataTypes) != nil
    }

    /// Privacy-safe clipboard type check (uses `detectedMetadata`, never reads
    /// pasteboard contents until the user explicitly pastes).
    func refreshClipboard() async {
        let pasteboard = NSPasteboard.general
        let count = pasteboard.changeCount
        guard count != clipboardChangeCount else { return }
        clipboardChangeCount = count
        let hasPicture: Bool
        if pasteboard.availableType(from: [.fileURL]) != nil {
            let metadata = try? await pasteboard.detectedMetadata(for: [\.contentType])
            hasPicture = metadata?.contentType?.conforms(to: .image) ?? false
        } else {
            hasPicture = pasteboard.availableType(from: Self.imageDataTypes) != nil
        }
        guard clipboardChangeCount == count else { return }
        clipboardHasPicture = hasPicture
    }

    // MARK: - Starting a match

    /// Opens a standard macOS open panel to choose a reference image file.
    func chooseReferenceFile() {
        guard canTakeReference else { return }
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.image]
        panel.allowsMultipleSelection = false
        panel.canChooseDirectories = false
        panel.prompt = String(localized: "Use as Reference")
        panel.title = String(localized: "Choose Reference Image")
        guard panel.runModal() == .OK, let url = panel.url else { return }
        takeReference(fromFile: url)
    }

    /// An image file dropped or chosen as the reference.
    func takeReference(fromFile url: URL) {
        guard let id = target?.id, Self.isImageFile(url) else {
            NSSound.beep()
            return
        }
        let name = url.deletingPathExtension().lastPathComponent
        startMatch(named: name, for: id) {
            await Self.decodeImage(fileURL: url)
        }
    }

    /// Raw image bytes dropped or pasted (e.g. screenshot or browser image).
    func takeReference(fromData data: Data) {
        guard let id = target?.id else {
            NSSound.beep()
            return
        }
        let name = String(localized: "Pasted Image")
        startMatch(named: name, for: id) {
            await Self.decodeImage(data: data)
        }
    }

    /// ⌘V or Paste button: reads the clipboard picture or image file.
    func pasteReference() {
        let pasteboard = NSPasteboard.general
        if let url = Self.imageFileURL(on: pasteboard) {
            takeReference(fromFile: url)
        } else if let data = Self.imageData(on: pasteboard) {
            takeReference(fromData: data)
        } else {
            NSSound.beep()
        }
    }

    /// Grid context menu "Use as Reference": matches the currently edited photo
    /// to another still in the library.
    func useAsReference(_ refID: AssetID, for editedID: AssetID) {
        guard canUseAsReference(refID, for: editedID), let item = tabContents.anyItem(refID) else {
            NSSound.beep()
            return
        }
        let name = item.url.deletingPathExtension().lastPathComponent
        let provider = libraryForExportCheck.provider
        startMatch(named: name, for: editedID) {
            guard let tile = await provider.image(for: item, priority: .visibleThumbnail) else { return nil }
            return tile.image
        }
    }

    func canUseAsReference(_ refID: AssetID, for editedID: AssetID) -> Bool {
        guard refID != editedID, let item = tabContents.anyItem(refID), item.kind.isStill else {
            return false
        }
        if let pair = tabPair(for: refID), pair.raw.id == editedID || pair.jpeg.id == editedID {
            return false
        }
        if let pair = tabPair(for: editedID), pair.raw.id == refID || pair.jpeg.id == refID {
            return false
        }
        return true
    }

    // MARK: - Reviewing, committing, and discarding the 3 Takes

    /// Switches the live preview to one of the 3 Takes without saving.
    func selectMatchTake(_ kind: LookMatchTakeKind) {
        guard var state = matchProposal, state.selectedTake != kind else { return }
        state.selectedTake = kind
        matchProposal = state
        showMatchPreview(clearOriginal: true)
    }

    /// Commits ONLY the currently selected Take as a single undo step and
    /// discards the unchosen Takes and proposal.
    func applyMatchProposal() {
        guard canEditTarget, let state = matchProposal, state.targetID == target?.id,
              var chosen = state.selectedRecipe else {
            discardMatchProposal()
            return
        }
        let provenanceID = UUID()
        chosen.lookMatchProvenance = EditRecipe.LookMatchProvenance(
            id: provenanceID,
            referenceName: state.proposal.referenceName,
            take: state.selectedTake.rawValue,
            savedLookID: nil
        )
        appliedMatchLoadTask?.cancel()
        appliedMatchLoadTask = nil
        lastAppliedMatch = AppliedMatchState(
            provenanceID: provenanceID,
            targetID: state.targetID,
            referenceName: state.proposal.referenceName,
            take: state.selectedTake,
            referenceImage: state.proposal.referenceImage,
            referenceProfile: state.proposal.referenceProfile,
            savedID: nil
        )
        let store = referenceLookStore
        let refImage = state.proposal.referenceImage
        let refProfile = state.proposal.referenceProfile
        Task {
            await Self.cacheAppliedMatch(
                id: provenanceID,
                referenceImage: refImage,
                profile: refProfile,
                in: store
            )
        }
        matchProposal = nil
        matchNotice = nil
        apply(String(localized: "Match Look")) { $0 = chosen }
    }

    /// Saves the current proposal's selected Take into the Looks Mediathek
    /// (off MainActor) and commits it to the current photo as one undo step.
    func applyAndSaveMatchProposal() {
        guard canEditTarget, let state = matchProposal, state.targetID == target?.id,
              var chosen = state.selectedRecipe else {
            discardMatchProposal()
            return
        }
        let provenanceID = UUID()
        let targetID = state.targetID
        let rawName = state.proposal.referenceName.trimmingCharacters(in: .whitespacesAndNewlines)
        let name = rawName.isEmpty ? String(localized: "Matched Look") : rawName
        let take = state.selectedTake
        let refImage = state.proposal.referenceImage
        let refProfile = state.proposal.referenceProfile

        chosen.lookMatchProvenance = EditRecipe.LookMatchProvenance(
            id: provenanceID,
            referenceName: name,
            take: take.rawValue,
            savedLookID: nil
        )
        appliedMatchLoadTask?.cancel()
        appliedMatchLoadTask = nil
        lastAppliedMatch = AppliedMatchState(
            provenanceID: provenanceID,
            targetID: targetID,
            referenceName: name,
            take: take,
            referenceImage: refImage,
            referenceProfile: refProfile,
            savedID: nil,
            isSaving: true
        )
        matchProposal = nil
        matchNotice = nil
        apply(String(localized: "Match Look")) { $0 = chosen }

        let store = referenceLookStore
        Task { [weak self] in
            await Self.cacheAppliedMatch(
                id: provenanceID,
                referenceImage: refImage,
                profile: refProfile,
                in: store
            )
            let (entry, error) = await Self.saveReferenceLook(
                in: store,
                name: name,
                take: take,
                referenceImage: refImage,
                profile: refProfile
            )
            guard let self else { return }
            if let entry {
                self.referenceLookLibraryVersion &+= 1
                if self.lastAppliedMatch?.targetID == targetID,
                   self.lastAppliedMatch?.provenanceID == provenanceID,
                   self.lastAppliedMatch?.savedID == nil {
                    self.lastAppliedMatch?.savedID = entry.id
                    self.lastAppliedMatch?.isSaving = false
                }
                if self.target?.id == targetID {
                    self.updateLookMatchProvenanceSavedID(entry.id, matchingProvenanceID: provenanceID)
                }
            } else {
                Trace.note("reference look save failed: \(error ?? "unknown")")
                if self.lastAppliedMatch?.targetID == targetID,
                   self.lastAppliedMatch?.provenanceID == provenanceID {
                    self.lastAppliedMatch?.isSaving = false
                }
                self.matchNotice = String(localized: "Couldn’t save reference look.")
                NSSound.beep()
            }
        }
    }

    /// Saves the most recently applied Match a Look on the current photo into
    /// the Looks Mediathek (works for all 3 takes, including `.balancedEdit`).
    func saveLastAppliedMatch() {
        guard var last = lastAppliedMatch,
              last.savedID == nil,
              !last.isSaving,
              last.targetID == target?.id,
              let refImage = last.referenceImage,
              let refProfile = last.referenceProfile else { return }
        let rawName = last.referenceName.trimmingCharacters(in: .whitespacesAndNewlines)
        let name = rawName.isEmpty ? String(localized: "Matched Look") : rawName
        last.isSaving = true
        lastAppliedMatch = last
        matchNotice = nil

        let store = referenceLookStore
        let provenanceID = last.provenanceID
        let targetID = last.targetID
        let take = last.take
        Task { [weak self] in
            let (entry, error) = await Self.saveReferenceLook(
                in: store,
                name: name,
                take: take,
                referenceImage: refImage,
                profile: refProfile
            )
            guard let self else { return }
            if let entry {
                self.referenceLookLibraryVersion &+= 1
                if self.lastAppliedMatch?.targetID == targetID,
                   self.lastAppliedMatch?.provenanceID == provenanceID,
                   self.lastAppliedMatch?.savedID == nil {
                    self.lastAppliedMatch?.savedID = entry.id
                    self.lastAppliedMatch?.isSaving = false
                }
                if self.target?.id == targetID {
                    self.updateLookMatchProvenanceSavedID(entry.id, matchingProvenanceID: provenanceID)
                }
            } else {
                Trace.note("reference look save failed: \(error ?? "unknown")")
                if self.lastAppliedMatch?.targetID == targetID,
                   self.lastAppliedMatch?.provenanceID == provenanceID {
                    self.lastAppliedMatch?.isSaving = false
                }
                self.matchNotice = String(localized: "Couldn’t save reference look.")
                NSSound.beep()
            }
        }
    }

    /// Renames a saved Reference Look in the Looks Mediathek.
    func renameReferenceLook(_ id: UUID, to name: String) {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        let store = referenceLookStore
        Task { [weak self] in
            if let error = await Self.renameStoredReferenceLook(id, to: trimmed, in: store) {
                Trace.note("reference look rename failed: \(error)")
                return
            }
            self?.referenceLookLibraryVersion &+= 1
        }
    }

    /// Updates the default Take for a saved Reference Look.
    func setReferenceLookTake(_ id: UUID, to take: LookMatchTakeKind) {
        let store = referenceLookStore
        Task { [weak self] in
            if let error = await Self.setStoredReferenceLookTake(id, to: take, in: store) {
                Trace.note("reference look setTake failed: \(error)")
                return
            }
            self?.referenceLookLibraryVersion &+= 1
        }
    }

    /// Deletes a saved Reference Look from the Looks Mediathek. Photos already
    /// edited with it keep their self-contained recipes untouched.
    func deleteReferenceLook(_ id: UUID) {
        let store = referenceLookStore
        Task { [weak self] in
            if let error = await Self.deleteStoredReferenceLook(id, in: store) {
                Trace.note("reference look delete failed: \(error)")
                return
            }
            guard let self else { return }
            if self.lastAppliedMatch?.savedID == id {
                self.lastAppliedMatch?.savedID = nil
            }
            self.updateLookMatchProvenanceSavedID(nil, matchingSavedID: id)
            self.referenceLookLibraryVersion &+= 1
        }
    }

    // MARK: - Applying Saved Reference Looks

    /// Applies a saved Reference Look to the current color still by recalculating
    /// its saved take fresh for this target photo (never pasting static sliders).
    func applyReferenceLook(_ look: StoredReferenceLook) {
        guard canEditTarget, let targetID = target?.id, !isVideo, !isMonochromeSensor else { return }
        referenceLookApplyTask?.cancel()
        referenceLookApplyTask = nil
        cancelMatch()
        discardMatchProposal()

        applyingReferenceLookID = look.id
        matchNotice = nil
        let generation = matchGeneration
        let store = referenceLookStore

        referenceLookApplyTask = Task { [weak self] in
            guard let self else { return }
            guard let source = await self.awaitSourceForMatch(id: targetID, generation: generation) else {
                if self.applyingReferenceLookID == look.id { self.applyingReferenceLookID = nil }
                self.referenceLookApplyTask = nil
                return
            }
            guard !Task.isCancelled, self.target?.id == targetID else { return }
            guard let context = Self.matchContext else {
                if self.applyingReferenceLookID == look.id { self.applyingReferenceLookID = nil }
                self.referenceLookApplyTask = nil
                return
            }
            let baseRecipe = self.recipe
            let outcome = await Self.computeSingleTake(
                look: look,
                store: store,
                target: source,
                baseRecipe: baseRecipe,
                context: context
            )
            guard !Task.isCancelled, self.target?.id == targetID, self.canEditTarget else { return }
            self.referenceLookApplyTask = nil
            if self.applyingReferenceLookID == look.id { self.applyingReferenceLookID = nil }

            switch outcome {
            case .applied(var matchedRecipe):
                matchedRecipe.lookMatchProvenance = EditRecipe.LookMatchProvenance(
                    id: look.id,
                    referenceName: look.name,
                    take: look.take.rawValue,
                    savedLookID: look.id
                )
                self.apply(String(localized: "Apply Reference Look “\(look.name)”")) { $0 = matchedRecipe }
                if self.showsOriginal {
                    self.showMatchPreview(clearOriginal: true)
                }
            case .missingReference:
                self.matchNotice = String(localized: "Reference look “\(look.name)” is missing its reference image.")
                NSSound.beep()
            case .failed:
                self.matchNotice = String(localized: "Couldn’t apply reference look “\(look.name)”.")
                NSSound.beep()
            }
        }
    }

    /// Applies a saved Reference Look across multiple selected photos,
    /// recalculating each photo individually against the reference profile and
    /// committing all changes in one undoable batch.
    func applyReferenceLook(_ look: StoredReferenceLook, to ids: [AssetID]) {
        var seen: Set<AssetID> = []
        let validAssets: [Asset] = ids.compactMap { id in
            guard seen.insert(id).inserted,
                  let item = tabContents.anyItem(id),
                  item.kind.isStill,
                  !item.isMissing else { return nil }
            if id == target?.id, isMonochromeSensor { return nil }
            return item
        }
        guard !validAssets.isEmpty else { return }
        if validAssets.count == 1, validAssets[0].id == target?.id {
            applyReferenceLook(look)
            return
        }

        referenceLookApplyTask?.cancel()
        referenceLookApplyTask = nil
        cancelMatch()
        discardMatchProposal()

        applyingReferenceLookID = look.id
        matchNotice = nil
        let currentTargetID = target?.id
        let currentSource = source
        let currentRecipe = recipe
        let store = referenceLookStore
        let database = libraryForExportCheck.database

        referenceLookApplyTask = Task { [weak self] in
            guard let self else { return }
            guard let context = Self.matchContext else {
                if self.applyingReferenceLookID == look.id { self.applyingReferenceLookID = nil }
                self.referenceLookApplyTask = nil
                return
            }
            let validIDs = validAssets.map(\.id)
            let stored = (try? await database.recipes(for: validIDs)) ?? [:]
            var before: [AssetID: EditRecipe?] = [:]
            for id in validIDs {
                let value: EditRecipe? = id == currentTargetID
                    ? (currentRecipe.isIdentity ? nil : currentRecipe)
                    : stored[id]
                before.updateValue(value, forKey: id)
            }
            guard !Task.isCancelled else { return }

            let outcome = await Self.computeBatchSingleTake(
                look: look,
                store: store,
                assets: validAssets,
                currentTargetID: currentTargetID,
                currentSource: currentSource,
                before: before,
                context: context
            )
            guard !Task.isCancelled else { return }
            self.referenceLookApplyTask = nil
            if self.applyingReferenceLookID == look.id { self.applyingReferenceLookID = nil }

            switch outcome {
            case .applied(var after, let matchedBefore):
                if after.isEmpty {
                    self.matchNotice = String(localized: "Couldn’t apply reference look “\(look.name)”.")
                    NSSound.beep()
                } else {
                    let provenance = EditRecipe.LookMatchProvenance(
                        id: look.id,
                        referenceName: look.name,
                        take: look.take.rawValue,
                        savedLookID: look.id
                    )
                    for id in after.keys {
                        if var matched = after[id] ?? nil {
                            matched.lookMatchProvenance = provenance
                            after[id] = matched
                        }
                    }
                    self.commitBatchRecipes(
                        after,
                        before: matchedBefore,
                        name: String(localized: "Apply Reference Look “\(look.name)”")
                    )
                }
            case .missingReference:
                self.matchNotice = String(localized: "Reference look “\(look.name)” is missing its reference image.")
                NSSound.beep()
            case .cancelled:
                break
            }
        }
    }

    /// Loads a saved Reference Look's profile and thumbnail and opens the live
    /// 3-Take picker on the current photo, pre-selecting the look's default take.
    func tryAllTakes(for look: StoredReferenceLook) {
        guard let id = target?.id, !isVideo, !isMonochromeSensor else { return }
        referenceLookApplyTask?.cancel()
        referenceLookApplyTask = nil
        applyingReferenceLookID = nil
        cancelMatch()
        discardMatchProposal()
        matchNotice = nil

        let generation = matchGeneration
        let store = referenceLookStore
        matchRun = MatchRun(name: look.name, target: id)
        matchTask = Task { [weak self] in
            guard let self, generation == self.matchGeneration else { return }
            guard let source = await self.awaitSourceForMatch(id: id, generation: generation) else {
                self.endMatch(generation, failed: true)
                return
            }
            guard let context = Self.matchContext else {
                self.endMatch(generation, failed: true)
                return
            }
            let baseRecipe = self.recipe
            let result = await Self.computeProposal(
                for: look,
                store: store,
                target: source,
                baseRecipe: baseRecipe,
                context: context
            )
            guard generation == self.matchGeneration else { return }
            self.endMatch(generation, failed: result == nil)
            guard let (proposal, thumbs) = result else {
                self.matchNotice = String(localized: "Couldn’t load reference look “\(look.name)”.")
                return
            }
            guard self.target?.id == id else { return }
            self.matchProposal = MatchProposalState(
                targetID: id,
                proposal: proposal,
                selectedTake: look.take,
                takeThumbnails: thumbs
            )
            self.showMatchPreview(clearOriginal: true)
        }
    }

    /// Reverts the live preview to the untouched pre-match recipe and discards
    /// all 3 Takes (zero DB writes, zero undo entries).
    func discardMatchProposal() {
        guard matchProposal != nil else { return }
        matchProposal = nil
        matchNotice = nil
        showMatchPreview()
    }

    /// Cancels an in-flight match computation without changing the photo.
    func cancelMatch() {
        matchTask?.cancel()
        matchTask = nil
        matchRun = nil
        matchGeneration += 1
    }

    /// Called when switching photos: cancels any running match or saved-look
    /// apply and discards any uncommitted 3-Take preview so nothing is silently
    /// persisted.
    func matchTargetChanged(to id: AssetID?) {
        matchNotice = nil
        appliedMatchLoadTask?.cancel()
        appliedMatchLoadTask = nil
        if let run = matchRun, run.target != id { cancelMatch() }
        if let state = matchProposal, state.targetID != id { matchProposal = nil }
        if let last = lastAppliedMatch, last.targetID != id { lastAppliedMatch = nil }
        if referenceLookApplyTask != nil || applyingReferenceLookID != nil {
            referenceLookApplyTask?.cancel()
            referenceLookApplyTask = nil
            applyingReferenceLookID = nil
        }
    }

    /// Keeps `lastAppliedMatch` in sync with `recipe.lookMatchProvenance`
    /// across app restarts, photo switches, undo/redo, and reset.
    func syncAppliedMatchFromRecipe() {
        guard let targetID = target?.id, let prov = recipe.lookMatchProvenance else {
            appliedMatchLoadTask?.cancel()
            appliedMatchLoadTask = nil
            if lastAppliedMatch != nil { lastAppliedMatch = nil }
            return
        }
        let take = LookMatchTakeKind(rawValue: prov.take) ?? .balancedEdit
        if let current = lastAppliedMatch,
           current.targetID == targetID,
           current.provenanceID == prov.id {
            if !current.isSaving && current.savedID != prov.savedLookID {
                lastAppliedMatch?.savedID = prov.savedLookID
            }
            return
        }
        // Show metadata immediately, then hydrate thumbnail/profile off-main.
        lastAppliedMatch = AppliedMatchState(
            provenanceID: prov.id,
            targetID: targetID,
            referenceName: prov.referenceName,
            take: take,
            referenceImage: nil,
            referenceProfile: nil,
            savedID: prov.savedLookID
        )
        appliedMatchLoadTask?.cancel()
        let store = referenceLookStore
        let provID = prov.id
        let savedID = prov.savedLookID
        appliedMatchLoadTask = Task { [weak self] in
            let (image, profile, savedExists) = await Self.loadCachedAppliedMatch(
                id: provID,
                savedLookID: savedID,
                in: store
            )
            guard !Task.isCancelled, let self,
                  self.target?.id == targetID,
                  self.lastAppliedMatch?.provenanceID == provID else { return }
            self.lastAppliedMatch?.referenceImage = image
            self.lastAppliedMatch?.referenceProfile = profile
            if let savedID, !savedExists, self.lastAppliedMatch?.savedID == savedID {
                self.lastAppliedMatch?.savedID = nil
            }
        }
    }

    /// Toggles the smooth 33³ residual finish on/off after a LUT take is applied.
    func setLookMatchEnabled(_ enabled: Bool) {
        guard recipe.lookMatch != nil else { return }
        apply(String(localized: "Match Look Finish")) { $0.lookMatch?.isEnabled = enabled }
    }

    /// Removes only the smooth 33³ residual finish while keeping all editable sliders.
    func removeLookMatch() {
        guard recipe.lookMatch != nil else { return }
        apply(String(localized: "Remove Look Finish")) { $0.lookMatch = nil }
    }

    // MARK: - Execution

    private func startMatch(named name: String, for id: AssetID,
                            decode: @escaping @MainActor () async -> CGImage?) {
        cancelMatch()
        discardMatchProposal()
        matchNotice = nil
        let generation = matchGeneration
        matchRun = MatchRun(name: name, target: id)
        matchTask = Task { [weak self] in
            let refCG = await decode()
            guard let self, generation == self.matchGeneration else { return }
            guard let refCG else {
                self.matchNotice = String(localized: "Couldn’t read that reference image.")
                self.endMatch(generation, failed: true)
                return
            }
            guard let source = await self.awaitSourceForMatch(id: id, generation: generation) else {
                self.endMatch(generation, failed: true)
                return
            }
            guard let context = Self.matchContext else {
                self.endMatch(generation, failed: true)
                return
            }
            let baseRecipe = self.recipe
            let result = await Self.computeProposal(
                reference: refCG,
                referenceName: name,
                target: source,
                baseRecipe: baseRecipe,
                context: context
            )
            guard generation == self.matchGeneration else { return }
            self.endMatch(generation, failed: result == nil)
            guard let (proposal, thumbs) = result, self.target?.id == id else { return }
            self.matchProposal = MatchProposalState(
                targetID: id,
                proposal: proposal,
                selectedTake: .balancedLUT,
                takeThumbnails: thumbs
            )
            self.showMatchPreview(clearOriginal: true)
        }
    }

    private func endMatch(_ generation: Int, failed: Bool) {
        guard generation == matchGeneration else { return }
        matchRun = nil
        matchTask = nil
        if failed { NSSound.beep() }
    }

    private func awaitSourceForMatch(id: AssetID, generation: Int) async -> DevelopSource? {
        let deadline = ContinuousClock.now + .seconds(3)
        while generation == matchGeneration, !Task.isCancelled {
            if target?.id == id {
                if let source, isRecipeLoadedForMatch { return source }
                if source == nil, !isLoadingSource { return nil }
            } else if ContinuousClock.now > deadline {
                return nil
            }
            try? await Task.sleep(for: .milliseconds(80))
        }
        return nil
    }

    /// Dedicated non-caching Core Image context for Match a Look & batch
    /// Reference Look recalculation, keeping the interactive canvas's
    /// intermediate cache unpolluted.
    private nonisolated static let matchContext: CIContext? = DevelopRenderWorker.device.map {
        CIContext(mtlDevice: $0, options: [
            .cacheIntermediates: false,
            .workingFormat: CIFormat.RGBAh,
            .name: "mirume.develop.match",
        ])
    }

    @concurrent
    private static func computeProposal(
        reference: CGImage,
        referenceName: String,
        target: DevelopSource,
        baseRecipe: EditRecipe,
        context: CIContext
    ) async -> (LookMatchProposal, [LookMatchTakeKind: CGImage])? {
        let start = ContinuousClock.now
        let engine = DevelopEngine(luts: LUTCatalog.shared)
        guard let proposal = LookMatchService.match(
            reference: reference,
            referenceName: referenceName,
            target: target,
            baseRecipe: baseRecipe,
            context: context,
            engine: engine
        ) else { return nil }

        let thumbs = renderTakeThumbnails(
            proposal: proposal,
            target: target,
            baseRecipe: baseRecipe,
            context: context,
            engine: engine
        )
        Trace.note("match look 3 takes \(Trace.ms(since: start))")
        return (proposal, thumbs)
    }

    @concurrent
    private static func computeProposal(
        for look: StoredReferenceLook,
        store: ReferenceLookStore,
        target: DevelopSource,
        baseRecipe: EditRecipe,
        context: CIContext
    ) async -> (LookMatchProposal, [LookMatchTakeKind: CGImage])? {
        let start = ContinuousClock.now
        guard let loaded = await loadCompatibleProfile(for: look.id, store: store, context: context),
              let refImage = loaded.thumbnail ?? store.thumbnail(for: look.id) else {
            return nil
        }
        let engine = DevelopEngine(luts: LUTCatalog.shared)
        guard let proposal = LookMatchService.match(
            profile: loaded.profile,
            referenceName: look.name,
            referenceImage: refImage,
            target: target,
            baseRecipe: baseRecipe,
            context: context,
            engine: engine
        ) else { return nil }

        let thumbs = renderTakeThumbnails(
            proposal: proposal,
            target: target,
            baseRecipe: baseRecipe,
            context: context,
            engine: engine
        )
        Trace.note("match saved reference look 3 takes \(Trace.ms(since: start))")
        return (proposal, thumbs)
    }

    @concurrent
    private static func computeSingleTake(
        look: StoredReferenceLook,
        store: ReferenceLookStore,
        target: DevelopSource,
        baseRecipe: EditRecipe,
        context: CIContext
    ) async -> SingleTakeOutcome {
        let start = ContinuousClock.now
        guard let loaded = await loadCompatibleProfile(for: look.id, store: store, context: context) else {
            return .missingReference
        }
        let engine = DevelopEngine(luts: LUTCatalog.shared)
        guard let matched = LookMatchService.matchSingleTake(
            profile: loaded.profile,
            referenceName: look.name,
            take: look.take,
            target: target,
            baseRecipe: baseRecipe,
            context: context,
            engine: engine
        ) else {
            return .failed
        }
        Trace.note("apply reference look \(look.take.rawValue) \(Trace.ms(since: start))")
        return .applied(matched)
    }

    @concurrent
    private static func computeBatchSingleTake(
        look: StoredReferenceLook,
        store: ReferenceLookStore,
        assets: [Asset],
        currentTargetID: AssetID?,
        currentSource: DevelopSource?,
        before: [AssetID: EditRecipe?],
        context: CIContext
    ) async -> BatchTakeOutcome {
        let start = ContinuousClock.now
        guard let loaded = await loadCompatibleProfile(for: look.id, store: store, context: context) else {
            return .missingReference
        }
        let engine = DevelopEngine(luts: LUTCatalog.shared)
        var after: [AssetID: EditRecipe?] = [:]
        var matchedBefore: [AssetID: EditRecipe?] = [:]

        for asset in assets {
            if Task.isCancelled { return .cancelled }
            let src: DevelopSource?
            if asset.id == currentTargetID, let currentSource {
                src = currentSource
            } else {
                src = openSourceForBatch(asset)
            }
            guard let src, !src.isMonochromeSensor else { continue }
            let base = (before[asset.id] ?? nil) ?? EditRecipe()
            if let matched = LookMatchService.matchSingleTake(
                profile: loaded.profile,
                referenceName: look.name,
                take: look.take,
                target: src,
                baseRecipe: base,
                context: context,
                engine: engine
            ) {
                let normalized = matched.normalized
                after.updateValue(normalized.isIdentity ? nil : normalized, forKey: asset.id)
                let prior: EditRecipe? = before[asset.id] ?? nil
                matchedBefore.updateValue(prior, forKey: asset.id)
            }
        }
        Trace.note("batch reference look \(after.count)/\(assets.count) \(Trace.ms(since: start))")
        return .applied(after, matchedBefore)
    }

    private nonisolated static func openSourceForBatch(_ asset: Asset) -> DevelopSource? {
        guard !Task.isCancelled else { return nil }
        if asset.kind == .raw {
            guard let data = try? DevelopFileRead.read(asset.url) else { return nil }
            return try? DevelopSource(rawData: data, identifierHint: asset.url.pathExtension)
        }
        if let data = try? DevelopFileRead.read(asset.url),
           let source = try? DevelopSource(stillData: data) {
            return source
        }
        return try? DevelopSource(stillURL: asset.url)
    }

    /// Loads the stored profile for `id` when compatible with the bundled
    /// `LookMatchModel`; otherwise transparently re-extracts it from `{id}.jpg`
    /// and updates the stored profile on disk.
    @concurrent
    private static func loadCompatibleProfile(
        for id: UUID,
        store: ReferenceLookStore,
        context: CIContext
    ) async -> (profile: LookMatchReferenceProfile, thumbnail: CGImage?)? {
        let model = LookMatchModel.shared
        if let existing = store.profile(for: id),
           existing.modelVersion == LookMatchModel.currentModelVersion,
           model.map({
               existing.featurePrint.count == $0.featurePrintDim
                   && existing.visualVector.count == $0.visualDim
           }) ?? true {
            return (existing, nil)
        }
        guard let thumb = store.thumbnail(for: id) else { return nil }
        let reextracted = LookMatchService.extractReferenceProfile(from: thumb, context: context)
        try? store.updateProfile(reextracted, for: id)
        return (reextracted, thumb)
    }

    /// Renders compact 240 px preview thumbnails for all 3 Takes from a single
    /// 240 px linear half-float proxy (using `preferLoadedScale: true` and
    /// `cacheIntermediates: false`) instead of rendering full/medium RAW 3 times.
    private nonisolated static func renderTakeThumbnails(
        proposal: LookMatchProposal,
        target: DevelopSource,
        baseRecipe: EditRecipe,
        context: CIContext,
        engine: DevelopEngine
    ) -> [LookMatchTakeKind: CGImage] {
        let sRGB = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()
        let long = Double(max(target.orientedSize.width, target.orientedSize.height, 1))
        let thumbScale = min(240.0 / long, 1.0)

        let hasLayers = baseRecipe.layers?.contains(where: \.isEffective) == true
        let hasMonochromeToning = baseRecipe.monochrome?.toning.isIdentity == false
        var thumbs: [LookMatchTakeKind: CGImage] = [:]

        if !hasLayers && !hasMonochromeToning,
           let (proxySource, bakedEV) = makeTakeThumbnailProxy(
               target: target,
               thumbScale: thumbScale,
               baseRecipe: baseRecipe,
               firstTakeRecipe: proposal.takes.first?.recipe,
               context: context,
               engine: engine
           ) {
            for take in proposal.takes {
                var r = take.recipe
                r.base = nil
                r.whiteBalance = nil
                r.noiseReduction = nil
                r.moire = nil
                r.lens = nil
                r.highDynamicRange = nil
                r.dehaze = nil
                r.adaptiveTone = nil
                r.monochrome = nil
                r.geometry = nil
                r.keystone = nil
                if bakedEV != 0 {
                    var exp = r.exposure ?? .init()
                    exp.exposure -= bakedEV
                    r.exposure = exp == .init() ? nil : exp
                }
                let rendered = engine.render(
                    proxySource,
                    recipe: r,
                    scale: 1.0,
                    cacheIntermediates: false
                ).image
                let rect = rendered.extent.integral
                if rect.width > 0, rect.height > 0,
                   let cg = context.createCGImage(rendered, from: rect, format: .RGBA8, colorSpace: sRGB) {
                    thumbs[take.kind] = cg
                }
            }
            return thumbs
        }

        for take in proposal.takes {
            let rendered = engine.render(
                target,
                recipe: take.recipe,
                scale: thumbScale,
                cacheIntermediates: false,
                preferLoadedScale: true
            ).image
            let rect = rendered.extent.integral
            if rect.width > 0, rect.height > 0,
               let cg = context.createCGImage(rendered, from: rect, format: .RGBA8, colorSpace: sRGB) {
                thumbs[take.kind] = cg
            }
        }
        return thumbs
    }

    private nonisolated static func makeTakeThumbnailProxy(
        target: DevelopSource,
        thumbScale: Double,
        baseRecipe: EditRecipe,
        firstTakeRecipe: EditRecipe?,
        context: CIContext,
        engine: DevelopEngine
    ) -> (DevelopSource, Double)? {
        var preLook = baseRecipe.normalized
        preLook.exposure = nil
        preLook.highDynamicRange = firstTakeRecipe?.highDynamicRange ?? baseRecipe.highDynamicRange
        preLook.levels = nil
        preLook.curves = nil
        preLook.colorBalance = nil
        preLook.colorEditor = nil
        preLook.blackAndWhite = nil
        preLook.clarity = nil
        preLook.vignette = nil
        preLook.grain = nil
        preLook.lookMatch = nil
        preLook.luts = nil
        preLook.sharpening = nil
        preLook.purpleFringe = nil
        preLook.protection = nil
        preLook.burnEdges = nil

        let bakedEV = (target.kind == .raw) ? (baseRecipe.exposure?.exposure ?? 0) : 0
        if bakedEV != 0 {
            var exp = EditRecipe.Exposure()
            exp.exposure = bakedEV
            preLook.exposure = exp
        }

        let preLookCI = engine.render(
            target,
            recipe: preLook,
            scale: thumbScale,
            cacheIntermediates: false,
            preferLoadedScale: true
        ).image
        let extent = preLookCI.extent
        let ow = Double(extent.width)
        let oh = Double(extent.height)
        guard ow > 0, oh > 0 else { return nil }

        let s = min(240.0 / max(ow, oh), 1.0)
        let w = max(Int((ow * s).rounded()), 1)
        let h = max(Int((oh * s).rounded()), 1)
        let bounds = CGRect(x: 0, y: 0, width: w, height: h)
        let moved = preLookCI.transformed(by: CGAffineTransform(translationX: -extent.minX, y: -extent.minY))
        let scaled: CIImage
        if w == Int(ow.rounded()) && h == Int(oh.rounded()) {
            scaled = moved.cropped(to: bounds)
        } else {
            scaled = moved.clampedToExtent()
                .transformed(by: CGAffineTransform(scaleX: Double(w) / ow, y: Double(h) / oh),
                             highQualityDownsample: true)
                .cropped(to: bounds)
        }

        let workSpace = context.workingColorSpace
            ?? CGColorSpace(name: CGColorSpace.extendedLinearSRGB)
            ?? CGColorSpaceCreateDeviceRGB()
        guard let proxyCG = context.createCGImage(scaled, from: bounds, format: .RGBAh, colorSpace: workSpace) else {
            return nil
        }
        return (DevelopSource(stillImage: CIImage(cgImage: proxyCG)), bakedEV)
    }

    // MARK: - Reference Look Store Off-Main Helpers

    @concurrent
    private static func cacheAppliedMatch(
        id: UUID,
        referenceImage: CGImage,
        profile: LookMatchReferenceProfile,
        in store: ReferenceLookStore
    ) async {
        do {
            try store.cacheAppliedMatch(id: id, referenceImage: referenceImage, profile: profile)
        } catch {
            Trace.note("applied match cache write failed: \(error)")
        }
    }

    @concurrent
    private static func loadCachedAppliedMatch(
        id: UUID,
        savedLookID: UUID?,
        in store: ReferenceLookStore
    ) async -> (CGImage?, LookMatchReferenceProfile?, Bool) {
        let image = store.cachedAppliedThumbnail(for: id)
        let profile = store.cachedAppliedProfile(for: id)
        let savedExists = savedLookID.map { store.contains($0) } ?? false
        return (image, profile, savedExists)
    }

    @concurrent
    private static func saveReferenceLook(
        in store: ReferenceLookStore,
        name: String,
        take: LookMatchTakeKind,
        referenceImage: CGImage,
        profile: LookMatchReferenceProfile
    ) async -> (StoredReferenceLook?, String?) {
        do {
            let entry = try store.save(
                name: name,
                take: take,
                referenceImage: referenceImage,
                profile: profile
            )
            return (entry, nil)
        } catch {
            return (nil, String(describing: error))
        }
    }

    @concurrent
    private static func renameStoredReferenceLook(
        _ id: UUID,
        to name: String,
        in store: ReferenceLookStore
    ) async -> String? {
        do {
            try store.rename(id, to: name)
            return nil
        } catch {
            return String(describing: error)
        }
    }

    @concurrent
    private static func setStoredReferenceLookTake(
        _ id: UUID,
        to take: LookMatchTakeKind,
        in store: ReferenceLookStore
    ) async -> String? {
        do {
            try store.setTake(id, to: take)
            return nil
        } catch {
            return String(describing: error)
        }
    }

    @concurrent
    private static func deleteStoredReferenceLook(
        _ id: UUID,
        in store: ReferenceLookStore
    ) async -> String? {
        do {
            try store.delete(id)
            return nil
        } catch {
            return String(describing: error)
        }
    }

    // MARK: - Reference image decoding & pasteboard helpers

    static let imageDataTypes: [NSPasteboard.PasteboardType] = [
        .png, .tiff, NSPasteboard.PasteboardType(UTType.jpeg.identifier),
        NSPasteboard.PasteboardType(UTType.heic.identifier),
        NSPasteboard.PasteboardType(UTType.webP.identifier),
    ]

    static func isImageFile(_ url: URL) -> Bool {
        guard url.isFileURL else { return false }
        if let type = try? url.resourceValues(forKeys: [.contentTypeKey]).contentType {
            return type.conforms(to: .image)
        }
        return UTType(filenameExtension: url.pathExtension)?.conforms(to: .image) == true
    }

    static func imageFileURL(on pasteboard: NSPasteboard) -> URL? {
        let opts: [NSPasteboard.ReadingOptionKey: Any] = [.urlReadingFileURLsOnly: true]
        guard let urls = pasteboard.readObjects(forClasses: [NSURL.self], options: opts) as? [URL] else {
            return nil
        }
        return urls.first(where: isImageFile)
    }

    static func imageData(on pasteboard: NSPasteboard) -> Data? {
        for type in imageDataTypes {
            if let data = pasteboard.data(forType: type), !data.isEmpty { return data }
        }
        return nil
    }

    @concurrent
    private static func decodeImage(fileURL: URL) async -> CGImage? {
        guard let src = CGImageSourceCreateWithURL(fileURL as CFURL, nil) else { return nil }
        return decodeThumbnail(from: src)
    }

    @concurrent
    private static func decodeImage(data: Data) async -> CGImage? {
        guard let src = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
        return decodeThumbnail(from: src)
    }

    private nonisolated static func decodeThumbnail(from source: CGImageSource) -> CGImage? {
        let opts: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: 1024,
        ]
        return CGImageSourceCreateThumbnailAtIndex(source, 0, opts as CFDictionary)
            ?? CGImageSourceCreateImageAtIndex(source, 0, nil)
    }
}

nonisolated private enum SingleTakeOutcome: Sendable {
    case applied(EditRecipe)
    case missingReference
    case failed
}

nonisolated private enum BatchTakeOutcome: Sendable {
    case applied([AssetID: EditRecipe?], [AssetID: EditRecipe?])
    case missingReference
    case cancelled
}
