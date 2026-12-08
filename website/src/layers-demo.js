/**
 * Mirume macOS Window Click Dummy — Layers, Masks & AI Masks.
 *
 * Closely mirrors Mirume's actual macOS Develop UI:
 *   - Window layout & inspector sidebar from `LayersPanel.swift` & `EditLayers.swift`
 *   - Mask red preview (`rgb(255, 38, 25)` at 0.55 alpha) from `DevelopMaskPreview.swift`
 *   - On-canvas handles (linear lines, radial/control-point rings + yellow knob + teal
 *     feather dot, green/red AI Select dots) from `DevelopMaskOverlay.swift`
 *   - Boolean mask composition (Add / Subtract / Intersect), Invert, Feather, Opacity,
 *     Silver Efex bell falloff + Tone/Color Selectivity, Luminance Range, and local
 *     Exposure & Saturation sliders.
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
      hintKey: 'layers.demo.layers.subject.hint',
      tool: 'ai',
      enabled: true,
      opacity: 90,
      expEV: 0.28,
      satShift: 16,
      grade: { warmth: 14, contrast: 1.12, blueShift: -4 },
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
      hintKey: 'layers.demo.layers.sky.hint',
      tool: 'linear',
      enabled: true,
      opacity: 85,
      expEV: -0.45,
      satShift: 22,
      grade: { warmth: -16, contrast: 1.16, blueShift: 22 },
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
          start: { x: 0.5, y: 0.08 },
          end: { x: 0.5, y: 0.54 },
          tone: 0,
          color: 0,
        },
      ],
    },
    {
      id: 'select',
      nameKey: 'layers.demo.layers.select.name',
      hintKey: 'layers.demo.layers.select.hint',
      tool: 'ai',
      enabled: true,
      opacity: 82,
      expEV: -0.2,
      satShift: 26,
      grade: { warmth: -6, contrast: 1.14, greenShift: 14 },
      components: [
        {
          id: 'sel-ai',
          type: 'select',
          labelKey: 'layers.demo.shapes.select',
          mode: 'add',
          inverted: false,
          feather: 10,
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
      hintKey: 'layers.demo.layers.control.hint',
      tool: 'controlPoint',
      enabled: true,
      opacity: 80,
      expEV: 0.35,
      satShift: 20,
      grade: { warmth: 22, contrast: 1.1, blueShift: -8 },
      components: [
        {
          id: 'cp-1',
          type: 'controlPoint',
          labelKey: 'layers.demo.shapes.controlPoint',
          mode: 'add',
          inverted: false,
          feather: 55,
          falloff: 'bell',
          center: { x: 0.36, y: 0.72 },
          radius: 0.22,
          tone: 55,
          color: 58,
        },
      ],
    },
    {
      id: 'luma',
      nameKey: 'layers.demo.layers.luma.name',
      hintKey: 'layers.demo.layers.luma.hint',
      tool: 'range',
      enabled: false,
      opacity: 75,
      expEV: -0.38,
      satShift: 8,
      grade: { warmth: 10, contrast: 1.06, blueShift: -4 },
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

// SF-style clean stroke icons matching Mirume's actual LayersPanel toolbar
const TOOL_ICONS = {
  brush: `<path d="M18.5 3.5a2.12 2.12 0 0 1 3 3L12 16l-4 1 1-4 9.5-9.5z" /><path d="M7.5 16.5c-1.5 0-3 1-3.5 3 2 .5 4.2-.2 5-1.5" />`,
  linear: `<rect x="4" y="4.5" width="16" height="15" rx="2" /><path d="M4 11.5h16" /><rect x="4" y="4.5" width="16" height="7" rx="1.5" fill="currentColor" stroke="none" opacity="0.32" />`,
  radial: `<circle cx="12" cy="12" r="7.5" stroke-dasharray="3.2 2.4" />`,
  controlPoint: `<circle cx="12" cy="12" r="6.5" /><circle cx="12" cy="12" r="1.5" fill="currentColor" stroke="none" /><line x1="12" y1="3" x2="12" y2="6.2" /><line x1="12" y1="17.8" x2="12" y2="21" /><line x1="3" y1="12" x2="6.2" y2="12" /><line x1="17.8" y1="12" x2="21" y2="12" />`,
  ai: `<line x1="4.5" y1="19.5" x2="15.5" y2="8.5" /><path d="M16 4v3M14.5 5.5h3" /><path d="M9.5 4.5v2M8.5 5.5h2" /><path d="M19 11v2.5M17.75 12.25h2.5" />`,
  erase: `<path d="M7 20h13" /><path d="M5.2 15.8 14.3 6.7a2 2 0 0 1 2.8 0l2.2 2.2a2 2 0 0 1 0 2.8L11 20H7.5L5.2 17.7a1.35 1.35 0 0 1 0-1.9z" /><line x1="11" y1="10" x2="16" y2="15" />`,
};

const SHAPE_ICONS = {
  subject: `<rect x="4" y="4" width="16" height="16" rx="2.5" /><circle cx="12" cy="9.5" r="2.6" /><path d="M7.5 18a4.5 4.5 0 0 1 9 0" />`,
  background: `<rect x="3.5" y="4.5" width="17" height="15" rx="2" /><path d="M4 16l4.5-4.5 3.5 3.5 2.5-2.5L20 17" /><circle cx="15.5" cy="8.5" r="1.3" />`,
  linear: TOOL_ICONS.linear,
  select: TOOL_ICONS.ai,
  controlPoint: TOOL_ICONS.controlPoint,
  luminance: `<circle cx="12" cy="12" r="7.5" /><path d="M12 4.5a7.5 7.5 0 0 1 0 15z" fill="currentColor" stroke="none" opacity="0.85" />`,
  brush: TOOL_ICONS.brush,
};

const MODE_ICONS = {
  add: `<circle cx="12" cy="12" r="8" /><line x1="8.5" y1="12" x2="15.5" y2="12" /><line x1="12" y1="8.5" x2="12" y2="15.5" />`,
  subtract: `<circle cx="12" cy="12" r="8" /><line x1="8.5" y1="12" x2="15.5" y2="12" />`,
  intersect: `<rect x="4" y="4" width="10.5" height="10.5" rx="1.6" stroke-dasharray="2.4 1.8" /><rect x="9.5" y="9.5" width="10.5" height="10.5" rx="1.6" stroke-dasharray="2.4 1.8" /><rect x="9.5" y="9.5" width="5" height="5" fill="currentColor" stroke="none" opacity="0.85" />`,
};

function iconSvg(path, cls = '') {
  return `<svg class="${cls}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${path}</svg>`;
}

/**
 * Separable 2-pass box blur on a Float32Array [0..1] mask buffer.
 */
function blurMask(src, w, h, radius) {
  const r = Math.round(radius);
  if (r <= 0) return src;
  const tmp = new Float32Array(w * h);
  const dst = new Float32Array(w * h);
  const inv = 1 / (2 * r + 1);

  for (let pass = 0; pass < 2; pass++) {
    const input = pass === 0 ? src : dst;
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

      const blueness = b - Math.max(r, g) * 0.92;
      const isSky = ny < 0.56 && (blueness > 0.04 || (luma > 0.68 && b > r * 0.95));
      const warmth = r - b;
      const meadowBase = clamp01((ny - (0.36 + 0.09 * Math.sin(nx * 3.8 + 0.4))) * 6.5);

      const stalkRegion =
        (nx > 0.04 && nx < 0.31 && ny > 0.05 && ny < 0.52) ||
        (nx > 0.5 && nx < 0.63 && ny > 0.03 && ny < 0.65);
      const isForegroundStalk =
        stalkRegion && !isSky && warmth > 0.035 && luma < 0.58 && r >= g * 0.94;

      let v = meadowBase;
      if (isSky) v *= 0.04;
      if (warmth > 0.12 && ny > 0.34) v = Math.max(v, clamp01((warmth - 0.09) * 5.2));
      if (isForegroundStalk) v = Math.max(v, 0.92);

      const isDistantTree = ny > 0.14 && ny < 0.5 && g > r * 0.96 && warmth < 0.06 && !isForegroundStalk;
      if (isDistantTree) v *= 0.15;

      raw[y * w + x] = clamp01(v);
    }
  }
  return blurMask(raw, w, h, 3);
}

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

function applySelectivity(mask, rgba, baseLuma, w, h, refPt, tone, color) {
  if (tone <= 0 && color <= 0) return;
  const ref = samplePatch(rgba, w, h, refPt.x, refPt.y);
  const toneHalf = Math.exp(6.36 - 3.79 * (tone / 100)) / 255;
  const toneExp = 1.17 + 1.13 * (tone / 100);
  const colHalf = Math.exp(0.94 - 5.54 * (color / 100));
  const tBlend = clamp01(tone / 10);
  const cBlend = clamp01(color / 10);
  const total = w * h;

  for (let i = 0; i < total; i++) {
    const m = mask[i];
    if (m < 0.002) continue;
    let wFactor = 1;
    if (tBlend > 0) {
      const dl = Math.abs(baseLuma[i] - ref.luma);
      const tw = 1 / (1 + Math.pow(dl / Math.max(toneHalf, 0.008), toneExp));
      wFactor *= 1 - tBlend + tBlend * tw;
    }
    if (cBlend > 0) {
      const pi = i * 4;
      const r = rgba[pi] / 255;
      const g = rgba[pi + 1] / 255;
      const b = rgba[pi + 2] / 255;
      const mean = (r + g + b) / 3;
      const dcr = r - mean - ref.cr;
      const dcg = g - mean - ref.cg;
      const dcb = b - mean - ref.cb;
      const cd = Math.sqrt(dcr * dcr + dcg * dcg + dcb * dcb);
      const cw = 1 / (1 + Math.pow(cd / Math.max(colHalf, 0.008), 2.0));
      wFactor *= 1 - cBlend + cBlend * cw;
    }
    mask[i] = m * wFactor;
  }
}

export function initLayersDemo(t) {
  const deck = document.getElementById('layers-deck');
  if (!deck) return { rerender: () => {} };

  const canvas = document.getElementById('layers-canvas');
  const overlaySvg = document.getElementById('layers-handles');
  const viewport = document.getElementById('layers-viewport');
  const presetsEl = document.getElementById('layers-presets');
  const paletteEl = document.getElementById('layers-palette');
  const aiMenuEl = document.getElementById('layers-ai-menu');
  const outlineEl = document.getElementById('layers-outline');
  const maskSecEl = document.getElementById('layers-mask-sec');
  const expSecEl = document.getElementById('layers-exp-sec');
  const opacityInput = document.getElementById('layers-opacity');
  const opacityValEl = document.getElementById('layers-opacity-val');
  const featherInput = document.getElementById('layers-feather');
  const featherValEl = document.getElementById('layers-feather-val');
  const expInput = document.getElementById('layers-exp');
  const expValEl = document.getElementById('layers-exp-val');
  const satInput = document.getElementById('layers-sat');
  const satValEl = document.getElementById('layers-sat-val');
  const showMaskBtn = document.getElementById('layers-show-mask');
  const editOnPicBtn = document.getElementById('layers-edit-btn');
  const compareBtn = document.getElementById('layers-compare-btn');
  const addLayerBtn = document.getElementById('layers-add-btn');
  const hudHintEl = document.getElementById('layers-hud-hint');
  const scribbleEl = document.getElementById('layers-scribble');
  const scribbleLine1El = document.getElementById('layers-scribble-line1');
  const scribbleLine2El = document.getElementById('layers-scribble-line2');

  if (!canvas) return { rerender: () => {} };
  const ctx = canvas.getContext('2d', { willReadFrequently: true });
  canvas.width = CANVAS_W;
  canvas.height = CANVAS_H;

  let layers = createInitialLayers();
  let activeLayerId = 'subject';
  let activeComponentId = 'subj-ai';
  let showMask = true;
  let editOnPicture = true;
  let showBefore = false;
  let aiMenuOpen = false;
  let selectPinMode = 'include';
  let brushMode = null; // null | 'paint' | 'erase'
  let brushRadius = 0.06;
  let brushFlow = 80;
  let draggingHandle = null;
  let paintingStroke = false;
  let userInteracted = false;

  function updateScribble() {
    if (!scribbleEl) return;
    scribbleEl.classList.toggle('is-discovered', userInteracted);
    if (scribbleLine1El) {
      scribbleLine1El.textContent = t(userInteracted ? 'layers.demo.scribbleDone1' : 'layers.demo.scribble1');
    }
    if (scribbleLine2El) {
      scribbleLine2El.textContent = t(userInteracted ? 'layers.demo.scribbleDone2' : 'layers.demo.scribble2');
    }
  }

  function markInteracted() {
    if (userInteracted) return;
    userInteracted = true;
    updateScribble();
  }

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
    const strength = (brushFlow / 100) * 0.65;

    for (let y = y0; y <= y1; y++) {
      const dy = y - cy;
      const row = y * CANVAS_W;
      for (let x = x0; x <= x1; x++) {
        const dx = x - cx;
        const d2 = dx * dx + dy * dy;
        if (d2 >= r2) continue;
        const dist = Math.sqrt(d2) / radPx;
        const falloff = 1 - dist * dist;
        const idx = row + x;
        buf[idx] = Math.min(1, buf[idx] + falloff * falloff * strength);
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
          const u = clamp01(1 - proj);
          out[row + x] = u * u * (3 - 2 * u);
        }
      }
      applySelectivity(out, rgba, baseLuma, CANVAS_W, CANVAS_H, comp.start, comp.tone || 0, comp.color || 0);
    } else if (comp.type === 'controlPoint') {
      const cx = comp.center.x * CANVAS_W;
      const cy = comp.center.y * CANVAS_H;
      const rx = Math.max(comp.radius * CANVAS_W, 12);
      const isBell = comp.falloff !== 'even';
      const f = clamp01((comp.feather || 0) / 100);
      const a = 1 + 0.068 * f;
      const p = 2.95 / Math.max(f, 0.07);

      for (let y = 0; y < CANVAS_H; y++) {
        const dy = (y - cy) / rx;
        const row = y * CANVAS_W;
        for (let x = 0; x < CANVAS_W; x++) {
          const dx = (x - cx) / rx;
          const dist = Math.sqrt(dx * dx + dy * dy);
          if (isBell) {
            if (dist > 3.2) continue;
            out[row + x] = 1 / (1 + Math.pow(dist / a, p));
          } else {
            const inner = 1 - f;
            if (dist <= inner) out[row + x] = 1;
            else if (dist < 1) {
              const u = (1 - dist) / Math.max(f, 0.001);
              out[row + x] = u * u * (3 - 2 * u);
            }
          }
        }
      }
      applySelectivity(out, rgba, baseLuma, CANVAS_W, CANVAS_H, comp.center, comp.tone || 0, comp.color || 0);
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
              const dc = Math.sqrt((cr - s.ref.cr) ** 2 + (cg - s.ref.cg) ** 2 + (cb - s.ref.cb) ** 2);
              const val = Math.exp(-(dl * dl) / 0.022 - (dc * dc) / 0.0085) * (0.38 + 0.62 * sp);
              if (val > incScore) incScore = val;
            }

            let excScore = 0;
            for (let k = 0; k < excludes.length; k++) {
              const s = excludes[k];
              const dx = nx - s.x;
              const dy = ny - s.y;
              const sp = Math.exp(-(dx * dx + dy * dy) / 0.18);
              const dl = Math.abs(luma - s.ref.luma);
              const dc = Math.sqrt((cr - s.ref.cr) ** 2 + (cg - s.ref.cg) ** 2 + (cb - s.ref.cb) ** 2);
              const val = Math.exp(-(dl * dl) / 0.028 - (dc * dc) / 0.011) * (0.45 + 0.55 * sp);
              if (val > excScore) excScore = val;
            }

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
        out[i] = up * up * (3 - 2 * up) * (down * down * (3 - 2 * down));
      }
    } else if (comp.type === 'brush' && comp.buffer) {
      out.set(comp.buffer);
    }

    if (comp.feather > 0 && comp.type !== 'controlPoint') {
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
        combined = comp.mode === 'add' ? shape : new Float32Array(total);
        continue;
      }
      if (comp.mode === 'add') {
        for (let i = 0; i < total; i++) if (shape[i] > combined[i]) combined[i] = shape[i];
      } else if (comp.mode === 'intersect') {
        for (let i = 0; i < total; i++) combined[i] *= shape[i];
      } else if (comp.mode === 'subtract') {
        for (let i = 0; i < total; i++) combined[i] *= 1 - shape[i];
      }
    }
    return combined || new Float32Array(total);
  }

  function applyLocalGrade(outData, mask, layer) {
    const op = layer.opacity / 100;
    if (op <= 0) return;
    const total = CANVAS_W * CANVAS_H;
    const expGain = Math.pow(2, (layer.expEV || 0) * 0.72);
    const sat = 1 + (layer.satShift || 0) / 70;
    const warm = layer.grade?.warmth || 0;
    const contrast = layer.grade?.contrast || 1;
    const blueShift = layer.grade?.blueShift || 0;
    const greenShift = layer.grade?.greenShift || 0;

    for (let i = 0; i < total; i++) {
      const m = mask[i] * op;
      if (m < 0.004) continue;
      const p = i * 4;
      const r0 = outData[p];
      const g0 = outData[p + 1];
      const b0 = outData[p + 2];

      let r = (r0 * expGain - 128) * contrast + 128 + warm;
      let g = (g0 * expGain - 128) * contrast + 128 + warm * 0.22 + greenShift;
      let b = (b0 * expGain - 128) * contrast + 128 - warm * 0.72 + blueShift;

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

    if (!showBefore) {
      for (let idx = layers.length - 1; idx >= 0; idx--) {
        const layer = layers[idx];
        const isActive = layer.id === activeLayerId;
        if (!layer.enabled && !isActive) continue;
        const mask = computeLayerMask(layer);
        if (isActive) activeMask = mask;
        if (layer.enabled) applyLocalGrade(out, mask, layer);
      }
    } else if (activeLayer) {
      activeMask = computeLayerMask(activeLayer);
    }

    // Authentic Mirume mask preview red: rgb(255, 38, 25) at 0.55 alpha (`DevelopMaskPreview.swift`)
    if (showMask && activeLayer && activeMask && !showBefore) {
      const alphaScale = 0.55 * Math.max(0.3, activeLayer.opacity / 100);
      const total = CANVAS_W * CANVAS_H;
      for (let i = 0; i < total; i++) {
        const a = activeMask[i] * alphaScale;
        if (a < 0.008) continue;
        const p = i * 4;
        out[p] = clamp255(out[p] * (1 - a) + 255 * a);
        out[p + 1] = clamp255(out[p + 1] * (1 - a) + 38 * a);
        out[p + 2] = clamp255(out[p + 2] * (1 - a) + 25 * a);
      }
    }

    ctx.putImageData(workImageData, 0, 0);
    renderHandles();
  }

  // Exact Mirume handle rendering (`DevelopMaskOverlay.swift`)
  function renderHandles() {
    if (!overlaySvg) return;
    const layer = getActiveLayer();
    const comp = getActiveComponent();
    if (!layer || !comp || showBefore || !editOnPicture) {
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
      const px = (-dy / len) * 48;
      const py = (dx / len) * 48;

      svg = `
        <line x1="${x1 - px}" y1="${y1 - py}" x2="${x1 + px}" y2="${y1 + py}" class="mh-halo" />
        <line x1="${x1 - px}" y1="${y1 - py}" x2="${x1 + px}" y2="${y1 + py}" class="mh-line" />
        <line x1="${mx - px}" y1="${my - py}" x2="${mx + px}" y2="${my + py}" class="mh-halo" />
        <line x1="${mx - px}" y1="${my - py}" x2="${mx + px}" y2="${my + py}" class="mh-line mh-line--dash" />
        <line x1="${x2 - px}" y1="${y2 - py}" x2="${x2 + px}" y2="${y2 + py}" class="mh-halo" />
        <line x1="${x2 - px}" y1="${y2 - py}" x2="${x2 + px}" y2="${y2 + py}" class="mh-line" />
        <circle cx="${x1}" cy="${y1}" r="1.45" class="mh-dot" />
        <circle cx="${mx}" cy="${my}" r="1.0" class="mh-dot" />
        <circle cx="${x2}" cy="${y2}" r="1.45" class="mh-dot" />
      `;
    } else if (comp.type === 'controlPoint') {
      const cx = comp.center.x * 150;
      const cy = comp.center.y * 100;
      const r = comp.radius * 150;
      const f = clamp01((comp.feather || 0) / 100);
      const outerR = r * (1 + f * 0.55);
      const knobX = cx + r + 5.8;
      const diag = Math.SQRT1_2;
      const fDotX = cx + outerR * diag;
      const fDotY = cy + outerR * diag;

      svg = `
        ${
          f > 0
            ? `<circle cx="${cx}" cy="${cy}" r="${outerR}" class="mh-halo" />
               <circle cx="${cx}" cy="${cy}" r="${outerR}" class="mh-line mh-line--dash" />`
            : ''
        }
        <circle cx="${cx}" cy="${cy}" r="${r}" class="mh-halo" />
        <circle cx="${cx}" cy="${cy}" r="${r}" class="mh-line" />
        <line x1="${cx + r}" y1="${cy}" x2="${knobX}" y2="${cy}" class="mh-halo" />
        <line x1="${cx + r}" y1="${cy}" x2="${knobX}" y2="${cy}" class="mh-line" />
        <circle cx="${cx + r}" cy="${cy}" r="1.05" class="mh-dot" />
        <circle cx="${cx - r}" cy="${cy}" r="1.05" class="mh-dot" />
        <circle cx="${cx}" cy="${cy - r}" r="1.05" class="mh-dot" />
        <circle cx="${cx}" cy="${cy + r}" r="1.05" class="mh-dot" />
        <circle cx="${cx}" cy="${cy}" r="1.35" class="mh-dot" />
        <circle cx="${knobX}" cy="${cy}" r="1.35" class="mh-dot mh-dot--yellow" />
        <circle cx="${fDotX}" cy="${fDotY}" r="1.2" class="mh-dot mh-dot--teal" />
      `;
    } else if (comp.type === 'select') {
      // Exact Apple Vision AI Select dots: systemGreen for include, systemRed for exclude
      const incHtml = (comp.include || [])
        .map((p) => `<circle cx="${p.x * 150}" cy="${p.y * 100}" r="1.65" class="mh-dot mh-dot--green" />`)
        .join('');
      const excHtml = (comp.exclude || [])
        .map((p) => `<circle cx="${p.x * 150}" cy="${p.y * 100}" r="1.65" class="mh-dot mh-dot--red" />`)
        .join('');
      svg = incHtml + excHtml;
    }

    overlaySvg.innerHTML = svg;
  }

  function renderMaskSection() {
    if (!maskSecEl) return;
    const layer = getActiveLayer();
    const comp = getActiveComponent();

    if (!layer || !comp || comp.type === 'subject' || comp.type === 'background') {
      maskSecEl.hidden = true;
      maskSecEl.innerHTML = '';
      return;
    }

    maskSecEl.hidden = false;
    const titlePrefix = t('layers.demo.maskSecPrefix') || 'Mask';
    const header = `
      <div class="mw-sec-head">
        <span><i class="mw-chev">⌄</i> ${titlePrefix}: ${t(layer.nameKey)}</span>
      </div>
      <div class="mw-mask-subhead">
        ${iconSvg(SHAPE_ICONS[comp.type] || SHAPE_ICONS.subject)}
        <span>${t(comp.labelKey)}</span>
      </div>
    `;

    if (comp.type === 'controlPoint') {
      const isBell = comp.falloff !== 'even';
      maskSecEl.innerHTML = `
        ${header}
        <div class="mw-seg" role="group" aria-label="Falloff">
          <button type="button" class="mw-seg-btn${!isBell ? ' is-on' : ''}" data-cp-falloff="even">${t('layers.demo.falloffEven')}</button>
          <button type="button" class="mw-seg-btn${isBell ? ' is-on' : ''}" data-cp-falloff="bell">${t('layers.demo.falloffBell')}</button>
        </div>
        <div class="mw-sliders">
          <label class="mw-slider-row">
            <span class="mw-slider-label">${t('layers.demo.toneSel')}</span>
            <input class="mw-range" type="range" min="0" max="100" value="${comp.tone}" data-comp-prop="tone" />
            <span class="mw-num" data-comp-val="tone">${comp.tone}</span>
          </label>
          <label class="mw-slider-row">
            <span class="mw-slider-label">${t('layers.demo.colorSel')}</span>
            <input class="mw-range" type="range" min="0" max="100" value="${comp.color}" data-comp-prop="color" />
            <span class="mw-num" data-comp-val="color">${comp.color}</span>
          </label>
        </div>
      `;

      maskSecEl.querySelectorAll('[data-cp-falloff]').forEach((btn) => {
        btn.addEventListener('click', () => {
          comp.falloff = btn.dataset.cpFalloff;
          renderAll();
        });
      });
    } else if (comp.type === 'linear') {
      maskSecEl.innerHTML = `
        ${header}
        <div class="mw-sliders">
          <label class="mw-slider-row">
            <span class="mw-slider-label">${t('layers.demo.toneSel')}</span>
            <input class="mw-range" type="range" min="0" max="100" value="${comp.tone || 0}" data-comp-prop="tone" />
            <span class="mw-num" data-comp-val="tone">${comp.tone || 0}</span>
          </label>
          <label class="mw-slider-row">
            <span class="mw-slider-label">${t('layers.demo.colorSel')}</span>
            <input class="mw-range" type="range" min="0" max="100" value="${comp.color || 0}" data-comp-prop="color" />
            <span class="mw-num" data-comp-val="color">${comp.color || 0}</span>
          </label>
        </div>
      `;
    } else if (comp.type === 'select') {
      maskSecEl.innerHTML = `
        ${header}
        <p class="mw-hint-copy">${t('layers.demo.selectDesc')}</p>
        <div class="mw-seg" role="group" aria-label="AI Select mode">
          <button type="button" class="mw-seg-btn${selectPinMode === 'include' ? ' is-on' : ''}" data-sel-mode="include">${t('layers.demo.selInclude')}</button>
          <button type="button" class="mw-seg-btn${selectPinMode === 'exclude' ? ' is-on' : ''}" data-sel-mode="exclude">${t('layers.demo.selExclude')}</button>
        </div>
        <div class="mw-btn-row">
          <button type="button" class="mw-mac-btn" data-sel-reset="1">${t('layers.demo.selReset')}</button>
        </div>
      `;

      maskSecEl.querySelectorAll('[data-sel-mode]').forEach((btn) => {
        btn.addEventListener('click', () => {
          selectPinMode = btn.dataset.selMode;
          renderMaskSection();
        });
      });
      maskSecEl.querySelector('[data-sel-reset]')?.addEventListener('click', () => {
        comp.include = [
          { x: 0.22, y: 0.28 },
          { x: 0.78, y: 0.34 },
        ];
        comp.exclude = [{ x: 0.42, y: 0.14 }];
        selectPinMode = 'include';
        renderAll();
      });
    } else if (comp.type === 'luminance') {
      const lowPct = Math.round(comp.low * 100);
      const highPct = Math.round(comp.high * 100);
      const softPct = Math.round(comp.softness * 100);
      maskSecEl.innerHTML = `
        ${header}
        <div class="mw-luma-bar" aria-hidden="true">
          <div class="mw-luma-band" style="left:${lowPct}%;width:${Math.max(2, highPct - lowPct)}%"></div>
          <span class="mw-luma-thumb" style="left:${lowPct}%"></span>
          <span class="mw-luma-thumb" style="left:${highPct}%"></span>
        </div>
        <div class="mw-sliders">
          <label class="mw-slider-row">
            <span class="mw-slider-label">${t('layers.demo.lumaLow')}</span>
            <input class="mw-range" type="range" min="0" max="95" value="${lowPct}" data-luma-prop="low" />
            <span class="mw-num" data-luma-val="low">${lowPct}</span>
          </label>
          <label class="mw-slider-row">
            <span class="mw-slider-label">${t('layers.demo.lumaSoft')}</span>
            <input class="mw-range" type="range" min="0" max="40" value="${softPct}" data-luma-prop="softness" />
            <span class="mw-num" data-luma-val="softness">${softPct}</span>
          </label>
        </div>
      `;

      maskSecEl.querySelectorAll('[data-luma-prop]').forEach((inp) => {
        inp.addEventListener('input', () => {
          const prop = inp.dataset.lumaProp;
          const v = Number(inp.value);
          comp[prop] = v / 100;
          const valEl = maskSecEl.querySelector(`[data-luma-val="${prop}"]`);
          if (valEl) valEl.textContent = String(v);
          const lowP = Math.round(comp.low * 100);
          const highP = Math.round(comp.high * 100);
          const band = maskSecEl.querySelector('.mw-luma-band');
          const thumbs = maskSecEl.querySelectorAll('.mw-luma-thumb');
          if (band) {
            band.style.left = `${lowP}%`;
            band.style.width = `${Math.max(2, highP - lowP)}%`;
          }
          if (thumbs[0]) thumbs[0].style.left = `${lowP}%`;
          renderCanvas();
        });
      });
    } else if (comp.type === 'brush') {
      const sizeVal = Math.round(brushRadius * 100);
      maskSecEl.innerHTML = `
        ${header}
        <div class="mw-sliders">
          <label class="mw-slider-row">
            <span class="mw-slider-label">${t('layers.demo.brushSize')}</span>
            <input class="mw-range" type="range" min="2" max="15" value="${sizeVal}" data-brush-prop="size" />
            <span class="mw-num" data-brush-val="size">${sizeVal}</span>
          </label>
          <label class="mw-slider-row">
            <span class="mw-slider-label">${t('layers.demo.brushFlow')}</span>
            <input class="mw-range" type="range" min="15" max="100" value="${brushFlow}" data-brush-prop="flow" />
            <span class="mw-num" data-brush-val="flow">${brushFlow}</span>
          </label>
        </div>
      `;

      maskSecEl.querySelectorAll('[data-brush-prop]').forEach((inp) => {
        inp.addEventListener('input', () => {
          const v = Number(inp.value);
          if (inp.dataset.brushProp === 'size') brushRadius = v / 100;
          else brushFlow = v;
          const valEl = maskSecEl.querySelector(`[data-brush-val="${inp.dataset.brushProp}"]`);
          if (valEl) valEl.textContent = String(v);
        });
      });
    }

    // Bind generic tone/color selectivity sliders
    maskSecEl.querySelectorAll('[data-comp-prop]').forEach((inp) => {
      inp.addEventListener('input', () => {
        const prop = inp.dataset.compProp;
        const v = Number(inp.value);
        comp[prop] = v;
        const valEl = maskSecEl.querySelector(`[data-comp-val="${prop}"]`);
        if (valEl) valEl.textContent = String(v);
        renderCanvas();
      });
    });
  }

  function renderUI() {
    const activeLayer = getActiveLayer();
    const activeComp = getActiveComponent();

    // 6-icon Mirume toolbar (Brush | Linear | Radial | ControlPoint | AI | divider | Erase)
    if (paletteEl) {
      const activeTool = brushMode === 'erase'
        ? 'erase'
        : brushMode === 'paint'
          ? 'brush'
          : activeComp?.type === 'linear'
            ? 'linear'
            : activeComp?.type === 'controlPoint'
              ? (activeComp.falloff === 'even' ? 'radial' : 'controlPoint')
              : activeComp?.type === 'brush'
                ? (activeComp.mode === 'subtract' ? 'erase' : 'brush')
                : activeLayer?.tool || null;

      const leftTools = [
        { id: 'brush', label: t('layers.demo.tools.brush') },
        { id: 'linear', label: t('layers.demo.tools.linear') },
        { id: 'radial', label: t('layers.demo.tools.radial') },
        { id: 'controlPoint', label: t('layers.demo.tools.controlPoint') },
        { id: 'ai', label: t('layers.demo.tools.ai') },
      ];

      const btnHtml = (tool) => `
        <button
          type="button"
          class="mw-tool${activeTool === tool.id ? ' is-active' : ''}"
          data-lp-tool="${tool.id}"
          title="${tool.label}"
          aria-label="${tool.label}"
          aria-pressed="${String(activeTool === tool.id)}"
        >${iconSvg(TOOL_ICONS[tool.id])}</button>`;

      paletteEl.innerHTML =
        leftTools.map(btnHtml).join('') +
        `<span class="mw-palette-sep" aria-hidden="true"></span>` +
        btnHtml({ id: 'erase', label: t('layers.demo.tools.erase') });

      paletteEl.querySelectorAll('[data-lp-tool]').forEach((btn) => {
        btn.addEventListener('click', (e) => {
          e.stopPropagation();
          const toolId = btn.dataset.lpTool;
          showBefore = false;
          if (toolId === 'ai') {
            aiMenuOpen = !aiMenuOpen;
            if (aiMenuEl) aiMenuEl.hidden = !aiMenuOpen;
            return;
          }
          aiMenuOpen = false;
          if (aiMenuEl) aiMenuEl.hidden = true;

          if (toolId === 'brush') {
            if (!activeLayerId) activeLayerId = 'subject';
            const l = getActiveLayer();
            l.enabled = true;
            brushMode = brushMode === 'paint' ? null : 'paint';
            if (brushMode === 'paint') {
              ensureBrushComponent(l, false);
              showMask = true;
              editOnPicture = true;
            }
          } else if (toolId === 'erase') {
            if (!activeLayerId) activeLayerId = 'subject';
            const l = getActiveLayer();
            l.enabled = true;
            brushMode = brushMode === 'erase' ? null : 'erase';
            if (brushMode === 'erase') {
              ensureBrushComponent(l, true);
              showMask = true;
              editOnPicture = true;
            }
          } else if (toolId === 'linear') {
            brushMode = null;
            activeLayerId = 'sky';
            const l = getActiveLayer();
            l.enabled = true;
            activeComponentId = 'sky-grad';
            showMask = true;
            editOnPicture = true;
          } else if (toolId === 'controlPoint' || toolId === 'radial') {
            brushMode = null;
            activeLayerId = 'control';
            const l = getActiveLayer();
            l.enabled = true;
            activeComponentId = 'cp-1';
            const c = l.components.find((item) => item.id === 'cp-1');
            if (c) c.falloff = toolId === 'radial' ? 'even' : 'bell';
            showMask = true;
            editOnPicture = true;
          }
          renderAll();
        });
      });
    }

    if (aiMenuEl) aiMenuEl.hidden = !aiMenuOpen;

    // Layers & Masks Outline Box (mirrors `LayersPanel.swift` rows)
    if (outlineEl) {
      const rowsHtml = layers
        .map((layer) => {
          const isSelected = layer.id === activeLayerId;
          const compsHtml = layer.components
            .map((comp, idx) => {
              const isCompSel = isSelected && activeComp?.id === comp.id;
              const isNonAdd = comp.mode !== 'add';
              const modeTitle =
                comp.mode === 'intersect'
                  ? t('layers.demo.modes.intersect')
                  : comp.mode === 'subtract'
                    ? t('layers.demo.modes.subtract')
                    : t('layers.demo.modes.add');
              return `
                <div class="mw-row mw-row--mask${isCompSel ? ' is-selected' : ''}" data-select-comp="${layer.id}:${comp.id}">
                  <span class="mw-row-icon">${iconSvg(SHAPE_ICONS[comp.type] || SHAPE_ICONS.subject)}</span>
                  <span class="mw-row-name">${t(comp.labelKey)}</span>
                  <span class="mw-row-actions">
                    <button
                      type="button"
                      class="mw-row-btn${isNonAdd ? ' is-orange' : ''}${idx === 0 ? ' is-muted' : ''}"
                      data-cycle-mode="${layer.id}:${comp.id}"
                      title="${idx > 0 ? t('layers.demo.cycleModeTip') : modeTitle}"
                      aria-label="${modeTitle}"
                    >${iconSvg(MODE_ICONS[comp.mode] || MODE_ICONS.add)}</button>
                    <button
                      type="button"
                      class="mw-row-btn${comp.inverted ? ' is-plum' : ''}"
                      data-invert-comp="${layer.id}:${comp.id}"
                      title="${t('layers.demo.invertTip')}"
                      aria-label="${t('layers.demo.invertTip')}"
                      aria-pressed="${String(comp.inverted)}"
                    >◐</button>
                    ${
                      comp.type === 'brush'
                        ? `<button type="button" class="mw-row-btn" data-remove-comp="${layer.id}:${comp.id}" title="Delete mask" aria-label="Delete mask">&times;</button>`
                        : `<span class="mw-row-btn is-dim" aria-hidden="true">&times;</span>`
                    }
                  </span>
                </div>`;
            })
            .join('');

          return `
            <div class="mw-layer-group${layer.enabled ? '' : ' is-disabled'}">
              <div class="mw-row mw-row--layer${isSelected ? ' is-selected' : ''}" data-select-layer="${layer.id}">
                <button
                  type="button"
                  class="mw-eye${layer.enabled ? ' is-on' : ''}"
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
                <span class="mw-row-name">${t(layer.nameKey)}</span>
                <span class="mw-row-plus" aria-hidden="true">${iconSvg(MODE_ICONS.add)}</span>
              </div>
              ${isSelected ? compsHtml : ''}
            </div>`;
        })
        .join('');

      const imageRowHtml = `
        <div class="mw-row mw-row--base${activeLayerId === null ? ' is-selected' : ''}" data-select-base="1">
          <span class="mw-row-icon">${iconSvg(SHAPE_ICONS.background)}</span>
          <span class="mw-row-name">${t('layers.demo.imageLayer')}</span>
        </div>`;

      outlineEl.innerHTML = rowsHtml + imageRowHtml;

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
          const idx = l?.components.findIndex((item) => item.id === cid) ?? -1;
          if (idx <= 0) return;
          const c = l.components[idx];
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

    // Opacity & Feather
    if (opacityInput && opacityValEl) {
      opacityInput.disabled = !activeLayer;
      opacityInput.value = String(activeLayer ? activeLayer.opacity : 100);
      opacityValEl.textContent = String(activeLayer ? activeLayer.opacity : 100);
    }
    if (featherInput && featherValEl) {
      featherInput.disabled = !activeComp;
      featherInput.value = String(activeComp ? activeComp.feather : 0);
      featherValEl.textContent = String(activeComp ? activeComp.feather : 0);
    }

    // Local Exposure & Saturation section
    if (expSecEl && expInput && expValEl && satInput && satValEl) {
      expSecEl.classList.toggle('is-dim', !activeLayer);
      expInput.disabled = !activeLayer;
      satInput.disabled = !activeLayer;
      const ev = activeLayer ? activeLayer.expEV : 0;
      const sat = activeLayer ? activeLayer.satShift : 0;
      expInput.value = String(Math.round(ev * 100));
      expValEl.textContent = `${ev > 0 ? '+' : ''}${ev.toFixed(2)}`;
      satInput.value = String(Math.round(sat));
      satValEl.textContent = String(Math.round(sat));
    }

    // Status buttons
    if (showMaskBtn) {
      showMaskBtn.classList.toggle('is-on', showMask && !showBefore && activeLayer !== null);
      showMaskBtn.setAttribute('aria-pressed', String(showMask));
    }
    if (editOnPicBtn) {
      editOnPicBtn.classList.toggle('is-on', editOnPicture && !showBefore && activeLayer !== null);
      editOnPicBtn.setAttribute('aria-pressed', String(editOnPicture));
    }
    if (compareBtn) {
      compareBtn.classList.toggle('is-on', showBefore);
      compareBtn.setAttribute('aria-pressed', String(showBefore));
    }

    // Dynamic Mask: section
    renderMaskSection();

    // Quiet preset bar below the macOS window
    if (presetsEl) {
      presetsEl.innerHTML =
        layers
          .map(
            (l) => `
            <button type="button" class="mw-preset${l.id === activeLayerId && !showBefore ? ' is-active' : ''}" data-layer-preset="${l.id}">
              ${t(l.nameKey)}
            </button>`
          )
          .join('') +
        `<button type="button" class="mw-preset mw-preset--mask${showMask && !showBefore ? ' is-rubylith' : ''}" data-quick-mask="1">${t('layers.demo.showMask')} (M)</button>` +
        `<button type="button" class="mw-preset${showBefore ? ' is-active' : ''}" data-quick-orig="1">${t('layers.demo.beforeAfter')} (\\)</button>`;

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
          editOnPicture = true;
          renderAll();
        });
      });

      presetsEl.querySelector('[data-quick-mask]')?.addEventListener('click', () => {
        showBefore = false;
        showMask = !showMask;
        renderAll();
      });

      presetsEl.querySelector('[data-quick-orig]')?.addEventListener('click', () => {
        showBefore = !showBefore;
        renderAll();
      });
    }

    if (hudHintEl) {
      if (brushMode === 'paint') hudHintEl.textContent = t('layers.demo.brushPaintHint');
      else if (brushMode === 'erase') hudHintEl.textContent = t('layers.demo.brushEraseHint');
      else if (activeLayer) hudHintEl.textContent = t(activeLayer.hintKey);
      else hudHintEl.textContent = t('layers.demo.imageLayerHint');
    }

    if (viewport) {
      viewport.classList.toggle('is-brush', brushMode !== null && editOnPicture);
      viewport.classList.toggle('is-select', activeComp?.type === 'select' && !brushMode && editOnPicture);
      viewport.classList.toggle(
        'is-draggable',
        (activeComp?.type === 'controlPoint' || activeComp?.type === 'linear') && !brushMode && editOnPicture
      );
    }
  }

  function renderAll() {
    renderUI();
    renderCanvas();
    updateScribble();
  }

  function getNormPoint(e) {
    const rect = canvas.getBoundingClientRect();
    return {
      x: clamp01((e.clientX - rect.left) / rect.width),
      y: clamp01((e.clientY - rect.top) / rect.height),
    };
  }

  // Mark discovered on first real interaction inside the Mirume window or preset bar
  deck.addEventListener('pointerdown', markInteracted);
  presetsEl?.addEventListener('pointerdown', markInteracted);
  scribbleEl?.addEventListener('click', () => {
    markInteracted();
    deck.focus({ preventScroll: true });
    // Cycle to AI Select or toggle mask so clicking the scribble itself rewards the user immediately
    const target = layers.find((l) => l.id === 'control');
    if (target) {
      target.enabled = true;
      activeLayerId = 'control';
      activeComponentId = 'cp-1';
      brushMode = null;
      showBefore = false;
      showMask = true;
      editOnPicture = true;
      renderAll();
    }
  });

  // AI menu picks
  aiMenuEl?.querySelectorAll('[data-ai-pick]').forEach((btn) => {
    btn.addEventListener('click', (e) => {
      e.stopPropagation();
      const id = btn.dataset.aiPick;
      aiMenuOpen = false;
      const target = layers.find((l) => l.id === id);
      if (!target) return;
      target.enabled = true;
      activeLayerId = id;
      activeComponentId = target.components[0]?.id || null;
      brushMode = null;
      showBefore = false;
      showMask = true;
      editOnPicture = true;
      renderAll();
    });
  });

  document.addEventListener('click', () => {
    if (aiMenuOpen) {
      aiMenuOpen = false;
      if (aiMenuEl) aiMenuEl.hidden = true;
    }
  });

  // Canvas pointer interactions
  if (viewport) {
    viewport.addEventListener('pointerdown', (e) => {
      if (e.button !== 0 && e.pointerType === 'mouse') return;
      if (!editOnPicture || showBefore) return;
      const layer = getActiveLayer();
      const comp = getActiveComponent();
      if (!layer || !comp) return;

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
        const f = clamp01((comp.feather || 0) / 100);
        const outerR = comp.radius * (1 + f * 0.55);
        const fX = comp.center.x + outerR * Math.SQRT1_2;
        const fY = comp.center.y + outerR * Math.SQRT1_2 * (CANVAS_W / CANVAS_H);
        const dFeather = Math.hypot((pt.x - fX) * 1.5, pt.y - fY);

        if (dFeather < 0.08 && dFeather < dEdge) draggingHandle = 'cp-feather';
        else if (dEdge < 0.08 && dEdge < dCenter) draggingHandle = 'cp-radius';
        else draggingHandle = 'cp-center';

        viewport.setPointerCapture?.(e.pointerId);
        if (draggingHandle === 'cp-center') comp.center = pt;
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
        if (isExclude) comp.exclude = [...(comp.exclude || []).slice(-3), pt];
        else comp.include = [...(comp.include || []).slice(-3), pt];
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
        comp.radius = Math.max(0.08, Math.min(0.42, Math.hypot(dx, dy)));
        renderCanvas();
      } else if (draggingHandle === 'cp-feather' && comp.type === 'controlPoint') {
        const dx = pt.x - comp.center.x;
        const dy = (pt.y - comp.center.y) * (CANVAS_H / CANVAS_W);
        const dist = Math.hypot(dx, dy);
        const nextF = Math.round(clamp01((dist / Math.max(comp.radius, 0.05) - 1) / 0.55) * 100);
        comp.feather = nextF;
        if (featherInput) featherInput.value = String(nextF);
        if (featherValEl) featherValEl.textContent = String(nextF);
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
      if (draggingHandle || paintingStroke) viewport.releasePointerCapture?.(e.pointerId);
      draggingHandle = null;
      paintingStroke = false;
    };
    viewport.addEventListener('pointerup', endPointer);
    viewport.addEventListener('pointercancel', endPointer);
  }

  // Inspector controls
  opacityInput?.addEventListener('input', () => {
    const l = getActiveLayer();
    if (!l) return;
    l.opacity = Number(opacityInput.value);
    if (opacityValEl) opacityValEl.textContent = String(l.opacity);
    renderCanvas();
  });

  featherInput?.addEventListener('input', () => {
    const c = getActiveComponent();
    if (!c) return;
    c.feather = Number(featherInput.value);
    if (featherValEl) featherValEl.textContent = String(c.feather);
    renderCanvas();
  });

  expInput?.addEventListener('input', () => {
    const l = getActiveLayer();
    if (!l) return;
    l.expEV = Number(expInput.value) / 100;
    if (expValEl) expValEl.textContent = `${l.expEV > 0 ? '+' : ''}${l.expEV.toFixed(2)}`;
    renderCanvas();
  });

  satInput?.addEventListener('input', () => {
    const l = getActiveLayer();
    if (!l) return;
    l.satShift = Number(satInput.value);
    if (satValEl) satValEl.textContent = String(Math.round(l.satShift));
    renderCanvas();
  });

  showMaskBtn?.addEventListener('click', () => {
    showBefore = false;
    showMask = !showMask;
    renderAll();
  });

  editOnPicBtn?.addEventListener('click', () => {
    showBefore = false;
    editOnPicture = !editOnPicture;
    renderAll();
  });

  compareBtn?.addEventListener('click', () => {
    showBefore = !showBefore;
    renderAll();
  });

  addLayerBtn?.addEventListener('click', () => {
    const idx = layers.findIndex((l) => l.id === activeLayerId);
    const next = layers[(idx + 1) % layers.length];
    next.enabled = true;
    activeLayerId = next.id;
    activeComponentId = next.components[next.components.length - 1]?.id || null;
    brushMode = null;
    showBefore = false;
    showMask = true;
    editOnPicture = true;
    renderAll();
  });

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
      brushRadius = Math.max(0.02, brushRadius - 0.01);
    } else if (e.key === ']') {
      brushRadius = Math.min(0.15, brushRadius + 0.01);
    }
  });

  const img = new Image();
  img.decoding = 'async';
  img.src = PHOTO_SRC;
  img.onload = () => {
    ctx.drawImage(img, PHOTO_CROP.sx, PHOTO_CROP.sy, PHOTO_CROP.sw, PHOTO_CROP.sh, 0, 0, CANVAS_W, CANVAS_H);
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
