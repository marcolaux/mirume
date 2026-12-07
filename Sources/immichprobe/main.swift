// immichprobe — questions for a real Immich server. Owner: mirume-d4.
//
// Answers the open points of the Immich read overlay: which search body the
// server accepts, whether EXIF comes back, what originalPath looks like, which
// format previews are in, and whether album membership search works.
//
// Read-only: GETs, plus the search POST (a query, not a mutation). Nothing is
// written anywhere and the API key is never printed.
//
// `--album-write-probe` is the exception: it creates a throwaway album, adds
// and removes one asset, renames it and deletes it, to verify the album write
// endpoints against a real server. The album does not survive the run.
//
// `--trash-write-probe` is the second write exception: it trashes and restores
// the ONE asset named with `--asset`. It never selects an asset itself, and it
// refuses to run while the server's trash feature is off, where the delete
// would be permanent. Its report settles the three facts the bin's convergence
// hangs on: does trashing bump `updatedAt` (yes/no), does restoring (yes/no),
// and does the delta search the asset sync uses actually return the trashed
// row (yes/no) — a server can report the flag and still hide the row from the
// delta, so only the third says the mirror can learn of a trash at all. Note
// the album-membership pass cannot converge own-asset trash (foreign members
// only), so the delta is the bin's only automatic path.

import Foundation
import MirumeImmich

// MARK: arguments

private let usage = """
usage: immichprobe --server https://host [--api-key KEY] [--limit 5]
       immichprobe --server https://host --album-write-probe
       immichprobe --server https://host --trash-write-probe --asset ASSET_ID
       The key may also come from the IMMICH_API_KEY environment variable
       (preferred: command-line arguments are visible in `ps`).
       --album-write-probe creates and then deletes a throwaway album.
       --trash-write-probe trashes and restores the ONE asset named with
       --asset; it is refused without an explicit asset ID.
"""

private func fail(_ message: String, code: Int32 = 1) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(code)
}

private struct Options {
    var server: URL
    var apiKey: String
    var limit: Int
    var albumWriteProbe = false
    var trashWriteProbe = false
    /// Only ever read by the trash probe; it must not be nil there.
    var assetID: String?
}

private func parseOptions() -> Options {
    var server: String?
    var key = ProcessInfo.processInfo.environment["IMMICH_API_KEY"]
    var limit = 5
    var albumWriteProbe = false
    var trashWriteProbe = false
    var assetID: String?
    var args = CommandLine.arguments.dropFirst()
    while let arg = args.popFirst() {
        func value() -> String {
            guard let next = args.popFirst() else { fail("missing value for \(arg)\n\(usage)", code: 64) }
            return next
        }
        switch arg {
        case "--server": server = value()
        case "--api-key": key = value()
        case "--album-write-probe": albumWriteProbe = true
        case "--trash-write-probe": trashWriteProbe = true
        case "--asset": assetID = value()
        case "--limit":
            guard let n = Int(value()), n > 0 else { fail("--limit must be a positive integer", code: 64) }
            limit = min(n, 1000)
        case "-h", "--help":
            print(usage)
            exit(0)
        default:
            fail("unknown argument \(arg)\n\(usage)", code: 64)
        }
    }
    if albumWriteProbe && trashWriteProbe {
        fail("--album-write-probe and --trash-write-probe cannot be combined\n\(usage)", code: 64)
    }
    if trashWriteProbe {
        guard let assetID, !assetID.isEmpty else {
            fail("--trash-write-probe needs --asset ASSET_ID: never touch a photo by accident\n\(usage)", code: 64)
        }
    }
    guard let server, let url = URL(string: server), url.scheme?.hasPrefix("http") == true else {
        fail("--server must be an http(s) URL\n\(usage)", code: 64)
    }
    guard let key, !key.isEmpty else { fail("no API key: pass --api-key or set IMMICH_API_KEY", code: 64) }
    return Options(
        server: url, apiKey: key, limit: limit,
        albumWriteProbe: albumWriteProbe, trashWriteProbe: trashWriteProbe, assetID: assetID)
}

// MARK: output

private func iso(_ date: Date?) -> String {
    date.map { Date.ISO8601FormatStyle(includingFractionalSeconds: true).format($0) } ?? "-"
}

private func describe(_ error: Error) -> String {
    switch error {
    case ImmichError.unauthorized: "401 unauthorized"
    case ImmichError.forbidden: "403 forbidden (key lacks the permission)"
    case ImmichError.notFound: "404 not found"
    case ImmichError.server(let code, let body): "HTTP \(code): \(body)"
    case ImmichError.decoding(let inner): "response did not decode: \(inner)"
    case ImmichError.unsupportedVersion(let v): "unsupported server version \(v.major).\(v.minor).\(v.patch)"
    default: "\(error)"
    }
}

private func section(_ title: String) { print("\n== \(title)") }

/// Runs one probe step. A bad key ends the run (exit 2); anything else is
/// reported and the next step still runs.
private func step<T>(_ what: String, _ body: () async throws -> T) async -> T? {
    do {
        return try await body()
    } catch ImmichError.unauthorized {
        fail("auth failed: server rejected the API key (401) during \(what)", code: 2)
    } catch {
        print("  \(what) FAILED: \(describe(error))")
        return nil
    }
}

private func printAsset(_ a: ImmichAssetDTO) {
    print("  - id: \(a.id)")
    print("    ownerId: \(a.ownerId)  libraryId: \(a.libraryId ?? "nil")  type: \(a.type)")
    print("    originalPath: \(a.originalPath)")
    print("    checksum: \(a.checksum)")
    print("    fileCreatedAt: \(iso(a.fileCreatedAt))")
    print("    fileModifiedAt: \(iso(a.fileModifiedAt))")
    print("    updatedAt: \(iso(a.updatedAt))")
    if let e = a.exifInfo {
        print("    exif: make=\(e.make ?? "-") model=\(e.model ?? "-") dateTimeOriginal=\(iso(e.dateTimeOriginal)) timeZone=\(e.timeZone ?? "-") rating=\(e.rating.map(String.init) ?? "-")")
    } else {
        print("    exif: nil")
    }
}

// MARK: probe

private func run(_ options: Options) async {
    if options.albumWriteProbe {
        await runAlbumWriteProbe(options)
        return
    }
    if options.trashWriteProbe {
        await runTrashWriteProbe(options)
        return
    }
    let client = ImmichClient(serverURL: options.server, apiKey: options.apiKey)
    let query = ImmichAssetQuery(includeTrashed: false, withExif: true, size: options.limit)
    print("server: \(options.server.absoluteString)")

    // 1. version, admin, libraries
    section("1. server")
    if let about = await step("about", { try await client.about() }) {
        let v = about.version
        print("  version: \(v.major).\(v.minor).\(v.patch)\(v.prerelease.map { " (prerelease \($0))" } ?? "")")
        print("  /server/about version string: \(about.versionString ?? "- (key lacks server.about)")")
        print("  admin key: \(about.isAdmin ? "yes" : "no (GET /libraries returned 403)")")
        if about.isAdmin, let libraries = await step("libraries", { try await client.libraries() }) {
            print("  libraries: \(libraries.count)")
            for l in libraries {
                print("  - id: \(l.id)  name: \(l.name)  ownerId: \(l.ownerId)")
                print("    importPaths: \(l.importPaths)")
                print("    exclusionPatterns: \(l.exclusionPatterns)")
            }
        }
    }
    if let features = await step("server features", { try await client.serverFeatures() }) {
        let trash = features.trashEnabled.map { $0 ? "on" : "off" } ?? "absent"
        print("  trash feature: \(trash)\(features.trashEnabled == nil ? " — treat as off" : "")")
    }

    // 2. search shape
    section("2. search shape (limit \(options.limit), withExif, includeTrashed false)")
    var sample: [ImmichAssetDTO] = []
    var newShapeOK = false
    do {
        let page = try await client.searchAssets(query)
        newShapeOK = true
        sample = page.items
        let withExif = page.items.filter { $0.exifInfo != nil }.count
        let legacy = await client.usesLegacySearch
        let counts = "items \(page.items.count), nextCursor \(page.nextCursor.map { "present (\($0))" } ?? "absent"), items with exifInfo \(withExif)/\(page.items.count)"
        if let rejection = await client.filterShapeRejection {
            print("  new shape: REJECTED, HTTP \(rejection.status), body verbatim:")
            print("    \(rejection.body)")
            print("  legacy shape: HTTP 200, \(counts)")
            print("  legacy fallback triggered: yes (rejection)")
        } else {
            print("  new shape: HTTP 200, \(counts)")
            print("  legacy fallback triggered: \(legacy ? "yes (new shape returned no EXIF, flat body did)" : "no")")
        }
        if !legacy, !page.items.isEmpty, withExif == 0 {
            print("  note: no EXIF on either shape — withExif is not delivering, or these assets have none")
        }
    } catch ImmichError.unauthorized {
        fail("auth failed: server rejected the API key (401) during search", code: 2)
    } catch ImmichError.server(let code, let body) where (400..<500).contains(code) {
        print("  new shape: HTTP \(code), body verbatim:")
        print("    \(body)")
    } catch {
        print("  new shape FAILED: \(describe(error))")
    }

    if !newShapeOK {
        do {
            let page = try await client.searchAssetsLegacyShape(query)
            sample = page.items
            let withExif = page.items.filter { $0.exifInfo != nil }.count
            print("  legacy shape: HTTP 200, items \(page.items.count), nextCursor \(page.nextCursor.map { "present (\($0))" } ?? "absent"), items with exifInfo \(withExif)/\(page.items.count)")
        } catch ImmichError.unauthorized {
            fail("auth failed: server rejected the API key (401) during legacy search", code: 2)
        } catch ImmichError.server(let code, let body) {
            print("  legacy shape: HTTP \(code), body verbatim:")
            print("    \(body)")
        } catch {
            print("  legacy shape FAILED: \(describe(error))")
        }
    }

    // 3. sampled assets
    section("3. first \(options.limit) assets")
    if sample.isEmpty { print("  (none)") }
    sample.forEach(printAsset)

    // 4. preview format
    section("4. preview of first asset")
    if let first = sample.first {
        if let info = await step("preview", { try await client.previewInfo(assetID: first.id) }) {
            print("  GET /assets/\(first.id)/thumbnail?size=preview")
            print("  Content-Type: \(info.contentType ?? "-")  bytes: \(info.byteCount)")
        }
    } else {
        print("  skipped: no sampled asset")
    }

    // 5. albums
    section("5. albums")
    if let owned = await step("albums(owned)", { try await client.albums(owned: true, shared: nil) }),
       let shared = await step("albums(shared)", { try await client.albums(owned: nil, shared: true) }) {
        print("  owned: \(owned.count)  shared: \(shared.count)")
        if let album = owned.first ?? shared.first {
            let roles = album.albumUsers.map(\.role)
            print("  first album: id \(album.id)  name \(album.albumName)")
            print("    role(s): \(roles.isEmpty ? "none listed (not shared with anyone)" : roles.joined(separator: ", "))  shared: \(album.shared)")
            print("    assetCount: \(album.assetCount)  updatedAt: \(iso(album.updatedAt))  lastModifiedAsset: \(iso(album.lastModifiedAssetTimestamp))")
            if let ids = await step("albumAssetIDs", { try await client.albumAssetIDs(album.id) }) {
                let verdict = ids.count == album.assetCount ? "matches assetCount" : "differs from assetCount \(album.assetCount)"
                print("    albumAssetIDs via albumIds.any search: \(ids.count) (\(verdict))")
            }
        } else {
            print("  no albums")
        }
    }

    // 6. window plan
    section("6. initial-sync window plan (dry run)")
    if let oldest = sample.map(\.fileCreatedAt).min() {
        let windows = ImmichSyncPlanner.initialWindows(newest: Date(), oldest: oldest)
        print("  oldest sampled fileCreatedAt: \(iso(oldest))")
        print("  month windows from now back to it: \(windows.count)")
    } else {
        print("  skipped: no sampled asset")
    }
}

// MARK: album write probe

private func printRows(_ what: String, _ rows: [ImmichBulkAssetResultDTO]) {
    let summary = rows.map { "\($0.id): \($0.success ? "ok" : $0.error ?? "unknown error")" }
        .joined(separator: ", ")
    print("  \(what): \(summary)")
}

/// Verifies the album write endpoints against a real server. Creates a
/// throwaway album, adds and removes one of our assets, renames the album,
/// deletes it. Whatever fails, the album must not survive the run.
private func runAlbumWriteProbe(_ options: Options) async {
    let client = ImmichClient(serverURL: options.server, apiKey: options.apiKey)
    print("server: \(options.server.absoluteString)")
    print("the album write endpoints need album.create, album.update, album.delete,")
    print("albumAsset.create and albumAsset.delete — plus asset.share for assets that are not ours")
    section("album write probe")

    var assetID: String?
    if let page = await step("find an asset", {
        try await client.searchAssets(ImmichAssetQuery(includeTrashed: false, size: 1))
    }), let first = page.items.first {
        assetID = first.id
        print("  asset to move in and out: \(first.id)")
    } else {
        print("  no asset found — add/remove will be skipped")
    }

    guard let created = await step("create album", {
        try await client.createAlbum(name: "Mirume probe (delete me)")
    }) else { return }
    print("  created: id \(created.id)  name \(created.albumName)")

    if let assetID {
        if let rows = await step("add asset", { try await client.addAssets([assetID], toAlbum: created.id) }) {
            printRows("add", rows)
        }
        if let rows = await step("remove asset", { try await client.removeAssets([assetID], fromAlbum: created.id) }) {
            printRows("remove", rows)
        }
    }
    if let renamed = await step("rename album", {
        try await client.renameAlbum(id: created.id, to: "Mirume probe (renamed)")
    }) {
        print("  renamed: \(renamed.albumName)")
    }
    if await step("delete album", { try await client.deleteAlbum(id: created.id) }) != nil {
        print("  deleted: 204")
    } else {
        print("  cleanup: trying to delete the probe album again…")
        _ = try? await client.deleteAlbum(id: created.id)
    }
}

// MARK: trash write probe

/// Verifies the trash endpoints against a real server, on the ONE asset named
/// with `--asset`. Writes nothing else (the asset is restored at the end);
/// settles the three facts the bin's convergence hangs on.
private func runTrashWriteProbe(_ options: Options) async {
    let client = ImmichClient(serverURL: options.server, apiKey: options.apiKey)
    // parseOptions refuses to start the probe without it; this is a formality.
    guard let assetID = options.assetID else { fail("no --asset — see usage", code: 64) }
    print("server: \(options.server.absoluteString)")
    print("the trash endpoints need asset.delete — the probe trashes and then")
    print("restores this one asset, named on the command line:")
    print("  \(assetID)")
    section("trash write probe")

    // Safety gate: with the trash feature off, DELETE /assets is PERMANENT.
    guard let features = await step("server features", { try await client.serverFeatures() }) else {
        print("  no feature answer — cannot prove this would be a soft delete. Aborting before any write.")
        return
    }
    switch features.trashEnabled {
    case .some(true):
        print("  trash feature: on — the delete will be a soft delete to the bin")
    case .some(false):
        print("  trash feature: OFF — DELETE /assets would be PERMANENT. Aborting before any write.")
        return
    case .none:
        print("  trash feature: the flag is absent on this server's answer — treat as off.")
        print("  Aborting before any write.")
        return
    }

    // Before: read the asset. If we cannot read it back, trashing it would
    // not be measured; abort.
    guard let before = await step("read the asset before", { try await client.asset(id: assetID) }) else {
        print("  cannot read the asset — trashing what we cannot read back is not a measurement.")
        print("  Aborting before any write.")
        return
    }
    print("  before: updatedAt \(iso(before.updatedAt))  isTrashed \(before.isTrashed)")
    if before.isTrashed {
        print("  ⚠ the asset arrives already in the bin — the restore at the end will")
        print("    UN-trash it, undoing someone's deliberate action. Nothing else is touched.")
    }

    guard await step("trash the asset", { try await client.trashAssets([assetID]) }) != nil else {
        print("  the trash failed — nothing of the asset was moved to the bin, nothing to undo")
        return
    }

    var afterTrash: ImmichAssetDTO?
    if let asset = await step("read the asset after trashing", { try await client.asset(id: assetID) }) {
        afterTrash = asset
        print("  after trash: updatedAt \(iso(asset.updatedAt))  isTrashed \(asset.isTrashed)")
    }

    // Third fact: the mirror only learns of a trash through the delta search,
    // so run the exact query shape the asset delta uses, against the trashed
    // state — anchored at the before-read so a bump lands inside the window.
    var deltaSawTrash: Bool?
    if let page = await step("delta search while trashed", {
        try await client.searchAssets(ImmichAssetQuery(
            updatedAtGTE: before.updatedAt, includeTrashed: true, withExif: false, size: 1000))
    }) {
        deltaSawTrash = page.items.contains {
            $0.id == assetID && $0.isTrashed
        }
        print("  delta search (updatedAt window from the before-read, includeTrashed=true): "
            + "\(page.items.count) rows; our asset as a trashed row: "
            + (deltaSawTrash == true ? "present" : "absent"))
    }

    // Restore, even when the reads above failed: the asset must not stay in the bin.
    if let count = await step("restore the asset", { try await client.restoreAssets([assetID]) }) {
        print("  restore: the server counted \(count)")
    }

    var afterRestore: ImmichAssetDTO?
    if let asset = await step("read the asset after restoring", { try await client.asset(id: assetID) }) {
        afterRestore = asset
        print("  after restore: updatedAt \(iso(asset.updatedAt))  isTrashed \(asset.isTrashed)")
    }

    section("verdict: the three facts the bin's convergence hangs on")
    if let afterTrash {
        print(afterTrash.updatedAt != before.updatedAt
            ? "  1. trash bumps updatedAt: YES (the asset delta sees the trash)"
            : "  1. trash bumps updatedAt: NO (without another delta the mirror stays blind to it)")
    } else {
        print("  1. trash bumps updatedAt: inconclusive (the after-trash read failed)")
    }
    if let afterTrash, let afterRestore {
        print(afterRestore.updatedAt != afterTrash.updatedAt
            ? "  2. restore bumps updatedAt: YES (the asset delta sees the undo)"
            : "  2. restore bumps updatedAt: NO (a restore would leave a stale row behind)")
    } else {
        print("  2. restore bumps updatedAt: inconclusive (the after-restore read failed)")
    }
    switch deltaSawTrash {
    case true:
        print("  3. the delta search returned the trashed row: YES (the mirror can converge)")
    case false:
        print("  3. the delta search did NOT return the trashed row — the mirror never learns of the trash through the delta, whichever way 1. went")
    case nil:
        print("  3. the delta search: inconclusive (the request failed)")
    }

    // The exit state must be unmissable: this is the last line the operator reads.
    if let afterRestore {
        if afterRestore.isTrashed {
            print("\n!! LEFT IN THE BIN — the restore failed; asset \(assetID) is still trashed on the server")
        } else {
            print("\nexit state: asset \(assetID) is restored (isTrashed false)")
        }
    } else {
        print("\n!! NOT CONFIRMED RESTORED — the restore step left the state unknown;"
            + " asset \(assetID) may still be trashed on the server — check with"
            + " `--trash-write-probe --asset \(assetID)` against the already-trashed asset")
    }
}

await run(parseOptions())
