import AppKit

/// Where every tile and header sits, worked out from counts alone.
///
/// Every tile in this grid is the same size, so a section is a header and
/// `ceil(count / columns)` rows, and an item's frame is arithmetic on its
/// index. Nothing here is proportional to the number of items — only to the
/// number of sections, which is days.
///
/// That is the reason this exists. `NSCollectionViewCompositionalLayout`
/// computes and keeps a frame for every item whenever it is invalidated, so a
/// grid of 300,000 files paid for 300,000 frames on the main thread on every
/// scan update, resize and slider step.
nonisolated struct GridGeometry: Sendable {
    static let spacing: CGFloat = 6

    let width: CGFloat
    let columns: Int
    /// Width of one column, tile plus its share of the gutter.
    let side: CGFloat
    let rowHeight: CGFloat
    let headerHeight: CGFloat
    let sectionCounts: [Int]
    /// The top of each section, plus the end of the document as a last entry.
    let sectionTops: [CGFloat]

    var contentHeight: CGFloat { sectionTops.last ?? 0 }

    static let empty = GridGeometry(
        width: 0, targetCellWidth: 180, captionHeight: 0, headerHeight: 0, sectionCounts: []
    )

    /// Square tiles, as many per row as fit the target width, plus a caption
    /// strip — the same arithmetic the compositional layout used, so the grid
    /// looks exactly as it did.
    init(width: CGFloat, targetCellWidth: CGFloat, captionHeight: CGFloat, headerHeight: CGFloat, sectionCounts: [Int]) {
        let spacing = Self.spacing
        let target = max(1, targetCellWidth)
        let available = max(width - spacing * 2, target)
        let columns = max(1, Int((available / target).rounded()))
        self.width = width
        self.columns = columns
        self.side = available / CGFloat(columns)
        self.rowHeight = side + captionHeight
        self.headerHeight = headerHeight
        self.sectionCounts = sectionCounts

        var tops: [CGFloat] = []
        tops.reserveCapacity(sectionCounts.count + 1)
        var y: CGFloat = 0
        for count in sectionCounts {
            tops.append(y)
            let rows = (count + columns - 1) / columns
            y += headerHeight + spacing + CGFloat(rows) * rowHeight + spacing
        }
        tops.append(y)
        self.sectionTops = tops
    }

    func headerFrame(section: Int) -> CGRect {
        CGRect(
            x: Self.spacing, y: sectionTops[section],
            width: max(0, width - Self.spacing * 2), height: headerHeight
        )
    }

    private func itemsTop(_ section: Int) -> CGFloat {
        sectionTops[section] + headerHeight + Self.spacing
    }

    func itemFrame(section: Int, item: Int) -> CGRect {
        let row = item / columns
        let column = item % columns
        let inset = Self.spacing / 2
        return CGRect(
            x: Self.spacing + CGFloat(column) * side + inset,
            y: itemsTop(section) + CGFloat(row) * rowHeight + inset,
            width: max(0, side - Self.spacing),
            height: max(0, rowHeight - Self.spacing)
        )
    }

    /// The sections that overlap `minY..<maxY`, found by binary search.
    func sections(overlapping minY: CGFloat, _ maxY: CGFloat) -> Range<Int> {
        guard !sectionCounts.isEmpty else { return 0..<0 }
        // First section whose bottom is below minY.
        var low = 0
        var high = sectionCounts.count
        while low < high {
            let mid = (low + high) / 2
            if sectionTops[mid + 1] <= minY { low = mid + 1 } else { high = mid }
        }
        var end = low
        while end < sectionCounts.count, sectionTops[end] < maxY { end += 1 }
        return low..<end
    }

    /// The items of one section whose rows overlap `minY..<maxY`.
    func items(inSection section: Int, overlapping minY: CGFloat, _ maxY: CGFloat) -> Range<Int> {
        let count = sectionCounts[section]
        guard count > 0, rowHeight > 0 else { return 0..<0 }
        let top = itemsTop(section)
        let rows = (count + columns - 1) / columns
        let firstRow = max(0, Int(((minY - top) / rowHeight).rounded(.down)))
        let lastRow = min(rows - 1, Int(((maxY - top) / rowHeight).rounded(.down)))
        guard firstRow <= lastRow else { return 0..<0 }
        return (firstRow * columns)..<min(count, (lastRow + 1) * columns)
    }

    /// The first and last item's vertical extent, for the date axis.
    func itemExtent(ofSection section: Int) -> (minY: CGFloat, maxY: CGFloat)? {
        let count = sectionCounts[section]
        guard count > 0 else { return nil }
        return (itemFrame(section: section, item: 0).minY, itemFrame(section: section, item: count - 1).maxY)
    }
}

/// `GridGeometry` as an `NSCollectionViewLayout`.
///
/// `prepare` asks the collection view for its section counts — a few thousand
/// calls for a decade of days — and every query after that is arithmetic, so
/// the cost of showing a screenful does not depend on how many screenfuls
/// there are.
final class UniformGridLayout: NSCollectionViewLayout {
    /// The width a tile aims for; the real one is whatever fills the row.
    var targetCellWidth: CGFloat = 180
    var captionHeight: CGFloat = 0
    /// Zero when there are no day headers.
    var headerHeight: CGFloat = 0

    private(set) var geometry = GridGeometry.empty

    override func prepare() {
        super.prepare()
        guard let collectionView else {
            geometry = .empty
            return
        }
        let sections = collectionView.numberOfSections
        var counts: [Int] = []
        counts.reserveCapacity(sections)
        for section in 0..<sections {
            counts.append(collectionView.numberOfItems(inSection: section))
        }
        geometry = GridGeometry(
            width: availableWidth,
            targetCellWidth: targetCellWidth,
            captionHeight: captionHeight,
            headerHeight: headerHeight,
            sectionCounts: counts
        )
    }

    /// The clip view's width rather than the collection view's own: the
    /// document view is sized *from* this layout, and reading its width back
    /// would be a loop.
    private var availableWidth: CGFloat {
        collectionView?.enclosingScrollView?.contentView.bounds.width ?? collectionView?.bounds.width ?? 0
    }

    override var collectionViewContentSize: NSSize {
        NSSize(width: geometry.width, height: geometry.contentHeight)
    }

    /// Only a width change moves anything; scrolling changes the origin and
    /// must not recompute the layout.
    override func shouldInvalidateLayout(forBoundsChange newBounds: NSRect) -> Bool {
        abs(newBounds.width - geometry.width) > 0.5
    }

    override func layoutAttributesForElements(in rect: NSRect) -> [NSCollectionViewLayoutAttributes] {
        var result: [NSCollectionViewLayoutAttributes] = []
        for section in geometry.sections(overlapping: rect.minY, rect.maxY) {
            if geometry.headerHeight > 0, geometry.headerFrame(section: section).intersects(rect) {
                result.append(headerAttributes(section: section))
            }
            for item in geometry.items(inSection: section, overlapping: rect.minY, rect.maxY) {
                result.append(itemAttributes(IndexPath(item: item, section: section)))
            }
        }
        return result
    }

    override func layoutAttributesForItem(at indexPath: IndexPath) -> NSCollectionViewLayoutAttributes? {
        guard geometry.sectionCounts.indices.contains(indexPath.section),
              indexPath.item >= 0, indexPath.item < geometry.sectionCounts[indexPath.section]
        else { return nil }
        return itemAttributes(indexPath)
    }

    override func layoutAttributesForSupplementaryView(
        ofKind elementKind: NSCollectionView.SupplementaryElementKind,
        at indexPath: IndexPath
    ) -> NSCollectionViewLayoutAttributes? {
        guard elementKind == NSCollectionView.elementKindSectionHeader, geometry.headerHeight > 0,
              geometry.sectionCounts.indices.contains(indexPath.section)
        else { return nil }
        return headerAttributes(section: indexPath.section)
    }

    private func itemAttributes(_ path: IndexPath) -> NSCollectionViewLayoutAttributes {
        let attributes = NSCollectionViewLayoutAttributes(forItemWith: path)
        attributes.frame = geometry.itemFrame(section: path.section, item: path.item)
        return attributes
    }

    private func headerAttributes(section: Int) -> NSCollectionViewLayoutAttributes {
        let attributes = NSCollectionViewLayoutAttributes(
            forSupplementaryViewOfKind: NSCollectionView.elementKindSectionHeader,
            with: IndexPath(item: 0, section: section)
        )
        attributes.frame = geometry.headerFrame(section: section)
        return attributes
    }
}
