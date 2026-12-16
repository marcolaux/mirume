// swift-tools-version:6.2
import PackageDescription

// The Swift reference renderer for the develop-quality review (see
// ../README.md). A package of its own so the frozen Swift tree in the
// repository root stays untouched: it only links `MirumeDevelop`, the engine
// the v0.1.4 Mac app shipped with.
let package = Package(
    name: "swiftref",
    platforms: [.macOS("27.0")],
    dependencies: [
        .package(name: "Mirume", path: "../../.."),
    ],
    targets: [
        .executableTarget(
            name: "swiftref",
            dependencies: [
                .product(name: "MirumeCore", package: "Mirume"),
                .product(name: "MirumeDevelop", package: "Mirume"),
            ]
        ),
    ]
)
