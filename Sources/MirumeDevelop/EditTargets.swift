/// Which versions a develop command acts on, as the pure rules the app's
/// `DevelopModel` and `ExportModel` apply (the app has no test target).
public enum EditTargets {
    /// The half of a RAW+JPEG pair whose recipe is "the" edit: the RAW's,
    /// else the JPEG's, the RAW for an unedited pair (DEVELOP.md; the same
    /// order as `LibraryModel.editedSide`). The tile draws it and the grid's
    /// Edit panel edits it, so copy, paste, sync and export must mean it too;
    /// always taking the RAW copied an empty recipe after a JPEG-side edit.
    public static func pairSide<Half>(raw: Half, jpeg: Half, isEdited: (Half) -> Bool) -> Half {
        if isEdited(raw) { return raw }
        return isEdited(jpeg) ? jpeg : raw
    }

    /// What File ▸ Export… takes. In the viewer, the frame on screen and
    /// nothing else: the grid's selection behind it is not what the user is
    /// looking at. Over the grid, the edit commands' stills plus the
    /// selection's clips, which edit commands leave out there.
    public static func export<ID: Hashable>(commandTargets: [ID], selection: some Sequence<ID>,
                                            viewerIsOpen: Bool, isClip: (ID) -> Bool) -> [ID] {
        guard !viewerIsOpen else { return commandTargets }
        let taken = Set(commandTargets)
        return commandTargets + selection.filter { isClip($0) && !taken.contains($0) }
    }
}
