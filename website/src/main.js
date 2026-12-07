import './styles.css';

// ============================================================================
// Data: Hero Stage Views
// ============================================================================
const HERO_VIEWS = {
  compare: {
    src: './screenshots/compare-wipe.webp',
    alt: 'Mirume Before/After Wipe Compare showing linear RAW vs Kodak Gold 200 spectral film simulation',
    title: 'Before / After Wipe Compare',
    caption:
      '<strong>Live Wipe Compare (Y)</strong> — Drag across the frame to judge raw sensor data against Kodak Gold 200 in real time, with 20 spectral film simulations previewed live.',
  },
  grid: {
    src: './screenshots/library-grid.webp',
    alt: 'Mirume Library Grid browsing an 85,000+ item NAS & Immich library with Metadata Inspector',
    title: 'Library Grid & EXIF Inspector',
    caption:
      '<strong>Instant NAS-Scale Grid</strong> — Browse 85,000+ RAWs and videos grouped by capture date, with Smart Albums, Date Timeline scrubbing, and full 16-bit EXIF metadata.',
  },
  color: {
    src: './screenshots/develop-color.webp',
    alt: 'Mirume Advanced Color Grading with 3-Way Color Balance wheels, OKLCh Color Editor, and B&W mixer',
    title: '3-Way Color Grading & Color Editor',
    caption:
      '<strong>Capture One–Class Color</strong> — Master & 3-Way lift/gamma/gain color wheels with lightness arcs, 8-band + Skin Tone OKLCh Color Editor, and B&W Color Sensitivity.',
  },
  easy: {
    src: './screenshots/develop-easy.webp',
    alt: 'Mirume Easy Edit Mode with single-list essentials, Histogram Zone System, and live film previews',
    title: 'Easy Edit Mode',
    caption:
      '<strong>Effortless Easy Mode</strong> — Film Looks, Match a Look, Auto Light, Auto White Balance, Color, Effects, and Crop in one clean, customizable list.',
  },
  looks: {
    src: './screenshots/develop-looks.webp',
    alt: 'Mirume Looks Panel with 20 spectral film simulations, stackable LUTs, and Match a Look',
    title: 'Spectral Film Simulations & Match a Look',
    caption:
      '<strong>20 Spectral Film Stocks + Custom .cube LUTs</strong> — Stack looks, dial strength, export your grade as a .cube LUT, or drop any reference photo to get 3 matched takes.',
  },
};

// ============================================================================
// Data: Library & Culling Switcher
// ============================================================================
const LIBRARY_VIEWS = {
  grid: {
    src: './screenshots/library-grid.webp',
    alt: 'Mirume date-grouped Library Grid with Sidebar, Smart Albums, and Metadata Inspector',
    title: 'Date-Grouped Library Grid',
  },
  sunset: {
    src: './screenshots/library-grid-sunset.webp',
    alt: 'Mirume Library Grid showing golden-hour RAW frames with star ratings and date timeline scroller',
    title: 'Fast Contact-Sheet Culling',
  },
  loupe: {
    src: './screenshots/viewer-metadata.webp',
    alt: 'Mirume Full-Screen Loupe Viewer with full EXIF, Camera, Lens, and Immich status inspector',
    title: 'Full-Screen Loupe & Deep EXIF',
  },
};

// ============================================================================
// Data: Develop Darkroom Workbench Tabs
// ============================================================================
const DEVELOP_TABS = {
  easy: {
    src: './screenshots/develop-easy.webp',
    alt: 'Mirume Easy Edit mode showing Looks, Match a Look, Light, Color, Effects, and Crop',
    title: 'Easy Mode — Speed Without Compromise',
    summary:
      'Start every shoot in a calm, single-column tool list that writes straight to the full non-destructive engine. Toggle to Advanced at any moment — nothing is hidden or locked.',
    bullets: [
      '<strong>One-click Auto Light & Auto WB</strong> — Dial in exposure, contrast, highlights, shadows, and white balance instantly.',
      '<strong>Live Film Looks & Match a Look</strong> — Preview all 20 film simulations directly on the current RAW frame.',
      '<strong>Customizable layout</strong> — Keep the exact controls you reach for most; any advanced edit surfaces automatically with a quick jump back.',
    ],
    chips: ['Metal RGBA16Float', 'Scene-Linear RAW', 'Auto Light', 'Snapshots & 100-Step History'],
  },
  exposure: {
    src: './screenshots/develop-exposure.webp',
    alt: 'Mirume Advanced Exposure & Tone tab with White Balance, HDR, Adaptive Tone, Levels, and Layers & Masks',
    title: 'Exposure, Tone & Local Layers',
    summary:
      'Scene-linear RAW development powered by Core Image and custom Metal kernels, paired with Capture One–inspired non-destructive Layers & Masks.',
    bullets: [
      '<strong>Tone & HDR</strong> — White Balance (As Shot, Eyedropper, Auto), Exposure, Highlight Recovery, Adaptive Tone, RGB Levels, RGB & Luma Curves, Clarity, Structure, and Dehaze.',
      '<strong>Layers & AI Masks</strong> — Stack Brush, Linear & Radial Gradients, color-selective Control Points, and macOS Vision AI Masks (Subject, Background, People, click-to-select).',
      '<strong>Live Mask Overlay (M)</strong> — Inspect feathering and opacity on-canvas; hold ⌥ to erase or exclude with zero lag.',
    ],
    chips: ['CIRAWFilter v9', 'Vision AI Masks', 'Control Points', 'Edge-Preserving HDR'],
  },
  color: {
    src: './screenshots/develop-color.webp',
    alt: 'Mirume Advanced Color tab with 3-Way Color Balance wheels, Color Editor, and Black & White tools',
    title: 'Precision Color Grading in OKLCh',
    summary:
      'Fused single-pass Metal color pipeline so dragging sliders or color wheels stays fluid at display refresh rates — whether grading a 24 MP RAW still or a 4K LOG clip.',
    bullets: [
      '<strong>3-Way Color Balance</strong> — Independent Shadows, Midtones, and Highlights hue wheels with curved lightness arcs, plus a Master wheel.',
      '<strong>Color Editor</strong> — Basic 8-band hue/saturation/lightness, Advanced custom color ranges, and dedicated Skin Tone uniformity controls.',
      '<strong>Black & White Mixer</strong> — Per-color spectral sensitivity, classic optical color filters (red, orange, yellow, green, blue), and Split Toning.',
    ],
    chips: ['3-Way Wheels', 'OKLCh Color Editor', 'Skin Tone Uniformity', 'Split Tone'],
  },
  geometry: {
    src: './screenshots/develop-geometry.webp',
    alt: 'Mirume Crop & Rotation tab with aspect presets, Keystone Guides, and Lens Correction',
    title: 'Optics, Crop & Architectural Keystone',
    summary:
      'Fix horizons, converging verticals, and lens aberrations cleanly in pre-crop normalized coordinates so your masks stay locked to the picture.',
    bullets: [
      '<strong>Crop & Auto Straighten</strong> — Preset ratios (Original, 1:1, 4:5, 5:4, 3:4, 4:3, 3:2, 2:3, 16:9, 9:16), orientation flip, and Vision horizon auto-straighten.',
      '<strong>Keystone Guides</strong> — Place visual guide lines directly on architectural edges or adjust Vertical, Horizontal, and Aspect manually.',
      '<strong>Lens Correction</strong> — Camera-profile vendor correction plus manual Distortion, Red/Cyan & Blue/Yellow Chromatic Aberration, and Light Falloff.',
    ],
    chips: ['Vision Horizon', 'Keystone Homography', 'Chromatic Aberration', 'Light Falloff'],
  },
  detail: {
    src: './screenshots/develop-detail.webp',
    alt: 'Mirume Detail tab with Sharpening, Noise Reduction, procedural Film Grain, Moire, and Purple Fringing',
    title: 'Detail, Texture & Organic Film Grain',
    summary:
      'Fine-tune optical crispness and analog texture at 100% loupe magnification — with interactive Focus Peaking (P) and an on-panel 100% Loupe.',
    bullets: [
      '<strong>Luminance Sharpening</strong> — Amount, Radius, Threshold, and Halo Suppression tuned in source pixels so fit and 100% match.',
      '<strong>Noise Reduction</strong> — Separate Luminance, Color, and Details recovery for clean high-ISO RAW files.',
      '<strong>Procedural Film Grain & Optics</strong> — Image-space seeded Fine, Silver, and Soft grain with Impact & Granularity, plus Moiré and Purple Fringing suppression.',
    ],
    chips: ['Halo Suppression', 'Procedural Grain', 'Focus Peaking (P)', 'Purple Defringe'],
  },
  portrait: {
    src: './screenshots/develop-portrait.webp',
    alt: 'Mirume Portrait tab with Find Faces detection and frequency-separated Heal Layer',
    title: 'Portrait Retouch & Frequency-Separated Heal',
    summary:
      'Non-destructive portrait tools powered by on-device Vision face landmarks and frequency-separated healing layers — never flattening skin texture.',
    bullets: [
      '<strong>Automatic Face Detection</strong> — Find Faces locates subjects on-device and updates cleanly whenever you adjust crop or lens geometry.',
      '<strong>Heal & Clone Layers</strong> — Remove sensor dust, stray distractions, and skin blemishes using feathered frequency-separated patch blends.',
      '<strong>Natural Skin Controls</strong> — Pair portrait layers with Color Editor Skin Tone uniformity and Soft Portrait monochrome styles.',
    ],
    chips: ['On-Device Vision', 'Heal & Clone', 'Frequency Separation', '100% Local'],
  },
};

// ============================================================================
// Data: Keyboard Shortcuts (directly from KeyboardShortcutsView.swift)
// ============================================================================
const SHORTCUT_CATEGORIES = {
  culling: [
    { action: 'Previous / Next Photo', keys: ['←', '→', 'Space'], sep: '/' },
    { action: 'Previous / Next Day', keys: ['⌥↑', '⌥↓'], sep: '/' },
    { action: 'Rate 1 to 5 Stars', keys: ['1–5'] },
    { action: 'Unrate', keys: ['0', 'U'], sep: '/' },
    { action: 'Reject', keys: ['X'] },
    { action: 'Raise Rating', keys: ['↑'] },
    { action: 'Switch RAW/JPG or LOG/709', keys: ['↓'] },
    { action: 'Zoom Fit ↔ 100%', keys: ['Z'] },
    { action: 'Create Virtual Copy', keys: ["⌘'"] },
    { action: 'Close Viewer', keys: ['Esc'] },
  ],
  editing: [
    { action: 'Before / After Toggle', keys: ['\\'] },
    { action: 'Cycle Split / Wipe Compare', keys: ['Y', '⌘Y'], sep: '/' },
    { action: 'Crop on Picture', keys: ['C'] },
    { action: 'Exposure Clipping Warning', keys: ['W'] },
    { action: 'Focus Peaking Overlay', keys: ['P'] },
    { action: 'Show Mask (active layer)', keys: ['M'] },
    { action: 'Brush Smaller / Larger', keys: ['[', ']'], sep: '/' },
    { action: 'Fine Slider Adjust / Nudge', keys: ['⌥-drag', '⌥-scroll'], sep: '/' },
    { action: 'Reset Slider', keys: ['Double-click'] },
    { action: 'Copy / Paste / Selective Paste', keys: ['⇧⌘C', '⇧⌘V', '⌥⇧⌘V'], sep: '/' },
    { action: 'Toggle Edit Face', keys: ['E'] },
    { action: 'Export Still or Video…', keys: ['⌘E'] },
  ],
  video: [
    { action: 'Play / Pause Clip', keys: ['Space'] },
    { action: 'Shuttle Reverse / Pause / Forward', keys: ['J', 'K', 'L'], sep: '/' },
    { action: 'Skip Back / Forward', keys: [',', '.', '⌘←', '⌘→'], sep: '/' },
    { action: 'Step 1 Frame Back / Forward', keys: ['<', '>'], sep: '/' },
    { action: 'Mute / Unmute Audio', keys: ['M'] },
    { action: 'Switch LOG / Rec.709 View Assist', keys: ['↓'] },
  ],
  tabs: [
    { action: 'New Tab', keys: ['⌘T'] },
    { action: 'Reopen Closed Tab', keys: ['⇧⌘T'] },
    { action: 'Close Tab / Window', keys: ['⌘W', '⇧⌘W'], sep: '/' },
    { action: 'Next / Previous Tab', keys: ['⌃Tab', '⌃⇧Tab'], sep: '/' },
    { action: 'Select Tab 1–9', keys: ['⌘1–9'] },
    { action: 'Split Pane Right', keys: ['⌘\\'] },
    { action: 'Split Pane Down', keys: ['⇧⌘\\'] },
    { action: 'Focus Adjacent Pane', keys: ['⌥⌘←', '⌥⌘→', '⌥⌘↑', '⌥⌘↓'], sep: '/' },
    { action: 'Full-Window Focus Mode', keys: ['⇧F'] },
    { action: 'New Window / New Project', keys: ['⌘N', '⇧⌘N'], sep: '/' },
  ],
  grid: [
    { action: 'Open in Full-Screen Viewer', keys: ['Space', 'Return'], sep: '/' },
    { action: 'Toggle Inspector Panel', keys: ['I', '⌘I'], sep: '/' },
    { action: 'Toggle Edit Panel', keys: ['E'] },
    { action: 'Full Screen Window', keys: ['F'] },
    { action: 'Search by Filename', keys: ['⌘F'] },
    { action: 'Write Photo Note', keys: ['T'] },
    { action: 'Before / After on Selected Tiles', keys: ['\\'] },
    { action: 'Move to Bin', keys: ['⌫'] },
    { action: 'Remove from Library', keys: ['⌘⌫'] },
    { action: 'Open Keyboard Shortcuts', keys: ['⌘/', '?'], sep: '/' },
  ],
};

// ============================================================================
// Data: Ansel Adams Zone System Strip
// ============================================================================
const ZONES = [
  { label: '0', range: '0–9%', desc: 'Pure Black — zero shadow detail', bg: '#050506', fg: '#d4d8e2' },
  { label: 'I', range: '9–18%', desc: 'Near Black — slight tonality, no texture', bg: '#16181c', fg: '#d4d8e2' },
  { label: 'II', range: '18–27%', desc: 'Deep Shadows — first hint of texture', bg: '#272a30', fg: '#e2e6ef' },
  { label: 'III', range: '27–36%', desc: 'Dark Shadows — rich dark foliage & texture', bg: '#3b3f47', fg: '#f0f2f7' },
  { label: 'IV', range: '36–45%', desc: 'Open Shadow — shaded skin & dark stone', bg: '#525761', fg: '#ffffff' },
  { label: 'V', range: '45–55%', desc: 'Middle Gray (18%) — anchor exposure tone', bg: '#6e737e', fg: '#ffffff' },
  { label: 'VI', range: '55–64%', desc: 'Light Midtones — sunlit skin & bright foliage', bg: '#8a8f9a', fg: '#0c0e13' },
  { label: 'VII', range: '64–73%', desc: 'High Values — sunlit stone & pale highlights', bg: '#a7acb5', fg: '#0c0e13' },
  { label: 'VIII', range: '73–82%', desc: 'Bright Highlights — textured snow & clouds', bg: '#c5c9d0', fg: '#0c0e13' },
  { label: 'IX', range: '82–91%', desc: 'Near White — glaring light, subtle sheen', bg: '#e1e4e8', fg: '#0c0e13' },
  { label: 'X', range: '91–100%', desc: 'Pure White — specular light sources', bg: '#f7f8fa', fg: '#0c0e13' },
];

// ============================================================================
// Helper: Smooth Image Swap
// ============================================================================
function swapFrameImage(frameEl, imgEl, { src, alt, title }) {
  if (!frameEl || !imgEl) return;
  if (imgEl.getAttribute('src') === src) return;

  frameEl.classList.add('is-switching');
  const preload = new Image();
  preload.onload = () => {
    imgEl.src = src;
    imgEl.alt = alt;
    if (title) frameEl.dataset.lightboxTitle = title;
    frameEl.dataset.lightboxSrc = src;
    frameEl.dataset.lightboxCaption = alt;
    requestAnimationFrame(() => frameEl.classList.remove('is-switching'));
  };
  preload.onerror = () => {
    imgEl.src = src;
    imgEl.alt = alt;
    frameEl.classList.remove('is-switching');
  };
  preload.src = src;
}

// ============================================================================
// Init Hero View Switcher
// ============================================================================
function initHeroSwitcher() {
  const frame = document.getElementById('hero-stage-frame');
  const img = document.getElementById('hero-stage-img');
  const caption = document.getElementById('hero-stage-caption');
  const tabs = document.querySelectorAll('[data-hero-view]');
  if (!frame || !img || !tabs.length) return;

  tabs.forEach((btn) => {
    btn.addEventListener('click', () => {
      const key = btn.dataset.heroView;
      const view = HERO_VIEWS[key];
      if (!view) return;

      tabs.forEach((t) => {
        t.classList.toggle('active', t === btn);
        t.setAttribute('aria-selected', String(t === btn));
      });
      swapFrameImage(frame, img, view);
      if (caption) caption.innerHTML = view.caption;
    });
  });
}

// ============================================================================
// Init Library Showcase Switcher
// ============================================================================
function initLibrarySwitcher() {
  const frame = document.getElementById('library-stage-frame');
  const img = document.getElementById('library-stage-img');
  const triggers = document.querySelectorAll('[data-library-view]');
  if (!frame || !img || !triggers.length) return;

  triggers.forEach((btn) => {
    btn.addEventListener('click', () => {
      const key = btn.dataset.libraryView;
      const view = LIBRARY_VIEWS[key];
      if (!view) return;

      triggers.forEach((t) => {
        t.classList.toggle('active', t === btn);
        t.setAttribute('aria-pressed', String(t === btn));
      });
      swapFrameImage(frame, img, view);
    });
  });
}

// ============================================================================
// Init Develop Darkroom Workbench
// ============================================================================
function initDevelopWorkbench() {
  const frame = document.getElementById('develop-stage-frame');
  const img = document.getElementById('develop-stage-img');
  const titleEl = document.getElementById('develop-title');
  const summaryEl = document.getElementById('develop-summary');
  const bulletsEl = document.getElementById('develop-bullets');
  const chipsEl = document.getElementById('develop-chips');
  const tabs = document.querySelectorAll('[data-develop-tab]');
  if (!frame || !img || !tabs.length) return;

  function renderTab(key) {
    const data = DEVELOP_TABS[key];
    if (!data) return;

    swapFrameImage(frame, img, data);
    if (titleEl) titleEl.textContent = data.title;
    if (summaryEl) summaryEl.textContent = data.summary;
    if (bulletsEl) {
      bulletsEl.innerHTML = data.bullets.map((b) => `<li><span>${b}</span></li>`).join('');
    }
    if (chipsEl) {
      chipsEl.innerHTML = data.chips.map((c) => `<span class="chip">${c}</span>`).join('');
    }
  }

  tabs.forEach((btn) => {
    btn.addEventListener('click', () => {
      tabs.forEach((t) => {
        t.classList.toggle('active', t === btn);
        t.setAttribute('aria-selected', String(t === btn));
      });
      renderTab(btn.dataset.developTab);
    });
  });

  renderTab('color');
}

// ============================================================================
// Init Interactive Zone System Bar
// ============================================================================
function initZoneSystem() {
  const strip = document.getElementById('zone-strip');
  const readout = document.getElementById('zone-readout');
  if (!strip || !readout) return;

  strip.innerHTML = ZONES.map(
    (z, idx) =>
      `<button type="button" class="zone-cell${idx === 5 ? ' active' : ''}" data-zone="${idx}" style="background:${z.bg};color:${z.fg}" aria-label="Zone ${z.label}: ${z.range} — ${z.desc}">${z.label}</button>`
  ).join('');

  const cells = strip.querySelectorAll('.zone-cell');
  function selectZone(index) {
    const z = ZONES[index];
    if (!z) return;
    cells.forEach((c, i) => c.classList.toggle('active', i === index));
    readout.textContent = `Zone ${z.label} (${z.range}) · ${z.desc}`;
  }

  cells.forEach((cell) => {
    const idx = Number(cell.dataset.zone);
    cell.addEventListener('mouseenter', () => selectZone(idx));
    cell.addEventListener('click', () => selectZone(idx));
    cell.addEventListener('focus', () => selectZone(idx));
  });

  selectZone(5);
}

// ============================================================================
// Init Keyboard Shortcuts Explorer
// ============================================================================
function initShortcuts() {
  const grid = document.getElementById('shortcuts-grid');
  const tabs = document.querySelectorAll('[data-shortcut-cat]');
  if (!grid || !tabs.length) return;

  function render(cat) {
    const list = SHORTCUT_CATEGORIES[cat] || [];
    grid.innerHTML = list
      .map((item) => {
        const keyHtml = item.keys
          .map((k, idx) => {
            const sep = idx > 0 && item.sep ? `<span class="shortcut-sep">${item.sep}</span>` : '';
            return `${sep}<kbd>${k}</kbd>`;
          })
          .join('');
        return `
          <div class="shortcut-row">
            <span class="shortcut-action">${item.action}</span>
            <span class="shortcut-keys">${keyHtml}</span>
          </div>
        `;
      })
      .join('');
  }

  tabs.forEach((btn) => {
    btn.addEventListener('click', () => {
      tabs.forEach((t) => {
        t.classList.toggle('active', t === btn);
        t.setAttribute('aria-selected', String(t === btn));
      });
      render(btn.dataset.shortcutCat);
    });
  });

  render('culling');
}

// ============================================================================
// Init Full-Screen Lightbox
// ============================================================================
function initLightbox() {
  const modal = document.getElementById('lightbox');
  const modalImg = document.getElementById('lightbox-img');
  const modalTitle = document.getElementById('lightbox-title');
  const modalCaption = document.getElementById('lightbox-caption');
  const closeBtn = document.getElementById('lightbox-close');
  if (!modal || !modalImg) return;

  function openLightbox(src, title, caption) {
    modalImg.src = src;
    modalImg.alt = caption || title || 'Mirume screenshot';
    if (modalTitle) modalTitle.textContent = title || 'Mirume';
    if (modalCaption) modalCaption.textContent = caption || '';
    modal.classList.add('open');
    modal.setAttribute('aria-hidden', 'false');
    document.body.style.overflow = 'hidden';
    closeBtn?.focus();
  }

  function closeLightbox() {
    modal.classList.remove('open');
    modal.setAttribute('aria-hidden', 'true');
    document.body.style.overflow = '';
  }

  document.querySelectorAll('.js-zoomable').forEach((el) => {
    el.addEventListener('click', () => {
      const img = el.querySelector('img');
      const src = el.dataset.lightboxSrc || img?.getAttribute('src');
      const title = el.dataset.lightboxTitle || img?.getAttribute('title') || 'Mirume';
      const caption = el.dataset.lightboxCaption || img?.getAttribute('alt') || '';
      if (src) openLightbox(src, title, caption);
    });
  });

  closeBtn?.addEventListener('click', closeLightbox);
  modal.addEventListener('click', (e) => {
    if (e.target === modal) closeLightbox();
  });
  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape' && modal.classList.contains('open')) {
      closeLightbox();
    }
  });
}

// ============================================================================
// Init Copy Code Button
// ============================================================================
function initCopyButton() {
  const btn = document.getElementById('copy-build-btn');
  if (!btn) return;
  const cmd = [
    'git clone https://github.com/marcolaux/mirume.git',
    'cd mirume',
    'brew install xcodegen',
    './scripts/build-app.sh',
  ].join('\n');

  btn.addEventListener('click', async () => {
    try {
      await navigator.clipboard.writeText(cmd);
      const original = btn.textContent;
      btn.textContent = 'Copied!';
      setTimeout(() => {
        btn.textContent = original;
      }, 1800);
    } catch {
      btn.textContent = 'Copy manually';
    }
  });
}

// ============================================================================
// Init Scroll Reveals
// ============================================================================
function initReveals() {
  const nodes = document.querySelectorAll('.reveal');
  if (!nodes.length) return;

  if (!('IntersectionObserver' in window) || window.matchMedia('(prefers-reduced-motion: reduce)').matches) {
    nodes.forEach((n) => n.classList.add('is-visible'));
    return;
  }

  const io = new IntersectionObserver(
    (entries) => {
      entries.forEach((entry) => {
        if (entry.isIntersecting) {
          entry.target.classList.add('is-visible');
          io.unobserve(entry.target);
        }
      });
    },
    { threshold: 0.12, rootMargin: '0px 0px -40px 0px' }
  );

  nodes.forEach((n) => io.observe(n));
}

// ============================================================================
// Boot
// ============================================================================
document.addEventListener('DOMContentLoaded', () => {
  initHeroSwitcher();
  initLibrarySwitcher();
  initDevelopWorkbench();
  initZoneSystem();
  initShortcuts();
  initLightbox();
  initCopyButton();
  initReveals();
});
