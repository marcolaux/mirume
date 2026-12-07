import AppKit
import MirumeCore
import MirumeDB
import MirumeDevelop
import MirumeIngest
import SwiftUI

/// Capture One's Navigator: the whole picture small, the viewer's visible
/// part framed on it. Click or drag to move the viewer there; Fit and 100%
/// zoom it. The picture is the grid's tile (the edited one for an edited
/// photo), never a decode of the original. Over the grid it just shows the
/// inspected photo.
struct NavigatorTool: View {
    @Environment(DevelopModel.self) private var develop
    @Environment(ViewportModel.self) private var viewport
    let provider: ThumbnailProvider
    /// The picture alone: `EditOverviewLayout` decides it, with the histogram.
    let canvasHeight: CGFloat

    @State private var tile: CGImage?
    @State private var tileAssetID: AssetID?

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            NavigatorCanvas(tile: tile, viewport: viewport,
                            showsFrame: viewport.isActive && develop.overlayTool != .crop)
                .frame(height: canvasHeight)
                // A drag-only map of the picture: to VoiceOver one labelled
                // image, rather than an unnamed blank. Fit and 100% below
                // are its keyboard-reachable controls.
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(Text("Navigator"))
                .accessibilityAddTraits(.isImage)
            // Half a narrow panel is not always room for all three, and the
            // zoom figure is the one to lose: the buttons do something.
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 6) {
                    zoomButtons
                    Spacer(minLength: 4)
                    if viewport.isActive {
                        // The locale's percent: German writes "50 %".
                        Text(viewport.zoomPercent / 100, format: .percent.precision(.fractionLength(0)))
                            .font(.callout.monospacedDigit())
                            .foregroundStyle(.secondary)
                    }
                }
                HStack(spacing: 6) {
                    zoomButtons
                    Spacer(minLength: 0)
                }
            }
            .controlSize(.small)
            .frame(height: EditOverviewLayout.navigatorControlsHeight - 6)
            .disabled(!viewport.isActive)
        }
        // The first fetch for a photo is immediate; after a settled edit the
        // tile re-renders a moment later, so ask again once it has had time to.
        // Keyed on `settledRecipeVersion` rather than live `recipe` so 60 Hz
        // slider drags never re-evaluate or restart this task.
        .task(id: TileKey(id: develop.target?.id, sourceID: develop.source?.instanceID,
                          settledVersion: develop.settledRecipeVersion, showsOriginal: develop.showsOriginal)) {
            guard let item = develop.target else {
                tile = nil
                tileAssetID = nil
                return
            }
            if tileAssetID == item.id, tile != nil {
                try? await Task.sleep(for: .milliseconds(1200))
            }
            guard !Task.isCancelled else { return }
            var decoded = provider.cached(item.id)
            if decoded == nil { decoded = await provider.image(for: item, priority: .visibleThumbnail) }
            guard !Task.isCancelled, develop.target?.id == item.id else { return }
            tile = decoded?.image
            tileAssetID = item.id
        }
    }

    @ViewBuilder
    private var zoomButtons: some View {
        Button("Fit") { viewport.fit() }
            .help("Show the whole picture")
        Button("100%") { viewport.actualSize() }
            .help("Zoom to 100%")
    }

    private struct TileKey: Equatable {
        let id: AssetID?
        let sourceID: UInt64?
        let settledVersion: Int
        let showsOriginal: Bool
    }
}

private struct NavigatorCanvas: View {
    let tile: CGImage?
    let viewport: ViewportModel
    let showsFrame: Bool

    var body: some View {
        GeometryReader { proxy in
            let area = fitted(in: proxy.size)
            ZStack {
                RoundedRectangle(cornerRadius: 4).fill(.quaternary.opacity(0.5))
                if let tile {
                    Image(decorative: tile, scale: 1)
                        .resizable()
                        .frame(width: area.width, height: area.height)
                        .position(x: proxy.size.width / 2, y: proxy.size.height / 2)
                }
                if showsFrame, tile != nil {
                    frame(in: area, container: proxy.size)
                }
            }
            .contentShape(Rectangle())
            .gesture(DragGesture(minimumDistance: 0).onChanged { drag in
                guard showsFrame, area.width > 0, area.height > 0 else { return }
                let x = (drag.location.x - (proxy.size.width - area.width) / 2) / area.width
                let y = (drag.location.y - (proxy.size.height - area.height) / 2) / area.height
                viewport.pan(toCenter: CGPoint(x: min(max(x, 0), 1), y: min(max(y, 0), 1)))
            })
        }
    }

    /// The tile's size when fitted into the container, keeping its aspect.
    private func fitted(in container: CGSize) -> CGSize {
        guard let tile, tile.width > 0, tile.height > 0, container.width > 0, container.height > 0 else { return .zero }
        let scale = min(container.width / CGFloat(tile.width), container.height / CGFloat(tile.height))
        return CGSize(width: CGFloat(tile.width) * scale, height: CGFloat(tile.height) * scale)
    }

    private func frame(in area: CGSize, container: CGSize) -> some View {
        let v = viewport.visible
        let origin = CGPoint(x: (container.width - area.width) / 2, y: (container.height - area.height) / 2)
        let rect = CGRect(x: origin.x + v.minX * area.width, y: origin.y + v.minY * area.height,
                          width: v.width * area.width, height: v.height * area.height)
        let picture = CGRect(origin: origin, size: area)
        return ZStack {
            // Dim what is out of view; nothing when the whole picture is.
            if v.width < 0.999 || v.height < 0.999 {
                Path { path in
                    path.addRect(picture)
                    path.addRect(rect)
                }
                .fill(.black.opacity(0.45), style: FillStyle(eoFill: true))
            }
            Rectangle()
                .strokeBorder(.white, lineWidth: 1.5)
                .shadow(color: .black.opacity(0.5), radius: 0.5)
                .frame(width: max(rect.width, 3), height: max(rect.height, 3))
                .position(x: rect.midX, y: rect.midY)
        }
        .allowsHitTesting(false)
    }
}
