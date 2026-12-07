import CoreGraphics
import CoreImage
import Foundation
import MirumeCore
@testable import MirumeDevelop
import Testing

@Suite("Saved Reference Looks & Single-Take Recalculation")
struct ReferenceLookTests {

    // MARK: - Model & Codable checks

    @Test("LookMatchTakeKind is Codable/Hashable and LookMatchModel exposes currentModelVersion == 3")
    func takeKindCodableAndModelVersion() throws {
        #expect(LookMatchModel.currentModelVersion == 3)

        let all = LookMatchTakeKind.allCases
        let encoded = try JSONEncoder().encode(all)
        let decoded = try JSONDecoder().decode([LookMatchTakeKind].self, from: encoded)
        #expect(decoded == all)
        #expect(Set(decoded).count == 3)
    }

    // MARK: - ReferenceLookStore tests

    @Test("ReferenceLookStore save, list (newest-first), thumbnail, profile, rename, setTake, delete, and persistence")
    func storeFullLifecycleAndPersistence() throws {
        let dir = makeTempDirectory()
        defer { try? FileManager.default.removeItem(at: dir) }

        let store = ReferenceLookStore(directory: dir)
        #expect(store.list().isEmpty)

        // First look: oversized 800x600 image with non-nil SkinSummary
        let refImg1 = makeGradientImage(width: 800, height: 600, warmShift: 0.12, brightness: 0.0)
        let profile1 = LookMatchReferenceProfile(
            modelVersion: LookMatchModel.currentModelVersion,
            featurePrint: (0..<768).map { Float($0) * 0.001 },
            visualVector: (0..<LookMatchFeatures.visualDim).map { Float($0) * -0.002 },
            skinSummary: .init(area: 0.14, l: 0.68, a: 0.05, b: 0.07, c: 0.086, hDeg: 54.4),
            p95L: 0.91
        )
        let saved1 = try store.save(
            name: "Warm Portrait",
            take: .balancedLUT,
            referenceImage: refImg1,
            profile: profile1
        )

        // Ensure strictly later timestamp for second look
        Thread.sleep(forTimeInterval: 0.01)

        // Second look: nil SkinSummary
        let refImg2 = makeGradientImage(width: 320, height: 240, warmShift: -0.10, brightness: -0.15)
        let profile2 = LookMatchReferenceProfile(
            modelVersion: LookMatchModel.currentModelVersion,
            featurePrint: [Float](repeating: 0.02, count: 768),
            visualVector: [Float](repeating: 0.05, count: LookMatchFeatures.visualDim),
            skinSummary: nil,
            p95L: 0.78
        )
        let saved2 = try store.save(
            name: "Cool Night",
            take: .expressiveLUT,
            referenceImage: refImg2,
            profile: profile2
        )

        // Newest-first ordering
        let listed = store.list()
        #expect(listed.map(\.id) == [saved2.id, saved1.id])
        #expect(listed[0].name == "Cool Night")
        #expect(listed[0].take == .expressiveLUT)
        #expect(listed[1].name == "Warm Portrait")
        #expect(listed[1].take == .balancedLUT)

        // Thumbnail downscaled to max 512 px and stored in sRGB
        let thumb1 = try #require(store.thumbnail(for: saved1.id))
        #expect(max(thumb1.width, thumb1.height) == 512)
        #expect(thumb1.width == 512 && thumb1.height == 384)
        #expect(thumb1.colorSpace?.name == CGColorSpace.sRGB)

        let thumb2 = try #require(store.thumbnail(for: saved2.id))
        #expect(thumb2.width == 320 && thumb2.height == 240)

        // Profile round-trip
        #expect(store.profile(for: saved1.id) == profile1)
        #expect(store.profile(for: saved2.id) == profile2)

        // Rename & setTake
        try store.rename(saved1.id, to: "Golden Editorial")
        try store.setTake(saved1.id, to: .balancedEdit)

        // Fresh store instance sees all mutations persisted atomically on disk
        let reloadedStore = ReferenceLookStore(directory: dir)
        let reloadedList = reloadedStore.list()
        #expect(reloadedList.count == 2)
        let reloaded1 = try #require(reloadedList.first { $0.id == saved1.id })
        #expect(reloaded1.name == "Golden Editorial")
        #expect(reloaded1.take == .balancedEdit)
        #expect(reloadedStore.profile(for: saved1.id) == profile1)
        #expect(reloadedStore.thumbnail(for: saved1.id) != nil)

        // Delete removes index entry and files on disk
        try reloadedStore.delete(saved1.id)
        #expect(reloadedStore.list().map(\.id) == [saved2.id])
        #expect(reloadedStore.thumbnail(for: saved1.id) == nil)
        #expect(reloadedStore.profile(for: saved1.id) == nil)
        #expect(!FileManager.default.fileExists(atPath: dir.appending(path: "\(saved1.id.uuidString).jpg").path))
        #expect(!FileManager.default.fileExists(atPath: dir.appending(path: "\(saved1.id.uuidString).profile.json").path))

        // Operations on unknown ID throw .notFound
        let missingID = UUID()
        #expect(throws: ReferenceLookStoreError.notFound(id: missingID)) {
            try reloadedStore.rename(missingID, to: "Nope")
        }
        #expect(throws: ReferenceLookStoreError.notFound(id: missingID)) {
            try reloadedStore.setTake(missingID, to: .balancedEdit)
        }
        #expect(throws: ReferenceLookStoreError.notFound(id: missingID)) {
            try reloadedStore.delete(missingID)
        }
        #expect(throws: ReferenceLookStoreError.notFound(id: missingID)) {
            try reloadedStore.updateProfile(profile2, for: missingID)
        }
    }

    @Test("ReferenceLookStore tolerates corrupt entries in index.json")
    func storeTolerantIndexDecoding() throws {
        let dir = makeTempDirectory()
        defer { try? FileManager.default.removeItem(at: dir) }
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)

        let validID = UUID()
        let rawJSON = """
        [
            {"id": "not-a-uuid", "name": "Broken", "take": "balancedLUT"},
            {"id": "\(validID.uuidString)", "name": "Survivor", "take": "balancedEdit", "createdAt": 1700000000.5, "modelVersion": 3},
            {"id": "\(UUID().uuidString)", "name": "BadTake", "take": "unknownTake"}
        ]
        """
        try Data(rawJSON.utf8).write(to: dir.appending(path: "index.json"), options: [.atomic])

        let store = ReferenceLookStore(directory: dir)
        let entries = store.list()
        #expect(entries.count == 1)
        #expect(entries[0].id == validID)
        #expect(entries[0].name == "Survivor")
        #expect(entries[0].take == .balancedEdit)
    }

    // MARK: - Single-Take Recalculation & Equivalence tests

    @Test("LookMatchService.matchSingleTake matches LookMatchService.match exactly for all 3 takes")
    func singleTakeMatchesFullMatchExactly() throws {
        let context = CIContext(options: [.workingFormat: CIFormat.RGBAh])
        let targetCG = makeGradientImage(width: 256, height: 192, warmShift: 0.0, brightness: 0.0)
        let refCG = makeGradientImage(width: 640, height: 480, warmShift: 0.16, brightness: 0.05)
        let source = DevelopSource(stillImage: CIImage(cgImage: targetCG))

        var baseRecipe = EditRecipe()
        var geom = EditRecipe.Geometry()
        geom.quarterTurns = 1
        baseRecipe.geometry = geom
        baseRecipe.whiteBalance = EditRecipe.WhiteBalance(temperature: 5900, tint: 3)

        let proposal = try #require(LookMatchService.match(
            reference: refCG,
            referenceName: "Warm Cinema",
            target: source,
            baseRecipe: baseRecipe,
            context: context
        ))

        // Proposal carries 512 px sRGB referenceImage and ready-to-save profile
        #expect(max(proposal.referenceImage.width, proposal.referenceImage.height) == 512)
        #expect(proposal.referenceProfile.modelVersion == LookMatchModel.currentModelVersion)
        #expect(proposal.referenceProfile.featurePrint.count == 768)
        #expect(proposal.referenceProfile.visualVector.count == LookMatchFeatures.visualDim)

        // match(profile:...) produces identical takes to match(reference:...)
        let fromProfile = try #require(LookMatchService.match(
            profile: proposal.referenceProfile,
            referenceName: "Warm Cinema",
            referenceImage: proposal.referenceImage,
            target: source,
            baseRecipe: baseRecipe,
            context: context
        ))
        for kind in LookMatchTakeKind.allCases {
            #expect(fromProfile.take(kind)?.recipe == proposal.take(kind)?.recipe)
        }

        // matchSingleTake produces the EXACT same EditRecipe for every LookMatchTakeKind
        for kind in LookMatchTakeKind.allCases {
            let expected = try #require(proposal.take(kind)?.recipe)
            let single = try #require(LookMatchService.matchSingleTake(
                profile: proposal.referenceProfile,
                referenceName: "Warm Cinema",
                take: kind,
                target: source,
                baseRecipe: baseRecipe,
                context: context
            ))
            #expect(single == expected)
            #expect(single.geometry == baseRecipe.geometry)
            #expect(single.whiteBalance == baseRecipe.whiteBalance)
        }
    }

    @Test("Applying the same saved profile to visually different targets produces distinct recalculated recipes")
    func sameProfileRecalculatesPerTarget() throws {
        let context = CIContext(options: [.workingFormat: CIFormat.RGBAh])
        let refCG = makeGradientImage(width: 320, height: 240, warmShift: 0.18, brightness: 0.04)
        let profile = LookMatchService.extractReferenceProfile(from: refCG, context: context)

        // Target A: dark cool image
        let darkCoolCG = makeGradientImage(width: 256, height: 192, warmShift: -0.22, brightness: -0.25)
        let darkCoolSource = DevelopSource(stillImage: CIImage(cgImage: darkCoolCG))

        // Target B: bright warm image
        let brightWarmCG = makeGradientImage(width: 256, height: 192, warmShift: 0.22, brightness: 0.20)
        let brightWarmSource = DevelopSource(stillImage: CIImage(cgImage: brightWarmCG))

        for kind in LookMatchTakeKind.allCases {
            let recipeA = try #require(LookMatchService.matchSingleTake(
                profile: profile,
                referenceName: "Sunset Look",
                take: kind,
                target: darkCoolSource,
                baseRecipe: EditRecipe(),
                context: context
            ))
            let recipeB = try #require(LookMatchService.matchSingleTake(
                profile: profile,
                referenceName: "Sunset Look",
                take: kind,
                target: brightWarmSource,
                baseRecipe: EditRecipe(),
                context: context
            ))
            #expect(recipeA != recipeB)
        }
    }

    @Test("Model-version mismatch falls back to re-extracting profile from stored {id}.jpg")
    func modelVersionMismatchFallbackReextraction() throws {
        let dir = makeTempDirectory()
        defer { try? FileManager.default.removeItem(at: dir) }

        let context = CIContext(options: [.workingFormat: CIFormat.RGBAh])
        let store = ReferenceLookStore(directory: dir)
        let refCG = makeGradientImage(width: 400, height: 300, warmShift: 0.15, brightness: 0.02)
        let targetCG = makeGradientImage(width: 256, height: 192, warmShift: -0.05, brightness: -0.05)
        let targetSource = DevelopSource(stillImage: CIImage(cgImage: targetCG))

        // Simulate a preset saved by an older model version with incompatible vector dims
        let staleProfile = LookMatchReferenceProfile(
            modelVersion: 1,
            featurePrint: [Float](repeating: 0, count: 128),
            visualVector: [Float](repeating: 0, count: 64),
            skinSummary: nil,
            p95L: 0.8
        )
        let saved = try store.save(
            name: "Legacy Preset",
            take: .balancedLUT,
            referenceImage: refCG,
            profile: staleProfile
        )
        #expect(saved.modelVersion == 1)

        // Attempting matchSingleTake directly with the incompatible stale profile fails safely (nil, no crash)
        let incompatibleResult = LookMatchService.matchSingleTake(
            profile: staleProfile,
            referenceName: saved.name,
            take: saved.take,
            target: targetSource,
            baseRecipe: EditRecipe(),
            context: context
        )
        #expect(incompatibleResult == nil)

        // Upgrade path: detect version mismatch -> decode {id}.jpg -> re-extract -> updateProfile -> match
        let loadedEntry = try #require(store.list().first { $0.id == saved.id })
        #expect(loadedEntry.modelVersion != LookMatchModel.currentModelVersion)

        let storedThumb = try #require(store.thumbnail(for: loadedEntry.id))
        let freshProfile = LookMatchService.extractReferenceProfile(from: storedThumb, context: context)
        #expect(freshProfile.modelVersion == LookMatchModel.currentModelVersion)

        try store.updateProfile(freshProfile, for: loadedEntry.id)

        let upgradedEntry = try #require(store.list().first { $0.id == saved.id })
        #expect(upgradedEntry.modelVersion == LookMatchModel.currentModelVersion)
        #expect(store.profile(for: saved.id) == freshProfile)

        let upgradedRecipe = LookMatchService.matchSingleTake(
            profile: freshProfile,
            referenceName: upgradedEntry.name,
            take: upgradedEntry.take,
            target: targetSource,
            baseRecipe: EditRecipe(),
            context: context
        )
        #expect(upgradedRecipe != nil)
    }

    @Test("Batched Vision reference extraction matches standalone featurePrint and produces finite visual vector")
    func batchedVisionMatchesStandalone() {
        let context = CIContext(options: [.workingFormat: CIFormat.RGBAh])
        let refCG = makeGradientImage(width: 320, height: 240, warmShift: 0.10, brightness: 0.0)
        let refPic = LookMatchPicture.render(from: refCG, maxEdge: 384, context: context)

        let standaloneFP = LookMatchFeatures.featurePrint(cgImage: refCG)
        let standaloneFaces = LookMatchFeatures.detectFaces(cgImage: refCG)
        let batch = LookMatchFeatures.analyzeReferenceVision(cgImage: refCG, w: refPic.w, h: refPic.h)

        #expect(batch.faces == standaloneFaces)
        #expect(batch.featurePrint.count == standaloneFP.count)
        var maxDiff: Float = 0
        for i in 0..<min(batch.featurePrint.count, standaloneFP.count) {
            maxDiff = max(maxDiff, abs(batch.featurePrint[i] - standaloneFP[i]))
        }
        #expect(maxDiff < 1e-4)

        let profile = LookMatchService.extractReferenceProfile(from: refCG, context: context)
        #expect(profile.visualVector.count == LookMatchFeatures.visualDim)
        let visFinite = profile.visualVector.allSatisfy(\.isFinite)
        let fpFinite = profile.featurePrint.allSatisfy(\.isFinite)
        #expect(visFinite)
        #expect(fpFinite)
    }

    // MARK: - Helpers

    private func makeTempDirectory() -> URL {
        FileManager.default.temporaryDirectory
            .appending(path: "ReferenceLookTests-\(UUID().uuidString)")
    }

    private func makeGradientImage(
        width: Int,
        height: Int,
        warmShift: Float,
        brightness: Float
    ) -> CGImage {
        var bytes = [UInt8](repeating: 255, count: width * height * 4)
        for y in 0..<height {
            let fy = Float(y) / Float(max(height - 1, 1))
            for x in 0..<width {
                let fx = Float(x) / Float(max(width - 1, 1))
                let r = min(max(0.22 + 0.55 * fx + warmShift + brightness, 0), 1)
                let g = min(max(0.24 + 0.48 * (1 - fy) + warmShift * 0.3 + brightness, 0), 1)
                let b = min(max(0.28 + 0.48 * (1 - fx) - warmShift * 0.6 + brightness, 0), 1)
                let i = (y * width + x) * 4
                bytes[i] = UInt8(r * 255)
                bytes[i + 1] = UInt8(g * 255)
                bytes[i + 2] = UInt8(b * 255)
            }
        }
        let space = CGColorSpace(name: CGColorSpace.sRGB)!
        let provider = CGDataProvider(data: Data(bytes) as CFData)!
        return CGImage(
            width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32,
            bytesPerRow: width * 4, space: space,
            bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue),
            provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent
        )!
    }
}
