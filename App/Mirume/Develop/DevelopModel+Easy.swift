import Foundation
import MirumeCore
import MirumeDevelop
import SwiftUI

/// Easy mode's side of the model (docs/EDIT-MODES-PLAN.md): the context its
/// rules read, Show and Reset for what it does not show, and the E key. The
/// rules themselves are `EasyEdit`'s, in the package, where they are tested.
extension DevelopModel {
    /// What Easy's rules need to know about the picture on screen.
    var easyContext: EasyEdit.Context {
        let noise = noiseDefaults
        return EasyEdit.Context(
            isRAW: isRAW, isVideo: isVideo, isMonochromeSensor: isMonochromeSensor,
            asShot: asShot.map { EditRecipe.WhiteBalance(temperature: $0.temperature, tint: $0.tint) },
            decoderNoise: .init(luminance: noise.luminance, color: noise.color, detail: noise.detail),
            decoderMoire: moireDefault)
    }

    /// The base recipe's adjustments that have no Easy-sized control: the
    /// compact row above Easy's list.
    var unshowableItems: [EasyEdit.Item] {
        EasyEdit.unshowableItems(in: recipe, easyContext)
    }

    /// A section's controls as Easy draws them: its layout's, and any other
    /// in use.
    func shownControls(in section: EasyEdit.Section) -> [EasyEdit.Shown] {
        EasyEdit.shownControls(in: section, recipe, easyContext, easyControls)
    }

    /// Easy always edits the base picture: no layer is active, and a mask
    /// tool on the picture ends. The crop and the eyedropper stay usable;
    /// keystone guides are Advanced's.
    func enterEasy() {
        activeLayerID = nil
        switch overlayTool {
        case .mask, .pickRange, .keystone: overlayTool = .none
        case .none, .crop, .whiteBalance: break
        }
    }

    /// Show: Advanced, on the tab and section that holds the item, unfolded
    /// and scrolled to; a layer becomes the layer being edited.
    func showAdvanced(_ item: EasyEdit.Item) {
        let place = EasyEdit.place(of: item, in: recipe)
        editTab = EditTab(place.tab)
        if let section = place.section {
            let defaults = UserDefaults.standard
            let folded = defaults.string(forKey: AppSettings.Key.collapsedEditTools) ?? ""
            defaults.set(ToolFold.expanding(section, in: folded), forKey: AppSettings.Key.collapsedEditTools)
            // The vignette's shape sits under its "More".
            if section == "vignette" { defaults.set(true, forKey: "vignettingMore") }
            revealSection = section
        }
        editMode = .advanced
        if case .layer(let id) = item { activeLayerID = id }
    }

    /// The row's Reset: everything it names back to its default, as one
    /// undo step and one History row. No confirmation: ⌘Z brings it back.
    func resetUnshowable() {
        let context = easyContext
        apply(String(localized: "Reset Advanced Adjustments")) { recipe in
            recipe = EasyEdit.resettingUnshowable(recipe, context)
        }
    }

    /// One control's own reset, as one undo step named for the control.
    func resetControl(_ control: EasyEdit.Control, name: String) {
        let context = easyContext
        apply(String(localized: "Reset \(name)")) { recipe in
            recipe = control.resetting(recipe, context)
        }
    }

    // MARK: - The layouts

    /// "Keep in Easy": a control shown because it was in use stays.
    func keepInEasy(_ control: EasyEdit.Control) {
        easyControls.keep(control)
    }

    /// The − of Easy's layout editing. In use, it is still shown.
    func removeFromEasy(_ control: EasyEdit.Control) {
        easyControls.remove(control)
    }

    /// Advanced's − for a tool, and its Keep / Add Control.
    func removeFromAdvanced(_ tool: String) {
        advancedRemovedTools.insert(tool)
    }

    func keepInAdvanced(_ tool: String) {
        advancedRemovedTools.remove(tool)
    }

    /// Reset to Default Controls, for the mode on screen.
    func resetControlsToDefault() {
        switch editMode {
        case .easy: easyControls = .init()
        case .advanced: advancedRemovedTools = []
        }
    }

    /// Whether the mode on screen has a layout of its own.
    var hasCustomControls: Bool {
        switch editMode {
        case .easy: !easyControls.isDefault
        case .advanced: !advancedRemovedTools.isEmpty
        }
    }

    /// E: the Edit face, opening the panel if it was closed; the second E
    /// puts back exactly what the first found. `isPanelShown` and
    /// `setPanelShown` are the host's, since the viewer pins its panel its
    /// own way (`toggleInspectorPin`).
    func toggleEditFace(isPanelShown: Bool, setPanelShown: (Bool) -> Void) {
        let current = EditFaceKey.State(isEditFace: inspectorMode == .edit, isPanelShown: isPanelShown)
        let (next, remember) = EditFaceKey.press(current, remembered: editKeyMemory)
        editKeyMemory = remember
        inspectorMode = next.isEditFace ? .edit : .info
        if next.isPanelShown != isPanelShown { setPanelShown(next.isPanelShown) }
    }

    // MARK: - Writing the base recipe

    /// A binding to one number of a base-recipe group, for Easy: never into
    /// a layer, whichever is active.
    func baseBinding<Group>(_ group: WritableKeyPath<EditRecipe, Group?>, default fallback: Group,
                            _ field: WritableKeyPath<Group, Double>) -> Binding<Double> {
        Binding(
            get: { (self.recipe[keyPath: group] ?? fallback)[keyPath: field] },
            set: { value in
                self.edit { recipe in
                    var current = recipe[keyPath: group] ?? fallback
                    current[keyPath: field] = value
                    recipe[keyPath: group] = current
                }
            }
        )
    }

    /// A binding through one of `EasyEdit`'s mappings.
    func easyBinding(get: @escaping (EditRecipe, EasyEdit.Context) -> Double,
                     set: @escaping (Double, EditRecipe, EasyEdit.Context) -> EditRecipe) -> Binding<Double> {
        Binding(
            get: { get(self.recipe, self.easyContext) },
            set: { value in
                let context = self.easyContext
                self.edit { recipe in recipe = set(value, recipe, context) }
            }
        )
    }
}

extension EditTab {
    init(_ tab: EasyEdit.Tab) {
        switch tab {
        case .base: self = .base
        case .geometry: self = .geometry
        case .adjust: self = .adjust
        case .color: self = .color
        case .looks: self = .looks
        case .portrait: self = .portrait
        case .detail: self = .detail
        }
    }
}
