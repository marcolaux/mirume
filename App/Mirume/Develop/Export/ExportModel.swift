import AppKit
import Foundation
import MirumeCore
import MirumeCoordinator
import MirumeDB
import MirumeDevelop
import MirumeMedia
import Observation

/// One window's exports: the presets the sheet edits and ticks, the plan of
/// what they would write, and the batch that runs after it.
///
/// Writes only new files: never over an existing file (a number is added
/// instead), never onto a card, into an Immich library or the app's own
/// data. Inside a library source only into an export folder recorded first,
/// which no scan ever enters (the user, 2026-11-16) — next to the original
/// in `export/`, say — and never into a folder the library already reads.
/// Clips export with their edit and their log interpretation baked in, on
/// this explicit command only (decided 2026-10-11, PLAN.md invariant 2).
@MainActor
@Observable
final class ExportModel {
    // MARK: The sheet

    var isPresenting = false {
        didSet { if !isPresenting { planTask?.cancel() } }
    }
    /// Presets, groups, ticks, the selected row and the folder chosen for
    /// presets that ask; saved whole on every change.
    private(set) var presets: ExportPresetLibrary {
        didSet { ExportSettingsStore.save(presets, to: .standard) }
    }
    /// The versions the sheet will export, as they were when it opened, in
    /// grid order (so `{counter}` follows what the user sees).
    private(set) var targets: [AssetID] = []
    /// Worked out once when the sheet opens: it redraws on every slider step.
    private(set) var hasClips = false
    /// What the ticked presets would write. Rebuilt off the main actor when
    /// a tick, a ticked preset or the chosen folder changes.
    private(set) var plan: ExportPlan.Plan?
    private(set) var isPlanning = false
    /// The library couldn't say what its folders hold; nothing is written.
    private(set) var planFailed = false

    // MARK: The batch

    struct Batch {
        /// Files to write.
        var total: Int
        var completed = 0
        var failures: [String] = []
        /// Files the plan left out, and why, one line per preset and reason.
        var skipped: [String] = []
        var skippedCount = 0
        var current: String?
        var outputs: [URL] = []
        var isCancelling = false
        var isFinished = false
        /// Shown in place of the counts when the export never started.
        var refusal: String?
        var succeeded: Int { outputs.count }
    }

    private(set) var batch: Batch?

    private let library: LibraryProjectModel
    /// The window's tabs: an export takes the active tab's frame or selection.
    private weak var workspace: WorkspaceController?
    /// The tab the sheet was opened over, kept until it closes: what was
    /// planned is what is written, even if focus moves to another split pane.
    private weak var presentedTab: WorkspaceTabModel?
    private var tab: WorkspaceTabModel? { presentedTab ?? workspace?.activeTab }
    private var develop: DevelopModel? { tab?.develop }
    private var task: Task<Void, Never>?
    private var dismissTask: Task<Void, Never>?
    private var planTask: Task<Void, Never>?
    /// The targets' grid items, index for index with the plan's items.
    private var planAssets: [Asset] = []

    init(project: LibraryProjectModel, workspace: WorkspaceController) {
        self.library = project
        self.workspace = workspace
        presets = ExportSettingsStore.load(from: .standard, names: Self.names)
    }

    // MARK: - Names in the user's language

    static func builtInName(_ preset: BuiltInExportPreset) -> String {
        switch preset {
        case .instagram: String(localized: "Instagram")
        case .web: String(localized: "Web")
        case .fullHD: String(localized: "Full HD")
        case .hd720: String(localized: "720")
        case .full100: String(localized: "Full 100%")
        case .full85: String(localized: "Full 85%")
        }
    }

    static var names: ExportSettingsStore.Names {
        ExportSettingsStore.Names(builtIn: builtInName, previousSettings: String(localized: "Previous Settings"))
    }

    // MARK: - Presenting

    var isRunning: Bool { batch.map { !$0.isFinished } ?? false }

    /// What File ▸ Export… would export: the viewer's frame or the grid's
    /// selection, stills and clips the player can read.
    var canPresent: Bool {
        // The active tab's, not the one an earlier sheet was opened over.
        guard !isRunning, let develop = workspace?.activeTab.develop else { return false }
        return !exportable(develop.exportTargets, in: workspace?.activeTab).isEmpty
    }

    private func exportable(_ ids: [AssetID], in source: WorkspaceTabModel? = nil) -> [AssetID] {
        let contents = (source ?? tab)?.contents ?? .empty
        return ids.filter { id in
            guard let item = contents.anyItem(id) else { return false }
            return item.kind.isStill || (item.kind == .video && MediaClassifier.isLikelyPlayable(item.url))
        }
    }

    func present() {
        guard canPresent else { return }
        // Reload from UserDefaults so preset edits made in another window
        // appear immediately here.
        presets = ExportSettingsStore.load(from: .standard, names: Self.names)
        presentedTab = workspace?.activeTab
        targets = inGridOrder(exportable(develop?.exportTargets ?? []))
        planAssets = targets.compactMap(item(for:))
        hasClips = planAssets.contains { $0.kind == .video }
        if presets.selection == nil { presets.selection = presets.presets.first.map { .preset($0.id) } }
        isPresenting = true
        // Again on every opening: since the last export a card may have
        // mounted, or a folder become a source.
        replan()
    }

    /// The targets as the grid shows them; a pair's RAW sits where its
    /// representative does, and anything the grid doesn't know goes last.
    private func inGridOrder(_ ids: [AssetID]) -> [AssetID] {
        guard ids.count > 1 else { return ids }
        let contents = tab?.contents ?? .empty
        return ids.map { ($0, contents.gridIndex(of: $0) ?? Int.max) }.sorted { $0.1 < $1.1 }.map(\.0)
    }

    /// One lookup, a pair's RAW half included (see `GridContents.representativeByRAW`).
    private func item(for id: AssetID) -> Asset? {
        tab?.contents.anyItem(id)
    }

    // MARK: - Editing presets and groups

    func setChecked(_ id: UUID, _ isChecked: Bool) {
        presets.setChecked(id, isChecked)
        replan()
    }

    func toggleGroup(_ id: UUID) {
        presets.toggle(group: id)
        replan()
    }

    func select(_ selection: ExportPresetLibrary.Selection?) {
        presets.selection = selection
    }

    /// An edit to a preset. A ticked one changes the plan, after a pause so
    /// typing in a field doesn't plan per keystroke.
    func update(_ preset: ExportPreset) {
        guard presets.preset(preset.id) != preset else { return }
        presets.update(preset)
        if presets.checked.contains(preset.id) { replan(after: .milliseconds(300)) }
    }

    func update(_ group: ExportPresetGroup) {
        guard presets.group(group.id) != group else { return }
        presets.update(group)
    }

    func addPreset() {
        presets.addPreset(named: String(localized: "New Preset"))
    }

    /// A new group of the presets ticked now: tick, then name the set.
    func addGroup() {
        presets.addGroup(named: String(localized: "New Group"), members: presets.checkedPresets.map(\.id))
    }

    func duplicateSelection() {
        switch presets.selection {
        case .preset(let id):
            guard let name = presets.preset(id)?.name else { return }
            presets.duplicatePreset(id, named: String(localized: "\(name) copy"))
        case .group(let id):
            guard let name = presets.group(id)?.name else { return }
            presets.duplicateGroup(id, named: String(localized: "\(name) copy"))
        case nil:
            break
        }
    }

    /// The groups Delete would take the selected preset out of, for the
    /// sheet to ask about first.
    var groupsUsingSelection: [ExportPresetGroup] {
        guard case .preset(let id) = presets.selection else { return [] }
        return presets.groups(containing: id)
    }

    func deleteSelection() {
        switch presets.selection {
        case .preset(let id):
            let wasChecked = presets.checked.contains(id)
            presets.deletePreset(id)
            if wasChecked { replan() }
        case .group(let id):
            presets.deleteGroup(id)
        case nil:
            break
        }
    }

    func restoreBuiltIns() {
        presets.restoreBuiltIns(name: Self.builtInName)
        replan()
    }

    // MARK: - Folders

    /// The folder for presets that save where the user chooses when exporting.
    var chosenFolder: URL? {
        presets.lastFolder.map { URL(fileURLWithPath: $0, isDirectory: true) }
    }

    /// Whether any ticked preset asks for that folder.
    var needsChosenFolder: Bool {
        presets.checkedPresets.contains { $0.location.base == .chosenWhenExporting }
    }

    func chooseExportFolder() {
        guard let url = Self.pickFolder(start: chosenFolder,
                                        message: String(localized: "Choose where the exported files are saved."))
        else { return }
        presets.lastFolder = url.path(percentEncoded: false)
        replan()
    }

    /// A preset's own fixed folder.
    func chooseFixedFolder(for id: UUID) {
        guard var preset = presets.preset(id) else { return }
        var start: URL?
        if case .folder(let path) = preset.location.base, !path.isEmpty { start = URL(fileURLWithPath: path, isDirectory: true) }
        guard let url = Self.pickFolder(start: start, message: String(localized: "Choose the folder this preset saves to."))
        else { return }
        preset.location.base = .folder(path: url.path(percentEncoded: false))
        update(preset)
    }

    private static func pickFolder(start: URL?, message: String) -> URL? {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.canCreateDirectories = true
        panel.allowsMultipleSelection = false
        panel.prompt = String(localized: "Choose")
        panel.message = message
        panel.directoryURL = start
        guard panel.runModal() == .OK else { return nil }
        return panel.url
    }

    // MARK: - The plan

    private var planItems: [ExportPlan.Item] { planAssets.map(Self.planItem) }

    private static func planItem(_ asset: Asset) -> ExportPlan.Item {
        var name = asset.url.deletingPathExtension().lastPathComponent
        if let copy = asset.copyNumber { name += "_copy\(copy)" }
        return ExportPlan.Item(id: asset.id, url: asset.url, name: name, captureDate: asset.captureDate?.date,
                               isClip: asset.kind == .video)
    }

    /// The first target through `preset`, as the editor's example line:
    /// the file name and the folder it lands in. One item, pure: fine per redraw.
    func example(for preset: ExportPreset) -> (folder: URL, file: String)? {
        guard let first = planAssets.first.map(Self.planItem) else { return nil }
        let draft = ExportPlan.draft(items: [first], presets: [preset], chosenFolder: chosenFolder, today: Date())
        guard let output = draft.outputs.first else { return nil }
        return (output.folder, output.base + "." + output.ext)
    }

    private func replan(after delay: Duration? = nil) {
        planTask?.cancel()
        guard isPresenting else { return }
        isPlanning = true
        let items = planItems
        let checked = presets.checkedPresets
        let chosen = chosenFolder
        planTask = Task { [weak self, library] in
            if let delay {
                try? await Task.sleep(for: delay)
                if Task.isCancelled { return }
            }
            let result = await Self.makePlan(items: items, presets: checked, chosen: chosen, library: library)
            guard let self, !Task.isCancelled else { return }
            self.plan = result
            self.planFailed = result == nil
            self.isPlanning = false
        }
    }

    /// Draft, facts, decision: everything that touches a disk off the main actor.
    private static func makePlan(items: [ExportPlan.Item], presets: [ExportPreset], chosen: URL?,
                                 library: LibraryProjectModel) async -> ExportPlan.Plan? {
        let draft = await draft(items: items, presets: presets, chosen: chosen)
        guard let facts = await ExportDestinationCheck.facts(for: draft, library: library) else { return nil }
        return ExportPlan.finish(draft, facts: facts)
    }

    @concurrent
    private static func draft(items: [ExportPlan.Item], presets: [ExportPreset], chosen: URL?) async -> ExportPlan.Draft {
        ExportPlan.draft(items: items, presets: presets, chosenFolder: chosen, today: Date())
    }

    /// The plan's skips as lines: "Web: 3 files — on a camera card".
    func skipLines(_ plan: ExportPlan.Plan) -> [String] {
        presets.checkedPresets.flatMap { preset in
            plan.skipCounts(by: preset.id)
                .sorted { $0.value > $1.value }
                .map { problem, count in
                    String(localized: "\(preset.name): \(count) skipped — \(ExportDestinationCheck.message(for: problem))")
                }
        }
    }

    // MARK: - Running

    /// One item and every output the plan has for it: read once, rendered
    /// per preset.
    struct Job: Sendable {
        let item: Asset
        let recipe: EditRecipe
        let outputs: [Planned]
        /// For a clip: its log correction (if log), and the viewer's switch
        /// that an automatic interpretation follows.
        var log: LogCorrection?
        var viewerCorrects = true
        /// Every look the recipe draws, loaded before the job starts.
        var luts = PinnedLUTs()
    }

    struct Planned: Sendable {
        let output: ExportPlan.Output
        let preset: ExportPreset
    }

    /// One output's outcome, reported as it happens so the count moves per file.
    struct Report: Sendable {
        let item: String
        let preset: String
        let result: Result<URL, any Error>
    }

    func start() {
        guard !isRunning, !isPlanning, let current = plan, !current.outputs.isEmpty else { return }
        isPresenting = false
        let items = planItems
        let assets = planAssets
        let checked = presets.checkedPresets
        let chosen = chosenFolder
        let live = develop.flatMap { develop in develop.target.map { ($0.id, develop.recipe) } }
        let database = library.database
        let provider = library.provider
        let logCorrections = library.logCorrections
        let coordinator = library.scanCoordinator
        let viewerCorrects = UserDefaults.standard.object(forKey: AppSettings.Key.appliesLogCorrection) as? Bool ?? true
        batch = Batch(total: current.outputs.count)
        dismissTask?.cancel()

        task = Task { [weak self, library] in
            // Planned again before the first byte: the sheet can stay open
            // while a card goes in or a folder becomes a source.
            guard let fresh = await Self.makePlan(items: items, presets: checked, chosen: chosen, library: library) else {
                self?.refuse(String(localized: "Nothing was exported: the folders couldn't be checked against your library."))
                return
            }
            // Recorded before the first file is written, so no scan — not even
            // one already running — reads the exports back in.
            if !fresh.registrations.isEmpty {
                do {
                    try await coordinator.registerExportFolders(fresh.registrations.map {
                        ExportFolderPlacement(rootPath: $0.rootPath, relativePath: $0.relativePath)
                    })
                } catch {
                    self?.refuse(String(localized: "Nothing was exported: the export folders couldn't be recorded in your library."))
                    return
                }
            }
            guard let self else { return }
            self.batch?.total = fresh.outputs.count
            self.batch?.skippedCount = fresh.skips.count
            self.batch?.skipped = self.skipLines(fresh)

            let byPreset = Dictionary(checked.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
            let grouped = Dictionary(grouping: fresh.outputs, by: \.item)
            var jobs: [Job] = []
            for index in grouped.keys.sorted() where assets.indices.contains(index) {
                let asset = assets[index]
                let recipe: EditRecipe
                if let live, live.0 == asset.id {
                    recipe = live.1
                } else {
                    recipe = ((try? await database.recipe(for: asset.id)) ?? nil) ?? EditRecipe()
                }
                let planned = (grouped[index] ?? []).compactMap { output in
                    byPreset[output.preset].map { Planned(output: output, preset: $0) }
                }
                var job = Job(item: asset, recipe: recipe, outputs: planned)
                if asset.kind == .video {
                    job.log = await logCorrections.treatment(for: asset).correction
                    job.viewerCorrects = viewerCorrects
                }
                jobs.append(job)
            }
            await self.run(jobs, provider: provider)
        }
    }

    private func refuse(_ message: String) {
        batch = Batch(total: 0, isFinished: true, refusal: message)
        task = nil
    }

    func cancel() {
        guard isRunning else { return }
        batch?.isCancelling = true
        task?.cancel()
    }

    func dismissBatch() {
        guard batch?.isFinished == true else { return }
        batch = nil
    }

    /// One RAW at a time (a decoder holds over a gigabyte), up to two of
    /// anything lighter alongside each other. An item keeps its slot until
    /// every preset of it is written.
    ///
    /// Jobs are child tasks of the batch's task, so Cancel reaches the one
    /// running: it stops before its next file, a clip's encode stops, and
    /// nothing half-written is left behind. Files already written stay.
    private func run(_ jobs: [Job], provider: ThumbnailProvider) async {
        let report: @Sendable (Report) async -> Void = { [weak self] report in await self?.record(report) }
        await withTaskGroup(of: Void.self) { group in
            var running = 0
            var heavyRunning = false
            for var job in jobs {
                if Task.isCancelled { break }
                // Here, one job at a time, so a failed look is reported
                // before the job takes a slot, and each job's cubes are
                // pinned before the catalog's small cache can evict them.
                switch await LUTCatalog.shared.pinned(for: job.item.kind == .video ? job.recipe.videoSubset : job.recipe) {
                case .success(let pinned): job.luts = pinned
                case .failure(let error):
                    for planned in job.outputs {
                        record(Report(item: job.item.filename, preset: planned.preset.name, result: .failure(error)))
                    }
                    continue
                }
                // A RAW decoder holds over a gigabyte; a clip keeps the GPU
                // and the encoder busy for its whole length. Either runs alone.
                let heavy = job.item.kind == .raw || job.item.kind == .video
                while running > 0, heavy || heavyRunning || running >= 2 {
                    guard await group.next() != nil else { break }
                    running -= 1
                }
                if Task.isCancelled { break }
                running += 1
                heavyRunning = heavy
                batch?.current = job.item.filename
                group.addTask { [job] in
                    await Self.perform(job, provider: provider, report: report)
                }
            }
            await group.waitForAll()
        }

        // Whatever never ran — cancelled — is no failure: it was not written.
        if let batch, batch.completed < batch.total { self.batch?.total = batch.completed }
        batch?.current = nil
        batch?.isFinished = true
        task = nil
        scheduleDismiss()
    }

    private func record(_ report: Report) {
        if case .failure(let error) = report.result, error is CancellationError { return }
        batch?.completed += 1
        switch report.result {
        case .success(let url): batch?.outputs.append(url)
        case .failure(let error as LookUnavailable):
            batch?.failures.append(
                String(localized: "\(report.item) (the look “\(error.name)” could not be loaded)"))
        case .failure:
            batch?.failures.append(String(localized: "\(report.item) (\(report.preset))"))
        }
    }

    /// A finished banner stays until dismissed or acted on, but not forever
    /// when everything went well.
    private func scheduleDismiss() {
        dismissTask?.cancel()
        guard let batch, batch.failures.isEmpty, batch.skippedCount == 0, batch.refusal == nil else { return }
        dismissTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(20))
            guard !Task.isCancelled else { return }
            self?.dismissBatch()
        }
    }

    /// The written files, selected in Finder: a Finder window per folder, so
    /// those of the first three folders only.
    func showInFinder() {
        guard let batch, !batch.outputs.isEmpty else { return }
        var folders: [URL] = []
        for url in batch.outputs where !folders.contains(url.deletingLastPathComponent()) {
            folders.append(url.deletingLastPathComponent())
        }
        let shown = Set(folders.prefix(3))
        NSWorkspace.shared.activateFileViewerSelecting(batch.outputs.filter { shown.contains($0.deletingLastPathComponent()) })
    }

    // MARK: - Off the main actor

    /// One item, holding background reads off its volume while it runs.
    @concurrent
    private static func perform(_ job: Job, provider: ThumbnailProvider,
                                report: @escaping @Sendable (Report) async -> Void) async {
        let hold = await provider.beginHold(for: job.item)
        if job.item.kind == .video {
            await exportClip(job, report: report)
        } else {
            await exportStill(job, report: report)
        }
        if let hold { await provider.endHold(hold) }
    }

    /// Reads the original once (cancellably, via `DevelopFileRead.read`), then
    /// develops once at the peak scale across presets (for multi-preset exports)
    /// and streams each preset directly to a temporary file before atomically
    /// placing it under a free name.
    @concurrent
    private static func exportStill(_ job: Job, report: @escaping @Sendable (Report) async -> Void) async {
        let start = ContinuousClock.now
        defer { Trace.note("export \(job.item.filename) ×\(job.outputs.count) \(Trace.ms(since: start))") }
        func fail(_ error: any Error, _ planned: [Planned]) async {
            for each in planned {
                await report(Report(item: job.item.filename, preset: each.preset.name, result: .failure(error)))
            }
        }
        let source: DevelopSource
        let metadata: ExportMetadata?
        do {
            let data = try DevelopFileRead.read(job.item.url)
            try Task.checkCancellation()
            source = job.item.kind == .raw
                ? try DevelopSource(rawData: data, identifierHint: job.item.url.pathExtension)
                : try DevelopSource(stillData: data)
            metadata = ExportMetadata(data: data)
        } catch {
            await fail(error, job.outputs)
            return
        }
        let engine = DevelopEngine(luts: job.luts)
        let ordered = job.outputs.sorted { a, b in
            let x = ExportRenderer.outputSize(source: source, recipe: job.recipe, options: a.preset.options)
            let y = ExportRenderer.outputSize(source: source, recipe: job.recipe, options: b.preset.options)
            return x.width * x.height > y.width * y.height
        }
        if ordered.count > 1 {
            let developed: DevelopedExport
            do {
                let maxScale = ExportRenderer.maxDevelopScale(
                    source: source, recipe: job.recipe, for: ordered.map(\.preset.options))
                try Task.checkCancellation()
                developed = try ExportRenderer.developForExport(
                    source: source, recipe: job.recipe, maxScale: maxScale, engine: engine)
            } catch {
                await fail(error, ordered)
                return
            }
            for planned in ordered {
                if Task.isCancelled { return }
                let folder = planned.output.folder
                let temporary = ExportFileWriter.temporaryURL(in: folder, extension: planned.output.ext)
                let result: Result<URL, any Error>
                do {
                    try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
                    try ExportRenderer.encode(developed, options: planned.preset.options,
                                              metadata: metadata, to: temporary)
                    try Task.checkCancellation()
                    result = .success(try ExportFileWriter.place(
                        temporary, base: planned.output.base, ext: planned.output.ext, in: folder))
                } catch {
                    result = .failure(Task.isCancelled ? CancellationError() : error)
                }
                try? FileManager.default.removeItem(at: temporary)
                await report(Report(item: job.item.filename, preset: planned.preset.name, result: result))
            }
            return
        }
        for planned in ordered {
            if Task.isCancelled { return }
            let folder = planned.output.folder
            let temporary = ExportFileWriter.temporaryURL(in: folder, extension: planned.output.ext)
            let result: Result<URL, any Error>
            do {
                try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
                try ExportRenderer.render(source: source, recipe: job.recipe, options: planned.preset.options,
                                          metadata: metadata, to: temporary, engine: engine)
                try Task.checkCancellation()
                result = .success(try ExportFileWriter.place(
                    temporary, base: planned.output.base, ext: planned.output.ext, in: folder))
            } catch {
                result = .failure(Task.isCancelled ? CancellationError() : error)
            }
            try? FileManager.default.removeItem(at: temporary)
            await report(Report(item: job.item.filename, preset: planned.preset.name, result: result))
        }
    }

    /// Develops a clip once per preset into a temporary movie in its folder,
    /// then moves it to a name that did not exist. Cancelled, the encode
    /// stops and the temporary movie is removed.
    @concurrent
    private static func exportClip(_ job: Job, report: @escaping @Sendable (Report) async -> Void) async {
        for planned in job.outputs {
            if Task.isCancelled { return }
            guard let format = planned.preset.clips.videoFormat else { continue }
            let start = ContinuousClock.now
            let folder = planned.output.folder
            let temporary = ExportFileWriter.temporaryURL(in: folder, extension: "mov")
            let result: Result<URL, any Error>
            do {
                try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
                try await VideoExporter.export(job.item.url, recipe: job.recipe, log: job.log,
                                               viewerCorrects: job.viewerCorrects, format: format,
                                               size: planned.preset.options.size,
                                               metadata: planned.preset.options.metadata,
                                               luts: job.luts, to: temporary)
                try Task.checkCancellation()
                result = .success(try ExportFileWriter.place(temporary, base: planned.output.base, ext: "mov", in: folder))
            } catch {
                result = .failure(Task.isCancelled ? CancellationError() : error)
            }
            try? FileManager.default.removeItem(at: temporary)
            Trace.note("export clip \(job.item.filename) \(planned.preset.fileTag) \(Trace.ms(since: start))")
            await report(Report(item: job.item.filename, preset: planned.preset.name, result: result))
        }
    }
}
