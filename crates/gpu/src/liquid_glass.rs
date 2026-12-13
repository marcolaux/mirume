//! Shared Liquid Glass primitive & configuration contract between `mirume-ui`,
//! `mirume-app`, and `mirume-gpu`'s 120 Hz WGSL `LiquidGlassPass` + 3-mip
//! Dual-Kawase blur pyramid.
//!
//! Color-grading guardrail:
//! - Only floating capsules/cards over the edge-to-edge canvas and the
//!   behind-window Sidebar chrome use frosted glass / translucency.
//! - The photo/video canvas surround (`ViewerBackground`) and the Develop/Edit
//!   Inspector remain strictly `alpha = 1.0` neutral opaque surfaces so desktop
//!   wallpaper hues never bias color judgement.

/// Analytic SDF shape rendered by `LiquidGlassPass`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GlassShape {
    /// Pill capsule (`radius = 0.5 * min(width, height)`), matching Swift `GlassPill`.
    Capsule,
    /// Continuous-curvature squircle with corner radius in physical pixels
    /// (`12 pt * scale` for `GlassCard`, `5 pt * scale` for `DateTimelineScroller`).
    Squircle { radius_px: f32 },
}

impl Default for GlassShape {
    fn default() -> Self {
        Self::Capsule
    }
}

/// One floating glass surface instance submitted for refractive + Dual-Kawase
/// frosted backdrop rendering prior to `Compose` (`egui` crisp text/icons).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlassPrimitive {
    /// Physical-pixel `[x, y, width, height]` in window coordinates.
    pub rect_px: [f32; 4],
    /// Capsule vs continuous squircle geometry.
    pub shape: GlassShape,
    /// Swift `SurroundScheme.isLight` (`true` on `MidGrey`/`LightGrey`/`White`
    /// surrounds so glass switches to a crisp light frost for dark ink).
    pub is_light_surround: bool,
    /// `0.0..=1.0` press compression/refraction boost (`interactive = true`
    /// single-button pills only; `0.0` for multi-control toolbars/cards).
    pub interactive_press: f32,
    /// `0.0..=1.0` pointer hover highlight factor.
    pub hover: f32,
    /// Overall alpha multiplier (`0.0..=1.0`, driven by `ChromeTiming` fades).
    pub opacity: f32,
    /// Optional subtle linear-sRGB tint `[r, g, b, strength]`.
    pub tint_rgba: [f32; 4],
}

impl Default for GlassPrimitive {
    fn default() -> Self {
        Self {
            rect_px: [0.0; 4],
            shape: GlassShape::Capsule,
            is_light_surround: false,
            interactive_press: 0.0,
            hover: 0.0,
            opacity: 1.0,
            tint_rgba: [0.0, 0.0, 0.0, 0.0],
        }
    }
}

impl GlassPrimitive {
    /// Helper to build a `GlassPill` capsule from logical-point `[x, y, w, h]`
    /// and DPI `scale_factor`.
    pub fn pill_pts(rect_pt: [f32; 4], scale_factor: f32, is_light_surround: bool) -> Self {
        let s = scale_factor.max(0.5);
        Self {
            rect_px: [rect_pt[0] * s, rect_pt[1] * s, rect_pt[2] * s, rect_pt[3] * s],
            shape: GlassShape::Capsule,
            is_light_surround,
            ..Self::default()
        }
    }

    /// Helper to build a `GlassCard` squircle from logical-point `[x, y, w, h]`,
    /// corner radius in points (`12.0` default, `5.0` timeline), and `scale_factor`.
    pub fn card_pts(rect_pt: [f32; 4], radius_pt: f32, scale_factor: f32, is_light_surround: bool) -> Self {
        let s = scale_factor.max(0.5);
        Self {
            rect_px: [rect_pt[0] * s, rect_pt[1] * s, rect_pt[2] * s, rect_pt[3] * s],
            shape: GlassShape::Squircle { radius_px: (radius_pt * s).max(1.0) },
            is_light_surround,
            ..Self::default()
        }
    }
}

/// Per-window Liquid Glass & behind-window transparency configuration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiquidGlassConfig {
    /// User toggle in Settings -> General (default `true`).
    pub enabled: bool,
    /// System accessibility *Reduce Transparency* flag (`NSWorkspace` on macOS).
    /// When `true`, `LiquidGlassPass` skips blur/refraction and renders solid
    /// high-contrast neutral surfaces (`alpha = 1.0`).
    pub reduce_transparency: bool,
    /// Display DPI scale factor (`pixels_per_point`).
    pub scale_factor: f32,
}

impl Default for LiquidGlassConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            reduce_transparency: false,
            scale_factor: 2.0,
        }
    }
}

impl LiquidGlassConfig {
    /// True when optical refraction + Dual-Kawase blur + sidebar vibrancy are active.
    #[inline]
    pub const fn active(self) -> bool {
        self.enabled && !self.reduce_transparency
    }
}
