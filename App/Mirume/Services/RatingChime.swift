import AVFoundation
import Foundation
import MirumeCore

/// The little sound a rating makes.
///
/// Synthesised rather than shipped as audio files, for two reasons. It is a
/// handful of decaying partials, so the code that describes it is shorter than
/// the file that would hold it and adds nothing to the bundle. And it can be
/// *varied* — the point of a pickup sound in a game is not the sound, it is
/// that the hundredth one is not quite the ninety-ninth, which a fixed file
/// cannot do and a random pick from five fixed files barely does.
///
/// **What it is trying to be.** Something between a celesta and a small choir:
/// soft-edged rather than struck, ringing rather than clipped, and consonant —
/// every voicing is built from just-intonation ratios, so the notes beat
/// against each other as little as arithmetic allows. The halo around it is a
/// reverb, which is most of what makes a bright bell read as *airy* rather
/// than as a beep. It is deliberately quiet: this fires on every rating in a
/// long culling pass, and anything that asserts itself at that rate stops
/// being a delight within a minute.
@MainActor
final class RatingChime {
    static let shared = RatingChime()

    private let engine = AVAudioEngine()
    /// A handful of voices, round-robin, so a fast run of ratings overlaps
    /// instead of queueing up behind itself and arriving late.
    private var voices: [AVAudioPlayerNode] = []
    private var nextVoice = 0
    private var prepared = false

    private let format = AVAudioFormat(standardFormatWithSampleRate: 44_100, channels: 1)

    private init() {}

    /// Started on first use, never at launch: an audio engine running for a
    /// session in which nobody rates anything is a device kept awake for
    /// nothing.
    private func startIfNeeded() {
        guard let format else { return }
        if !prepared {
            prepared = true
            for _ in 0..<4 {
                let node = AVAudioPlayerNode()
                engine.attach(node)
                engine.connect(node, to: engine.mainMixerNode, format: format)
                voices.append(node)
            }
            engine.prepare()
        }
        // Retried rather than given up on: an engine can fail to start
        // because the output device is mid-change — headphones going in — and
        // a session that gave up on the first rating would stay silent for
        // good over something that resolved a second later.
        guard !engine.isRunning else { return }
        try? engine.start()
    }

    func play(for rating: Rating) {
        startIfNeeded()
        guard engine.isRunning, let format else { return }
        // Synthesised off the main actor. It is only about six milliseconds,
        // but this fires in the same instant as the glitter animation and half
        // a frame is exactly the sort of thing that turns a celebration into a
        // hitch. The sound arrives those six milliseconds later, which nobody
        // can hear.
        Task { [weak self] in
            let rendered = await Self.render(for: rating, sampleRate: format.sampleRate)
            guard let self, !rendered.isEmpty else { return }
            self.schedule(rendered, format: format)
        }
    }

    private func schedule(_ rendered: [Float], format: AVAudioFormat) {
        guard let buffer = Self.buffer(from: rendered, format: format) else { return }
        let voice = voices[nextVoice % max(voices.count, 1)]
        nextVoice += 1
        // `.interrupts` rather than a queue: a voice that is still ringing has
        // been overtaken, and the new note is the one being answered.
        voice.scheduleBuffer(buffer, at: nil, options: .interrupts, completionHandler: nil)
        voice.play()
    }

    @concurrent
    private nonisolated static func render(for rating: Rating, sampleRate: Double) async -> [Float] {
        makeSamples(for: rating, sampleRate: sampleRate)
    }

    /// One whole chime, rendered. The seam an offline check renders through,
    /// so what can be listened to in a file is exactly what the app plays.
    nonisolated static func buffer(for rating: Rating, format: AVAudioFormat) -> AVAudioPCMBuffer? {
        buffer(from: makeSamples(for: rating, sampleRate: format.sampleRate), format: format)
    }

    private nonisolated static func buffer(from rendered: [Float], format: AVAudioFormat) -> AVAudioPCMBuffer? {
        guard !rendered.isEmpty,
              let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(rendered.count)),
              let samples = buffer.floatChannelData?[0]
        else { return nil }
        buffer.frameLength = AVAudioFrameCount(rendered.count)
        rendered.withUnsafeBufferPointer { source in
            guard let base = source.baseAddress else { return }
            samples.update(from: base, count: rendered.count)
        }
        return buffer
    }

    // MARK: - Synthesis

    /// Voicings, as ratios above the root.
    ///
    /// Just intonation rather than equal temperament, and only consonances:
    /// octaves, fifths, major thirds and sixths, the ninth. Equal-tempered
    /// thirds beat audibly against a bell's own partials, which is most of
    /// what makes a synthetic chime sound sour — these do not, because the
    /// ratios *are* the partials.
    private nonisolated static let voicings: [[Double]] = [
        [1, 3.0 / 2, 2],                         // open fifth and octave
        [1, 5.0 / 4, 3.0 / 2, 2],                // major triad, closed
        [1, 3.0 / 2, 2, 5.0 / 2],                // fifth, octave, major tenth
        [1, 9.0 / 8, 3.0 / 2, 2],                // added ninth — sweet
        [1, 5.0 / 4, 3.0 / 2, 15.0 / 8],         // major seventh — floating
        [1, 3.0 / 2, 5.0 / 3, 2],                // fifth and major sixth
    ]
    /// Down a gentle minor third and settling — an answer, not a scolding.
    private nonisolated static let rejectVoicing: [Double] = [1, 5.0 / 6]

    /// The one number that decides how loud any of this is.
    private nonisolated static let peakLevel: Float = 0.085

    private nonisolated static func makeSamples(for rating: Rating, sampleRate: Double) -> [Float] {
        let stars = rating.stars ?? 0

        let ratios: [Double]
        let rootMIDI: Double
        if rating.isRejected {
            ratios = rejectVoicing
            rootMIDI = Double.random(in: 69...71)
        } else {
            let voicing = voicings.randomElement() ?? voicings[0]
            // Three notes for a first star, all of them for a fifth: the chord
            // fills out as the rating does.
            let count = min(voicing.count, max(2, 2 + stars / 2))
            ratios = Array(voicing.prefix(count))
            // Brighter the higher the rating, with a little wobble so the same
            // rating twice is not the same chime twice.
            rootMIDI = 72 + Double(stars) * 0.8 + Double.random(in: -1.2...1.2)
        }

        // The notes bloom in almost together rather than arpeggiating, so what
        // is heard is a chord arriving, not a run of separate pings.
        let spacing = Double.random(in: 0.028...0.055)
        let decay = Double.random(in: 0.55...0.85)
        let noteLength = 1.35
        let reverbTail = 1.1
        let length = spacing * Double(ratios.count) + noteLength + reverbTail
        let frames = Int(length * sampleRate)
        guard frames > 0 else { return [] }
        var output = [Float](repeating: 0, count: frames)
        output.withUnsafeMutableBufferPointer { pointer in
            guard let samples = pointer.baseAddress else { return }

            let rootFrequency = 440 * pow(2, (rootMIDI - 69) / 12)
            let gain = 0.5 / Double(ratios.count).squareRoot()
            // A soft attack, not a strike. Three milliseconds is a mallet; twenty
            // or so is a voice starting, and that is the whole difference between
            // "beep" and "aah".
            let attack = Double.random(in: 0.018...0.032)
            let vibratoRate = Double.random(in: 4.0...5.5)

            for (position, ratio) in ratios.enumerated() {
                let frequency = rootFrequency * ratio
                let start = Int(Double(position) * spacing * sampleRate)
                // A few cents of detune per note, and a twin a hair away from it.
                // Two nearly-identical voices beating slowly against each other is
                // what a choir is, and it costs one extra sine.
                let detune = Double.random(in: -0.0012...0.0012)
                let twin = frequency * (1 + detune + 0.0014)
                let voiceLength = Int(noteLength * sampleRate)

                for offset in 0..<voiceLength {
                    let index = start + offset
                    guard index < frames else { break }
                    let time = Double(offset) / sampleRate
                    let decayed = exp(-time / decay)
                    // The cutoff tests the *decay* alone, which starts at one and
                    // only falls. Testing the whole envelope looks equivalent and
                    // is not: the attack ramp is zero at the first sample of every
                    // note, so the loop broke immediately and wrote nothing at
                    // all — the synthesiser ran, the engine ran, and every buffer
                    // was silence.
                    guard decayed > 0.0008 else { break }
                    // Eased in and faded out, so neither end of a note clicks.
                    let rise = min(1, time / attack)
                    let shaped = rise * rise * (3 - 2 * rise)
                    let remaining = 1 - time / noteLength
                    let fade = remaining > 0.25 ? 1 : max(0, remaining / 0.25)
                    let vibrato = 1 + 0.05 * sin(2 * .pi * vibratoRate * time)
                    let envelope = shaped * decayed * fade * vibrato

                    let phase = 2 * .pi * frequency * (1 + detune) * time
                    // Mostly fundamental, with a soft octave and a whisper above
                    // it. The metallic partials a bell has are deliberately absent:
                    // they are what made this sound like an alert.
                    var value = sin(phase)
                    value += 0.55 * sin(2 * .pi * twin * time)
                    value += 0.16 * sin(phase * 2)
                    value += 0.05 * sin(phase * 3)
                    value += 0.02 * sin(phase * 4)
                    samples[index] += Float(value * envelope * gain)
                }
            }

            // The twinkle at the end. Short, high and very quiet — the grace note
            // that reads as sparkle rather than as another chord tone.
            if !rating.isRejected, Bool.random() {
                let sparkleStart = Int((spacing * Double(ratios.count) + Double.random(in: 0.05...0.12)) * sampleRate)
                let sparkleFrequency = rootFrequency * [4.0, 5.0, 6.0].randomElement()!
                let sparkleLength = Int(0.4 * sampleRate)
                for offset in 0..<sparkleLength {
                    let index = sparkleStart + offset
                    guard index < frames else { break }
                    let time = Double(offset) / sampleRate
                    let envelope = min(1, time / 0.006) * exp(-time / 0.10)
                    guard envelope > 0.0008 else { break }
                    samples[index] += Float(sin(2 * .pi * sparkleFrequency * time) * envelope * 0.12)
                }
            }

            reverberate(samples, frames: frames, sampleRate: sampleRate)
            normalise(samples, frames: frames)
        }
        return output
    }

    /// A small Schroeder reverb: four combs in parallel into two allpasses.
    ///
    /// In the buffer rather than as an `AVAudioUnitReverb` on the engine, so
    /// that what this function returns is the whole sound — which means it can
    /// be rendered to a file and listened to without standing up an audio
    /// graph, and there is one description of the chime rather than two halves
    /// of one.
    private nonisolated static func reverberate(_ samples: UnsafeMutablePointer<Float>, frames: Int, sampleRate: Double) {
        let combDelays = [0.0297, 0.0371, 0.0411, 0.0437].map { Int($0 * sampleRate) }
        let feedback: Float = 0.78
        let wet: Float = 0.32

        var combined = [Float](repeating: 0, count: frames)
        for delay in combDelays {
            guard delay > 0, delay < frames else { continue }
            var buffer = [Float](repeating: 0, count: delay)
            var cursor = 0
            // One-pole lowpass inside the loop, so the tail darkens as it
            // decays the way a real room does instead of ringing bright.
            var damped: Float = 0
            for index in 0..<frames {
                let delayed = buffer[cursor]
                damped = delayed * 0.72 + damped * 0.28
                buffer[cursor] = samples[index] + damped * feedback
                cursor = (cursor + 1) % delay
                combined[index] += delayed * 0.25
            }
        }

        for delay in [Int(0.0050 * sampleRate), Int(0.0017 * sampleRate)] {
            guard delay > 0, delay < frames else { continue }
            var buffer = [Float](repeating: 0, count: delay)
            var cursor = 0
            let coefficient: Float = 0.62
            for index in 0..<frames {
                let delayed = buffer[cursor]
                let value = combined[index] + delayed * coefficient
                combined[index] = delayed - value * coefficient
                buffer[cursor] = value
                cursor = (cursor + 1) % delay
            }
        }

        for index in 0..<frames {
            samples[index] = samples[index] * (1 - wet) + combined[index] * wet
        }
    }

    /// Nothing here should ever clip, and nothing should ever be startling.
    /// The partials add up differently every time, so the ceiling is enforced
    /// rather than assumed.
    private nonisolated static func normalise(_ samples: UnsafeMutablePointer<Float>, frames: Int) {
        var peak: Float = 0
        for index in 0..<frames { peak = max(peak, abs(samples[index])) }
        guard peak > 0 else { return }
        let scale = peakLevel / peak
        for index in 0..<frames { samples[index] *= scale }
    }
}
