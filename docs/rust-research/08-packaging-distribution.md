# 08 - Building, packaging, signing, updating, releasing

Research date 2026-12-12. Versions and dates are what I saw on crates.io, GitHub or vendor pages on that day. "(memory)" means I did not verify it. This is engineering research, not legal advice.

## 1. Requirements (what the Swift app does today)

- **Build:** `xcodegen` creates the project, `xcodebuild` builds arm64 only (`scripts/build-app.sh`). Only dependencies are SwiftPM packages (GRDB, Sparkle). No bundled FFmpeg, LibRaw or ONNX today.
- **Signing:** Developer ID, hardened runtime, non-sandboxed (`Mirume.entitlements` contains only `app-sandbox=false`). `project.yml` re-signs Sparkle's nested XPC services, `Autoupdate` and `Updater.app` inside-out because Xcode signs only the outer framework.
- **Notarisation:** `scripts/package-dmg.sh` runs `notarytool` (API key or keychain profile), staples the `.app` and then the DMG, and writes a `.sha256`.
- **Updates:** Sparkle 2, EdDSA key `SUPublicEDKey`, `SUEnableAutomaticChecks=true`, feed `https://github.com/marcolaux/mirume/releases/latest/download/appcast.xml`. `scripts/generate-appcast.sh` signs the DMG with `sign_update` (key in keychain account "mirume"). Bundle ID `wtf.laux.Mirume`.
- **Associations:** declares its own `.mirume` project and style types with `LSHandlerRank=Owner`. Folders are `Viewer` with rank `None`. It claims no image or video types, so it never hijacks anything.
- **Privacy:** no telemetry in the plist. Sparkle sends only a feed request unless `SUSendProfileInfo` is set.
- **Target:** macOS 27 only. macOS 27 itself is Apple-silicon-only (MacRumors, Sep 2026), so arm64-only is a defensible macOS build. Intel Macs on macOS 26 are the only reason for x86_64.

The rewrite must at least match this: signed, notarised, stapled, auto-updating, no helper processes, no tracking.

## 2. Candidates

### 2.1 Workspace and build

| Tool | Version / date seen | Licence | State | Verdict |
|---|---|---|---|---|
| Rust stable | 1.100.1, 2026-11-27 | MIT/Apache | active | pin in `rust-toolchain.toml` |
| `cargo xtask` pattern | n/a | n/a | convention | primary task runner: one Rust binary, no shell needed on Windows |
| `just` | 1.59.0, 2026-10-15 | CC0 | active | optional thin aliases only |
| `sccache` | 0.21.0, 2026-12-04 | Apache-2.0 | active | caches C/C++ (FFmpeg-wrapper, `cc`) and rustc; on GitHub use its GHA backend |
| `cargo-deny` | 0.22.3, 2026-12-03 | MIT/Apache | active | licence, advisories, bans, duplicate gate in CI |
| `cargo-about` | 0.9.3, 2026-10-26 | MIT/Apache | active | generates the THIRD-PARTY-NOTICES file from templates |
| `cargo-xwin` | 0.24.2, 2026-11-26 | MIT | active | Windows MSVC cross-build from Linux/macOS; useful for lint, not for FFmpeg-linked release builds |

Layout: `crates/core` (pure Rust, no I/O), `crates/db`, `crates/media` (FFI safe wrappers), `crates/gpu` (wgpu), `crates/ui`, `crates/platform-{macos,windows,linux}` (file access, associations, update glue), `apps/desktop` (the only binary), `xtask/`. Keep `*-sys` crates that build C code in their own crates. Build FFmpeg, LibRaw and ONNX Runtime **once per OS/arch in a separate workflow**, publish them as pinned, hash-checked tarballs to your own release store, and let `xtask fetch-native` download them. Do not compile FFmpeg on every CI run. Release profile: `lto="thin"` or `"fat"`, `codegen-units=1`, `strip="symbols"` with split debuginfo kept privately, because those symbols are needed to read crash dumps.

Native runners beat cross-compiling for the release builds. macOS needs `codesign`, `lipo`, Metal. Windows wants MSVC. Linux should build on the oldest supported distro (ubuntu-22.04) to fix the glibc floor. Runner labels seen in `actions/runner-images`: `macos-26` (arm64, `macos-latest`), `macos-26-intel`, `windows-2025` (latest), `windows-11-arm`, `ubuntu-26.04` (latest), `ubuntu-24.04-arm`.

### 2.2 Bundlers and installers

| Tool | Version / date | Licence | Output | State and notes |
|---|---|---|---|---|
| `cargo-packager` (CrabNebula) | 0.11.8, 2025-11-27; repo commits through 2026-12-07 | Apache/MIT | macOS `.app`/DMG; Windows NSIS, WiX (MSI); Linux `.deb`, AppImage, pacman | Active but slow cadence. 0.11.7 added notarytool keychain-profile support and dropped the libfuse need for AppImage. No `.rpm`, no MSIX, no Flatpak. |
| `tauri-bundler` standalone | 2.11.0 stable (3.0.0-alpha.5 seen), 2026-11-28 | Apache/MIT | adds `.rpm`, mature NSIS/WiX | Most exercised, but coupled to Tauri conventions. |
| `cargo-bundle` | 0.12.0, 2026-09-20 | MIT/Apache | macOS `.app`, Linux deb | Minimal, no signing. Not enough. |
| `cargo-dist` (`dist`) | 0.34.0, 2026-11-02 | Apache/MIT | archives, shell/PowerShell installers, MSI, pkg | Built for CLI tools, not GUI bundles. Useful for release orchestration at most. |
| `cargo-wix` | 0.3.9, 2025-03-13 | MIT/Apache | MSI (WiX v3) | stale |
| WiX Toolset | 7.0.1, 2026-10-26 | source open; **binary use requires the OSMF EULA** (maintenance fee for commercial users) | MSI | pay attention to the fee |
| NSIS | (memory) zlib-style licence | free | `.exe` installer | simple, scriptable, per-user installs easy |
| Inno Setup | (memory) free incl. commercial | free | `.exe` | clean uninstaller, good per-user support |
| MSIX | Microsoft Learn | n/a | package, free signing if Store | cleanest uninstall (container), file associations via manifest; sideloading needs a trusted cert |
| Velopack `vpk` | 1.3.39 pre-release 2026-10-17; 1.2.161 stable 2026-09-29 | MIT | Win Setup.exe/MSI, mac pkg/app, Linux AppImage | needs .NET 8 SDK for `vpk`. See 2.3. |
| `rcodesign` / apple-codesign | 0.29.0, 2024-11-29 (repo commits Aug 2026) | MPL-2.0 | signs Mach-O/bundles/DMG, notarises, staples from Linux/Windows | usable, but effectively maintenance mode; 2 years without a release |
| Flatpak / Flathub | n/a | n/a | sandboxed bundle | see 2.6 |
| Snap | (memory) | n/a | classic confinement needed for arbitrary folders, needs Snap Store approval | skip |

macOS bundle layout: `Mirume.app/Contents/{MacOS,Frameworks,Resources,Info.plist}`. Dylibs go in `Frameworks/`, rewritten with `install_name_tool` to `@rpath`/`@executable_path/../Frameworks`. Sign inside-out (dylibs, then Sparkle's XPC/helper apps, then the app) with `--options runtime --timestamp`. No library-validation exemption is needed if every dylib is signed with your team ID.

### 2.3 Auto-update

| Option | Version / date | Licence | Platforms | Signature | Delta | Notes |
|---|---|---|---|---|---|---|
| Sparkle 2 | 2.10.1, 2026-10-25 (2.11.0-beta.2, 2026-12-08) | MIT-style (memory) | macOS 12+ | EdDSA, signed feeds | yes (`generate_appcast`) | Called from Rust through `objc2` bindings you write (a few methods on `SPUStandardUpdaterController`). Third-party wrappers (`sparkle-updater`, `tauri-plugin-sparkle-updater` 0.2.2) exist; I did not audit them. |
| WinSparkle | 0.9.4 (Jul, year not shown) | MIT (memory) | Windows x64/ARM64 | EdDSA since 0.9.0 (same Ed25519 scheme, own `winsparkle-tool`) | no (memory) | Reads the Sparkle appcast format, so **one feed and one key can serve macOS and Windows**. C DLL; dated Win32 UI. Runs a full installer. |
| `cargo-packager-updater` | 0.2.3, 2025-07-21 | Apache/MIT | app, appimage, nsis, wix | public key + `.sig` per artifact (minisign-style, memory) | not documented | Pure Rust, small. Slow cadence. |
| `tauri-plugin-updater` | 2.14.1 stable, 2026-10-28 | Apache/MIT | all | minisign | no | Needs the Tauri runtime. Not standalone. |
| `self_update` | 1.3.4, 2026-12-01 | MIT | any | optional zipsign (memory) | no | Replaces the binary in place. Not suitable for signed `.app` bundles. |
| Velopack | see 2.2 | MIT | Win/mac/Linux | docs show checksums (SHA256 field "if available"); I found no package-signing description | yes, zstd only | Per-user installer, Windows rollback if replacement fails, Azure signing built in. Trust relies on HTTPS plus code signing of binaries. |

Linux: the package channel (Flathub, apt/dnf repo) is the updater. For AppImage, `AppImageUpdate` with zsync (memory).

### 2.4 Windows signing

Microsoft's "Code signing options" page (updated 2026-11-10) says: Azure **Artifact Signing** (renamed from Trusted Signing) costs about $9.99/month, no hardware token, CI-friendly. Availability: organisations in USA, Canada, EU, UK; **individuals only in USA and Canada**. OV certificates cost $150-300/year and need an HSM or token (CA/B Forum since June 2023). EV costs $400+ and **no longer gives instant SmartScreen reputation** (since 2024). Artifact Signing also gives no instant trust. Reputation builds over time on the signing identity. User reports describe resets after Microsoft's March 2026 intermediate-CA change (not official). Store MSIX avoids SmartScreen and costs nothing to sign. (Velopack's docs claim instant reputation for EV/Artifact Signing. That contradicts Microsoft's page; trust Microsoft.)

### 2.5 Associations without hijacking

- **macOS:** `CFBundleDocumentTypes` with `LSHandlerRank=Alternate` (or `None`) for image/video UTIs. You appear in Open With and never become default unless the user chooses.
- **Windows:** register a ProgID per type under `HKCU\Software\Classes`, add the app to each extension's `OpenWithProgids`, and publish `Capabilities` + `RegisteredApplications`. Since Windows 10 only the user can set a default (the Default Programs page itself says apps should never reclaim a default without asking); call `SHChangeNotify(SHCNE_ASSOCCHANGED)` once. Per-user registration also needs no admin rights. MSIX does the same through manifest entries.
- **Linux:** `.desktop` file with `MimeType=` list. Never write `mimeapps.list`.

### 2.6 Flatpak versus the NAS requirement

Flatpak docs: `--filesystem=host` covers everything except reserved paths and shares `/media` and `/run/media` but **not `/mnt`**. GVFS mounts need `--filesystem=xdg-run/gvfs` (FUSE path `/run/user/$UID/gvfs`) or `xdg-run/gvfsd` plus `--talk-name=org.gtk.vfs.*`. Flathub rules: static permissions "kept to an absolute minimum"; where a portal exists it is mandatory; exceptions case by case. A viewer that scans 10,000+ files from a folder the user drops in needs persistent read access to a tree, which the FileChooser portal grants per pick (document portal, FUSE-backed, slower and path-rewritten). Expect friction: submit with `--filesystem=host:ro` plus gvfs and justify it, or publish from a **self-hosted Flatpak repo** where there is no review. Flathub also demands redistribution rights and a verified app ID (closed-source apps are possible but built binaries must be redistributable). Native packages (`.deb` + AppImage) have no such limit.

### 2.7 Crash reports and logs

| Crate | Version / date | Licence |
|---|---|---|
| `crash-handler` | 0.11.0, 2026-07-20 | MIT/Apache |
| `minidumper` | 0.11.0 (as listed), 2026-07-20 | MIT/Apache |
| `minidump-writer` | 0.14.1, 2026-12-10 | MIT |
| `sentry` | 0.49.6, 2026-11-16 | MIT |
| `tracing-appender` | 0.2.5, 2026-04-17 | MIT |

`crash-handler` + `minidumper` write a minidump from a monitor child process that lives only while the app runs (no service). Pattern: dump goes to the local log folder; on next launch ask "Send this report?"; upload only after consent, to a self-hosted Sentry-compatible endpoint, or let the user attach the file by hand. Initialise the `sentry` client only after opt-in, `send_default_pii=false`. `tracing` + `tracing-appender` with daily rolling and a file-count cap covers local logs.

### 2.8 CI

GitHub Actions matrix: `macos-26`, `windows-2025`, `windows-11-arm`, `ubuntu-22.04` (release), `ubuntu-24.04-arm`. wgpu's own matrix runs DX12 on **WARP**, Vulkan on **lavapipe**, GL on llvmpipe (docs.rs README of wgpu 0.20, older). Metal on hosted macOS runners needs a check (sources conflict). Vello's CI installs `xvfb`, `mesa-vulkan-drivers` (lavapipe) on Ubuntu. Tests: `cargo nextest`; image-diff golden tests with tolerance, because software rasterisers differ from GPUs by a few LSB.

### 2.9 Mobile later

| Tool | Version / date | State |
|---|---|---|
| `cargo-mobile2` | 0.23.0, 2026-11-22 (Tauri org) | active |
| `xbuild` | 0.2.0, 2022-12-21 | stale, do not use |
| `cargo-ndk` | 4.1.2, 2025-08-09 | stable |
| UniFFI | 0.33.0, 2026-11-25, MPL-2.0 | active; Swift and Kotlin bindings |

Shape: `core`, `media`, `db` stay UI-free; expose them via UniFFI to native SwiftUI/Compose shells, or wgpu surface in a native view. iOS needs static libs or XCFrameworks; FFmpeg as embedded dynamic frameworks still satisfies LGPL.

## 3. Recommendation

| Area | Primary | Fallback |
|---|---|---|
| Build | cargo workspace, `xtask`, prebuilt pinned native deps, native CI runners, `cargo-deny` + `cargo-about` gates | `just` aliases; sccache if CI time exceeds budget |
| macOS bundle/sign | `cargo-packager` for `.app`/DMG, or own `xtask` that assembles the bundle; sign and notarise with Apple `codesign` + `notarytool` on `macos-26` | `rcodesign` for Linux-hosted signing (only if a Mac runner is unavailable) |
| macOS updates | **Sparkle 2 via `objc2`**, keep the existing EdDSA key, bundle ID `wtf.laux.Mirume` and feed URL. Existing Swift-app users then update straight into the Rust build. | `cargo-packager-updater` (`app` format) |
| macOS arch | arm64 first (macOS 27 is arm64-only) | add x86_64 + `lipo` only if Intel/macOS 26 demand appears |
| Windows installer | per-user NSIS (no admin, HKCU registration), signed | MSIX through the Store as the second channel; Inno Setup if NSIS proves awkward |
| Windows signing | Artifact Signing **if** the owner/entity is in a covered region (organisation in EU/UK/US/CA, individual only US/CA); else OV cert on a cloud HSM | Store MSIX (free signing, no SmartScreen) |
| Windows updates | **WinSparkle** against the same appcast and EdDSA key as macOS | Velopack (delta, rollback; adds a .NET build dependency and weaker package-verification story) |
| Linux | AppImage + `.deb`/`.rpm` from own repo; Flatpak via self-hosted repo, Flathub attempt later | Flathub with `--filesystem=host:ro` + gvfs |
| Linux updates | package channel; AppImageUpdate for AppImage | none |
| Diagnostics | local-only minidump + rolling `tracing` files, opt-in upload | opt-in `sentry` to a self-hosted instance |
| CI | wgpu golden tests on WARP / lavapipe / Metal runner | nightly-only GPU job on a self-hosted runner |

Honest gap: there is no single mature Rust tool that signs, notarises, packages and updates on all three OSes. Expect a thin in-house `xtask release` that orchestrates `cargo-packager` (or its own bundle step), the platform signers and the appcast generator behind one `Updater` trait.

## 4. Licence obligations of likely native dependencies

| Dependency | Licence | Obligations in a closed-source app |
|---|---|---|
| FFmpeg (current tag 9.1 seen via BtbN builds, 2026-12-11) | LGPL 2.1+ if configured **without** `--enable-gpl` / `--enable-nonfree` | Link **dynamically**. Ship the exact source (tarball + your patches + the configure line) from the same server as the binary. Credit FFmpeg and its source link on the download page and in About. EULA must not forbid reverse engineering. Never include GPL libs such as libx264. |
| LibRaw 0.22.x (0.22.2 stable on the site; 0.22.3 mentioned) | LGPL 2.1 **or** CDDL 1.0, your choice | CDDL is file-level copyleft: static linking is allowed; publish only your changes to LibRaw files. Leave out the demosaic packs (GPL, memory). |
| ONNX Runtime 1.32.0, 2026-11-13 | MIT | Ship the notice. Sizes: Linux x64 CPU 13.4 MB, macOS arm64 38.7 MB, Windows x64 CPU 96.9 MB. Model files carry their own licences. |
| Sparkle / WinSparkle | MIT-style (memory) | Ship notices. |
| Rust crates | mostly MIT/Apache; MPL-2.0 (UniFFI) is file-level | `cargo-deny` allow-list; `cargo-about` produces the notice file. |

What LGPL requires in practice, per OS:

- **Windows:** ship `avcodec-*.dll` etc. beside the exe. The user can swap them. Windows does not enforce signature equality, so no extra work.
- **macOS:** put dylibs in `Contents/Frameworks`. Hardened runtime library validation would refuse a user-replaced dylib signed by another team. Most interpret LGPL 2.1 as satisfied by a shared library plus source offer. The anti-lockdown "installation information" rule is GPLv3. If you want true replaceability, add `com.apple.security.cs.disable-library-validation` to the entitlements, at a security cost. Decide with counsel.
- **Linux:** shared `.so` in the package or AppImage (users can extract and replace). In Flatpak, prefer the runtime's FFmpeg extension (memory) over bundling.

Patents: the FFmpeg page says patent status is unknown, and commercial vendors face claims. Prefer OS decoders (VideoToolbox, Media Foundation, VA-API) for HEVC/H.264 and bundle only what you need. A minimal decoder-only build is a few MB. BtbN's full LGPL shared builds are 43-83 MB archives, which is too large to ship as-is.

## 5. Spikes

1. **macOS chain.** Hello-world Rust `.app` with a minimal LGPL FFmpeg dylib and Sparkle, signed with hardened runtime, notarised, stapled, in a DMG. Pass: `spctl -a -vv` accepts and `stapler validate` succeeds on a clean macOS 27 VM, `codesign --verify --deep --strict` is clean, and an update 0.0.1 -> 0.0.2 (with a delta) installs from the *existing* feed and key. Repeat the signing with `rcodesign` and compare.
2. **Windows chain.** Per-user NSIS installer from `cargo-packager`, signed (Artifact Signing or OV), WinSparkle update from the shared appcast. Pass: install and uninstall leave zero registry or file residue outside a written allow-list (diff of HKCU, HKLM, `%LOCALAPPDATA%`, Task Scheduler, Services), no UAC prompt, the app appears in Open With for `.jpg` without becoming default, and the update applies. Record the SmartScreen behaviour on a fresh VM.
3. **Linux and NAS.** AppImage and a Flatpak build both enumerate 10,000 files from an SMB share (gvfs mount and `/mnt` fstab mount). Pass: both list the folder with the documented permission set, within 20% of the native-package time, and the AppImage starts on Ubuntu 22.04/24.04 and Fedora without `libfuse2`.
4. **CI.** One wgpu golden-image shader test on lavapipe, WARP and the macOS runner, with sccache. Pass: same image within a stated tolerance on all three, cold build under 20 min and warm under 6 min per OS (adjust after first measurement).
5. **Compliance and size.** `ffmpeg -version` / `avutil_license()` reports LGPL, `cargo deny check` passes with a GPL ban, `cargo about` generates the notice file, and the installer plus cold start meet a budget (proposal: macOS DMG at or below 60 MB, cold start to first window under 300 ms; calibrate against the Swift app first).

## 6. Sources

- https://learn.microsoft.com/windows/apps/package-and-deploy/code-signing-options
- https://learn.microsoft.com/windows/apps/package-and-deploy/smartscreen-reputation
- https://learn.microsoft.com/en-us/azure/artifact-signing/overview
- https://learn.microsoft.com/en-us/windows/win32/shell/default-programs
- https://github.com/crabnebula-dev/cargo-packager (releases API)
- https://docs.rs/cargo-packager-updater/latest/cargo_packager_updater/
- https://github.com/sparkle-project/Sparkle/releases and https://sparkle-project.org/documentation/
- https://github.com/vslavik/winsparkle/releases
- https://docs.velopack.io/packaging/signing and https://docs.rs/velopack/latest/velopack/
- https://github.com/velopack/velopack/releases
- https://github.com/axodotdev/cargo-dist/releases
- https://github.com/indygreg/apple-platform-rs/releases and https://gregoryszorc.com/docs/apple-codesign/stable/apple_codesign_getting_started.html
- https://docs.flatpak.org/en/latest/sandbox-permissions.html
- https://docs.flathub.org/docs/for-app-authors/requirements
- https://ffmpeg.org/legal.html
- https://github.com/BtbN/FFmpeg-Builds/releases
- https://www.libraw.org/about
- https://github.com/microsoft/onnxruntime/releases
- https://github.com/actions/runner-images (README table)
- https://github.com/wixtoolset/wix/releases
- https://www.macrumors.com/2026/06/03/macos-27-wont-run-on-these-macs/
- crates.io API pages for cargo-packager, cargo-packager-updater, velopack, apple-codesign, cargo-deny, cargo-about, sentry, minidumper, crash-handler, minidump-writer, tracing-appender, tauri-bundler, tauri-plugin-updater, cargo-bundle, self_update, cargo-wix, cargo-mobile2, uniffi, cargo-ndk, xbuild, sccache, just, cargo-xwin

Not verified: Sparkle and WinSparkle licence text, WinSparkle lack of delta updates, Velopack macOS install layout and whether packages carry signatures, NSIS and Inno Setup licence terms, Snap classic-confinement approval, AppImageUpdate details, Metal availability on hosted macOS runners, Flathub's actual stance on a closed-source photo viewer with `host` access, the Flatpak FFmpeg extension name.
