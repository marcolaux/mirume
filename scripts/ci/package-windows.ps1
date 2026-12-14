# Package Windows x64 release artifacts in CI:
#   1. Mirume-<version>-windows-x64-setup.exe    (NSIS installer with /S /LAUNCH auto-update)
#   2. Mirume-<version>-windows-x64-portable.zip (portable archive)
#   3. latest-windows.json + SHA256SUMS-windows.txt
param(
    [Parameter(Mandatory=$true)][string]$Version,
    [Parameter(Mandatory=$true)][string]$BuildNumber,
    [Parameter(Mandatory=$true)][string]$Tag,
    [string]$OutDir = "build\stage-windows",
    [string]$Repo = "marcolaux/mirume"
)

$ErrorActionPreference = "Stop"
$Root = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
Set-Location $Root

$TargetRoot = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Root "build\target" }
$ReleaseDir = Join-Path $TargetRoot "release"
$MirumeExe = Join-Path $ReleaseDir "mirume.exe"
$WorkerExe = Join-Path $ReleaseDir "mirume-raw-worker.exe"

if (!(Test-Path $MirumeExe)) { throw "Missing $MirumeExe" }
if (!(Test-Path $WorkerExe)) { throw "Missing $WorkerExe" }

$OutAbs = Join-Path $Root $OutDir
if (Test-Path $OutAbs) { Remove-Item -Recurse -Force $OutAbs }
New-Item -ItemType Directory -Force -Path $OutAbs | Out-Null

$StageDir = Join-Path $Root "build\windows-stage"
if (Test-Path $StageDir) { Remove-Item -Recurse -Force $StageDir }
New-Item -ItemType Directory -Force -Path (Join-Path $StageDir "resources") | Out-Null

Copy-Item -Force $MirumeExe (Join-Path $StageDir "mirume.exe")
Copy-Item -Force $WorkerExe (Join-Path $StageDir "mirume-raw-worker.exe")
Copy-Item -Recurse -Force (Join-Path $Root "App\Mirume\Resources\FilmLuts") (Join-Path $StageDir "resources\FilmLuts")
Copy-Item -Force (Join-Path $Root "Sources\MirumeDevelop\Resources\LookMatch2Bv3.bin") (Join-Path $StageDir "resources\LookMatch2Bv3.bin")

# ---- 1. NSIS Installer ----
$SetupExe = Join-Path $OutAbs "Mirume-$Version-windows-x64-setup.exe"
$MakeNsis = Get-Command makensis -ErrorAction SilentlyContinue
if (-not $MakeNsis) {
    $NsisCandidate = "C:\Program Files (x86)\NSIS\makensis.exe"
    if (Test-Path $NsisCandidate) {
        $MakeNsis = Get-Item $NsisCandidate
    } else {
        throw "makensis.exe not found"
    }
}

& $MakeNsis.FullName `
    "/DVERSION=$Version" `
    "/DBUILD_NUMBER=$BuildNumber" `
    "/DSTAGE_DIR=$StageDir" `
    "/DOUTFILE=$SetupExe" `
    (Join-Path $Root "packaging\windows\installer.nsi")
if ($LASTEXITCODE -ne 0) { throw "makensis failed with exit code $LASTEXITCODE" }

# ---- 2. Portable ZIP ----
$PortableZip = Join-Path $OutAbs "Mirume-$Version-windows-x64-portable.zip"
Compress-Archive -Path (Join-Path $StageDir "*") -DestinationPath $PortableZip -CompressionLevel Optimal

# ---- 3. Generate latest-windows.json + SHA256SUMS-windows.txt ----
python (Join-Path $Root "scripts\ci\make-update-manifest.py") generate `
    --repo $Repo `
    --version $Version `
    --build $BuildNumber `
    --tag $Tag `
    --out-dir $OutAbs `
    --manifest "latest-windows.json" `
    --sums "SHA256SUMS-windows.txt" `
    --asset "installer=$SetupExe" `
    --asset "portable=$PortableZip"
if ($LASTEXITCODE -ne 0) { throw "make-update-manifest.py failed" }

Get-ChildItem $OutAbs
