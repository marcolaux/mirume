//! Stage 2A/2B Spatial Passes: `AdaptiveTone` (4-blur Silver-Efex 9-knot curves),
//! `Monochrome` (1400px 7-step paired-tap à-trous + `smoothedBase` + 3200px `FineStructure`),
//! Anscombe wavelet Luma + Chroma `NoiseReduction`, RAW `Moire`, USM `Sharpening`
//! (`tanh` halo suppression), OKLab `PurpleFringe`, dark-channel `Dehaze`, and
//! `ClarityMethod::{Natural, Punch, Neutral}`.
