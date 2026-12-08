/**
 * Interactive Layers, Masks & AI Masks Darkroom Demo.
 *
 * Uses the existing local summer-meadow RAW screenshot (`./screenshots/develop-looks.webp`,
 * cropped to the exact 3000x2000 3:2 photograph bounds) to demonstrate Mirume's
 * non-destructive layer stack, boolean mask composition (Add / Subtract / Intersect),
 * per-mask Invert & Feather, Layer Opacity, rubylith Show Mask (M) overlay,
 * AI Subject / AI Background / AI Select (+ / - seed pins), Silver Efex-style
 * Control Points with Tone & Color Selectivity, Luminance Range, and Brush/Erase.
 */

const PHOTO_SRC = './screenshots/develop-looks.webp';
const PHOTO_CROP = { sx: 0, sy: 130, sw: 3000, sh: 2000 };
const CANVAS_W = 720;
const CANVAS_H = 480;

const clamp01 = (v) => (v < 0 ? 0 : v > 1 ? 1 : v);
const clamp255 = (v) => (v < 0 ? 0 : v > 255 ? 255 : v);

function createInitialLayers() {
  return [
    {
      id: 'subject',
      nameKey: 'layers.demo.layers.subject.name',
      tagKey: 'layers.demo.tags.ai',
      tagKind: 'ai',
      adjustmentsKey: 'layers.demo.layers.subject.adj',
      hintKey: 'layers.demo.layers.subject.hint',
      tool: 'ai',
      enabled: true,
      opacity: 90,
      grade: { exposure: 1.14, warmth: 16, contrast: 1.14, sat: 1.16, blueShift: -4 },
      components: [
        {
          id: 'subj-ai',
          type: 'subject',
          labelKey: 'layers.demo.shapes.subject',
          mode: 'add',
          inverted: false,
          feather: 14,
        },
      ],
    },
    {
      id: 'sky',
      nameKey: 'layers.demo.layers.sky.name',
      tagKey: 'layers.demo.tags.ai',
      tagKind: 'ai',
      adjustmentsKey: 'layers.demo.layers.sky.adj',
      hintKey: 'layers.demo.layers.sky.hint',
      tool: 'linear',
      enabled: true,
      opacity: 85,
      grade: { exposure: 0.78, warmth: -18, contrast: 1.18, sat: 1.28, blueShift: 24 },
      components: [
        {
          id: 'sky-bg',
          type: 'background',
          labelKey: 'layers.demo.shapes.background',
          mode: 'add',
          inverted: false,
          feather: 10,
        },
        {
          id: 'sky-grad',
          type: 'linear',
          labelKey: 'layers.demo.shapes.linear',
          mode: 'intersect',
          inverted: false,
          feather: 0,
          start: { x: 0.5, y: 0.06 },
          end: { x: 0.5, y: 0.56 },
        },
      ],
    },
    {
      id: 'select',
      nameKey: 'layers.demo.layers.select.name',
      tagKey: 'layers.demo.tags.ai',
      tagKind: 'ai',
      adjustmentsKey: 'layers.demo.layers.select.adj',
      hintKey: 'layers.demo.layers.select.hint',
      tool: 'ai',
      enabled: true,
      opacity: 80,
      grade: { exposure: 0.9, warmth: -8, contrast: 1.16, sat: 1.32, greenShift: 16 },
      components: [
        {
          id: 'sel-ai',
          type: 'select',
          labelKey: 'layers.demo.shapes.select',
          mode: 'add',
          inverted: false,
          feather: 12,
          include: [
            { x: 0.22, y: 0.28 },
            { x: 0.78, y: 0.34 },
          ],
          exclude: [{ x: 0.42, y: 0.14 }],
        },
      ],
    },
    {
      id: 'control',
      nameKey: 'layers.demo.layers.control.name',
      tagKey: 'layers.demo.tags.local',
      tagKind: 'local',
      adjustmentsKey: 'layers.demo.layers.control.adj',
      hintKey: 'layers.demo.layers.control.hint',
      tool: 'controlPoint',
      enabled: true,
      opacity: 78,
      grade: { exposure: 1.2, warmth: 24, contrast: 1.1, sat: 1.22, blueShift: -8 },
      components: [
        {
          id: 'cp-1',
          type: 'controlPoint',
          labelKey: 'layers.demo.shapes.controlPoint',
          mode: 'add',
          inverted: false,
          feather: 60,
          center: { x: 0.34, y: 0.74 },
          radius: 0.27,
          tone: 55,
          color: 58,
        },
      ],
    },
    {
      id: 'luma',
      nameKey: 'layers.demo.layers.luma.name',
      tagKey: 'layers.demo.tags.range',
      tagKind: 'range',
      adjustmentsKey: 'layers.demo.layers.luma.adj',
      hintKey: 'layers.demo.layers.luma.hint',
      tool: 'range',
      enabled: false,
      opacity: 72,
      grade: { exposure: 0.84, warmth: 12, contrast: 1.06, sat: 1.08, blueShift: -6 },
      components: [
        {
          id: 'luma-1',
          type: 'luminance',
          labelKey: 'layers.demo.shapes.luminance',
          mode: 'add',
          inverted: false,
          feather: 0,
          low: 0.66,
          high: 1.0,
          softness: 0.12,
        },
      ],
    },
  ];
}

const TOOL_ICONS = {
  brush: `<path d="M18.5 3.5a2.12 2.12 0 0 1 3 3L12 16l-4 1 1-4 9.5-9.5z" /><path d="M7.5 16.5c-1.5 0-3 1-3.5 3 2 .5 4.2-.2 5-1.5" />`,
  linear: `<rect x="3.5" y="4.5" width="17" height="15" rx="2" /><line x1="3.5" y1="10" x2="20.5" y2="10" /><line x1="3.5" y1="14" x2="20.5" y2="14" opacity="0.55" /><line x1="12" y1="4.5" x2="12" y2="19.5" stroke-dasharray="2 2" />`,
  radial: `<circle cx="12" cy="12" r="8" /><circle cx="12" cy="12" r="3.5" stroke-dasharray="2 2" />`,
  controlPoint: `<circle cx="12" cy="12" r="7.5" /><circle cx="12" cy="12" r="2" fill="currentColor" stroke="none" /><line x1="12" y1="2.5" x2="12" y2="6" /><line x1="12" y1="18" x2="12" y2="21.5" /><line x1="2.5" y1="12" x2="6" y2="12" /><line x1="18" y1="12" x2="21.5" y2="12" />`,
  ai: `<path d="M12 3l1.6 4.4L18 9l-4.4 1.6L12 15l-1.6-4.4L6 9l4.4-1.6L12 3z" /><path d="M19 15l.8 2.2L22 18l-2.2.8L19 21l-.8-2.2L16 18l2.2-.8L19 15z" />`,
  erase: `<path d="M7 20h13" /><path d="M5.2 15.8 14.3 6.7a2 2 0 0 1 2.8 0l2.2 2.2a2 2 0 0 1 0 2.8L11 20H7.5L5.2 17.7a1.35 1.35 0 0 1 0-1.9z" /><line x1="11" y1="10" x2="16" y2="15" />`,
};

const SHAPE_ICONS = {
  subject: `<rect x="4" y="4" width="16" height="16" rx="2.5" /><circle cx="12" cy="9.5" r="2.6" /><path d="M7.5 18a4.5 4.5 0 0 1 9 0" />`,
  background: `<rect x="3.5" y="4.5" width="17" height="15" rx="2" /><path d="M4 16l4.5-4.5 3.5 3.5 2.5-2.5L20 17" /><circle cx="15.5" cy="8.5" r="1.4" />`,
  linear: TOOL_ICONS.linear,
  select: TOOL_ICONS.ai,
  controlPoint: TOOL_ICONS.controlPoint,
  luminance: `<circle cx="12" cy="12" r="8" /><path d="M12 4a8 8 0 0 1 0 16z" fill="currentColor" stroke="none" opacity="0.8" />`,
  brush: TOOL_ICONS.brush,
};

function iconSvg(path, cls = '') {
  return `<svg class="${cls}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${path}</svg>`;
}

/**
 * Separable box blur on a Float32Array [0..1] mask buffer (2 passes ~ Gaussian).
 */
function blurMask(src, w, h, radius) {
  const r = Math.round(radius);
  if (r <= 0) return src;
  const tmp = new Float32Array(w * h);
  const dst = new Float32Array(w * h);
  const inv = 1 / (2 * r + 1);

  for (let pass = 0; pass < 2; pass++) {
    const input = pass === 0 ? src : dst;
    // Horizontal
    for (let y = 0; y < h; y++) {
      const row = y * w;
      let sum = input[row] * (r + 1);
      for (let x = 1; x <= r; x++) sum += input[row + Math.min(x, w - 1)];
      for (let x = 0; x < w; x++) {
        tmp[row + x] = sum * inv;
        const xAdd = Math.min(x + r + 1, w - 1);
        const xSub = Math.max(x - r, 0);
        sum += input[row + xAdd] - input[row + xSub];
      }
    }
    // Vertical
    for (let x = 0; x < w; x++) {
      let sum = tmp[x] * (r + 1);
      for (let y = 1; y <= r; y++) sum += tmp[Math.min(y, h - 1) * w + x];
      for (let y = 0; y < h; y++) {
        dst[y * w + x] = sum * inv;
        const yAdd = Math.min(y + r + 1, h - 1);
        const ySub = Math.max(y - r, 0);
        sum += tmp[yAdd * w + x] - tmp[ySub * w + x];
      }
    }
  }
  return dst;
}

/**
 * Precomputes a natural pixel-accurate foreground Subject mask for the summer meadow RAW:
 * isolates the golden foreground meadow + rising backlit grass/seed stalks against the
 * blue sky and distant dark treeline.
 */
function buildSubjectBaseMask(rgba, w, h) {
  const raw = new Float32Array(w * h);
  for (let y = 0; y < h; y++) {
    const ny = y / h;
    for (let x = 0; x < w; x++) {
      const nx = x / w;
      const i = (y * w + x) * 4;
      const r = rgba[i] / 255;
      const g = rgba[i + 1] / 255;
      const b = rgba[i + 2] / 255;
      const luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;

      // Sky detector: cool bright blue/cyan/white clouds
      const blueness = b - Math.max(r, g) * 0.92;
      const isSky = ny < 0.56 && (blueness > 0.04 || (luma > 0.68 && b > r * 0.95));

      // Warm golden meadow detector: R > B strongly in lower half
      const warmth = r - b;
      const meadowBase = clamp01((ny - (0.36 + 0.09 * Math.sin(nx * 3.8 + 0.4))) * 6.5);

      // Foreground tall silhouetted stalks rising through left/center into sky
      const stalkRegion =
        (nx > 0.04 && nx < 0.31 && ny > 0.05 && ny < 0.52) ||
        (nx > 0.5 && nx < 0.63 && ny > 0.03 && ny < 0.65);
      const isForegroundStalk =
        stalkRegion && !isSky && warmth > 0.035 && luma < 0.58 && r >= g * 0.94;

      let v = meadowBase;
      if (isSky) v *= 0.04;
      if (warmth > 0.12 && ny > 0.34) v = Math.max(v, clamp01((warmth - 0.09) * 5.2));
      if (isForegroundStalk) v = Math.max(v, 0.92);

      // Exclude dark cool forest belt along upper-mid horizon unless warm meadow
      const isDistantTree = ny > 0.14 && ny < 0.5 && g > r * 0.96 && warmth < 0.06 && !isForegroundStalk;
      if (isDistantTree) v *= 0.15;

      raw[y * w + x] = clamp01(v);
    }
  }
  return blurMask(raw, w, h, 3);
}

/**
 * Sample mean RGB & luma in a small patch around a normalized point (same idea as MaskBuilder.swift).
 */
function samplePatch(rgba, w, h, nx, ny) {
  const cx = Math.round(clamp01(nx) * (w - 1));
  const cy = Math.round(clamp01(ny) * (h - 1));
  const rad = 5;
  let sr = 0;
  let sg = 0;
  let sb = 0;
  let count = 0;
  for (let y = Math.max(0, cy - rad); y <= Math.min(h - 1, cy + rad); y++) {
    for (let x = Math.max(0, cx - rad); x <= Math.min(w - 1, cx + rad); x++) {
      const i = (y * w + x) * 4;
      sr += rgba[i] / 255;
      sg += rgba[i + 1] / 255;
      sb += rgba[i + 2] / 255;
      count++;
    }
  }
  const r = sr / count;
  const g = sg / count;
  const b = sb / count;
  const luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
  const mean = (r + g + b) / 3;
  return { r, g, b, luma, cr: r - mean, cg: g - mean, cb: b - mean };
}

export function initLayersDemo(t) {
  const deck = document.getElementById('layers-deck');
  if (!deck) return { rerender: () => {} };

  const canvas = document.getElementById('layers-canvas');
  const overlaySvg = document.getElementById('layers-handles');
  const presetsEl = document.getElementById('layers-presets');
  const paletteEl = document.getElementById('layers-palette');
  const outlineEl = document.getElementById('layers-outline');
  const opacityInput = document.getElementById('layers-opacity');
  const opacityValEl = document.getElementById('layers-opacity-val');
  const featherInput = document.getElementById('layers-feather');
  const featherValEl = document.getElementById('layers-feather-val');
  const showMaskBtn = document.getElementById('layers-show-mask');
  const compareBtn = document.getElementById('layers-compare-btn');
  const hudTitleEl = document.getElementById('layers-hud-title');
  const hudFormulaEl = document.getElementById('layers-hud-formula');
  const hudHintEl = document.getElementById('layers-hud-hint');
  const adjSummaryEl = document.getElementById('layers-adj-summary');
  const selectModeBar = document.getElementById('layers-select-bar');
  const selectIncludeBtn = document.getElementById('layers-sel-inc');
  const selectExcludeBtn = document.getElementById('layers-sel-exc');
  const selectResetBtn = document.getElementById('layers-sel-reset');

  if (!canvas) return { rerender: () => {} };
  const ctx = canvas.getContext('2d', { willReadFrequently: true });
  canvas.width = CANVAS_W;
  canvas.height = CANVAS_H;

  // State
  let layers = createInitialLayers();
  let activeLayerId = 'subject';
  let activeComponentId = 'subj-ai';
  let showMask = true;
  let showBefore = false;
  let selectPinMode = 'include'; // 'include' | 'exclude'
  let brushMode = null; // null | 'paint' | 'erase'
  let brushRadius = 0.065;
  let draggingHandle = null;
  let paintingStroke = false;

  // Cached source image pixels & base AI subject mask
  let baseImageData = null;
  let baseLuma = null;
  let subjectBaseMask = null;
  let workImageData = null;

  function getActiveLayer() {
    return layers.find((l) => l.id === activeLayerId) || null;
  }

  function getActiveComponent() {
    const layer = getActiveLayer();
    if (!layer) return null;
    return layer.components.find((c) => c.id === activeComponentId) || layer.components[0] || null;
  }

  function ensureBrushComponent(layer, isErase) {
    const targetMode = isErase ? 'subtract' : 'add';
    let comp = layer.components.find((c) => c.type === 'brush' && c.mode === targetMode);
    if (!comp) {
      comp = {
        id: `brush-${targetMode}-${Date.now()}`,
        type: 'brush',
        labelKey: isErase ? 'layers.demo.shapes.eraseBrush' : 'layers.demo.shapes.brush',
        mode: targetMode,
        inverted: false,
        feather: 0,
        buffer: new Float32Array(CANVAS_W * CANVAS_H),
      };
      layer.components.push(comp);
    }
    activeComponentId = comp.id;
    return comp;
  }

  function stampBrushDab(comp, nx, ny) {
    if (!comp.buffer) comp.buffer = new Float32Array(CANVAS_W * CANVAS_H);
    const cx = nx * CANVAS_W;
    const cy = ny * CANVAS_H;
    const radPx = brushRadius * CANVAS_W;
    const r2 = radPx * radPx;
    const x0 = Math.max(0, Math.floor(cx - radPx));
    const x1 = Math.min(CANVAS_W - 1, Math.ceil(cx + radPx));
    const y0 = Math.max(0, Math.floor(cy - radPx));
    const y1 = Math.min(CANVAS_H - 1, Math.ceil(cy + radPx));
    const buf = comp.buffer;

    for (let y = y0; y <= y1; y++) {
      const dy = y - cy;
      const row = y * CANVAS_W;
      for (let x = x0; x <= x1; x++) {
        const dx = x - cx;
        const d2 = dx * dx + dy * dy;
        if (d2 >= r2) continue;
        const dist = Math.sqrt(d2) / radPx;
        const falloff = 1 - dist * dist;
        const dab = falloff * falloff;
        const idx = row + x;
        buf[idx] = Math.min(1, buf[idx] + dab * 0.55);
      }
    }
  }

  function computeComponentMask(comp) {
    const total = CANVAS_W * CANVAS_H;
    const rgba = baseImageData.data;
    let out = new Float32Array(total);

    if (comp.type === 'subject') {
      out.set(subjectBaseMask);
    } else if (comp.type === 'background') {
      for (let i = 0; i < total; i++) out[i] = 1 - subjectBaseMask[i];
    } else if (comp.type === 'linear') {
      const sx = comp.start.x * CANVAS_W;
      const sy = comp.start.y * CANVAS_H;
      const ex = comp.end.x * CANVAS_W;
      const ey = comp.end.y * CANVAS_H;
      const vx = ex - sx;
      const vy = ey - sy;
      const len2 = Math.max(vx * vx + vy * vy, 1);
      for (let y = 0; y < CANVAS_H; y++) {
        const row = y * CANVAS_W;
        for (let x = 0; x < CANVAS_W; x++) {
          const proj = ((x - sx) * vx + (y - sy) * vy) / len2;
          // Smoothstep ramp from start (1) to end (0)
          const u = clamp01(1 - proj);
          out[row + x] = u * u * (3 - 2 * u);
        }
      }
    } else if (comp.type === 'controlPoint') {
      // Mirume's Silver Efex bell falloff + Tone & Color Selectivity (MaskBuilder.swift)
      const cx = comp.center.x * CANVAS_W;
      const cy = comp.center.y * CANVAS_H;
      const rx = Math.max(comp.radius * CANVAS_W, 12);
      const ref = samplePatch(rgba, CANVAS_W, CANVAS_H, comp.center.x, comp.center.y);
      const toneHalf = Math.exp(6.36 - 3.79 * (comp.tone / 100)) / 255;
      const toneExp = 1.17 + 1.13 * (comp.tone / 100);
      const colHalf = Math.exp(0.94 - 5.54 * (comp.color / 100));

      for (let y = 0; y < CANVAS_H; y++) {
        const dy = (y - cy) / rx;
        const row = y * CANVAS_W;
        for (let x = 0; x < CANVAS_W; x++) {
          const dx = (x - cx) / rx;
          const dist = Math.sqrt(dx * dx + dy * dy);
          if (dist > 2.5) continue;
          const bell = 1 / (1 + Math.pow(dist / 1.05, 2.95));

          const idx = row + x;
          const pi = idx * 4;
          const r = rgba[pi] / 255;
          const g = rgba[pi + 1] / 255;
          const b = rgba[pi + 2] / 255;
          const luma = baseLuma[idx];
          const mean = (r + g + b) / 3;

          const dl = Math.abs(luma - ref.luma);
          const toneW = 1 / (1 + Math.pow(dl / Math.max(toneHalf, 0.01), toneExp));

          const dcr = r - mean - ref.cr;
          const dcg = g - mean - ref.cg;
          const dcb = b - mean - ref.cb;
          const colDist = Math.sqrt(dcr * dcr + dcg * dcg + dcb * dcb);
          const colW = 1 / (1 + Math.pow(colDist / Math.max(colHalf, 0.01), 2.0));

          out[idx] = clamp01(bell * toneW * colW);
        }
      }
    } else if (comp.type === 'select') {
      const includes = (comp.include || []).map((p) => ({
        ...p,
        ref: samplePatch(rgba, CANVAS_W, CANVAS_H, p.x, p.y),
      }));
      const excludes = (comp.exclude || []).map((p) => ({
        ...p,
        ref: samplePatch(rgba, CANVAS_W, CANVAS_H, p.x, p.y),
      }));

      if (includes.length > 0) {
        for (let y = 0; y < CANVAS_H; y++) {
          const ny = y / CANVAS_H;
          const row = y * CANVAS_W;
          for (let x = 0; x < CANVAS_W; x++) {
            const nx = x / CANVAS_W;
            const idx = row + x;
            const pi = idx * 4;
            const r = rgba[pi] / 255;
            const g = rgba[pi + 1] / 255;
            const b = rgba[pi + 2] / 255;
            const luma = baseLuma[idx];
            const mean = (r + g + b) / 3;
            const cr = r - mean;
            const cg = g - mean;
            const cb = b - mean;

            let incScore = 0;
            for (let k = 0; k < includes.length; k++) {
              const s = includes[k];
              const dx = nx - s.x;
              const dy = ny - s.y;
              const sp = Math.exp(-(dx * dx + dy * dy) / 0.16);
              const dl = Math.abs(luma - s.ref.luma);
              const dc = Math.sqrt(
                (cr - s.ref.cr) ** 2 + (cg - s.ref.cg) ** 2 + (cb - s.ref.cb) ** 2
              );
              const sim = Math.exp(-(dl * dl) / 0.022 - (dc * dc) / 0.0085);
              const val = sim * (0.38 + 0.62 * sp);
              if (val > incScore) incScore = val;
            }

            let excScore = 0;
            for (let k = 0; k < excludes.length; k++) {
              const s = excludes[k];
              const dx = nx - s.x;
              const dy = ny - s.y;
              const sp = Math.exp(-(dx * dx + dy * dy) / 0.18);
              const dl = Math.abs(luma - s.ref.luma);
              const dc = Math.sqrt(
                (cr - s.ref.cr) ** 2 + (cg - s.ref.cg) ** 2 + (cb - s.ref.cb) ** 2
              );
              const sim = Math.exp(-(dl * dl) / 0.028 - (dc * dc) / 0.011);
              const val = sim * (0.45 + 0.55 * sp);
              if (val > excScore) excScore = val;
            }

            // Crisp segmentation threshold with clean edge rolloff
            const raw = incScore * (1 - clamp01(excScore * 1.45));
            const crisp = clamp01((raw - 0.24) * 3.8);
            out[idx] = crisp * crisp * (3 - 2 * crisp);
          }
        }
        out = blurMask(out, CANVAS_W, CANVAS_H, 2);
      }
    } else if (comp.type === 'luminance') {
      const low = comp.low;
      const high = comp.high;
      const soft = Math.max(comp.softness, 0.015);
      for (let i = 0; i < total; i++) {
        const l = baseLuma[i];
        const up = clamp01((l - (low - soft)) / (2 * soft));
        const down = clamp01((high + soft - l) / (2 * soft));
        const u = up * up * (3 - 2 * up);
        const d = down * down * (3 - 2 * down);
        out[i] = u * d;
      }
    } else if (comp.type === 'brush' && comp.buffer) {
      out.set(comp.buffer);
    }

    if (comp.feather > 0) {
      out = blurMask(out, CANVAS_W, CANVAS_H, (comp.feather / 100) * 14);
    }

    if (comp.inverted) {
      for (let i = 0; i < total; i++) out[i] = 1 - out[i];
    }

    return out;
  }

  function computeLayerMask(layer) {
    const total = CANVAS_W * CANVAS_H;
    let combined = null;
    for (const comp of layer.components) {
      const shape = computeComponentMask(comp);
      if (!combined) {
        if (comp.mode === 'add') {
          combined = shape;
        } else {
          combined = new Float32Array(total);
        }
        continue;
      }
      if (comp.mode === 'add') {
        for (let i = 0; i < total; i++) {
          if (shape[i] > combined[i]) combined[i] = shape[i];
        }
      } else if (comp.mode === 'intersect') {
        for (let i = 0; i < total; i++) {
          combined[i] *= shape[i];
        }
      } else if (comp.mode === 'subtract') {
        for (let i = 0; i < total; i++) {
          combined[i] *= 1 - shape[i];
        }
      }
    }
    return combined || new Float32Array(total);
  }

  function applyLocalGrade(outData, mask, opacity, grade) {
    const op = opacity / 100;
    if (op <= 0) return;
    const total = CANVAS_W * CANVAS_H;
    const exp = grade.exposure || 1;
    const warm = grade.warmth || 0;
    const contrast = grade.contrast || 1;
    const sat = grade.sat || 1;
    const blueShift = grade.blueShift || 0;
    const greenShift = grade.greenShift || 0;

    for (let i = 0; i < total; i++) {
      const m = mask[i] * op;
      if (m < 0.004) continue;
      const p = i * 4;
      const r0 = outData[p];
      const g0 = outData[p + 1];
      const b0 = outData[p + 2];

      let r = (r0 * exp - 128) * contrast + 128 + warm;
      let g = (g0 * exp - 128) * contrast + 128 + warm * 0.22 + greenShift;
      let b = (b0 * exp - 128) * contrast + 128 - warm * 0.72 + blueShift;

      const gray = 0.2126 * r + 0.7152 * g + 0.0722 * b;
      r = gray + (r - gray) * sat;
      g = gray + (g - gray) * sat;
      b = gray + (b - gray) * sat;

      outData[p] = clamp255(r0 + (r - r0) * m);
      outData[p + 1] = clamp255(g0 + (g - g0) * m);
      outData[p + 2] = clamp255(b0 + (b - b0) * m);
    }
  }

  function renderCanvas() {
    if (!baseImageData) return;
    if (!workImageData) workImageData = ctx.createImageData(CANVAS_W, CANVAS_H);
    const out = workImageData.data;
    out.set(baseImageData.data);

    let activeMask = null;
    const activeLayer = getActiveLayer();

    // Composite enabled layers bottom-to-top
    if (!showBefore) {
      for (let idx = layers.length - 1; idx >= 0; idx--) {
        const layer = layers[idx];
        const isActive = layer.id === activeLayerId;
        if (!layer.enabled && !isActive) continue;
        const mask = computeLayerMask(layer);
        if (isActive) activeMask = mask;
        if (layer.enabled) {
          applyLocalGrade(out, mask, layer.opacity, layer.grade);
        }
      }
    } else if (activeLayer) {
      activeMask = computeLayerMask(activeLayer);
    }

    // Rubylith red mask overlay (Mirume's Show Mask — M)
    if (showMask && activeLayer && activeMask && !showBefore) {
      const op = Math.max(0.28, (activeLayer.opacity / 100) * 0.56);
      const total = CANVAS_W * CANVAS_H;
      for (let i = 0; i < total; i++) {
        const a = activeMask[i] * op;
        if (a < 0.008) continue;
        const p = i * 4;
        // Classic darkroom rubylith crimson
        out[p] = clamp255(out[p] * (1 - a) + 228 * a);
        out[p + 1] = clamp255(out[p + 1] * (1 - a) + 46 * a);
        out[p + 2] = clamp255(out[p + 2] * (1 - a) + 58 * a);
      }
    }

    ctx.putImageData(workImageData, 0, 0);
    renderHandles();
  }

  function renderHandles() {
    if (!overlaySvg) return;
    const layer = getActiveLayer();
    const comp = getActiveComponent();
    if (!layer || !comp || showBefore) {
      overlaySvg.innerHTML = '';
      return;
    }

    let svg = '';
    if (comp.type === 'linear') {
      const x1 = comp.start.x * 150;
      const y1 = comp.start.y * 100;
      const x2 = comp.end.x * 150;
      const y2 = comp.end.y * 100;
      const mx = (x1 + x2) / 2;
      const my = (y1 + y2) / 2;
      const dx = x2 - x1;
      const dy = y2 - y1;
      const len = Math.hypot(dx, dy) || 1;
      const px = (-dy / len) * 38;
      const py = (dx / len) * 38;

      svg = `
        <line x1="${x1 - px}" y1="${y1 - py}" x2="${x1 + px}" y2="${y1 + py}" class="lh-guide lh-guide--dash" />
        <line x1="${mx - px}" y1="${my - py}" x2="${mx + px}" y2="${my + py}" class="lh-guide lh-guide--mid" />
        <line x1="${x2 - px}" y1="${y2 - py}" x2="${x2 + px}" y2="${y2 + py}" class="lh-guide lh-guide--dash" />
        <line x1="${x1}" y1="${y1}" x2="${x2}" y2="${y2}" class="lh-axis" />
        <circle cx="${x1}" cy="${y1}" r="2.2" class="lh-pin lh-pin--start" data-handle="linear-start" />
        <circle cx="${x2}" cy="${y2}" r="2.2" class="lh-pin lh-pin--end" data-handle="linear-end" />
      `;
    } else if (comp.type === 'controlPoint') {
      const cx = comp.center.x * 150;
      const cy = comp.center.y * 100;
      const r = comp.radius * 150;
      svg = `
        <circle cx="${cx}" cy="${cy}" r="${r}" class="lh-ring" />
        <circle cx="${cx}" cy="${cy}" r="${r * 0.45}" class="lh-ring lh-ring--inner" />
        <line x1="${cx}" y1="${cy}" x2="${cx + r}" y2="${cy}" class="lh-axis" />
        <circle cx="${cx}" cy="${cy}" r="2.5" class="lh-pin lh-pin--cp" data-handle="cp-center" />
        <circle cx="${cx + r}" cy="${cy}" r="1.8" class="lh-pin lh-pin--end" data-handle="cp-radius" />
      `;
    } else if (comp.type === 'select') {
      const incHtml = (comp.include || [])
        .map(
          (p) => `
          <g transform="translate(${p.x * 150}, ${p.y * 100})" class="lh-seed lh-seed--inc">
            <circle r="2.7" />
            <line x1="-1.25" y1="0" x2="1.25" y2="0" />
            <line x1="0" y1="-1.25" x2="0" y2="1.25" />
          </g>`
        )
        .join('');
      const excHtml = (comp.exclude || [])
        .map(
          (p) => `
          <g transform="translate(${p.x * 150}, ${p.y * 100})" class="lh-seed lh-seed--exc">
            <circle r="2.7" />
            <line x1="-1.25" y1="0" x2="1.25" y2="0" />
          </g>`
        )
        .join('');
      svg = incHtml + excHtml;
    }

    overlaySvg.innerHTML = svg;
  }

  function formatModeBadge(mode) {
    if (mode === 'subtract') return { sym: '−', label: t('layers.demo.modes.subtract'), cls: 'is-sub' };
    if (mode === 'intersect') return { sym: '∩', label: t('layers.demo.modes.intersect'), cls: 'is-int' };
    return { sym: '+', label: t('layers.demo.modes.add'), cls: 'is-add' };
  }

  function buildFormulaText(layer) {
    if (!layer) return t('layers.demo.imageLayerFormula');
    return layer.components
      .map((c, idx) => {
        const name = `${t(c.labelKey)}${c.inverted ? ` (${t('layers.demo.invertedShort')})` : ''}`;
        if (idx === 0) return name;
        const sym = c.mode === 'intersect' ? '∩' : c.mode === 'subtract' ? '−' : '+';
        return `${sym} ${name}`;
      })
      .join(' ');
  }

  function renderUI() {
    const activeLayer = getActiveLayer();
    const activeComp = getActiveComponent();

    // Top quick preset chips
    if (presetsEl) {
      presetsEl.innerHTML = layers
        .map(
          (l) => `
          <button
            type="button"
            class="cull-device-chip${l.id === activeLayerId ? ' is-active' : ''}"
            data-layer-preset="${l.id}"
          >
            <span class="cull-device-dot" aria-hidden="true"></span>
            <span>${t(l.nameKey)}</span>
          </button>`
        )
        .join('');

      presetsEl.querySelectorAll('[data-layer-preset]').forEach((btn) => {
        btn.addEventListener('click', () => {
          const id = btn.dataset.layerPreset;
          const target = layers.find((l) => l.id === id);
          if (!target) return;
          target.enabled = true;
          activeLayerId = id;
          activeComponentId = target.components[target.components.length - 1]?.id || null;
          brushMode = null;
          showBefore = false;
          showMask = true;
          renderAll();
        });
      });
    }

    // Tool palette row (Mirume's real 6-tool Layers & Masks bar)
    if (paletteEl) {
      const activeTool = brushMode === 'erase'
        ? 'erase'
        : brushMode === 'paint'
          ? 'brush'
          : activeComp?.type === 'linear'
            ? 'linear'
            : activeComp?.type === 'controlPoint'
              ? 'controlPoint'
              : activeComp?.type === 'brush'
                ? (activeComp.mode === 'subtract' ? 'erase' : 'brush')
                : activeLayer?.tool || null;

      const tools = [
        { id: 'brush', label: t('layers.demo.tools.brush') },
        { id: 'linear', label: t('layers.demo.tools.linear') },
        { id: 'radial', label: t('layers.demo.tools.radial') },
        { id: 'controlPoint', label: t('layers.demo.tools.controlPoint') },
        { id: 'ai', label: t('layers.demo.tools.ai') },
        { id: 'erase', label: t('layers.demo.tools.erase') },
      ];

      paletteEl.innerHTML = tools
        .map(
          (tool) => `
          <button
            type="button"
            class="lp-tool${activeTool === tool.id ? ' is-active' : ''}"
            data-lp-tool="${tool.id}"
            title="${tool.label}"
            aria-label="${tool.label}"
            aria-pressed="${String(activeTool === tool.id)}"
          >
            ${iconSvg(TOOL_ICONS[tool.id])}
            <span class="lp-tool-label">${tool.label}</span>
          </button>`
        )
        .join('');

      paletteEl.querySelectorAll('[data-lp-tool]').forEach((btn) => {
        btn.addEventListener('click', () => {
          const toolId = btn.dataset.lpTool;
          showBefore = false;
          if (toolId === 'brush') {
            if (!activeLayerId) activeLayerId = 'subject';
            const l = getActiveLayer();
            l.enabled = true;
            brushMode = brushMode === 'paint' ? null : 'paint';
            if (brushMode === 'paint') {
              ensureBrushComponent(l, false);
              showMask = true;
            }
          } else if (toolId === 'erase') {
            if (!activeLayerId) activeLayerId = 'subject';
            const l = getActiveLayer();
            l.enabled = true;
            brushMode = brushMode === 'erase' ? null : 'erase';
            if (brushMode === 'erase') {
              ensureBrushComponent(l, true);
              showMask = true;
            }
          } else if (toolId === 'linear') {
            brushMode = null;
            activeLayerId = 'sky';
            const l = getActiveLayer();
            l.enabled = true;
            activeComponentId = 'sky-grad';
            showMask = true;
          } else if (toolId === 'controlPoint' || toolId === 'radial') {
            brushMode = null;
            activeLayerId = 'control';
            const l = getActiveLayer();
            l.enabled = true;
            activeComponentId = 'cp-1';
            showMask = true;
          } else if (toolId === 'ai') {
            brushMode = null;
            const nextAi = activeLayerId === 'subject' ? 'select' : 'subject';
            activeLayerId = nextAi;
            const l = getActiveLayer();
            l.enabled = true;
            activeComponentId = l.components[0]?.id || null;
            showMask = true;
          }
          renderAll();
        });
      });
    }

    // Layers & Masks Outline Stack
    if (outlineEl) {
      const rowsHtml = layers
        .map((layer) => {
          const isSelected = layer.id === activeLayerId;
          const compsHtml = layer.components
            .map((comp, idx) => {
              const isCompSel = isSelected && activeComp?.id === comp.id;
              const modeInfo = formatModeBadge(comp.mode);
              const canCycleMode = idx > 0;
              return `
                <div class="lp-mask-row${isCompSel ? ' is-selected' : ''}" data-select-comp="${layer.id}:${comp.id}">
                  <span class="lp-mask-icon">${iconSvg(SHAPE_ICONS[comp.type] || SHAPE_ICONS.subject)}</span>
                  <span class="lp-mask-name">${t(comp.labelKey)}</span>
                  <div class="lp-mask-actions">
                    ${
                      canCycleMode
                        ? `<button type="button" class="lp-mode-btn ${modeInfo.cls}" data-cycle-mode="${layer.id}:${comp.id}" title="${t('layers.demo.cycleModeTip')}">${modeInfo.sym} ${modeInfo.label}</button>`
                        : `<span class="lp-mode-static">${modeInfo.sym}</span>`
                    }
                    <button
                      type="button"
                      class="lp-icon-btn${comp.inverted ? ' is-on' : ''}"
                      data-invert-comp="${layer.id}:${comp.id}"
                      title="${t('layers.demo.invertTip')}"
                      aria-label="${t('layers.demo.invertTip')}"
                      aria-pressed="${String(comp.inverted)}"
                    >◐</button>
                    ${
                      comp.type === 'brush'
                        ? `<button type="button" class="lp-icon-btn" data-remove-comp="${layer.id}:${comp.id}" title="Remove brush mask" aria-label="Remove brush mask">&times;</button>`
                        : ''
                    }
                  </div>
                </div>`;
            })
            .join('');

          return `
            <div class="lp-layer-group${layer.enabled ? '' : ' is-disabled'}">
              <div class="lp-layer-row${isSelected ? ' is-selected' : ''}" data-select-layer="${layer.id}">
                <button
                  type="button"
                  class="lp-eye-btn${layer.enabled ? ' is-on' : ''}"
                  data-toggle-layer="${layer.id}"
                  aria-label="${t('layers.demo.toggleLayer')}"
                  aria-pressed="${String(layer.enabled)}"
                >
                  ${
                    layer.enabled
                      ? `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true"><path d="M2 12s3.8-6.5 10-6.5S22 12 22 12s-3.8 6.5-10 6.5S2 12 2 12z"/><circle cx="12" cy="12" r="3"/></svg>`
                      : `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true"><path d="M3 3l18 18"/><path d="M10.6 10.6a3 3 0 0 0 4.2 4.2"/><path d="M9.9 5.2A10.7 10.7 0 0 1 12 5.5c6.2 0 10 6.5 10 6.5a17.6 17.6 0 0 1-3.2 4"/><path d="M6.4 6.5C3.9 8.3 2 12 2 12s3.8 6.5 10 6.5a10.4 10.4 0 0 0 3.7-.7"/></svg>`
                  }
                </button>
                <span class="lp-layer-name">${t(layer.nameKey)}</span>
                <span class="lp-layer-tag lp-layer-tag--${layer.tagKind}">${t(layer.tagKey)}</span>
                <span class="lp-layer-op">${layer.opacity}%</span>
              </div>
              ${isSelected ? `<div class="lp-mask-children">${compsHtml}</div>` : ''}
            </div>`;
        })
        .join('');

      const imageRowHtml = `
        <div class="lp-layer-row lp-layer-row--base${activeLayerId === null ? ' is-selected' : ''}" data-select-base="1">
          <span class="lp-base-icon">${iconSvg(SHAPE_ICONS.background)}</span>
          <span class="lp-layer-name">${t('layers.demo.imageLayer')}</span>
          <span class="lp-layer-op">RAW</span>
        </div>`;

      outlineEl.innerHTML = rowsHtml + imageRowHtml;

      // Wire layer clicks & eye toggles
      outlineEl.querySelectorAll('[data-toggle-layer]').forEach((btn) => {
        btn.addEventListener('click', (e) => {
          e.stopPropagation();
          const l = layers.find((item) => item.id === btn.dataset.toggleLayer);
          if (!l) return;
          l.enabled = !l.enabled;
          renderAll();
        });
      });

      outlineEl.querySelectorAll('[data-select-layer]').forEach((row) => {
        row.addEventListener('click', () => {
          const id = row.dataset.selectLayer;
          const l = layers.find((item) => item.id === id);
          if (!l) return;
          activeLayerId = id;
          activeComponentId = l.components[l.components.length - 1]?.id || null;
          brushMode = null;
          showBefore = false;
          renderAll();
        });
      });

      outlineEl.querySelectorAll('[data-select-comp]').forEach((row) => {
        row.addEventListener('click', () => {
          const [lid, cid] = row.dataset.selectComp.split(':');
          activeLayerId = lid;
          activeComponentId = cid;
          const comp = getActiveComponent();
          brushMode = comp?.type === 'brush' ? (comp.mode === 'subtract' ? 'erase' : 'paint') : null;
          showBefore = false;
          renderAll();
        });
      });

      outlineEl.querySelectorAll('[data-cycle-mode]').forEach((btn) => {
        btn.addEventListener('click', (e) => {
          e.stopPropagation();
          const [lid, cid] = btn.dataset.cycleMode.split(':');
          const l = layers.find((item) => item.id === lid);
          const c = l?.components.find((item) => item.id === cid);
          if (!c) return;
          const order = ['intersect', 'add', 'subtract'];
          c.mode = order[(order.indexOf(c.mode) + 1) % order.length];
          activeLayerId = lid;
          activeComponentId = cid;
          showMask = true;
          showBefore = false;
          renderAll();
        });
      });

      outlineEl.querySelectorAll('[data-invert-comp]').forEach((btn) => {
        btn.addEventListener('click', (e) => {
          e.stopPropagation();
          const [lid, cid] = btn.dataset.invertComp.split(':');
          const l = layers.find((item) => item.id === lid);
          const c = l?.components.find((item) => item.id === cid);
          if (!c) return;
          c.inverted = !c.inverted;
          activeLayerId = lid;
          activeComponentId = cid;
          showMask = true;
          showBefore = false;
          renderAll();
        });
      });

      outlineEl.querySelectorAll('[data-remove-comp]').forEach((btn) => {
        btn.addEventListener('click', (e) => {
          e.stopPropagation();
          const [lid, cid] = btn.dataset.removeComp.split(':');
          const l = layers.find((item) => item.id === lid);
          if (!l) return;
          l.components = l.components.filter((item) => item.id !== cid);
          activeComponentId = l.components[l.components.length - 1]?.id || null;
          brushMode = null;
          renderAll();
        });
      });

      outlineEl.querySelector('[data-select-base]')?.addEventListener('click', () => {
        activeLayerId = null;
        activeComponentId = null;
        brushMode = null;
        showBefore = false;
        renderAll();
      });
    }

    // Opacity & Feather sliders
    if (opacityInput && opacityValEl) {
      opacityInput.disabled = !activeLayer;
      opacityInput.value = String(activeLayer ? activeLayer.opacity : 100);
      opacityValEl.textContent = `${activeLayer ? activeLayer.opacity : 100}%`;
    }
    if (featherInput && featherValEl) {
      featherInput.disabled = !activeComp;
      featherInput.value = String(activeComp ? activeComp.feather : 0);
      featherValEl.textContent = `${activeComp ? activeComp.feather : 0}`;
    }

    // AI Select Include/Exclude bar
    if (selectModeBar) {
      const isSelect = activeComp?.type === 'select' && !brushMode;
      selectModeBar.hidden = !isSelect;
      if (isSelect) {
        selectIncludeBtn?.classList.toggle('is-active', selectPinMode === 'include');
        selectExcludeBtn?.classList.toggle('is-active', selectPinMode === 'exclude');
      }
    }

    // Canvas HUD pills
    if (hudTitleEl) {
      hudTitleEl.textContent = activeLayer ? t(activeLayer.nameKey) : t('layers.demo.imageLayer');
    }
    if (hudFormulaEl) {
      hudFormulaEl.textContent = buildFormulaText(activeLayer);
    }
    if (hudHintEl) {
      if (brushMode === 'paint') {
        hudHintEl.textContent = t('layers.demo.brushPaintHint');
      } else if (brushMode === 'erase') {
        hudHintEl.textContent = t('layers.demo.brushEraseHint');
      } else if (activeLayer) {
        hudHintEl.textContent = t(activeLayer.hintKey);
      } else {
        hudHintEl.textContent = t('layers.demo.imageLayerHint');
      }
    }
    if (showMaskBtn) {
      showMaskBtn.classList.toggle('is-rubylith', showMask && !showBefore && activeLayer !== null);
      showMaskBtn.setAttribute('aria-pressed', String(showMask));
    }
    if (compareBtn) {
      compareBtn.classList.toggle('is-enhanced', showBefore);
      compareBtn.setAttribute('aria-pressed', String(showBefore));
    }
    if (adjSummaryEl) {
      adjSummaryEl.textContent = activeLayer ? t(activeLayer.adjustmentsKey) : t('layers.demo.imageLayerAdj');
    }

    // Cursor cue on canvas stage
    const viewport = document.getElementById('layers-viewport');
    if (viewport) {
      viewport.classList.toggle('is-brush', brushMode !== null);
      viewport.classList.toggle('is-select', activeComp?.type === 'select' && !brushMode);
      viewport.classList.toggle(
        'is-draggable',
        (activeComp?.type === 'controlPoint' || activeComp?.type === 'linear') && !brushMode
      );
    }
  }

  function renderAll() {
    renderUI();
    renderCanvas();
  }

  // Pointer coordinates normalized 0..1 on the canvas
  function getNormPoint(e) {
    const rect = canvas.getBoundingClientRect();
    return {
      x: clamp01((e.clientX - rect.left) / rect.width),
      y: clamp01((e.clientY - rect.top) / rect.height),
    };
  }

  // Interactive canvas events (drag Control Point / Linear Gradient, click AI Select pins, paint Brush/Erase)
  const viewport = document.getElementById('layers-viewport');
  if (viewport) {
    viewport.addEventListener('pointerdown', (e) => {
      if (e.target.closest('button')) return;
      if (e.button !== 0 && e.pointerType === 'mouse') return;
      const layer = getActiveLayer();
      const comp = getActiveComponent();
      if (!layer || !comp || showBefore) return;

      const pt = getNormPoint(e);

      if (brushMode !== null) {
        const isErase = brushMode === 'erase' || e.altKey;
        const brushComp = ensureBrushComponent(layer, isErase);
        paintingStroke = true;
        viewport.setPointerCapture?.(e.pointerId);
        stampBrushDab(brushComp, pt.x, pt.y);
        renderAll();
        return;
      }

      if (comp.type === 'controlPoint') {
        const dCenter = Math.hypot((pt.x - comp.center.x) * 1.5, pt.y - comp.center.y);
        const edgeX = comp.center.x + comp.radius;
        const dEdge = Math.hypot((pt.x - edgeX) * 1.5, pt.y - comp.center.y);
        draggingHandle = dEdge < 0.08 && dEdge < dCenter ? 'cp-radius' : 'cp-center';
        viewport.setPointerCapture?.(e.pointerId);
        if (draggingHandle === 'cp-center') {
          comp.center = pt;
        } else {
          const dx = pt.x - comp.center.x;
          const dy = (pt.y - comp.center.y) * (CANVAS_H / CANVAS_W);
          comp.radius = Math.max(0.08, Math.min(0.45, Math.hypot(dx, dy)));
        }
        renderCanvas();
        return;
      }

      if (comp.type === 'linear') {
        const dStart = Math.hypot(pt.x - comp.start.x, pt.y - comp.start.y);
        const dEnd = Math.hypot(pt.x - comp.end.x, pt.y - comp.end.y);
        draggingHandle = dStart <= dEnd ? 'linear-start' : 'linear-end';
        viewport.setPointerCapture?.(e.pointerId);
        if (draggingHandle === 'linear-start') comp.start = pt;
        else comp.end = pt;
        renderCanvas();
        return;
      }

      if (comp.type === 'select') {
        const isExclude = e.altKey || selectPinMode === 'exclude';
        if (isExclude) {
          comp.exclude = [...(comp.exclude || []).slice(-3), pt];
        } else {
          comp.include = [...(comp.include || []).slice(-3), pt];
        }
        showMask = true;
        renderAll();
      }
    });

    viewport.addEventListener('pointermove', (e) => {
      const layer = getActiveLayer();
      const comp = getActiveComponent();
      if (!layer || !comp) return;

      if (paintingStroke && brushMode !== null) {
        const pt = getNormPoint(e);
        stampBrushDab(comp, pt.x, pt.y);
        renderCanvas();
        return;
      }

      if (!draggingHandle) return;
      const pt = getNormPoint(e);
      if (draggingHandle === 'cp-center' && comp.type === 'controlPoint') {
        comp.center = pt;
        renderCanvas();
      } else if (draggingHandle === 'cp-radius' && comp.type === 'controlPoint') {
        const dx = pt.x - comp.center.x;
        const dy = (pt.y - comp.center.y) * (CANVAS_H / CANVAS_W);
        comp.radius = Math.max(0.08, Math.min(0.45, Math.hypot(dx, dy)));
        renderCanvas();
      } else if (draggingHandle === 'linear-start' && comp.type === 'linear') {
        comp.start = pt;
        renderCanvas();
      } else if (draggingHandle === 'linear-end' && comp.type === 'linear') {
        comp.end = pt;
        renderCanvas();
      }
    });

    const endPointer = (e) => {
      if (draggingHandle || paintingStroke) {
        viewport.releasePointerCapture?.(e.pointerId);
      }
      draggingHandle = null;
      paintingStroke = false;
    };
    viewport.addEventListener('pointerup', endPointer);
    viewport.addEventListener('pointercancel', endPointer);
  }

  // Slider & button controls
  opacityInput?.addEventListener('input', () => {
    const l = getActiveLayer();
    if (!l) return;
    l.opacity = Number(opacityInput.value);
    if (opacityValEl) opacityValEl.textContent = `${l.opacity}%`;
    const activeOpEl = outlineEl?.querySelector(`[data-select-layer="${l.id}"] .lp-layer-op`);
    if (activeOpEl) activeOpEl.textContent = `${l.opacity}%`;
    renderCanvas();
  });

  featherInput?.addEventListener('input', () => {
    const c = getActiveComponent();
    if (!c) return;
    c.feather = Number(featherInput.value);
    if (featherValEl) featherValEl.textContent = `${c.feather}`;
    renderCanvas();
  });

  showMaskBtn?.addEventListener('click', () => {
    showBefore = false;
    showMask = !showMask;
    renderAll();
  });

  compareBtn?.addEventListener('click', () => {
    showBefore = !showBefore;
    renderAll();
  });

  selectIncludeBtn?.addEventListener('click', () => {
    selectPinMode = 'include';
    renderUI();
  });

  selectExcludeBtn?.addEventListener('click', () => {
    selectPinMode = 'exclude';
    renderUI();
  });

  selectResetBtn?.addEventListener('click', () => {
    const comp = getActiveComponent();
    if (comp?.type === 'select') {
      comp.include = [
        { x: 0.22, y: 0.28 },
        { x: 0.78, y: 0.34 },
      ];
      comp.exclude = [{ x: 0.42, y: 0.14 }];
      selectPinMode = 'include';
      renderAll();
    }
  });

  // Keyboard shortcuts when deck is focused: M (Show Mask), \ (Before/After), [ / ] (Brush size)
  deck.addEventListener('keydown', (e) => {
    if (e.target.tagName === 'INPUT') return;
    if (e.key === 'm' || e.key === 'M') {
      e.preventDefault();
      showBefore = false;
      showMask = !showMask;
      renderAll();
    } else if (e.key === '\\') {
      e.preventDefault();
      showBefore = !showBefore;
      renderAll();
    } else if (e.key === '[') {
      brushRadius = Math.max(0.025, brushRadius - 0.012);
    } else if (e.key === ']') {
      brushRadius = Math.min(0.16, brushRadius + 0.012);
    }
  });

  // Load local screenshot once and extract the exact 3000x2000 3:2 photograph
  const img = new Image();
  img.decoding = 'async';
  img.src = PHOTO_SRC;
  img.onload = () => {
    ctx.drawImage(
      img,
      PHOTO_CROP.sx,
      PHOTO_CROP.sy,
      PHOTO_CROP.sw,
      PHOTO_CROP.sh,
      0,
      0,
      CANVAS_W,
      CANVAS_H
    );
    baseImageData = ctx.getImageData(0, 0, CANVAS_W, CANVAS_H);
    const total = CANVAS_W * CANVAS_H;
    baseLuma = new Float32Array(total);
    const d = baseImageData.data;
    for (let i = 0; i < total; i++) {
      const p = i * 4;
      baseLuma[i] = (0.2126 * d[p] + 0.7152 * d[p + 1] + 0.0722 * d[p + 2]) / 255;
    }
    subjectBaseMask = buildSubjectBaseMask(d, CANVAS_W, CANVAS_H);
    renderAll();
  };

  renderUI();

  return {
    rerender: () => renderAll(),
  };
}
