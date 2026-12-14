// swift-tools-version:6.2
import PackageDescription

// NOTE ON ISOLATION: no target sets `defaultIsolation`, so every target here is
// nonisolated by default. That is deliberate — DB, Ingest and Media are almost
// entirely async work running off the main actor, and a MainActor default would
// add a hop to every call. The plan's `defaultIsolation: MainActor` applies only
// to the future UI/app target, which is not part of this package.
let package = Package(
    name: "Mirume",
    platforms: [.macOS("27.0")],
    products: [
        .library(name: "MirumeCore", targets: ["MirumeCore"]),
        .library(name: "MirumeDB", targets: ["MirumeDB"]),
        .library(name: "MirumeIngest", targets: ["MirumeIngest"]),
        .library(name: "MirumeMedia", targets: ["MirumeMedia"]),
        .library(name: "MirumeCoordinator", targets: ["MirumeCoordinator"]),
        .library(name: "MirumeImmich", targets: ["MirumeImmich"]),
        .library(name: "MirumeDevelop", targets: ["MirumeDevelop"]),
        .library(name: "MirumeTeam", targets: ["MirumeTeam"]),
        .executable(name: "scanbench", targets: ["scanbench"]),
        .executable(name: "immichprobe", targets: ["immichprobe"]),
    ],
    dependencies: [
        .package(url: "https://github.com/groue/GRDB.swift.git", from: "7.11.0"),
    ],
    targets: [
        // Shared vocabulary. Depends on nothing so DB and Ingest never block each other.
        .target(name: "MirumeCore"),

        // Owner: mirume-d1
        .target(
            name: "MirumeDB",
            dependencies: ["MirumeCore", .product(name: "GRDB", package: "GRDB.swift")]
        ),

        // Owner: mirume-b8
        .target(name: "MirumeIngest", dependencies: ["MirumeCore"]),

        // Owner: mirume-48
        .target(name: "MirumeMedia", dependencies: ["MirumeCore"]),

        // Immich HTTP client, DTOs and path mapping. Core-only on purpose: the
        // mirror it feeds lives in DB, the sync loop in Coordinator, so this
        // target knows nothing about either and stays testable with a mocked
        // URLSession. Owner: mirume-d4
        .target(name: "MirumeImmich", dependencies: ["MirumeCore"]),

        // The shared `.mirume-team` folder on the NAS: journal segments,
        // roots, devices, claims (docs/TEAM-SYNC.md). Core-only like Immich:
        // the database it feeds and the loop that drives it live elsewhere,
        // and this is the part a cross-platform client reimplements first.
        // Owner: mirume-48
        .target(name: "MirumeTeam", dependencies: ["MirumeCore"]),

        // The only target that depends on both Ingest and DB. Ingest and DB stay
        // independent of each other; this is where they meet. Owner: mirume-48
        .target(
            name: "MirumeCoordinator",
            // Media too: a scan turns Pass B's colour evidence into a stored
            // log conclusion, and `LogDetector.evaluate` is the single place
            // that judgement is made. Ingest stays free of it — this is the
            // layer where evidence and conclusions are allowed to meet, which
            // is the same reason Ingest and DB meet here and nowhere else.
            // Immich as well: the sync loop that turns server metadata into
            // mirror rows and the scan-time metadata provider both live here.
            // Develop too: the edit publisher renders a recipe with the export
            // renderer and places the result for Immich (docs/DEVELOP.md).
            // Team too: the sync loop that moves the outbox to the shared
            // journal and applies colleagues' changes (docs/TEAM-SYNC.md).
            dependencies: ["MirumeCore", "MirumeDB", "MirumeIngest", "MirumeMedia", "MirumeImmich",
                           "MirumeDevelop", "MirumeTeam"]
        ),

        // The non-destructive edit engine: recipe → Core Image graph. GRDB- and
        // UI-free so the app, export and developbench drive one graph.
        // See PLAN.md, "Develop".
        .target(
            name: "MirumeDevelop",
            dependencies: ["MirumeCore", "MirumeMedia"],
            resources: [.process("Resources/LookMatch2Bv3.bin")]
        ),

        // Develop engine measurements on the Debug library's RAWs. Read-only,
        // except --bake-film-luts (plan C2): spektrafilm bundles in, built-in
        // film-sim cubes + manifest out — why MirumeMedia is here.
        .executableTarget(name: "developbench", dependencies: ["MirumeCore", "MirumeDevelop",
                                                               "MirumeMedia"]),

        // NAS measurement spike. Owner: mirume-b8
        .executableTarget(name: "scanbench", dependencies: ["MirumeCore", "MirumeIngest"]),

        // Asks a real Immich server the questions the plan left open (search
        // body shape, exif in results, preview format, admin key). Read-only.
        // Owner: mirume-d4
        .executableTarget(name: "immichprobe", dependencies: ["MirumeCore", "MirumeImmich"]),

        .testTarget(name: "MirumeCoreTests", dependencies: ["MirumeCore"]),
        .testTarget(name: "MirumeDBTests", dependencies: ["MirumeDB"]),
        .testTarget(name: "MirumeIngestTests", dependencies: ["MirumeIngest"]),
        .testTarget(name: "MirumeMediaTests", dependencies: ["MirumeMedia"]),
        .testTarget(name: "MirumeDevelopTests", dependencies: ["MirumeDevelop"]),
        .testTarget(name: "MirumeImmichTests", dependencies: ["MirumeImmich"]),
        .testTarget(name: "MirumeTeamTests", dependencies: ["MirumeTeam"]),
        .testTarget(name: "MirumeCoordinatorTests", dependencies: ["MirumeCoordinator"]),
    ]
)
