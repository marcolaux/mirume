import Foundation

/// Everything the export sheet remembers: the presets in their order, the
/// groups, which presets are ticked, which row is selected, and the folder
/// last chosen for presets that ask for one.
///
/// A value: the app keeps one, edits it, and saves it whole
/// (`ExportSettingsStore`). Every rule about presets and groups is here, so
/// it is tested without the app.
public struct ExportPresetLibrary: Sendable, Hashable, Codable {
    public var presets: [ExportPreset]
    public var groups: [ExportPresetGroup]
    /// Ticked presets, by id. Groups have no tick of their own: theirs is
    /// worked out from their members (`checkState(of:)`).
    public var checked: Set<UUID>
    public var selection: Selection?
    /// The folder for presets that save to "the folder chosen when exporting".
    public var lastFolder: String?

    public enum Selection: Sendable, Hashable, Codable {
        case preset(UUID)
        case group(UUID)
    }

    public init(presets: [ExportPreset] = [], groups: [ExportPresetGroup] = [], checked: Set<UUID> = [],
                selection: Selection? = nil, lastFolder: String? = nil) {
        self.presets = presets
        self.groups = groups
        self.checked = checked
        self.selection = selection
        self.lastFolder = lastFolder
    }

    /// A first-run library: the six built-ins, nothing ticked, the first
    /// selected. `name` gives each its name in the user's language.
    public static func seeded(name: (BuiltInExportPreset) -> String) -> ExportPresetLibrary {
        let presets = BuiltInExportPreset.allCases.map { $0.preset(named: name($0)) }
        return ExportPresetLibrary(presets: presets, selection: presets.first.map { .preset($0.id) })
    }

    // MARK: - Reading

    public func preset(_ id: UUID) -> ExportPreset? {
        presets.first { $0.id == id }
    }

    public func group(_ id: UUID) -> ExportPresetGroup? {
        groups.first { $0.id == id }
    }

    /// The ticked presets, in the list's order.
    public var checkedPresets: [ExportPreset] {
        presets.filter { checked.contains($0.id) }
    }

    /// The groups a preset is in, for Delete to ask about.
    public func groups(containing id: UUID) -> [ExportPresetGroup] {
        groups.filter { $0.members.contains(id) }
    }

    public enum CheckState: Sendable, Equatable {
        case none, some, all
    }

    /// A group's checkbox: all, some or none of its members ticked. A group
    /// with no members reads as none.
    public func checkState(of group: ExportPresetGroup) -> CheckState {
        let members = group.members.filter { preset($0) != nil }
        let ticked = members.filter { checked.contains($0) }.count
        if ticked == 0 { return .none }
        return ticked == members.count ? .all : .some
    }

    // MARK: - Ticking

    public mutating func setChecked(_ id: UUID, _ isChecked: Bool) {
        if isChecked, preset(id) != nil { checked.insert(id) } else { checked.remove(id) }
    }

    /// A click on a group's checkbox: all its members ticked unless they all
    /// already are, then all of them unticked.
    public mutating func toggle(group id: UUID) {
        guard let group = group(id) else { return }
        let tick = checkState(of: group) != .all
        for member in group.members { setChecked(member, tick) }
    }

    // MARK: - Editing

    /// Replaces the preset with the same id.
    public mutating func update(_ preset: ExportPreset) {
        guard let index = presets.firstIndex(where: { $0.id == preset.id }) else { return }
        presets[index] = preset
    }

    public mutating func update(_ group: ExportPresetGroup) {
        guard let index = groups.firstIndex(where: { $0.id == group.id }) else { return }
        groups[index] = group
    }

    /// A new preset with default settings, at the end, selected.
    @discardableResult
    public mutating func addPreset(named name: String) -> UUID {
        var options = ExportOptions()
        options.naming = "{name}-{preset}"
        let preset = ExportPreset(name: name, options: options,
                                  location: ExportLocation(base: .nextToOriginal, subfolder: ExportLocation.defaultSubfolder))
        presets.append(preset)
        selection = .preset(preset.id)
        return preset.id
    }

    /// A new group with no members, at the end, selected.
    @discardableResult
    public mutating func addGroup(named name: String, members: [UUID] = []) -> UUID {
        let group = ExportPresetGroup(name: name, members: members.filter { preset($0) != nil })
        groups.append(group)
        selection = .group(group.id)
        return group.id
    }

    /// A copy of the preset right after it, named `name`, with a file tag of
    /// its own so the two never write the same file names; selected.
    @discardableResult
    public mutating func duplicatePreset(_ id: UUID, named name: String) -> UUID? {
        guard let index = presets.firstIndex(where: { $0.id == id }) else { return nil }
        var copy = presets[index]
        copy.id = UUID()
        copy.name = name
        copy.fileTag = uniqueTag(ExportTemplate.tag(from: name))
        copy.builtIn = nil
        presets.insert(copy, at: index + 1)
        selection = .preset(copy.id)
        return copy.id
    }

    /// A copy of the group — the same members, by reference — right after it,
    /// named `name`; selected.
    @discardableResult
    public mutating func duplicateGroup(_ id: UUID, named name: String) -> UUID? {
        guard let index = groups.firstIndex(where: { $0.id == id }) else { return nil }
        var copy = groups[index]
        copy.id = UUID()
        copy.name = name
        groups.insert(copy, at: index + 1)
        selection = .group(copy.id)
        return copy.id
    }

    /// Removes the preset from the list, from every group, from the ticks
    /// and from the selection, which moves to its neighbour.
    public mutating func deletePreset(_ id: UUID) {
        guard let index = presets.firstIndex(where: { $0.id == id }) else { return }
        presets.remove(at: index)
        for g in groups.indices { groups[g].members.removeAll { $0 == id } }
        checked.remove(id)
        if selection == .preset(id) {
            let neighbour = presets.indices.contains(index) ? index : presets.index(before: index)
            selection = presets.indices.contains(neighbour) ? .preset(presets[neighbour].id) : groups.first.map { .group($0.id) }
        }
    }

    /// Removes the group; its presets stay.
    public mutating func deleteGroup(_ id: UUID) {
        guard let index = groups.firstIndex(where: { $0.id == id }) else { return }
        groups.remove(at: index)
        if selection == .group(id) {
            let neighbour = groups.indices.contains(index) ? index : groups.index(before: index)
            selection = groups.indices.contains(neighbour) ? .group(groups[neighbour].id) : presets.first.map { .preset($0.id) }
        }
    }

    /// The built-ins as shipped: each one still in the list is reset in
    /// place (its ticks and groups kept), each one deleted comes back where
    /// it belongs among the others. Presets of the user's own are untouched.
    public mutating func restoreBuiltIns(name: (BuiltInExportPreset) -> String) {
        for builtIn in BuiltInExportPreset.allCases {
            let shipped = builtIn.preset(named: name(builtIn))
            if let index = presets.firstIndex(where: { $0.id == builtIn.id }) {
                presets[index] = shipped
            } else {
                // After the built-in that comes before it, or first.
                let earlier = BuiltInExportPreset.allCases.prefix { $0 != builtIn }.map(\.id)
                let anchor = presets.lastIndex { earlier.contains($0.id) }
                presets.insert(shipped, at: anchor.map { $0 + 1 } ?? 0)
            }
        }
    }

    /// `tag`, or `tag-2`, `tag-3`… whichever no preset uses.
    func uniqueTag(_ tag: String) -> String {
        let used = Set(presets.map(\.fileTag))
        guard used.contains(tag) else { return tag }
        var number = 2
        while used.contains("\(tag)-\(number)") { number += 1 }
        return "\(tag)-\(number)"
    }

    // MARK: - Codable

    private enum CodingKeys: String, CodingKey {
        case presets, groups, checked, selection, lastFolder
    }

    /// Decoded one element at a time: a preset or group this version can't
    /// read is left out instead of costing the rest.
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        presets = ((try? c.decodeIfPresent([Lenient<ExportPreset>].self, forKey: .presets)) ?? nil)?
            .compactMap(\.value) ?? []
        groups = ((try? c.decodeIfPresent([Lenient<ExportPresetGroup>].self, forKey: .groups)) ?? nil)?
            .compactMap(\.value) ?? []
        let ids = Set(presets.map(\.id))
        checked = ((try? c.decodeIfPresent(Set<UUID>.self, forKey: .checked)) ?? nil)?.intersection(ids) ?? []
        selection = (try? c.decodeIfPresent(Selection.self, forKey: .selection)) ?? nil
        lastFolder = (try? c.decodeIfPresent(String.self, forKey: .lastFolder)) ?? nil
        for g in groups.indices { groups[g].members.removeAll { !ids.contains($0) } }
    }
}

/// One element of a list that may not decode; `value` is nil if it didn't.
struct Lenient<Value: Decodable>: Decodable {
    let value: Value?
    init(from decoder: any Decoder) throws {
        value = try? Value(from: decoder)
    }
}
