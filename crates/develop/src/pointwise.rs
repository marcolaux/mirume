//! Stage 3 Fused Pointwise Passes: `BaseCharacteristics` (`Auto` filmic S-curve
//! SDR/HDR vs `Linear` + `0.4` RAW highlight desaturation), `1024×1` `ToneLUT`,
//! `361×2` OKLCh `ColorLUT` (8 Basic bands + custom ranges + `SkinTone` uniformity),
//! 4-wheel `ColorBalance`, B&W 6-filter/6-hue/Duplex + 8 Darkroom Toning presets,
//! `TonalityProtection`, full `Vignette` (roundness/center), `BurnEdges`, and 4-style `FilmGrain`.
