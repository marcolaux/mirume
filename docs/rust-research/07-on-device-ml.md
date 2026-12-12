# 07 · On-device machine learning

Researched 2026-12-12. I read every version, date and licence below from its primary source that day: crates.io, the sparse index, GitHub releases, repository files, Hugging Face model cards and the ONNX Runtime and Microsoft docs. Anything I could not check is marked *(unverified)* or *(estimate)*. No benchmark was run for this report. The Spikes section lists what has to be measured.

## Requirements: what Vision does for the Swift app today

From `AIMaskStore.swift`, `FaceMaskStore.swift`, `LookMatch/*`, `App/Mirume/Develop/DevelopModel+Auto.swift` and `docs/DEVELOP.md`:

| Feature | Vision call today | Input / output | Notes for the port |
|---|---|---|---|
| AI Select and magic brush | `GenerateIterativeSegmentationRequest` (seed point, then `addIncludedPoint` / `addExcludedPoint`), `.accurate` | ≤ 1024 px sRGB proxy of the oriented, lens-corrected frame → mask | The model is fetched by the OS with `downloadAssets()`. The code spends 80 lines working around crashes and stalls in that download. The recipe stores **seeds, not masks**, so the mask is recomputed every time a document is opened. |
| Subject | `GenerateForegroundInstanceMaskRequest`, all instances | same proxy | One click |
| People | `GeneratePersonInstanceMaskRequest`, all instances | same proxy | One click |
| Person segmentation, foreground mask, face rectangles | `VNGeneratePersonSegmentationRequest`, `VNGenerateForegroundInstanceMaskRequest`, `VNDetectFaceRectanglesRequest` | reference image | Inputs to Look Match (background weights, skin sampling) |
| Portrait (skin, eyes, irises, teeth, lips) | `DetectFaceLandmarksRequest` | proxy → landmark outlines, rasterised on the CPU | No parsing model: each part is a filled polygon built from landmarks and softened in proportion to the face |
| Auto Straighten | `DetectHorizonRequest` | quarter-turned proxy → angle | Clamped to ±45° |
| Look Match embedding | `VNGenerateImageFeaturePrintRequest` rev 2 (768 floats) | reference image | This is the 768-wide input of the shipped model |
| Look Match model | none: hand-written Accelerate MLP | 768 + 156 + 68 + 28 features → 107 outputs | `LookMatch2Bv3.bin`: format "LM2B" v3, 662,891 parameters, FP16, 1.27 MB. It is a stack of linear, LayerNorm, SiLU and sigmoid gate layers with residuals |
| Auto Light | none | | Pure tone matching against the embedded preview. **No ML to port.** |

Every mask is computed on the same ≤ 1024 px proxy and handed to the engine as a small single-channel image. The engine then refines it to full resolution (`CIEdgePreserveUpsample`).

## Runtimes

| Runtime (version, date seen) | GPU / NPU per OS | ONNX coverage for these models | Size and shipping | Maintenance |
|---|---|---|---|---|
| **`ort` 2.0.0-rc.15** (2026-10-19), wraps ONNX Runtime 1.31; ORT 1.32.0 is out (2026-11-13). Licence MIT OR Apache-2.0 | macOS and iOS: CoreML EP (ANE, GPU). Windows: DirectML (DX12, any vendor), WebGPU EP, OpenVINO, CUDA and TensorRT-RTX. Linux: CPU, WebGPU, OpenVINO, CUDA, MIGraphX. Android: NNAPI. pyke ships prebuilt static builds for all of these. | Complete: this is the reference runtime that every exporter targets | The full `libonnxruntime.dylib` 1.32 for macOS arm64 is **47.6 MB**; the Linux x64 `.so` is **34.8 MB**. The pyke static archive for macOS with CoreML is 9.7 MB lzma-compressed. Reduced-operator and "extended minimal" builds keep CoreML and NNAPI but publish no size figures. Static linking means one Mach-O to sign. | Very active, but still a release candidate after three years. rc.14 broke the environment API and rc.15 fixed about 30 cases of undefined behaviour. Pin exact versions. |
| `tract` 0.23.11 (2026-11-27) | CPU, Metal and CUDA runtimes with per-node CPU fallback. **`tract-wgpu` 0.23.11 is published (wgpu ^30.0.2); main already uses wgpu 31.0.1.** | Good ONNX coverage, plus NNEF and TFLite | Pure Rust: no C++ and no dylib. Small *(the exact delta is unverified)*. | Sonos, very active (commits on 2026-12-12) |
| `burn` 0.22.1 / 0.23.0-pre.3 (2026-11-30), `burn-onnx` | wgpu (Metal, Vulkan, DX12), CUDA, Metal through CubeCL | `burn-onnx` turns ONNX into Rust source at build time. Coverage for the Hiera / SAM 2 decoder is *(unverified)*. | Pure Rust | Active. **It pins wgpu 30** (burn-wgpu 0.22.1 → cubecl 0.11 → wgpu ^30; 0.23-pre is also on 30). The edit engine would be tied to that version. |
| `candle` 0.11.1 (2026-10-31) | Metal, CUDA. No DX12 or Vulkan *(from memory)* | `candle-onnx` is partial. It has native ports of SAM (TinyViT), DINOv2, MobileCLIP and Depth Anything. | Pure Rust | Hugging Face, active |
| `rten` 0.28.0 (2026-11-08) | CPU only | Most standard ONNX ops. Its examples include Segment Anything, DeepLab and Depth Anything. | Pure Rust, small | One main maintainer, active |
| `wonnx` 0.5.1 (2023-09-30) | wgpu | Narrow | | **Repository archived. Do not use.** |
| `mlx-rs` 0.34.0 (2026-11-04) | Apple only | Native ports only | | Active, Apple-only |
| `objc2-core-ml` 0.3.2 (2025-10-04) | Core ML: ANE, GPU, CPU | `.mlpackage` only. Apple publishes `coreml-sam2.1-{tiny,small,baseplus,large}` FP16 under Apache-2.0. | Uses the system framework: zero added size | Part of objc2. The bindings are generated. |
| Windows ML via `windows` 0.101.0 (2026-11-30) | The OS supplies ORT. CPU and DirectML ("legacy") are included. AMD GPU, NvTensorRtRtx, OpenVINO, QNN, VitisAI and WebGPU EPs are **downloaded by Windows** on 11 24H2+. | It is ORT | Shrinks the download on Windows only. Ties the app to Windows App SDK 2.x. | Microsoft says DirectML is in **sustained engineering**; new work goes to Windows ML. |
| `executorch` 0.14.0 (community bindings); ExecuTorch v1.6.0 (2026-11-12) | CoreML, MPS, XNNPACK, Vulkan, QNN | One `torch.export` per model | C++ | The bindings are a one-person project |
| ggml-style ports (sam.cpp and similar) | Metal, Vulkan, CUDA | Hand-ported per model | Small | Every model is a porting project |

**ORT** is the only option that runs every model here unchanged, on every OS, using the platform accelerator: CoreML on Apple, which reaches the ANE, and DirectML or WebGPU on Windows. Its costs are a large C++ library and an API that has sat at "rc" since 2023. ORT 1.32 moved CUDA and WebGPU to separately released "plugin EPs". The DirectML EP still supports only opset ≤ 20. The CoreML EP's MLProgram operator list has no `Gather`, `Where`, `Expand`, `Equal` or `Sin`/`Cos`. The SAM 2 prompt decoder therefore splits into partitions. That is harmless, because the decoder belongs on the CPU anyway, but the encoder must be checked so it stays on the ANE in one piece (`ProfileComputePlan=1`). `ModelCacheDirectory` stores the compiled Core ML model, which avoids a multi-second compile on every launch *(compile time is an estimate)*. ORT never tracks model changes, so key the cache by the model's SHA-256.

**tract** is the strongest pure-Rust contender. It has no C++, it is easy to sign, it now has GPU runtimes, and its wgpu backend could share the edit engine's `wgpu::Device`. It cannot reach the ANE, and its Hiera and SAM 2 performance has not been measured. **burn** has the same wgpu appeal but pins wgpu 30 and imports ONNX by generating code; I would not build the mask pipeline on it.

**Hybrid (Vision on Apple, ORT elsewhere): rejected for masks.**
- The recipe stores seeds and the mask is recomputed from them. A project made on a Mac would show a different selection on Windows. So would the same project after a macOS update changed Apple's model.
- Two pipelines would have to be built, tuned and tested.
- Apple's FeaturePrint has no equivalent elsewhere.
- The OS-managed asset download is the most fragile code in `AIMaskStore`.

Direct Core ML through `objc2-core-ml` is kept as an escape hatch for **the same weights**: for example, Apple's published SAM 2.1 `.mlpackage` if the CoreML EP partitions the encoder badly. The results would then differ only at FP16 noise level.

## Models per task

Latency figures are published numbers where a source is cited. Everything else is labelled *(estimate)*. "Laptop" means a mid-range 2025 Windows machine: an RTX 4050/4060 Laptop or Arc iGPU, with an 8-core CPU.

| Task | Model | Code licence / weights licence | On disk (ONNX) | Latency | Quality notes |
|---|---|---|---|---|---|
| Click / box / scribble | **SAM 2.1 Hiera-Tiny** (38.9 M parameters) | Apache-2.0 / Apache-2.0 ("The SAM 2 model checkpoints… are licensed under Apache 2.0") | `onnx-community` export: encoder FP16 63.9 MB + decoder FP16 10.0 MB. INT8 is 50.1 + 8.3 MB; q4f16 is 27.2 + 4.4 MB. | Whole first prompt **71 ms** with MLX FP32 on an M2 Max (96.6 ms with Torch MPS). Decoder alone ~5–15 ms on CPU *(estimate)*. Laptop encoder: 80–200 ms with DirectML, 0.5–1 s on CPU *(estimate)*. | Much better than SAM 1 at the same size. Takes include and exclude points (labels 1/0), a box, and the previous low-resolution mask as a prompt, so it is a natural fit for AI Select and the magic brush. |
| | SAM 2.1 Small (46 M) / Base+ (80.8 M) | Apache-2.0 / Apache-2.0 | Small encoder 77.4 MB FP16; Base+ encoder 145.7 MB FP16; decoder 10 MB | Roughly 1.2× / 2× Tiny *(estimate, from the repository's FPS figures: 91 / 85 / 64)* | Base+ is the quality option |
| | HQ-SAM / HQ-SAM 2 (beta, 2024-11) | Apache-2.0 / Apache-2.0 | ViT-Tiny "Light HQ-SAM" is about 10 M parameters | — | Sharper boundaries on thin structures. Has an ONNX export script. |
| | EfficientViT-SAM L0 / XL0 | Apache-2.0 / Apache-2.0 | 34.8 M / 117 M parameters | 8.2 / 22.5 ms on Jetson Orin with TensorRT | Strong COCO mAP for its cost. Based on SAM 1. |
| | EdgeTAM | Apache-2.0 / Apache-2.0 | | 15.7 FPS on iPhone 15 Pro Max; SA-23 image mIoU 56.0 against 63.3 for SAM 2.1 | The mobile option |
| | MobileSAM / EfficientSAM | Apache-2.0 / Apache-2.0 | about 10 M parameters | fast | Visibly weaker edges. Fallback only. |
| | **EdgeSAM** | **S-Lab License 1.0: "non-commercial purpose" only** | | | **Excluded** |
| | **FastSAM** | **AGPL-3.0** (Ultralytics YOLO) | | | **Excluded** |
| | SAM 3 / EfficientSAM3 | "SAM License" (2025-11-19): commercial use allowed. You must pass on the agreement, comply with trade controls, and indemnify Meta. | 860 M parameters (3.4 GB FP32) | too heavy for a click | Text prompts ("sky"). Watch for distilled students. |
| Subject | **BiRefNet_lite** (Swin-T) | MIT / MIT (HF card) | FP16 109 MB | 34 FPS on an RTX 5090 at 1024². Apple silicon 0.3–0.8 s; laptop CPU 2–5 s *(estimate)* | The best open dichotomous and salient segmentation. Uses DeformConv: export at **opset 22**, and expect CPU fallback under CoreML. |
| | BiRefNet (Swin-L) | MIT / MIT | FP16 467 MB | 57.7 ms FP16 on a 4090 | Too large to ship. Optional download. |
| | BEN2 (MIT/MIT); U²-Net, MODNet (Apache-2.0); InSPyReNet (MIT) | as listed | — | — | Alternatives. The older ones fall short of BiRefNet. |
| | **RMBG-1.4 / 2.0** | **bria-rmbg-1.4 ("non-commercial use") / CC BY-NC 4.0** | | | **Excluded** unless licensed from Bria |
| People (instances) | **RF-DETR-Seg Nano/Small** | Apache-2.0: "every RF-DETR-Seg size… Apache 2.0" | about 30 M parameters, ~60 MB FP16 *(estimate)* | ms-level on a T4 with TensorRT; 100–300 ms on laptop CPU *(estimate)* | Person boxes and masks. Use the boxes as **SAM 2.1 box prompts** on the cached embedding. |
| | D-FINE-N | Apache-2.0 | 3.8 M parameters | 2.1 ms on a T4 | Boxes only. The smallest detector for feeding boxes to SAM. |
| | YOLO11/26 | **AGPL-3.0** | | | **Excluded** |
| Person parts | **MediaPipe Selfie Multiclass 256²** (background, hair, body-skin, face-skin, clothes, accessories) | Apache-2.0 / Apache-2.0 (litert-community card, 2026-11-19) | 16.4 MB FP32 TFLite: **convert to ONNX** | 218 ms CPU / 71 ms GPU on a Pixel 6 | Low resolution. Run it per person or face crop and upsample with a guide. |
| Faces | **YuNet** 2023mar / 2026may | MIT (opencv_zoo) | under 1 MB *(unverified)* | a few ms on CPU *(unverified)* | Detection with 5 points. Good on small faces. |
| | **MediaPipe Face Landmarker** (Face Mesh V2, 478 landmarks including iris, plus blendshapes) | Apache-2.0 / Apache-2.0 | `.task` bundle about 3–4 MB *(unverified)* | a few ms per face *(estimate)* | Replaces the Vision landmarks. Run it per YuNet crop for group photos. |
| | **SCRFD / InsightFace** | Code MIT, **models "non-commercial research purposes only"** | | | **Excluded** |
| | **BiSeNet face parsing** | Code MIT, **trained on CelebAMask-HQ ("non-commercial research purposes only")** | | | **Excluded.** Use landmark polygons plus multiclass face-skin instead. |
| Sky | No clean off-the-shelf model found | ADE20K-trained weights (SegFormer, Mask2Former, EoMT) inherit **ADE20K terms: "non-commercial research and educational purposes"** | | | See the recommendation |
| Horizon | Classical line and vanishing-point fit | — | 0 MB | under 20 ms *(estimate)* | Equivalent to `DetectHorizonRequest` on line-rich scenes |
| | **GeoCalib** (gravity and intrinsics from one image) | Apache-2.0 code / **CC BY 4.0 weights** | *(unverified)* | *(unverified)* | For scenes without clear lines. ONNX export of the network is *(unverified)*. Its Levenberg-Marquardt refinement step must run in Rust. |
| Look Match embedding | **DINOv2 ViT-S/14** (22.1 M parameters, 384-d) or SigLIP 2 B/16 (768-d) | Apache-2.0 / Apache-2.0 | ~44 MB FP16 *(estimate from parameter count)* | ~20–60 ms *(estimate)* | DINOv3 uses Meta's custom licence. **MobileCLIP2 is `apple-amlr`.** Avoid both. |

**Encoder and decoder split.** SAM 2.1 runs its heavy image encoder once per image. It produces a 256×64×64 embedding plus two high-resolution feature maps, about 16 MB in FP32 *(estimate)*. The prompt encoder and mask decoder (10 MB) then run for every click in milliseconds.
- Encode the proxy in the background when the Layers or Mask tool opens, or as soon as a photo is opened in Edit.
- Keep the last 4 embeddings in an LRU, as `AIMaskStore`'s proxy cache does today.
- A click then costs only the decoder.
- Pass the previous low-resolution logits back as `mask_input` for each further include or exclude point. That is the iterative behaviour Vision provides.
- People and subject reuse the same embedding: detector boxes become SAM box prompts.
- For a photo above about 12 MP, re-encode a crop around the first mask's bounding box ("crop-refine") to recover edge detail.

## Recommendation

**Runtime: `ort` (pin `=2.0.0-rc.15`, and move to ORT 1.32 when pyke publishes it), statically linked, with exactly the same ONNX weights on every OS.**
- macOS and iPadOS: CoreML EP, `ModelFormat=MLProgram`, `MLComputeUnits=CPUAndNeuralEngine` for encoders (this leaves the GPU to the renderer), `ModelCacheDirectory` set.
- Windows: DirectML EP. It runs on any DX12 GPU and is still shipped, although it is in sustained engineering. Fall back to the CPU EP, and evaluate the WebGPU EP or Windows ML for 2027.
- Linux: CPU EP (with XNNPACK or MLAS), with the WebGPU or OpenVINO EPs as optional extras.
- Decoders and small models always run on the CPU EP. No GPU round trip is needed for 10 MB networks.

**Fallback runtime: `tract` 0.23.x** (CPU, Metal, wgpu). Choose it if ORT's size, rc churn or C++ toolchain become a problem, or if the edit engine needs to share a device without copies. Spike 6 decides.

| Task | Primary | Fallback |
|---|---|---|
| AI Select and magic brush | SAM 2.1 Small FP16. Scribbles are sampled into include points plus `mask_input`. | SAM 2.1 Tiny (low-end and mobile); Base+ or HQ-SAM 2 as an optional "High quality" download |
| Subject | BiRefNet_lite FP16 | Largest or most central RF-DETR box → SAM 2.1 |
| People | RF-DETR-Seg-S person boxes → SAM 2.1 box prompts | D-FINE-N boxes → SAM 2.1 |
| Person parts (hair, skin, clothes) | MediaPipe Selfie Multiclass on crops | — |
| Faces and portrait parts | YuNet → MediaPipe Face Landmarker → today's polygon rasteriser; face-skin from multiclass | Landmarks only (as today) |
| Sky | Train a small sky head on DINOv2-S patch tokens, shared with Look Match. Use permissively licensed labels; COCO-Stuff annotations are CC BY 4.0, but the provenance of the Flickr images needs a licence review. Upsample with a guide. | Sky-coloured, top-connected region seeded into SAM 2.1 |
| Horizon | Classical: segment detector, weighted histogram of near-horizontal lines and vertical vanishing point | GeoCalib roll estimate |
| Look Match | Retrain the semantic branch on a DINOv2-S embedding (or SigLIP 2) instead of Apple FeaturePrint. Run the MLP in **plain Rust**. | Keep Vision FeaturePrint on macOS only: rejected, because Look Match results would differ by platform |

**Look Match port.**
- The network has 663 k parameters across 15 linear layers and 9 LayerNorms. It needs no runtime.
- Read the same "LM2B" container, convert FP16 with the `half` crate, and use `ndarray` 0.17.2 (or plain slices) for the matrix-vector products. That is about 120 lines of code and well under 1 ms.
- This part is a faithful port: test it against Swift outputs.
- What is *not* portable is its input. Feature 0–767 is Apple's FeaturePrint rev 2, which exists only inside Vision. The model must be retrained once, with the existing training pipeline, on a portable embedding. Its face, person and foreground inputs move to YuNet, MediaPipe and BiRefNet.

How this keeps the two promises:
- **Speed**: a click costs one decoder pass (~10 ms) because the encoder ran ahead of time. The first click on a just-opened photo pays the encoder once: 100–400 ms on Apple silicon or a DirectML laptop *(estimate, Spike 1)*.
- **Clean**: all of it is local. Downloads are opt-in, static, and checked against a hash.

## Shipping

- **Size.**
  - Statically linked ORT with CoreML adds roughly 20–48 MB uncompressed. The full dylib is 47.6 MB, and the target is a reduced-operator build *(the saving is unverified)*. Windows with DirectML is larger: the pyke archive is 32 MB compressed and includes `DirectML.dll`.
  - Bundle the small models: YuNet, Face Landmarker, Multiclass (16 MB), Look Match plus its embedding (about 45 MB), RF-DETR or D-FINE, and SAM 2.1 Tiny q4f16 (32 MB) or INT8 (58 MB). That totals about 110–150 MB before compression *(estimate)*.
  - Offer an **"AI Masks: High Quality" pack**: SAM 2.1 Small or Base+ and BiRefNet_lite, about 200–260 MB. It is downloaded on first use after an explicit prompt, and a full offline installer includes everything.
- **Delivery.**
  - Plain HTTPS GET from our own static host. Never through the Hugging Face hub client, and with no identifiers or query strings.
  - A manifest built into the app lists each model's ID, version, SHA-256 and size.
  - Download to `…/models/<sha256>.part`, verify the hash, then rename atomically.
  - Store models in the platform data directory (Application Support / `%LOCALAPPDATA%` / `$XDG_DATA_HOME`) and the CoreML compile cache in the caches directory.
  - Delete superseded models only when no open document references them.
- **Signing.** Static linking leaves one binary to code-sign and notarise with the hardened runtime. A dylib would have to sit in `Contents/Frameworks` and be signed. Models are data, not code, so downloading them never affects notarisation. **Never load ORT custom-operator libraries at run time.** On Windows, Authenticode-sign `onnxruntime.dll` and `DirectML.dll` if dynamic. `ort`'s `download-binaries` fetches from `cdn.pyke.io` at **build** time: mirror the archives in CI and pin their SHA-256 (published in `ort-sys/build/download/dist.tsv`).
- **Mobile note.**
  - pyke ships `aarch64-apple-ios` with CoreML and Android with NNAPI. NNAPI is deprecated in Android 15 *(from memory)*: prefer XNNPACK or QNN.
  - Use SAM 2.1 Tiny INT8 or EdgeTAM on mobile. Embedding memory and app-store size limits make downloaded packs mandatory there.
  - There is no Intel-Mac prebuilt. That is fine, since macOS 27 is Apple-silicon-only *(from memory)*.

## Constraints on other areas

1. **No shared GPU device.** ORT (CoreML, DirectML, Dawn-based WebGPU) cannot use the edit engine's `wgpu::Device`, so masks cross through CPU memory. That is ≤ 1024² × 2 bytes, an upload well under 1 ms. Zero-copy is only possible with tract-wgpu: 0.23.11 is on wgpu ^30, and main is on 31.0.1, the current release. **If `burn` were chosen, the engine would be pinned to wgpu 30.**
2. **Masks are soft, low-resolution and in mask space.** The ML layer returns probability or logit masks, not thresholded ones, as R8 or R16F at the proxy resolution, plus a bounding box. They are in the **oriented, lens-corrected, pre-geometry frame** already defined for the recipe. The engine owns guided upsampling to full resolution. SAM's native output is 256² logits resized to the input, so guided upsampling matters for every AI mask.
3. **The engine must expose an "ML proxy" render**: ≤ 1024 px long edge, sRGB 8-bit, oriented and lens-corrected, cached per picture. This replaces `AIMaskStore.proxy`.
4. **GPU contention on Windows.** DirectML and the renderer share one GPU queue. ML jobs run at low priority, are cancellable, and are never scheduled during an interactive drag. On Apple, the ANE avoids most of this.
5. **The document format must record the model ID and version** for every AI mask component, and should cache the computed mask raster beside the project. Otherwise a model update or another platform silently changes old edits.
6. **Threading.** ORT sessions are `Send + Sync`. Use one ML worker pool with intra-op threads capped at about 4, so decode and export are never starved. Nothing runs on the UI thread.

## Spikes

1. **Latency.**
   - Setup: SAM 2.1 Tiny and Small through `ort` with the CoreML EP on a base M1 (8 GB), and with DirectML and with CPU on a mid-range Windows laptop.
   - Measure: cold session creation (with and without the cache), encode at 1024², and decoder p95.
   - **Pass:**
     - Decoder p95 ≤ 30 ms everywhere.
     - Encoder ≤ 400 ms on M1 and with DirectML, ≤ 1.5 s on CPU.
     - Warm-cache session creation ≤ 1 s.
     - The CoreML profile shows the encoder in at most 2 partitions.
2. **Quality against today.**
   - Setup: 60 of the user's photos (people, pets, products, hair, foliage), with masks exported from Capture One or Lightroom as reference. Compare Vision iterative segmentation against SAM 2.1 Small, Base+ and HQ-SAM 2 using identical seeds, all after guided upsampling.
   - **Pass:** SAM 2.1 Small has a median IoU ≥ Vision's and boundary F-measure within 2 points of the best candidate. The user's blind preference is at least even.
3. **Cross-platform agreement.**
   - Setup: one ONNX file run with CoreML FP16, CPU FP32 and DirectML on 100 seeds.
   - **Pass:** IoU at 0.5 ≥ 0.99, and |Δp| < 0.02 on 99 % of pixels.
4. **Size.**
   - Setup: a reduced-operator ORT build (`--include_ops_by_config` for the chosen models, plus CoreML), statically linked.
   - **Pass:** ORT adds ≤ 20 MB to the compressed macOS download, and every model still loads.
5. **Look Match without Apple.**
   - Setup: port the MLP to Rust and retrain the semantic branch on DINOv2-S.
   - **Pass:**
     - The Rust forward pass matches Swift within 1e-4 on 100 fixtures.
     - Validation loss of the retrained model is within 5 % of the shipped one.
     - The user's blind A/B over the 3 Takes on 30 references is at least parity.
6. **tract-wgpu as the fallback.**
   - Setup: run the SAM 2.1 Tiny encoder in tract 0.23.x on a `wgpu::Device` created by the edit engine.
   - **Pass:** no per-node CPU fallback, and latency ≤ 1.5× the ORT CoreML latency on M1. Otherwise it stays CPU-only as a fallback.

## Sources

- ort releases (rc.13–rc.15, ORT 1.31 binaries): https://github.com/pykeio/ort/releases · linking docs: https://github.com/pykeio/ort/blob/main/docs/content/setup/linking.mdx · prebuilt list: https://github.com/pykeio/ort/blob/main/ort-sys/build/download/dist.tsv
- ONNX Runtime 1.32.0: https://github.com/microsoft/onnxruntime/releases/tag/v1.32.0 · WebGPU plugin EP 0.6.0: https://github.com/microsoft/onnxruntime/releases/tag/plugin-ep-webgpu%2Fv0.6.0 · CoreML EP: https://onnxruntime.ai/docs/execution-providers/CoreML-ExecutionProvider.html · custom builds: https://onnxruntime.ai/docs/build/custom.html
- Windows ML execution providers (updated 2026-12-09): https://learn.microsoft.com/en-us/windows/ai/new-windows-ml/supported-execution-providers · DirectML status: https://learn.microsoft.com/windows/ai/directml · Windows ML GA: https://blogs.windows.com/windowsdeveloper/2025/09/23/windows-ml-is-generally-available
- crates.io (2026-12-12): https://crates.io/crates/ort, /candle-core, /burn, /burn-wgpu, /burn-onnx, /tract-onnx, /wonnx, /rten, /mlx-rs, /objc2-core-ml, /windows, /executorch, /wgpu, /ndarray · sparse index for tract-wgpu: https://index.crates.io/tr/ac/tract-wgpu
- tract changelog: https://github.com/sonos/tract/blob/main/CHANGELOG.md · cubecl device sharing: https://github.com/tracel-ai/cubecl/tree/main/examples/device_sharing · rten examples: https://github.com/robertknight/rten/tree/main/crates/rten-examples · wonnx (archived): https://github.com/webonnx/wonnx
- SAM 2 / 2.1: https://github.com/facebookresearch/sam2 · ONNX exports: https://huggingface.co/onnx-community/sam2.1-hiera-tiny-ONNX (and -small, -base-plus) · Core ML: https://huggingface.co/apple/coreml-sam2.1-small · MLX timing: https://huggingface.co/avbiswas/sam2.1-hiera-tiny-mlx
- SAM 3 licence: https://github.com/facebookresearch/sam3/blob/main/LICENSE · https://huggingface.co/facebook/sam3 · EfficientSAM3: https://arxiv.org/abs/2511.15833
- EdgeTAM: https://github.com/facebookresearch/EdgeTAM · EdgeSAM: https://github.com/chongzhou96/EdgeSAM/blob/master/LICENSE · MobileSAM: https://github.com/ChaoningZhang/MobileSAM · EfficientSAM: https://github.com/yformer/EfficientSAM · EfficientViT-SAM: https://github.com/mit-han-lab/efficientvit/tree/master/applications/efficientvit_sam · HQ-SAM: https://github.com/SysCV/sam-hq · FastSAM: https://github.com/CASIA-LMC-Lab/FastSAM
- BiRefNet: https://github.com/ZhengPeng7/BiRefNet · https://huggingface.co/onnx-community/BiRefNet_lite-ONNX · BEN2: https://huggingface.co/PramaLLC/BEN2 · RMBG: https://huggingface.co/briaai/RMBG-1.4 · https://huggingface.co/briaai/RMBG-2.0 · U²-Net: https://github.com/xuebinqin/U-2-Net · MODNet: https://github.com/ZHKKKe/MODNet · InSPyReNet: https://github.com/plemeri/InSPyReNet
- RF-DETR: https://github.com/roboflow/rf-detr · D-FINE: https://github.com/Peterande/D-FINE
- MediaPipe: https://developers.google.com/edge/mediapipe/solutions/vision/image_segmenter · https://huggingface.co/litert-community/MediaPipe-ImageSegmenter-Selfie-Multiclass · https://huggingface.co/litert-community/MediaPipe-FaceLandmarker
- YuNet: https://github.com/opencv/opencv_zoo/tree/main/models/face_detection_yunet · InsightFace licence: https://github.com/deepinsight/insightface · face-parsing: https://github.com/zllrunning/face-parsing.PyTorch · CelebAMask-HQ terms: https://github.com/switchablenorms/CelebAMask-HQ
- ADE20K terms: https://ade20k.csail.mit.edu/terms · GeoCalib: https://github.com/cvg/GeoCalib
- DINOv2: https://huggingface.co/facebook/dinov2-small · DINOv3 licence: https://github.com/facebookresearch/dinov3 · SigLIP 2: https://huggingface.co/google/siglip2-base-patch16-224 · MobileCLIP2: https://huggingface.co/apple/MobileCLIP2-S0
