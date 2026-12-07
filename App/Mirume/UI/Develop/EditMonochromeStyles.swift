import CoreImage
import CoreImage.CIFilterBuiltins
import MirumeCore
import MirumeDevelop
import SwiftUI

// The black-and-white styles that ship with the app, as a grid of small
// renders of the picture being edited: what each would make of it, before
// choosing one. A style goes on top of the edit like a saved style.

struct MonochromeStylesTool: View {
    var body: some View {
        ToolSection(title: "Black & White Styles", id: "monochromeStyles") {
            MonochromeStylesGrid()
        }
    }
}

/// Mounted only while the Black & White Styles section is expanded, so a
/// collapsed section reads neither `develop.recipe` nor renders any previews.
private struct MonochromeStylesGrid: View {
    @Environment(DevelopModel.self) private var develop
    @State private var previews: [MonochromeStyle: CGImage] = [:]
    /// What the previews on screen were rendered from.
    @State private var renderedFor: PreviewKey?

    private struct PreviewKey: Hashable {
        let source: UInt64?
        let recipe: EditRecipe
        let monochromeSensor: Bool
    }

    private var key: PreviewKey {
        PreviewKey(source: develop.source?.instanceID, recipe: develop.recipe.normalized,
                   monochromeSensor: develop.isMonochromeSensor)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 8), count: 3), spacing: 10) {
                ForEach(MonochromeStyle.allCases) { style in
                    cell(style)
                }
            }
            Text("A style goes on top of your edit and changes only its own tools. Everything stays adjustable.")
                .font(.caption)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .task(id: key) { await renderPreviews() }
    }

    private func cell(_ style: MonochromeStyle) -> some View {
        Button {
            develop.applyMonochromeStyle(style, named: style.title)
        } label: {
            VStack(spacing: 3) {
                Group {
                    if let image = previews[style] {
                        Image(decorative: image, scale: 1)
                            .resizable()
                            .aspectRatio(contentMode: .fit)
                    } else {
                        RoundedRectangle(cornerRadius: 3).fill(.quaternary)
                    }
                }
                .frame(maxWidth: .infinity)
                .frame(height: 56)
                .clipShape(RoundedRectangle(cornerRadius: 3))
                // Stale previews (the edit moved on) stay until the new ones
                // land, a little dimmed.
                .opacity(renderedFor == key || previews[style] == nil ? 1 : 0.6)
                Text(verbatim: style.title)
                    .font(.caption2)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
        }
        .buttonStyle(.plain)
        .help(style.help)
        .accessibilityLabel(Text(style.title))
        .accessibilityHint(Text(style.help))
    }

    /// Ensures the source's shared proxy is ready once (avoiding 12 RAW
    /// decodes or opening another RAW decoder scale), then renders all 12
    /// styles concurrently with bounded concurrency.
    private func renderPreviews() async {
        let key = key
        guard let source = develop.source else {
            previews = [:]
            renderedFor = nil
            return
        }
        try? await Task.sleep(for: .milliseconds(350))
        guard !Task.isCancelled else { return }

        let useProxy = await Self.ensureProxy(source: source, recipe: key.recipe)
        guard !Task.isCancelled else { return }

        let engine = DevelopEngine(luts: LUTCatalog.shared)
        await withTaskGroup(of: (MonochromeStyle, CGImage?).self) { group in
            for style in MonochromeStyle.allCases {
                let recipe = style.applied(to: key.recipe, monochromeSensor: key.monochromeSensor)
                group.addTask {
                    let image = await Self.render(engine: engine, source: source, recipe: recipe, useProxy: useProxy)
                    return (style, image)
                }
            }
            for await (style, image) in group {
                guard !Task.isCancelled else {
                    group.cancelAll()
                    return
                }
                if let image { previews[style] = image }
            }
        }
        guard !Task.isCancelled else { return }
        renderedFor = key
        Trace.note("monochrome styles / previews=\(previews.count)")
    }

    /// The previews' own context, off the canvas's queue and without
    /// intermediate caching, as the Looks grid's.
    nonisolated private static let context: CIContext? = DevelopRenderWorker.device.map {
        CIContext(mtlDevice: $0, options: [
            .cacheIntermediates: false,
            .workingFormat: CIFormat.RGBAh,
            .name: "mirume.develop.style-previews",
        ])
    }

    nonisolated private static let gate = RenderGate(limit: 3)
    nonisolated private static let sRGB = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()

    /// Waits briefly for `source`'s single materialized proxy (with decoder
    /// settings already applied) so all 12 styles reuse it without re-decoding
    /// the RAW.
    @concurrent
    private static func ensureProxy(source: DevelopSource, recipe: EditRecipe) async -> Bool {
        guard let context else { return false }
        for attempt in 0..<25 {
            if Task.isCancelled { return false }
            let result = source.proxy(recipe: recipe, context: context)
            if result.image != nil, result.isCurrent { return true }
            try? await Task.sleep(for: .milliseconds(attempt == 0 ? 160 : 50))
        }
        return source.proxy(recipe: recipe, context: context).image != nil
    }

    /// Renders one style over the source's lightweight proxy and downsamples to
    /// 240 px on the long edge.
    @concurrent
    private static func render(
        engine: DevelopEngine,
        source: DevelopSource,
        recipe: EditRecipe,
        useProxy: Bool
    ) async -> CGImage? {
        guard !Task.isCancelled else { return nil }
        await gate.wait()
        defer { Task { await gate.signal() } }
        guard !Task.isCancelled, let context else { return nil }
        var ciImage: CIImage
        if useProxy, let developed = engine.renderProxy(source, recipe: recipe, context: context) {
            ciImage = developed.image
        } else {
            let long = max(source.orientedSize.width, source.orientedSize.height, 1)
            ciImage = engine.render(source, recipe: recipe, scale: min(240 / Double(long), 1)).image
        }
        let extent = ciImage.extent
        let long = max(extent.width, extent.height, 1)
        if long > 240 {
            let factor = 240 / long
            let filter = CIFilter.lanczosScaleTransform()
            filter.inputImage = ciImage.clampedToExtent()
            filter.scale = Float(factor)
            filter.aspectRatio = 1
            let scaled = extent.applying(CGAffineTransform(scaleX: factor, y: factor))
            let crop = CGRect(
                x: scaled.minX.rounded(.up),
                y: scaled.minY.rounded(.up),
                width: max(scaled.width.rounded(.down), 1),
                height: max(scaled.height.rounded(.down), 1)
            )
            ciImage = (filter.outputImage ?? ciImage).cropped(to: crop)
        }
        return context.createCGImage(ciImage, from: ciImage.extent, format: .RGBA8, colorSpace: sRGB)
    }
}

extension MonochromeStyle {
    var title: String {
        switch self {
        case .neutral: String(localized: "Neutral")
        case .fine: String(localized: "Fine Grain")
        case .classic: String(localized: "Classic")
        case .pushed: String(localized: "Pushed")
        case .softPortrait: String(localized: "Soft Portrait")
        case .dramatic: String(localized: "Dramatic")
        case .lowKey: String(localized: "Low Key")
        case .highKey: String(localized: "High Key")
        case .redFilter: String(localized: "Red Filter")
        case .selenium: String(localized: "Selenium")
        case .sepia: String(localized: "Sepia")
        case .cyanotype: String(localized: "Cyanotype")
        }
    }

    var help: String {
        switch self {
        case .neutral: String(localized: "A plain black-and-white conversion, nothing else")
        case .fine: String(localized: "A slow film: almost no grain, crisp fine detail, a long straight scale")
        case .classic: String(localized: "A medium-speed film: a gentle contrast curve and even, visible grain")
        case .pushed: String(localized: "A fast film pushed hard: strong contrast, deep shadows, coarse grain")
        case .softPortrait: String(localized: "Open shadows, soft highlights, lighter and smoother skin")
        case .dramatic: String(localized: "Dark skies, strong structure and burnt edges")
        case .lowKey: String(localized: "The picture held in its dark tones, with detail in them")
        case .highKey: String(localized: "Light and airy, whites near paper white")
        case .redFilter: String(localized: "A red filter: black skies and white clouds")
        case .selenium: String(localized: "Selenium toning: cool, deep shadows on neutral paper")
        case .sepia: String(localized: "Sepia toning with soft contrast, grain and a light vignette")
        case .cyanotype: String(localized: "A cyanotype print: Prussian blue throughout")
        }
    }
}
