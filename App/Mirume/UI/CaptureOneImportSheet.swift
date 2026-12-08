import AppKit
import MirumeCore
import MirumeDB
import SwiftUI
import UniformTypeIdentifiers

/// Native sheet for inspecting and importing albums, groups, smart views,
/// ratings, color labels, and keywords from a Capture One catalog
/// (`.cocatalog` / `.cocatalogdb`) into Mirume's existing library.
struct CaptureOneImportSheet: View {
    let model: LibraryProjectModel

    @Environment(\.dismiss) private var dismiss

    @State private var phase: Phase = .picking
    @State private var mappings: [String: String] = [:]
    @State private var preview: CaptureOneCatalogImporter.MappingPreview?
    @State private var options = CaptureOneCatalogImporter.Options()
    @State private var errorMessage: String?
    @State private var evaluateTask: Task<Void, Never>?

    private enum Phase {
        case picking
        case loading(URL)
        case review(CaptureOneCatalogImporter.Inspection)
        case importing(CaptureOneCatalogImporter.Inspection)
        case done(CaptureOneCatalogImporter.Report)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            header

            Divider()

            switch phase {
            case .picking:
                pickingView
            case .loading(let url):
                loadingView(url: url)
            case .review(let inspection):
                reviewView(inspection: inspection)
            case .importing(let inspection):
                importingView(inspection: inspection)
            case .done(let report):
                reportView(report: report)
            }

            if let errorMessage {
                Label(errorMessage, systemImage: "exclamationmark.triangle.fill")
                    .font(.callout)
                    .foregroundStyle(.red)
                    .fixedSize(horizontal: false, vertical: true)
            }

            Divider()

            footer
        }
        .padding(20)
        .frame(width: 680)
        .onDisappear { evaluateTask?.cancel() }
    }

    private var header: some View {
        HStack {
            VStack(alignment: .leading, spacing: 2) {
                Text("Import Capture One Catalog")
                    .font(.headline)
                Text("Read-only on your Capture One catalog. Matches folders already in Mirume without moving or modifying any files.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Spacer()
        }
    }

    // MARK: - Phases

    private var pickingView: some View {
        VStack(spacing: 14) {
            Image(systemName: "tray.and.arrow.down")
                .font(.system(size: 32))
                .foregroundStyle(.secondary)
            Text("Choose a Capture One catalog (.cocatalog or .cocatalogdb)")
                .font(.body)
            Text("You can map Capture One’s top-level folders to folders already scanned in Mirume before anything is imported.")
                .font(.caption)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 440)
            Button("Choose Catalog…") { chooseCatalog() }
                .controlSize(.large)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 28)
    }

    private func loadingView(url: URL) -> some View {
        VStack(spacing: 12) {
            ProgressView()
            Text("Inspecting “\(url.lastPathComponent)”…")
                .foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 36)
    }

    private func importingView(inspection: CaptureOneCatalogImporter.Inspection) -> some View {
        VStack(spacing: 12) {
            ProgressView()
            Text("Importing from “\(inspection.catalogName)”…")
                .foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 36)
    }

    private func reviewView(inspection: CaptureOneCatalogImporter.Inspection) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 12) {
                Label(inspection.catalogName, systemImage: "doc.text.magnifyingglass")
                    .font(.subheadline.weight(.semibold))
                Spacer()
                Text("\(inspection.totalImages) images · \(inspection.albums.count) albums · \(inspection.smartAlbums.count) smart views")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .monospacedDigit()
                Button("Change…") { chooseCatalog() }
                    .controlSize(.small)
            }

            // Folder Mapping Table
            VStack(alignment: .leading, spacing: 6) {
                Text("Folder Mapping (Capture One → Mirume)")
                    .font(.subheadline.weight(.medium))
                Text("Point each Capture One root folder to the corresponding folder already in Mirume.")
                    .font(.caption)
                    .foregroundStyle(.secondary)

                ScrollView {
                    VStack(spacing: 8) {
                        ForEach(inspection.roots) { root in
                            rootMappingRow(root: root, inspection: inspection)
                        }
                    }
                    .padding(.vertical, 2)
                }
                .frame(minHeight: 90, maxHeight: 210)

                if let preview {
                    HStack {
                        let matchedAlbumsText = preview.totalAlbumMembers > 0
                            ? String(localized: "Album items matched: \(preview.totalMatchedAlbumMembers) / \(preview.totalAlbumMembers)")
                            : ""
                        Text("Matched images: \(preview.totalMatchedImages) / \(inspection.totalImages)")
                            .font(.caption)
                            .foregroundStyle(preview.totalMatchedImages > 0 ? .primary : .secondary)
                            .monospacedDigit()
                        if !matchedAlbumsText.isEmpty {
                            Text("·")
                                .foregroundStyle(.tertiary)
                            Text(matchedAlbumsText)
                                .font(.caption)
                                .foregroundStyle(.secondary)
                                .monospacedDigit()
                        }
                        Spacer()
                    }
                }
            }

            Divider()

            // Import Options
            VStack(alignment: .leading, spacing: 8) {
                Text("What to Import")
                    .font(.subheadline.weight(.medium))

                Toggle(isOn: $options.importAlbums) {
                    Text("Albums & Groups (\(inspection.albums.count) albums, \(inspection.groups.count) groups)")
                }

                Toggle(isOn: $options.importSmartAlbums) {
                    let unsupportedCount = inspection.smartAlbums.filter { !$0.unsupportedRules.isEmpty }.count
                    if unsupportedCount > 0 {
                        Text("Smart Views (\(inspection.smartAlbums.count) smart views — \(unsupportedCount) with skipped C1-only rules)")
                    } else {
                        Text("Smart Views (\(inspection.smartAlbums.count) smart views)")
                    }
                }

                Toggle(isOn: $options.importRatings) {
                    Text("Star Ratings (\(inspection.ratedImageCount) rated images)")
                }
                if options.importRatings {
                    Toggle("Overwrite existing Mirume ratings", isOn: $options.overwriteExistingRatings)
                        .padding(.leading, 20)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }

                Toggle(isOn: $options.importColorLabels) {
                    Text("Color Labels (\(inspection.labeledImageCount) labeled images)")
                }
                if options.importColorLabels {
                    Toggle("Overwrite existing Mirume color labels", isOn: $options.overwriteExistingLabels)
                        .padding(.leading, 20)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }

                Toggle(isOn: $options.importKeywords) {
                    Text("Keywords (\(inspection.keywordedImageCount) tagged images — merged as Mirume tags)")
                }
            }
        }
    }

    private func rootMappingRow(
        root: CaptureOneCatalogImporter.CatalogRoot,
        inspection: CaptureOneCatalogImporter.Inspection
    ) -> some View {
        let currentPath = mappings[root.prefix] ?? ""
        let matched = preview?.rootMatches[root.prefix] ?? (currentPath == root.suggestedLocalPath ? root.matchedImages : 0)

        return HStack(spacing: 8) {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 4) {
                    Text(root.prefix)
                        .font(.callout.monospaced())
                        .lineLimit(1)
                        .truncationMode(.middle)
                    if root.isManaged {
                        Text("In Catalog")
                            .font(.caption2)
                            .padding(.horizontal, 5)
                            .padding(.vertical, 1)
                            .background(.quaternary, in: .capsule)
                    }
                }
                Text(root.albumMemberCount > 0
                     ? String(localized: "\(root.imageCount) images (\(root.albumMemberCount) in albums)")
                     : String(localized: "\(root.imageCount) images"))
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .monospacedDigit()
            }
            .frame(width: 205, alignment: .leading)

            Image(systemName: "arrow.right")
                .font(.caption)
                .foregroundStyle(.tertiary)

            TextField(
                String(localized: "Not mapped"),
                text: Binding(
                    get: { mappings[root.prefix] ?? "" },
                    set: { newValue in
                        mappings[root.prefix] = newValue
                        scheduleEvaluate(inspection: inspection)
                    }
                )
            )
            .textFieldStyle(.roundedBorder)
            .font(.callout)

            if !inspection.mirumeRoots.isEmpty {
                Menu {
                    ForEach(inspection.mirumeRoots, id: \.id) { source in
                        Button(source.url.path(percentEncoded: false)) {
                            mappings[root.prefix] = source.url.path(percentEncoded: false)
                            scheduleEvaluate(inspection: inspection)
                        }
                    }
                    Divider()
                    Button("Choose Folder…") {
                        chooseFolder(for: root.prefix, inspection: inspection)
                    }
                    if !currentPath.isEmpty {
                        Divider()
                        Button("Clear Mapping") {
                            mappings[root.prefix] = ""
                            scheduleEvaluate(inspection: inspection)
                        }
                    }
                } label: {
                    Image(systemName: "folder.badge.gearshape")
                }
                .menuStyle(.borderlessButton)
                .fixedSize()
                .help("Pick an existing Mirume folder or choose a subfolder")
            } else {
                Button("Choose…") {
                    chooseFolder(for: root.prefix, inspection: inspection)
                }
                .controlSize(.small)
            }

            Text("\(matched)/\(root.imageCount)")
                .font(.caption.monospacedDigit())
                .foregroundStyle(matched == root.imageCount && root.imageCount > 0
                                 ? Color.green
                                 : (matched > 0 ? Color.orange : Color.secondary))
                .frame(width: 78, alignment: .trailing)
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 6)
        .background(.quaternary.opacity(0.4), in: RoundedRectangle(cornerRadius: 6))
    }

    private func reportView(report: CaptureOneCatalogImporter.Report) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Label("Import Complete", systemImage: "checkmark.circle.fill")
                .font(.title3.weight(.semibold))
                .foregroundStyle(.green)

            Grid(alignment: .leading, horizontalSpacing: 16, verticalSpacing: 6) {
                GridRow {
                    Text("Matched images").foregroundStyle(.secondary)
                    Text("\(report.matchedImages) matched, \(report.unmatchedImages) unmatched").monospacedDigit()
                }
                GridRow {
                    Text("Groups").foregroundStyle(.secondary)
                    Text("\(report.groupsCreated) created, \(report.groupsUpdated) updated").monospacedDigit()
                }
                GridRow {
                    Text("Albums").foregroundStyle(.secondary)
                    Text("\(report.albumsCreated) created, \(report.albumsUpdated) updated (\(report.albumMembershipsAdded) items added)").monospacedDigit()
                }
                GridRow {
                    Text("Smart Views").foregroundStyle(.secondary)
                    Text("\(report.smartAlbumsCreated) created, \(report.smartAlbumsUpdated) updated").monospacedDigit()
                }
                GridRow {
                    Text("Ratings & Labels").foregroundStyle(.secondary)
                    Text("\(report.ratingsApplied) updated").monospacedDigit()
                }
                GridRow {
                    Text("Keywords").foregroundStyle(.secondary)
                    Text("\(report.keywordLinksAdded) tag links added").monospacedDigit()
                }
            }
            .font(.callout)

            if !report.warnings.isEmpty {
                Divider()
                Text("Notes")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                ScrollView {
                    VStack(alignment: .leading, spacing: 4) {
                        ForEach(report.warnings, id: \.self) { warning in
                            Text("• \(warning)")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .frame(maxHeight: 90)
            }
        }
        .padding(.vertical, 8)
    }

    // MARK: - Footer

    @ViewBuilder
    private var footer: some View {
        HStack {
            Spacer()
            switch phase {
            case .picking, .loading:
                Button("Cancel", role: .cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
            case .review(let inspection):
                Button("Cancel", role: .cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button("Import") { startImport(inspection: inspection) }
                    .keyboardShortcut(.defaultAction)
                    .disabled(
                        !options.importAlbums && !options.importSmartAlbums
                        && !options.importRatings && !options.importColorLabels && !options.importKeywords
                    )
            case .importing:
                EmptyView()
            case .done:
                Button("Done") { dismiss() }
                    .keyboardShortcut(.defaultAction)
            }
        }
    }

    // MARK: - Actions

    private func chooseCatalog() {
        let panel = NSOpenPanel()
        panel.title = String(localized: "Choose Capture One Catalog")
        panel.canChooseFiles = true
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = false
        panel.treatsFilePackagesAsDirectories = false
        var types: [UTType] = []
        if let catalogType = UTType(filenameExtension: "cocatalog") { types.append(catalogType) }
        if let dbType = UTType(filenameExtension: "cocatalogdb") { types.append(dbType) }
        if !types.isEmpty { panel.allowedContentTypes = types }

        guard panel.runModal() == .OK, let url = panel.url else { return }
        inspect(url: url)
    }

    private func chooseFolder(for prefix: String, inspection: CaptureOneCatalogImporter.Inspection) {
        let panel = NSOpenPanel()
        panel.title = String(localized: "Locate Folder for “\(prefix)”")
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = false
        if let current = mappings[prefix], !current.isEmpty {
            panel.directoryURL = URL(filePath: current, directoryHint: .isDirectory)
        } else if let first = inspection.mirumeRoots.first {
            panel.directoryURL = first.url
        }
        guard panel.runModal() == .OK, let url = panel.url else { return }
        mappings[prefix] = url.path(percentEncoded: false)
        scheduleEvaluate(inspection: inspection)
    }

    private func inspect(url: URL) {
        errorMessage = nil
        phase = .loading(url)
        let library = model.services.library
        Task {
            do {
                let inspection = try await CaptureOneCatalogImporter.inspect(catalogAt: url, against: library)
                var initial: [String: String] = [:]
                for root in inspection.roots {
                    if let suggested = root.suggestedLocalPath {
                        initial[root.prefix] = suggested
                    }
                }
                mappings = initial
                phase = .review(inspection)
                scheduleEvaluate(inspection: inspection)
            } catch {
                errorMessage = error.localizedDescription
                phase = .picking
            }
        }
    }

    private func scheduleEvaluate(inspection: CaptureOneCatalogImporter.Inspection) {
        evaluateTask?.cancel()
        let currentMappings = mappings
        let library = model.services.library
        evaluateTask = Task {
            try? await Task.sleep(for: .milliseconds(150))
            guard !Task.isCancelled else { return }
            if let result = try? await CaptureOneCatalogImporter.evaluateMappings(
                currentMappings, catalogAt: inspection.catalogURL, against: library
            ) {
                guard !Task.isCancelled else { return }
                preview = result
            }
        }
    }

    private func startImport(inspection: CaptureOneCatalogImporter.Inspection) {
        errorMessage = nil
        phase = .importing(inspection)
        let currentMappings = mappings
        let currentOptions = options
        let library = model.services.library
        Task {
            do {
                let report = try await CaptureOneCatalogImporter.performImport(
                    catalogAt: inspection.catalogURL,
                    mappings: currentMappings,
                    options: currentOptions,
                    into: library
                )
                model.scheduleSmartAlbumCountRefresh()
                phase = .done(report)
            } catch {
                errorMessage = error.localizedDescription
                phase = .review(inspection)
            }
        }
    }
}
