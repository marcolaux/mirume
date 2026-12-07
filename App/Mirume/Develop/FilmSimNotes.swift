import Foundation

/// What a photographer should know before picking a built-in film simulation
/// — keyed by spektrafilm's stock slug, which `FilmLuts/manifest.json`
/// carries beside each table. The manifest is the bake's record and stays
/// English; these notes are the app's words, so they live here, in the
/// string catalog, with German alongside. A stock without a note is one
/// where the name says it all; the panel shows nothing extra.
enum FilmSimNotes {
    static func note(forFilm slug: String) -> LocalizedStringResource? {
        switch slug {
        // Tungsten-balanced cine negatives: the one pick that goes wrong
        // without a word of warning — daylight comes out blue.
        case "kodak_vision3_200t", "kodak_vision3_500t":
            return "Tungsten-balanced cine negative, printed on Kodak 2383 print film. Balanced for 3200 K lamps: a daylight photo turns cool unless you warm the white balance first, as an 85 filter would."
        case "kodak_vision3_50d", "kodak_vision3_250d", "kodak_verita_200d":
            return "Daylight cine negative, printed on Kodak 2383 print film: the look of a projected print, with deeper blacks and more contrast than photo paper."
        case "kodak_portra_800_push1":
            return "Portra 800 push-processed one stop: more contrast and saturation, coarser grain. Meant for an underexposed negative; on a normal exposure it simply adds punch."
        case "kodak_portra_800_push2":
            return "Portra 800 push-processed two stops: markedly more contrast and saturation, coarse grain. Meant for a badly underexposed negative; on a normal exposure it is a strong look."
        // Slide films are scanned, not printed: the creator prints every
        // stock, and a positive printed on paper is a negative, so the bake
        // script switches those four to the pipeline's scan path
        // (docs/FILM-SIM-BAKE.md).
        case "kodak_kodachrome_64", "kodak_ektachrome_100", "fujifilm_velvia_100", "fujifilm_provia_100f":
            return "Slide film, scanned rather than printed: the film's own contrast and saturation, with a short highlight range. Expose for the highlights."
        default:
            return nil
        }
    }
}
