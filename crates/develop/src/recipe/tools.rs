//! Tool-level recipe operations (copy/paste, styles, sync, layer tools).
//!
//! Matches Swift `MirumeCore/EditRecipe+Tools.swift` and `EditRecipe.Tool.layerTools`.

use serde::{Deserialize, Serialize};

use super::EditRecipe;

/// One of the 28 Swift `EditRecipe` tool groups: the unit of copy/paste, styles, and sync.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Tool {
    Base,
    WhiteBalance,
    Exposure,
    HighDynamicRange,
    Levels,
    Curves,
    Geometry,
    ColorBalance,
    ColorEditor,
    BlackAndWhite,
    Lut,
    LookMatch,
    Clarity,
    Dehaze,
    Vignette,
    Sharpening,
    NoiseReduction,
    Grain,
    PurpleFringe,
    Moire,
    Lens,
    Keystone,
    Layers,
    Smoothing,
    Monochrome,
    Protection,
    AdaptiveTone,
    BurnEdges,
}

impl Tool {
    /// All 28 tool groups in canonical Swift `Tool.allCases` order.
    pub const ALL: [Self; 28] = [
        Self::Base,
        Self::WhiteBalance,
        Self::Exposure,
        Self::HighDynamicRange,
        Self::Levels,
        Self::Curves,
        Self::Geometry,
        Self::ColorBalance,
        Self::ColorEditor,
        Self::BlackAndWhite,
        Self::Lut,
        Self::LookMatch,
        Self::Clarity,
        Self::Dehaze,
        Self::Vignette,
        Self::Sharpening,
        Self::NoiseReduction,
        Self::Grain,
        Self::PurpleFringe,
        Self::Moire,
        Self::Lens,
        Self::Keystone,
        Self::Layers,
        Self::Smoothing,
        Self::Monochrome,
        Self::Protection,
        Self::AdaptiveTone,
        Self::BurnEdges,
    ];

    /// The 12 tool groups a local adjustment layer may carry (`EditRecipe.Tool.layerTools`).
    pub const LAYER_TOOLS: [Self; 12] = [
        Self::WhiteBalance,
        Self::Exposure,
        Self::HighDynamicRange,
        Self::Levels,
        Self::Curves,
        Self::ColorBalance,
        Self::ColorEditor,
        Self::Clarity,
        Self::Dehaze,
        Self::Smoothing,
        Self::Monochrome,
        Self::AdaptiveTone,
    ];

    /// The 25 tool groups selected by default when pasting (all except `Geometry`, `Keystone`, `Layers`).
    pub const DEFAULT_PASTE: [Self; 25] = [
        Self::Base,
        Self::WhiteBalance,
        Self::Exposure,
        Self::HighDynamicRange,
        Self::Levels,
        Self::Curves,
        Self::ColorBalance,
        Self::ColorEditor,
        Self::BlackAndWhite,
        Self::Lut,
        Self::LookMatch,
        Self::Clarity,
        Self::Dehaze,
        Self::Vignette,
        Self::Sharpening,
        Self::NoiseReduction,
        Self::Grain,
        Self::PurpleFringe,
        Self::Moire,
        Self::Lens,
        Self::Smoothing,
        Self::Monochrome,
        Self::Protection,
        Self::AdaptiveTone,
        Self::BurnEdges,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::WhiteBalance => "whiteBalance",
            Self::Exposure => "exposure",
            Self::HighDynamicRange => "highDynamicRange",
            Self::Levels => "levels",
            Self::Curves => "curves",
            Self::Geometry => "geometry",
            Self::ColorBalance => "colorBalance",
            Self::ColorEditor => "colorEditor",
            Self::BlackAndWhite => "blackAndWhite",
            Self::Lut => "lut",
            Self::LookMatch => "lookMatch",
            Self::Clarity => "clarity",
            Self::Dehaze => "dehaze",
            Self::Vignette => "vignette",
            Self::Sharpening => "sharpening",
            Self::NoiseReduction => "noiseReduction",
            Self::Grain => "grain",
            Self::PurpleFringe => "purpleFringe",
            Self::Moire => "moire",
            Self::Lens => "lens",
            Self::Keystone => "keystone",
            Self::Layers => "layers",
            Self::Smoothing => "smoothing",
            Self::Monochrome => "monochrome",
            Self::Protection => "protection",
            Self::AdaptiveTone => "adaptiveTone",
            Self::BurnEdges => "burnEdges",
        }
    }
}

impl EditRecipe {
    /// Tools this recipe changes (non-empty after [`Self::normalized`]), in [`Tool::ALL`] order.
    pub fn tools(&self) -> Vec<Tool> {
        let norm = self.normalized();
        let empty = Self::default();
        Tool::ALL
            .into_iter()
            .filter(|&tool| {
                let mut probe = Self::default();
                Self::copy_group(tool, &norm, &mut probe);
                probe != empty
            })
            .collect()
    }

    /// A recipe holding only the chosen tools' groups from `self`.
    pub fn extracting(&self, tools: impl IntoIterator<Item = Tool>) -> Self {
        let mut result = Self { schema: self.schema, process_version: self.process_version, ..Default::default() };
        for tool in tools {
            Self::copy_group(tool, self, &mut result);
        }
        result
    }

    /// `self` with the chosen tools replaced by `other`'s normalized groups (including `None`).
    pub fn applying(&self, other: &Self, tools: impl IntoIterator<Item = Tool>) -> Self {
        let mut result = self.clone();
        let source = other.normalized();
        for tool in tools {
            Self::copy_group(tool, &source, &mut result);
        }
        result
    }

    /// `self` with only the tools `style` changes replaced; untouched tools are preserved.
    pub fn applying_style(&self, style: &Self) -> Self {
        let style_tools = style.tools();
        self.applying(style, style_tools)
    }

    /// Only the 12 tools a local adjustment layer may carry (`monochrome` stripped to structure only).
    pub fn layer_adjustments(&self) -> Self {
        let mut adj = self.extracting(Tool::LAYER_TOOLS);
        adj.layers = None;
        adj.mask_layers = None;
        adj.monochrome = adj.monochrome.map(|m| m.structure_only());
        adj.normalized()
    }

    pub(crate) fn copy_group(tool: Tool, source: &Self, target: &mut Self) {
        match tool {
            Tool::Base => target.base = source.base,
            Tool::WhiteBalance => target.white_balance = source.white_balance,
            Tool::Exposure => target.exposure = source.exposure,
            Tool::HighDynamicRange => target.high_dynamic_range = source.high_dynamic_range,
            Tool::Levels => target.levels = source.levels,
            Tool::Curves => {
                target.curves = source.curves.clone();
                target.curves_extra = source.curves_extra.clone();
            }
            Tool::Geometry => target.geometry = source.geometry,
            Tool::ColorBalance => target.color_balance = source.color_balance,
            Tool::ColorEditor => target.color_editor = source.color_editor.clone(),
            Tool::BlackAndWhite => target.black_and_white = source.black_and_white,
            Tool::Lut => target.luts = source.luts.clone(),
            Tool::LookMatch => target.look_match = source.look_match.clone(),
            Tool::Clarity => target.clarity = source.clarity,
            Tool::Dehaze => target.dehaze = source.dehaze,
            Tool::Vignette => {
                target.vignette = source.vignette;
                target.vignette_geometry = source.vignette_geometry;
            }
            Tool::Sharpening => target.sharpening = source.sharpening,
            Tool::NoiseReduction => target.noise_reduction = source.noise_reduction,
            Tool::Grain => {
                target.grain = source.grain;
                target.grain_style = source.grain_style;
            }
            Tool::PurpleFringe => target.purple_fringe = source.purple_fringe,
            Tool::Moire => target.moire = source.moire,
            Tool::Lens => target.lens = source.lens,
            Tool::Keystone => target.keystone = source.keystone,
            Tool::Layers => {
                target.layers = source.layers.clone();
                target.mask_layers = source.mask_layers.clone();
            }
            Tool::Smoothing => target.smoothing = source.smoothing,
            Tool::Monochrome => target.monochrome = source.monochrome,
            Tool::Protection => target.protection = source.protection,
            Tool::AdaptiveTone => target.adaptive_tone = source.adaptive_tone,
            Tool::BurnEdges => target.burn_edges = source.burn_edges,
        }
    }
}
