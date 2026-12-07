import AppKit
import MirumeCore
import MirumeDB
import MirumeDevelop
import MirumeMedia
import SwiftUI
import UniformTypeIdentifiers

/// Export Look as LUT… (COMPARE-LUT-PLAN C4): the current edit's colour
/// stages baked into a `.cube` file for another host — Resolve, a Lumix
/// body, this app's own library.
///
/// The bake is `ExportLUT.bake`, which renders a lattice through the real
/// engine, so whatever the look does to a photograph it does to the table.
/// What a 3D LUT cannot carry — anything that depends on *where* a pixel is
/// or on the picture's own structure — `ExportLUT.bakeableRecipe` strips and
/// names, and this sheet shows the list rather than exporting quietly less
/// than the canvas shows. White balance and the base characteristics are out
/// for a different reason: they run before the colour stages, so baking them
/// would move the table's inputs away from what its cells are indexed by.
///
/// Two conventions the sheet enforces for the writer: a Lumix photo style is
/// V-Log in, at most 33 points, with `#LUMIXPHOTOSTYLE` as line one (a file
/// without the header is still read as V-Log by the camera, plan line 12);
/// everything else is the plain `.cube`.
struct ExportLUTSheet: View {
    @Environment(DevelopModel.self) private var develop
    let onDone: () -> Void

    @State private var name = ""
    @State private var includeStack = true
    @State private var target: EditRecipe.LUTDomain = .displaySRGB
    @State private var dimension = 33
    @State private var addToLibrary = true
    @State private var exporting = false
    @State private var failure: String?

    /// The export's colour-only recipe and what was left out of it.
    private var bakeable: (reduced: EditRecipe, excluded: [String]) {
        ExportLUT.bakeableRecipe(develop.recipe.normalized)
    }
    private var hasStack: Bool { develop.recipe.normalized.luts?.isEmpty == false }
    private var isLumix: Bool { target == .panasonicVLog }
    private var dimensions: [Int] { isLumix ? [17, 33] : [17, 33, 65] }
    private var trimmedName: String { name.trimmingCharacters(in: .whitespaces) }

    /// The domains a table can be baked for: display sRGB, and every log
    /// curve whose maths is published. DJI D-Log M is not — the bake would
    /// refuse it, so the picker does first.
    private static let targets: [EditRecipe.LUTDomain] = EditRecipe.LUTDomain.allCases.filter {
        $0 == .displaySRGB || $0.logInput != nil
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Export Look as LUT").font(.headline)

            TextField("Name", text: $name)
                .textFieldStyle(.roundedBorder)

            if hasStack {
                Toggle("Include the LUT stack", isOn: $includeStack)
                    .toggleStyle(.checkbox)
                Text(includeStack
                     ? "The film simulation or LUTs in this edit are baked into the table."
                     : "Only this edit's own colour tools are baked, so the result can sit on top of a film simulation later.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            Picker("Target", selection: $target) {
                ForEach(Self.targets, id: \.self) { domain in
                    Self.label(for: domain).tag(domain)
                }
            }
            .onChange(of: target) { _, _ in
                if !dimensions.contains(dimension) { dimension = 33 }
            }
            if !isLumix && target != .displaySRGB {
                Text("Camera log in, Rec.709 out — for footage recorded in this format.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if isLumix {
                Text("Written as a Lumix photo style: V-Log in, Rec.709 out, up to 33 points, with the camera's header on the first line.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            Picker("Resolution", selection: $dimension) {
                ForEach(dimensions, id: \.self) { size in
                    Text(verbatim: "\(size) × \(size) × \(size)").tag(size)
                }
            }

            let excluded = excludedNames
            if !excluded.isEmpty {
                Divider()
                Text("Not in the LUT — a LUT maps colour to colour and cannot carry these:")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                Text(verbatim: excluded.formatted(.list(type: .and)))
                    .font(.caption)
                    .fixedSize(horizontal: false, vertical: true)
            }

            Text("Applied in this app, a LUT's output is limited to 0–1, so a look that pushes brighter than white will not fully round-trip.")
                .font(.caption)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)

            Toggle("Also add to the LUT library", isOn: $addToLibrary)
                .toggleStyle(.checkbox)

            Divider()
            HStack {
                if exporting { ProgressView().controlSize(.small) }
                Spacer()
                Button("Cancel", role: .cancel, action: onDone)
                    .keyboardShortcut(.cancelAction)
                    .disabled(exporting)
                Button("Export…") { export() }
                    .keyboardShortcut(.defaultAction)
                    .disabled(trimmedName.isEmpty || exporting)
            }
        }
        .padding(20)
        .frame(width: 380)
        .onAppear {
            if name.isEmpty {
                let stem = develop.target?.url.deletingPathExtension().lastPathComponent ?? ""
                name = stem.isEmpty ? String(localized: "My Look") : String(localized: "\(stem) Look")
            }
        }
        .alert(String(localized: "Couldn't Export LUT"), isPresented: Binding(
            get: { failure != nil }, set: { if !$0 { failure = nil } })) {
            Button(String(localized: "OK")) {}
        } message: {
            Text(verbatim: failure ?? "")
        }
    }

    /// The stripped stages, in the panel's words. The keys are the recipe's
    /// own property names, which are the `Tool` raw values.
    private var excludedNames: [String] {
        bakeable.excluded.compactMap { EditRecipe.Tool(rawValue: $0)?.title }
    }

    private static func label(for domain: EditRecipe.LUTDomain) -> Text {
        switch domain {
        case .displaySRGB: Text("Standard display (sRGB in, sRGB out)")
        case .panasonicVLog: Text("Lumix camera (V-Log in, photo-style header)")
        default: Text(domain.title)
        }
    }

    // MARK: - The export

    /// What the bake needs, carried off the main actor in one value.
    private struct Job: Sendable {
        let recipe: EditRecipe
        let dimension: Int
        let domain: EditRecipe.LUTDomain
        let lumixStyle: Bool
        let title: String
        let url: URL
        let addToLibrary: Bool
    }

    private func export() {
        let panel = NSSavePanel()
        panel.allowedContentTypes = [UTType(filenameExtension: "cube") ?? .data]
        panel.nameFieldStringValue = trimmedName + ".cube"
        panel.canCreateDirectories = true
        panel.message = String(localized: "Choose where to save the LUT.")
        guard panel.runModal() == .OK, let url = panel.url else { return }

        var recipe = bakeable.reduced
        if !includeStack { recipe.luts = nil }
        let job = Job(recipe: recipe, dimension: dimension, domain: target, lumixStyle: isLumix,
                      title: trimmedName, url: url, addToLibrary: addToLibrary)
        exporting = true
        Task {
            // The panel lets the user pick any folder, a card's included.
            if let refused = await ExportDestinationCheck.problem(
                forFolder: url.deletingLastPathComponent(), library: develop.libraryForExportCheck) {
                exporting = false
                failure = refused
                return
            }
            let problem = await Self.run(job)
            exporting = false
            if let problem {
                failure = problem
            } else {
                if job.addToLibrary { develop.lutLibraryVersion += 1 }
                onDone()
            }
        }
    }

    /// Bake, format, write, and optionally import — off the main thread; a
    /// 65³ lattice is a render like any other. The library import goes
    /// through the catalog's store, never a bare `LUTStore()`, so a Debug
    /// export lands in Debug's library.
    @concurrent
    private static func run(_ job: Job) async -> String? {
        do {
            let baked = try ExportLUT.bake(recipe: job.recipe, dimension: job.dimension,
                                           domain: job.domain, luts: LUTCatalog.shared)
            let cube = CubeLUT(dimension: baked.dimension, data: baked.data,
                               domainMin: SIMD3(repeating: 0), domainMax: SIMD3(repeating: 1),
                               digestHex: "", name: job.title)
            let version = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "?"
            let data = CubeLUTWriter.write(cube: cube, title: job.title, domain: job.domain,
                                           lumixStyle: job.lumixStyle,
                                           comments: ["Exported from Mirume \(version)"])
            try data.write(to: job.url, options: .atomic)
            if job.addToLibrary {
                _ = try LUTCatalog.store.importLUT(at: job.url)
            }
            return nil
        } catch {
            return error.localizedDescription
        }
    }
}

extension DevelopModel {
    /// Whether Export Look as LUT… has anything to bake: a photo is open and
    /// its edit leaves something behind once the un-bakeable stages are
    /// stripped.
    var canExportLook: Bool {
        target != nil && !ExportLUT.bakeableRecipe(recipe.normalized).reduced.isIdentity
    }
}

/// File ▸ Export Look as LUT…, beside Export….
struct ExportLookCommand: View {
    let commands: CommandSource

    var body: some View {
        Button("Export Look as LUT…") { commands.develop?.exportingLUT = true }
            .disabled(!(commands.develop?.canExportLook ?? false) || !commands.libraryWindowIsKey)
    }
}
