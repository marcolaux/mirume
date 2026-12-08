import MirumeCore
import MirumeDB
import SwiftUI

/// Sheet for creating or editing a Smart View (Smart Album).
struct SmartAlbumEditorSheet: View {
    let existing: SmartAlbum?
    let initialParentID: AlbumGroupID?
    let groups: [AlbumGroup]
    let library: LibraryDatabase
    let projectMembership: MembershipScope?
    let onSave: (String, SmartAlbumPredicate, AlbumGroupID?) -> Void

    @Environment(\.dismiss) private var dismiss

    @State private var name: String
    @State private var parentID: AlbumGroupID?
    @State private var matchKind: SmartAlbumPredicate.MatchKind
    @State private var rules: [SmartAlbumRule]
    @State private var previewCount: Int?
    @State private var previewTask: Task<Void, Never>?

    init(
        existing: SmartAlbum? = nil,
        initialParentID: AlbumGroupID? = nil,
        groups: [AlbumGroup],
        library: LibraryDatabase,
        projectMembership: MembershipScope?,
        onSave: @escaping (String, SmartAlbumPredicate, AlbumGroupID?) -> Void
    ) {
        self.existing = existing
        self.initialParentID = initialParentID
        self.groups = groups
        self.library = library
        self.projectMembership = projectMembership
        self.onSave = onSave

        _name = State(initialValue: existing?.name ?? "")
        _parentID = State(initialValue: existing?.parentID ?? initialParentID)

        if let existing {
            let (kind, extracted) = Self.flattenForEditor(existing.predicate)
            _matchKind = State(initialValue: kind)
            _rules = State(initialValue: extracted.isEmpty
                ? [SmartAlbumRule(field: .rating, op: .greaterThanOrEqual, value: .int(3))]
                : extracted)
        } else {
            _matchKind = State(initialValue: .all)
            _rules = State(initialValue: [
                SmartAlbumRule(field: .rating, op: .greaterThanOrEqual, value: .int(3)),
            ])
        }
    }

    private var currentPredicate: SmartAlbumPredicate {
        .group(match: matchKind, children: rules.map(SmartAlbumPredicate.rule))
    }

    private var canSave: Bool {
        !name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && !rules.isEmpty
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text(existing == nil ? String(localized: "New Smart View") : String(localized: "Edit Smart View"))
                .font(.headline)

            Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: 12, verticalSpacing: 10) {
                GridRow {
                    Text("Name")
                        .foregroundStyle(.secondary)
                        .gridColumnAlignment(.trailing)
                    TextField(String(localized: "e.g. 5-Star RAWs"), text: $name)
                        .textFieldStyle(.roundedBorder)
                }
                if !groups.isEmpty {
                    GridRow {
                        Text("Group")
                            .foregroundStyle(.secondary)
                        Picker("Group", selection: $parentID) {
                            Text("None").tag(Optional<AlbumGroupID>.none)
                            ForEach(groups) { group in
                                Text(group.name).tag(Optional(group.id))
                            }
                        }
                        .labelsHidden()
                        .frame(maxWidth: 220, alignment: .leading)
                    }
                }
            }

            Divider()

            HStack(spacing: 6) {
                Text("Match")
                Picker("Match", selection: $matchKind) {
                    Text("All").tag(SmartAlbumPredicate.MatchKind.all)
                    Text("Any").tag(SmartAlbumPredicate.MatchKind.any)
                }
                .labelsHidden()
                .frame(width: 80)
                Text("of the following rules:")
                Spacer()
                if let previewCount {
                    Text(previewCount == 1
                         ? String(localized: "1 matching item")
                         : String(localized: "\(previewCount) matching items"))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .monospacedDigit()
                }
            }

            ScrollView {
                VStack(spacing: 8) {
                    ForEach($rules) { $rule in
                        RuleEditorRow(
                            rule: $rule,
                            canRemove: rules.count > 1,
                            onRemove: { rules.removeAll { $0.id == rule.id } }
                        )
                    }
                }
                .padding(.vertical, 2)
            }
            .frame(minHeight: 110, maxHeight: 240)

            Button {
                rules.append(SmartAlbumRule(field: .tag, op: .contains, value: .text("")))
            } label: {
                Label("Add Rule", systemImage: "plus.circle")
            }
            .buttonStyle(.borderless)

            Divider()

            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button(existing == nil ? String(localized: "Create") : String(localized: "Save")) {
                    onSave(name.trimmingCharacters(in: .whitespacesAndNewlines), currentPredicate, parentID)
                    dismiss()
                }
                .keyboardShortcut(.defaultAction)
                .disabled(!canSave)
            }
        }
        .padding(20)
        .frame(width: 580)
        .onAppear { schedulePreview() }
        .onChange(of: rules) { _, _ in schedulePreview() }
        .onChange(of: matchKind) { _, _ in schedulePreview() }
        .onDisappear { previewTask?.cancel() }
    }

    private func schedulePreview() {
        previewTask?.cancel()
        let predicate = currentPredicate
        let membership = projectMembership
        previewTask = Task {
            try? await Task.sleep(for: .milliseconds(150))
            guard !Task.isCancelled else { return }
            let count = try? await library.countMatching(predicate, in: membership)
            guard !Task.isCancelled else { return }
            previewCount = count
        }
    }

    /// Unwraps single-child nested groups (such as Capture One's
    /// `AND(OR(rule1), OR(rule2))`) so imported Smart Views edit cleanly.
    private static func flattenForEditor(
        _ predicate: SmartAlbumPredicate
    ) -> (SmartAlbumPredicate.MatchKind, [SmartAlbumRule]) {
        switch predicate {
        case .rule(let r):
            return (.all, [r])
        case let .group(match, children):
            var flat: [SmartAlbumRule] = []
            for child in children {
                switch child {
                case .rule(let r):
                    flat.append(r)
                case .group(_, let nested):
                    flat.append(contentsOf: collectRules(nested))
                }
            }
            return (match, flat)
        }
    }

    private static func collectRules(_ nodes: [SmartAlbumPredicate]) -> [SmartAlbumRule] {
        var result: [SmartAlbumRule] = []
        for node in nodes {
            switch node {
            case .rule(let r): result.append(r)
            case .group(_, let children): result.append(contentsOf: collectRules(children))
            }
        }
        return result
    }
}

private struct RuleEditorRow: View {
    @Binding var rule: SmartAlbumRule
    let canRemove: Bool
    let onRemove: () -> Void

    private var supportedOperators: [SmartAlbumRule.Operator] {
        SmartAlbumRule.supportedOperators(for: rule.field)
    }

    var body: some View {
        HStack(spacing: 8) {
            Picker("Field", selection: Binding(
                get: { rule.field },
                set: { newField in
                    rule.field = newField
                    let ops = SmartAlbumRule.supportedOperators(for: newField)
                    if !ops.contains(rule.op), let first = ops.first {
                        rule.op = first
                    }
                    rule.value = defaultValue(for: newField, op: rule.op)
                }
            )) {
                ForEach(SmartAlbumRule.Field.allCases, id: \.self) { field in
                    Text(field.localizedName).tag(field)
                }
            }
            .labelsHidden()
            .frame(width: 130)

            Picker("Operator", selection: Binding(
                get: { supportedOperators.contains(rule.op) ? rule.op : (supportedOperators.first ?? .equals) },
                set: { newOp in
                    rule.op = newOp
                    if newOp == .isEmpty || newOp == .isNotEmpty {
                        rule.value = .none
                    } else if case .none = rule.value {
                        rule.value = defaultValue(for: rule.field, op: newOp)
                    }
                }
            )) {
                ForEach(supportedOperators, id: \.self) { op in
                    Text(op.localizedName).tag(op)
                }
            }
            .labelsHidden()
            .frame(width: 140)

            valueEditor
                .frame(maxWidth: .infinity, alignment: .leading)

            Button(action: onRemove) {
                Image(systemName: "minus.circle")
                    .foregroundStyle(.secondary)
            }
            .buttonStyle(.borderless)
            .disabled(!canRemove)
            .help(String(localized: "Remove Rule"))
        }
    }

    @ViewBuilder
    private var valueEditor: some View {
        if rule.op == .isEmpty || rule.op == .isNotEmpty {
            Spacer()
        } else {
            switch rule.field {
            case .rating:
                Picker("Rating", selection: Binding(
                    get: {
                        if case .int(let n) = rule.value { return n }
                        return 0
                    },
                    set: { rule.value = .int($0) }
                )) {
                    Text("Unrated (0)").tag(0)
                    Text("★ (1)").tag(1)
                    Text("★★ (2)").tag(2)
                    Text("★★★ (3)").tag(3)
                    Text("★★★★ (4)").tag(4)
                    Text("★★★★★ (5)").tag(5)
                    Divider()
                    Text("Rejected").tag(-1)
                }
                .labelsHidden()

            case .colorLabel:
                Picker("Color Label", selection: Binding(
                    get: { ColorLabel(xmpLabel: rule.value.textValue) ?? .red },
                    set: { rule.value = .text($0.xmpName) }
                )) {
                    ForEach(ColorLabel.allCases, id: \.self) { label in
                        HStack {
                            Image(systemName: "circle.fill")
                                .foregroundStyle(label.swiftUIColor)
                            Text(label.localizedName)
                        }
                        .tag(label)
                    }
                }
                .labelsHidden()

            case .mediaKind:
                Picker("Kind", selection: Binding(
                    get: { MediaKind(rawValue: rule.value.textValue) ?? .raw },
                    set: { rule.value = .text($0.rawValue) }
                )) {
                    Text("RAW").tag(MediaKind.raw)
                    Text("Photos").tag(MediaKind.photo)
                    Text("Video").tag(MediaKind.video)
                }
                .labelsHidden()

            case .isEdited:
                Picker("Edited", selection: Binding(
                    get: {
                        if case .bool(let b) = rule.value { return b }
                        return true
                    },
                    set: { rule.value = .bool($0) }
                )) {
                    Text("Edited").tag(true)
                    Text("Unedited").tag(false)
                }
                .labelsHidden()

            case .captureDate:
                if rule.op == .inLastDays {
                    HStack(spacing: 4) {
                        TextField("30", text: Binding(
                            get: { rule.value.textValue },
                            set: { rule.value = .int(Int($0) ?? 0) }
                        ))
                        .textFieldStyle(.roundedBorder)
                        .frame(width: 64)
                        Text("days")
                            .foregroundStyle(.secondary)
                    }
                } else {
                    DatePicker(
                        "",
                        selection: Binding(
                            get: {
                                if case .date(let d) = rule.value { return d }
                                return Date()
                            },
                            set: { rule.value = .date($0) }
                        ),
                        displayedComponents: .date
                    )
                    .labelsHidden()
                }

            case .iso:
                TextField("800", text: Binding(
                    get: { rule.value.textValue },
                    set: { rule.value = .int(Int($0) ?? 0) }
                ))
                .textFieldStyle(.roundedBorder)

            case .fNumber, .focalLengthMM:
                TextField(rule.field == .fNumber ? "2.8" : "50", text: Binding(
                    get: { rule.value.textValue },
                    set: { rule.value = .double(Double($0) ?? 0) }
                ))
                .textFieldStyle(.roundedBorder)

            case .tag, .fileExtension, .filename, .cameraModel, .lensModel, .anyText:
                TextField(placeholder(for: rule.field), text: Binding(
                    get: { rule.value.textValue },
                    set: { rule.value = .text($0) }
                ))
                .textFieldStyle(.roundedBorder)
            }
        }
    }

    private func defaultValue(for field: SmartAlbumRule.Field, op: SmartAlbumRule.Operator) -> SmartAlbumRule.Value {
        if op == .isEmpty || op == .isNotEmpty { return .none }
        switch field {
        case .rating: return .int(3)
        case .colorLabel: return .text(ColorLabel.red.xmpName)
        case .mediaKind: return .text(MediaKind.raw.rawValue)
        case .isEdited: return .bool(true)
        case .captureDate: return op == .inLastDays ? .int(30) : .date(Date())
        case .iso: return .int(800)
        case .fNumber: return .double(2.8)
        case .focalLengthMM: return .double(50)
        default: return .text("")
        }
    }

    private func placeholder(for field: SmartAlbumRule.Field) -> String {
        switch field {
        case .tag: String(localized: "Keyword")
        case .fileExtension: String(localized: "e.g. jpg, arw, raf")
        case .filename: String(localized: "Filename")
        case .cameraModel: String(localized: "Camera model")
        case .lensModel: String(localized: "Lens model")
        case .anyText: String(localized: "Search text")
        default: ""
        }
    }
}

extension SmartAlbumRule.Field {
    var localizedName: String {
        switch self {
        case .tag: String(localized: "Tag")
        case .rating: String(localized: "Rating")
        case .colorLabel: String(localized: "Color Label")
        case .mediaKind: String(localized: "Media Type")
        case .fileExtension: String(localized: "File Extension")
        case .filename: String(localized: "Filename")
        case .cameraModel: String(localized: "Camera")
        case .lensModel: String(localized: "Lens")
        case .captureDate: String(localized: "Capture Date")
        case .iso: String(localized: "ISO")
        case .fNumber: String(localized: "Aperture")
        case .focalLengthMM: String(localized: "Focal Length")
        case .isEdited: String(localized: "Edited")
        case .anyText: String(localized: "Any Text")
        }
    }
}

extension SmartAlbumRule.Operator {
    var localizedName: String {
        switch self {
        case .equals: String(localized: "is")
        case .notEquals: String(localized: "is not")
        case .contains: String(localized: "contains")
        case .notContains: String(localized: "does not contain")
        case .startsWith: String(localized: "starts with")
        case .greaterThan: String(localized: "is greater than")
        case .greaterThanOrEqual: String(localized: "is at least")
        case .lessThan: String(localized: "is less than")
        case .lessThanOrEqual: String(localized: "is at most")
        case .isEmpty: String(localized: "is empty")
        case .isNotEmpty: String(localized: "is not empty")
        case .inLastDays: String(localized: "is in the last")
        }
    }
}
