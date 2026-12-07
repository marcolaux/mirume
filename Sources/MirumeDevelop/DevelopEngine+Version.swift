// The engine's look version: part of every cached edited render's key.
//
// A recipe's hash says what the user asked for; this says what the engine
// makes of it. Bump it whenever a change alters the pixels an existing
// recipe produces (a kernel's maths, a stage's order, a default), so
// cached grid tiles render again instead of keeping the old look. Not for
// new tools, which old recipes don't use, and not for speed-only changes.
//
// 1: Phase 3 to 7 as of 2026-10-11 (layers, half-scale bases at 100%,
//    the proxy airlight for RAWs).
// 2: 2026-11-05, highlights and shadows reshaped, and on a RAW run inside the
//    decoder (RAWLinearTone).
// 3: 2026-11-05, a RAW's recovered highlights give up some colour as they
//    are pulled (RAWLinearTone.highlightDesaturation).
// 4: 2026-11-30, Tonal Structure rebuilt: every scale up to a few percent of
//    the frame instead of one 8 px band, edge-avoiding bases, ×2.5 at +100
//    (was ×3), new weights for the three tonal ranges.
// 5: 2026-11-30, the small twin and the guide are reduced with the picture
//    extended past its border (`reduced`). HDR, Dehaze and Clarity were off
//    by 1 to 2 levels along the frame's edge at 100%, and by up to 23 in one
//    corner of a picture with an odd pixel size.
// 6: 2026-11-30, after the comparison with Silver Efex's own renders
//    (reports/Monochrome tools against Silver Efex.md):
//    - Structure: a difference is texture below 13 levels and an edge from
//      42 (was 45 and 85), its base is smoothed where the picture is smooth
//      (no more lines beside a medium step), and its copy is a whole number
//      of pixels (no more band along the top border of a 3:2 frame).
//    - Fine Structure and the Film grain are sized in pixels of the file,
//      not in shares of the frame: on a large file both are finer.
//    - Adaptive Tone decides "beside an edge" from its surroundings, which
//      takes the line 8 px inside a hard edge away.
//    - Tonality Protection measures the brightest and darkest tone, not the
//      channels' extremes; Burn Edges clamps only where it burns.

extension DevelopEngine {
    public static let lookVersion = 6
}
