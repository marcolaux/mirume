import './styles/site.css';
import { COPY } from './i18n.js';
import { createCameraDial } from './dial.js';
import { initLayersDemo } from './layers-demo.js';

// ============================================================================
// Ordered Keys & Static Screenshot Registry
// ============================================================================
const HERO_KEYS = ['easy', 'compare', 'grid', 'color', 'looks'];
const DEVELOP_KEYS = ['easy', 'color', 'exposure', 'geometry', 'detail', 'portrait'];
const WORKSPACE_KEYS = ['splits', 'tabs', 'multi', 'focus'];
const SHORTCUT_KEYS = ['culling', 'editing', 'video', 'tabs', 'grid'];

const HERO_IMAGES = {
  compare: {
    src: './screenshots/compare-wipe.webp',
    alt: 'Mirume Wipe Compare showing the original RAW against Kodak Gold 200 film simulation',
  },
  grid: {
    src: './screenshots/library-grid.webp',
    alt: 'Mirume Library Grid browsing an 85,000+ item NAS & Immich library with Inspector',
  },
  color: {
    src: './screenshots/develop-color.webp',
    alt: 'Mirume 3-Way Color Balance wheels, Color Editor, and Black & White mixer',
  },
  looks: {
    src: './screenshots/develop-looks.webp',
    alt: 'Mirume Film Stocks panel with 20 film simulations, custom LUTs, and Match a Look',
  },
  easy: {
    src: './screenshots/develop-easy.webp',
    alt: 'Mirume Easy Mode with single-column essentials, Zone System histogram, and live film previews',
  },
};

const DEVELOP_IMAGES = {
  color: {
    src: './screenshots/develop-color.webp',
    alt: 'Mirume 3-Way Color Balance wheels, Color Editor, and Black & White tools',
  },
  exposure: {
    src: './screenshots/develop-exposure.webp',
    alt: 'Mirume Exposure & Tone tools with White Balance, HDR, Adaptive Tone, Levels, and Layers & Masks',
  },
  easy: {
    src: './screenshots/develop-easy.webp',
    alt: 'Mirume Easy Mode showing Film Looks, Match a Look, Light, Color, Effects, and Crop',
  },
  geometry: {
    src: './screenshots/develop-geometry.webp',
    alt: 'Mirume Crop & Rotation tools with aspect presets, Keystone Guides, and Lens Correction',
  },
  detail: {
    src: './screenshots/develop-detail.webp',
    alt: 'Mirume Detail tools with Sharpening, Noise Reduction, Film Grain, Moire, and Purple Fringing',
  },
  portrait: {
    src: './screenshots/develop-portrait.webp',
    alt: 'Mirume Portrait tools with Find Faces detection and Heal & Clone layers',
  },
};

const WORKSPACE_IMAGES = {
  splits: {
    src: './screenshots/workspace-splits.webp',
    alt: 'Mirume split panes showing the Library Grid on the left and a live Develop viewer on the right',
  },
  tabs: {
    src: './screenshots/workspace-tabs.webp',
    alt: 'Mirume multi-tab 3-pane workspace with Viewer on the left, tabbed Grid top-right, and second Viewer bottom-right',
  },
  multi: {
    src: './screenshots/workspace-multiwindow.webp',
    alt: 'Two Mirume windows open side by side for multi-window browsing and grading',
  },
  focus: {
    src: './screenshots/workspace-focus.webp',
    alt: 'Mirume Full-Window Focus Mode with filmstrip and unobstructed photo preview',
  },
};

const ZONE_META = [
  { label: '0', range: '0–9%', bg: '#090808', fg: '#c8c0b4' },
  { label: 'I', range: '9–18%', bg: '#171513', fg: '#d4ccc0' },
  { label: 'II', range: '18–27%', bg: '#272421', fg: '#e2dbd0' },
  { label: 'III', range: '27–36%', bg: '#3b3733', fg: '#efe9df' },
  { label: 'IV', range: '36–45%', bg: '#524d47', fg: '#f6f1e9' },
  { label: 'V', range: '45–55%', bg: '#6e6861', fg: '#faf6ef' },
  { label: 'VI', range: '55–64%', bg: '#8a837b', fg: '#110f0d' },
  { label: 'VII', range: '64–73%', bg: '#a7a096', fg: '#110f0d' },
  { label: 'VIII', range: '73–82%', bg: '#c4bdb3', fg: '#110f0d' },
  { label: 'IX', range: '82–91%', bg: '#e0d9cf', fg: '#110f0d' },
  { label: 'X', range: '91–100%', bg: '#f4eee4', fg: '#110f0d' },
];

const CULL_INITIAL_FRAMES = [
  {
    id: 'sony-a7',
    card: 'SD',
    device: 'Sony A7 III',
    filename: '_DSC5979.ARW',
    kind: 'photo',
    pairBadge: 'RAW+JPG',
    baseSrc: './screenshots/workspace-focus.webp',
    altSrc: './screenshots/develop-looks.webp',
    crop: { cw: 123, cx: 0, cy: -6.8 },
    rating: 3,
    altView: false, // false = RAW, true = JPG
  },
  {
    id: 'sony-fx3',
    card: 'CFx',
    device: 'Sony FX3',
    filename: 'C0142.MP4',
    timecode: '00:14',
    kind: 'video',
    pairBadge: 'S-Log3',
    logName: 'S-Log3',
    baseSrc: './screenshots/develop-looks.webp',
    altSrc: './screenshots/develop-looks.webp',
    crop: { cw: 132, cx: -4, cy: -8.5 },
    rating: 4,
    altView: true, // false = flat LOG, true = Rec.709
  },
  {
    id: 'fuji-xt5',
    card: 'SD',
    device: 'Fujifilm X-T5',
    filename: 'DSCF4108.RAF',
    kind: 'photo',
    pairBadge: 'RAW+JPG',
    baseSrc: './screenshots/develop-easy.webp',
    altSrc: './screenshots/develop-easy.webp',
    crop: { cw: 123, cx: 0, cy: -6.8 },
    useFilterPair: true,
    rating: 0,
    altView: false,
  },
  {
    id: 'dji-mini',
    card: 'µSD',
    device: 'DJI Mini 4',
    filename: 'DJI_0284.MOV',
    timecode: '00:22',
    kind: 'video',
    pairBadge: 'D-Log M',
    logName: 'D-Log M',
    baseSrc: './screenshots/develop-looks.webp',
    altSrc: './screenshots/develop-looks.webp',
    crop: { cw: 158, cx: -14, cy: -10 },
    rating: 2,
    altView: false,
  },
];

// ============================================================================
// State & Three.js Camera Dial Instances
// ============================================================================
let currentLang = detectInitialLang();
let activeHeroView = 'easy';
let activeDevelopTab = 'easy';
let activeWorkspaceView = 'splits';
let activeShortcutCat = 'culling';
let activeZone = 5;
let cullFrames = CULL_INITIAL_FRAMES.map((f) => ({ ...f }));
let activeCullIndex = 0;
let cullImportedCount = null;

let heroDial = null;
let developDial = null;
let workspaceDial = null;
let layersDemo = null;

function detectInitialLang() {
  try {
    const saved = localStorage.getItem('mirume-lang');
    if (saved === 'en' || saved === 'de') return saved;
  } catch {
    // ignore storage errors
  }
  return 'en';
}

function lookup(obj, path) {
  return path.split('.').reduce((acc, part) => (acc && acc[part] !== undefined ? acc[part] : undefined), obj);
}

function t(path) {
  return lookup(COPY[currentLang], path) ?? lookup(COPY.en, path) ?? '';
}

// ============================================================================
// Smooth Directional Image Swap Helper
// ============================================================================
const prefersReducedMotion = () =>
  window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;

function swapFrameImage(frameEl, imgEl, { src, alt, title, direction = 0 }) {
  if (!frameEl || !imgEl) return;
  if (title) frameEl.dataset.lightboxTitle = title;
  frameEl.dataset.lightboxSrc = src;
  frameEl.dataset.lightboxCaption = alt;

  if (imgEl.getAttribute('src') === src && !frameEl.querySelector('.shot-incoming')) {
    imgEl.alt = alt;
    return;
  }

  const token = (frameEl._swapToken = (frameEl._swapToken || 0) + 1);
  const animateSlide = direction !== 0 && !prefersReducedMotion();
  const enterShift = direction > 0 ? '38%' : '-38%';
  const exitShift = direction > 0 ? '-18%' : '18%';

  const incoming = new Image();
  incoming.className = 'shot-incoming';
  incoming.alt = alt;
  incoming.decoding = 'async';
  incoming.src = src;

  const ready =
    typeof incoming.decode === 'function'
      ? incoming.decode().catch(() => {})
      : new Promise((resolve) => {
          if (incoming.complete) resolve();
          else {
            incoming.onload = resolve;
            incoming.onerror = resolve;
          }
        });

  ready.then(() => {
    if (frameEl._swapToken !== token) return;

    // Clean up any previous in-flight overlay or exit animation
    frameEl.querySelectorAll('.shot-incoming').forEach((el) => el.remove());
    imgEl._exitAnim?.cancel();
    imgEl.style.setProperty('--dial-shift', '0px');

    if (!animateSlide || typeof incoming.animate !== 'function') {
      imgEl.src = src;
      imgEl.alt = alt;
      return;
    }

    // Place fully decoded incoming image above the current image (zero dark flash)
    const hint = frameEl.querySelector('.shot-hint');
    if (hint) frameEl.insertBefore(incoming, hint);
    else frameEl.appendChild(incoming);

    const timing = {
      duration: 340,
      easing: 'cubic-bezier(0.22, 1, 0.36, 1)',
      fill: 'forwards',
    };

    imgEl._exitAnim = imgEl.animate(
      [
        { transform: 'translate3d(0, 0, 0) scale(1)', opacity: 1 },
        { transform: `translate3d(${exitShift}, 0, 0) scale(0.985)`, opacity: 0.35 },
      ],
      timing
    );

    const anim = incoming.animate(
      [
        { transform: `translate3d(${enterShift}, 0, 0)`, opacity: 0.25 },
        { transform: 'translate3d(0, 0, 0)', opacity: 1 },
      ],
      timing
    );

    anim.onfinish = () => {
      if (frameEl._swapToken !== token) {
        incoming.remove();
        return;
      }
      imgEl.src = src;
      imgEl.alt = alt;
      imgEl._exitAnim?.cancel();
      incoming.remove();
    };
  });
}

function bindDialImageParallax(imgId) {
  return (offset, dragging) => {
    if (prefersReducedMotion()) return;
    const img = document.getElementById(imgId);
    if (!img) return;
    if (!dragging) {
      img.style.setProperty('--dial-shift', '0px');
      return;
    }
    const clamped = Math.max(-0.6, Math.min(0.6, offset));
    const px = Math.abs(clamped) < 0.006 ? 0 : clamped * 72;
    img.style.setProperty('--dial-shift', `${px.toFixed(1)}px`);
  };
}

// ============================================================================
// Renderers (Hero, Develop, Workspace, Zone System, Shortcuts)
// ============================================================================
function renderHeroView(key, { syncDial = true } = {}) {
  const prevIdx = HERO_KEYS.indexOf(activeHeroView);
  const nextIdx = HERO_KEYS.indexOf(key);
  const direction = Math.sign(nextIdx - prevIdx);
  activeHeroView = key;
  const frame = document.getElementById('hero-stage-frame');
  const img = document.getElementById('hero-stage-img');
  const caption = document.getElementById('hero-stage-caption');
  const media = HERO_IMAGES[key];
  const copy = t(`hero.views.${key}`);
  if (!media || !copy) return;

  swapFrameImage(frame, img, { src: media.src, alt: media.alt, title: copy.title, direction });
  if (caption) caption.innerHTML = copy.caption;

  document.querySelectorAll('[data-hero-view]').forEach((btn) => {
    btn.setAttribute('aria-selected', String(btn.dataset.heroView === key));
  });

  if (syncDial && heroDial) {
    heroDial.setIndex(HERO_KEYS.indexOf(key));
  }
}

function renderDevelopTab(key, { syncDial = true } = {}) {
  const prevIdx = DEVELOP_KEYS.indexOf(activeDevelopTab);
  const nextIdx = DEVELOP_KEYS.indexOf(key);
  const direction = Math.sign(nextIdx - prevIdx);
  activeDevelopTab = key;
  const frame = document.getElementById('develop-stage-frame');
  const img = document.getElementById('develop-stage-img');
  const titleEl = document.getElementById('develop-title');
  const summaryEl = document.getElementById('develop-dial-summary');
  const chipsEl = document.getElementById('develop-chips');
  const pipelineEl = document.getElementById('develop-pipeline-tag');
  const bulletsEl = document.getElementById('develop-bullets');

  const media = DEVELOP_IMAGES[key];
  const data = t(`develop.panels.${key}`);
  if (!media || !data) return;

  swapFrameImage(frame, img, { src: media.src, alt: media.alt, title: data.title, direction });
  if (titleEl) titleEl.textContent = data.title;
  if (summaryEl) summaryEl.textContent = data.summary || '';
  if (chipsEl) chipsEl.textContent = data.chips;
  if (pipelineEl) pipelineEl.textContent = data.pipeline;
  if (bulletsEl) {
    bulletsEl.innerHTML = data.bullets
      .map((b) => `<li><span class="plus" aria-hidden="true">+</span><span>${b}</span></li>`)
      .join('');
  }

  document.querySelectorAll('[data-develop-tab]').forEach((btn) => {
    btn.setAttribute('aria-selected', String(btn.dataset.developTab === key));
  });

  if (syncDial && developDial) {
    developDial.setIndex(DEVELOP_KEYS.indexOf(key));
  }
}

function renderWorkspaceView(key, { syncDial = true } = {}) {
  const prevIdx = WORKSPACE_KEYS.indexOf(activeWorkspaceView);
  const nextIdx = WORKSPACE_KEYS.indexOf(key);
  const direction = Math.sign(nextIdx - prevIdx);
  activeWorkspaceView = key;
  const frame = document.getElementById('workspace-stage-frame');
  const img = document.getElementById('workspace-stage-img');
  const titleEl = document.getElementById('workspace-title');
  const summaryEl = document.getElementById('workspace-dial-summary');
  const chipsEl = document.getElementById('workspace-chips');
  const tagEl = document.getElementById('workspace-shortcut-tag');
  const bulletsEl = document.getElementById('workspace-bullets');
  const media = WORKSPACE_IMAGES[key];
  const data = t(`workspace.panels.${key}`);
  if (!media || !data) return;

  swapFrameImage(frame, img, { src: media.src, alt: media.alt, title: data.title, direction });

  document.querySelectorAll('[data-ws-view]').forEach((btn) => {
    btn.setAttribute('aria-selected', String(btn.dataset.wsView === key));
  });

  if (titleEl) titleEl.textContent = data.title;
  if (summaryEl) summaryEl.textContent = data.summary || '';
  if (chipsEl) chipsEl.textContent = data.chips;
  if (tagEl) tagEl.textContent = data.tag;
  if (bulletsEl) {
    bulletsEl.innerHTML = data.bullets
      .map((b) => `<li><span class="plus" aria-hidden="true">+</span><span>${b}</span></li>`)
      .join('');
  }

  if (syncDial && workspaceDial) {
    workspaceDial.setIndex(WORKSPACE_KEYS.indexOf(key));
  }
}

function renderZoneReadout(index) {
  activeZone = index;
  const readout = document.getElementById('zone-readout');
  const strip = document.getElementById('zone-strip');
  const z = ZONE_META[index];
  const desc = t('film.zones')[index] || '';
  if (!z || !readout) return;

  readout.textContent = `Zone ${z.label} (${z.range}) · ${desc}`;
  if (strip) {
    strip.querySelectorAll('.zone-cell').forEach((cell, idx) => {
      cell.classList.toggle('active', idx === index);
    });
  }
}

function initZoneSystem() {
  const strip = document.getElementById('zone-strip');
  if (!strip) return;

  strip.innerHTML = ZONE_META.map(
    (z, idx) =>
      `<button type="button" class="zone-cell${idx === activeZone ? ' active' : ''}" data-zone="${idx}" style="background:${z.bg};color:${z.fg}" aria-label="Zone ${z.label} (${z.range})">${z.label}</button>`
  ).join('');

  strip.querySelectorAll('.zone-cell').forEach((cell) => {
    const idx = Number(cell.dataset.zone);
    cell.addEventListener('mouseenter', () => renderZoneReadout(idx));
    cell.addEventListener('click', () => renderZoneReadout(idx));
    cell.addEventListener('focus', () => renderZoneReadout(idx));
  });

  renderZoneReadout(activeZone);
}

function renderShortcuts(cat) {
  activeShortcutCat = cat;
  const grid = document.getElementById('shortcuts-grid');
  const list = t(`shortcuts.items.${cat}`) || [];
  if (!grid) return;

  grid.innerHTML = list
    .map(([action, keys, sep]) => {
      const keyHtml = keys
        .map((k, idx) => {
          const divider = idx > 0 && sep ? `<span class="key-sep">${sep}</span>` : '';
          return `${divider}<kbd>${k}</kbd>`;
        })
        .join('');
      return `
        <div class="key-row">
          <span class="key-action">${action}</span>
          <span class="key-combo">${keyHtml}</span>
        </div>
      `;
    })
    .join('');

  document.querySelectorAll('[data-shortcut-cat]').forEach((btn) => {
    btn.setAttribute('aria-selected', String(btn.dataset.shortcutCat === cat));
  });
}

// ============================================================================
// Interactive Four-Key Workflow Cull Deck
// ============================================================================
function flashCullKey(keyName) {
  const btn = document.querySelector(`[data-cull-key="${keyName}"]`);
  if (!btn) return;
  btn.classList.add('is-pressed');
  clearTimeout(btn._pressTimer);
  btn._pressTimer = setTimeout(() => btn.classList.remove('is-pressed'), 140);
}

function getFrameRenditionMeta(frame) {
  if (frame.kind === 'video') {
    if (frame.altView) {
      return {
        label: 'Rec.709',
        short: 'Rec.709',
        note: t('workflow.demo.recNote'),
        enhanced: true,
        filterClass: '',
      };
    }
    return {
      label: frame.logName,
      short: frame.logName,
      note: t('workflow.demo.logNote'),
      enhanced: false,
      filterClass: 'is-flat-log',
    };
  }

  if (frame.altView) {
    return {
      label: t('workflow.demo.jpgState'),
      short: 'JPG',
      note: t('workflow.demo.jpgNote'),
      enhanced: true,
      filterClass: frame.useFilterPair ? 'is-jpg-punch' : '',
    };
  }
  return {
    label: t('workflow.demo.rawState'),
    short: 'RAW',
    note: t('workflow.demo.rawNote'),
    enhanced: false,
    filterClass: frame.useFilterPair ? 'is-raw-neutral' : '',
  };
}

function renderCullDeck() {
  const deck = document.getElementById('cull-deck');
  if (!deck) return;

  const frame = cullFrames[activeCullIndex];
  const rendition = getFrameRenditionMeta(frame);

  // Connected device chips
  const devicesEl = document.getElementById('cull-devices');
  if (devicesEl) {
    devicesEl.innerHTML = cullFrames
      .map(
        (item, idx) => `
          <button
            type="button"
            class="cull-device-chip${idx === activeCullIndex ? ' is-active' : ''}"
            data-cull-select="${idx}"
          >
            <span class="cull-device-dot" aria-hidden="true"></span>
            <span>${item.card} · ${item.device}</span>
          </button>
        `
      )
      .join('');
    devicesEl.querySelectorAll('[data-cull-select]').forEach((btn) => {
      btn.addEventListener('click', () => {
        activeCullIndex = Number(btn.dataset.cullSelect);
        renderCullDeck();
        deck.focus({ preventScroll: true });
      });
    });
  }

  // Loupe image & crop
  const viewport = document.getElementById('cull-viewport');
  const img = document.getElementById('cull-img');
  if (viewport && img) {
    viewport.classList.remove('is-flat-log', 'is-raw-neutral', 'is-jpg-punch');
    if (rendition.filterClass) viewport.classList.add(rendition.filterClass);

    const nextSrc = frame.altView ? frame.altSrc : frame.baseSrc;
    if (img.getAttribute('src') !== nextSrc) {
      img.src = nextSrc;
    }
    img.alt = `${frame.device} ${frame.filename} (${rendition.label})`;
    img.style.setProperty('--cw', String(frame.crop.cw));
    img.style.setProperty('--cx', String(frame.crop.cx));
    img.style.setProperty('--cy', String(frame.crop.cy));
  }

  // Top HUD
  const sourceEl = document.getElementById('cull-source');
  const fileEl = document.getElementById('cull-filename');
  const tcEl = document.getElementById('cull-timecode');
  const rendPill = document.getElementById('cull-rendition-pill');
  const rendLabel = document.getElementById('cull-rendition-label');

  if (sourceEl) sourceEl.textContent = `${frame.card} · ${frame.device}`;
  if (fileEl) fileEl.textContent = frame.filename;
  if (tcEl) {
    if (frame.timecode) {
      tcEl.textContent = `● ${frame.timecode}`;
      tcEl.hidden = false;
    } else {
      tcEl.textContent = '';
      tcEl.hidden = true;
    }
  }
  if (rendLabel) rendLabel.textContent = rendition.label;
  if (rendPill) rendPill.classList.toggle('is-enhanced', rendition.enhanced);

  // Bottom HUD
  const starsEl = document.getElementById('cull-stars');
  if (starsEl) {
    if (frame.rating === 0) {
      starsEl.innerHTML = `<span class="cull-stars-empty">${t('workflow.demo.unrated')}</span>`;
    } else {
      starsEl.innerHTML = Array.from({ length: 5 }, (_, i) =>
        i < frame.rating ? '<span class="star-on">★</span>' : '<span>☆</span>'
      ).join('');
    }
  }

  const noteEl = document.getElementById('cull-rendition-note');
  if (noteEl) noteEl.textContent = rendition.note;

  const counterEl = document.getElementById('cull-counter');
  if (counterEl) {
    counterEl.textContent = `${String(activeCullIndex + 1).padStart(2, '0')} / ${String(cullFrames.length).padStart(2, '0')}`;
  }

  // Down-arrow keycap dynamic label
  const downLabelEl = document.getElementById('cull-down-label');
  if (downLabelEl) {
    downLabelEl.textContent =
      frame.kind === 'video' ? t('workflow.demo.kDownLog') : t('workflow.demo.kDownRaw');
  }

  // Merged session strip
  const stripEl = document.getElementById('cull-strip');
  if (stripEl) {
    stripEl.innerHTML = cullFrames
      .map((item, idx) => {
        const meta = getFrameRenditionMeta(item);
        const stars = item.rating > 0 ? '★'.repeat(item.rating) : '—';
        return `
          <button
            type="button"
            class="cull-item"
            role="option"
            aria-selected="${String(idx === activeCullIndex)}"
            data-cull-row="${idx}"
          >
            <span class="cull-item-type">${item.card}</span>
            <span class="cull-item-meta">
              <span class="cull-item-name">${item.filename}</span>
              <span class="cull-item-sub">${item.device}${item.timecode ? ` · ${item.timecode}` : ''}</span>
            </span>
            <span class="cull-item-right">
              <span class="cull-item-stars">${stars}</span>
              <span class="cull-item-state">${meta.short}</span>
            </span>
          </button>
        `;
      })
      .join('');

    stripEl.querySelectorAll('[data-cull-row]').forEach((row) => {
      row.addEventListener('click', () => {
        activeCullIndex = Number(row.dataset.cullRow);
        renderCullDeck();
        deck.focus({ preventScroll: true });
      });
    });
  }

  // Step 3: Live project import footer
  const keepers = cullFrames.filter((f) => f.rating > 0).length;
  const countEl = document.getElementById('cull-import-count');
  const subEl = document.getElementById('cull-import-sub');
  const importBtn = document.getElementById('cull-import-btn');

  if (countEl && subEl && importBtn) {
    if (cullImportedCount !== null) {
      countEl.textContent = t('workflow.demo.importedTitle').replace('{n}', String(cullImportedCount));
      countEl.classList.add('is-imported');
      subEl.textContent = t('workflow.demo.importedSub');
      importBtn.textContent = t('workflow.demo.resetBtn');
    } else {
      countEl.classList.remove('is-imported');
      if (keepers === 0) {
        countEl.textContent = t('workflow.demo.keepersNone');
        importBtn.textContent = t('workflow.demo.importAllBtn');
      } else {
        countEl.textContent = t('workflow.demo.keepersSome')
          .replace('{n}', String(keepers))
          .replace('{total}', String(cullFrames.length));
        importBtn.textContent = t('workflow.demo.importBtn');
      }
      subEl.textContent = t('workflow.demo.importSub');
    }
  }
}

function handleCullAction(action) {
  const frame = cullFrames[activeCullIndex];
  if (!frame) return;

  if (action === 'left') {
    activeCullIndex = (activeCullIndex - 1 + cullFrames.length) % cullFrames.length;
  } else if (action === 'right') {
    activeCullIndex = (activeCullIndex + 1) % cullFrames.length;
  } else if (action === 'up') {
    frame.rating = frame.rating >= 5 ? 0 : frame.rating + 1;
    cullImportedCount = null;
  } else if (action === 'down') {
    frame.altView = !frame.altView;
  }

  flashCullKey(action);
  renderCullDeck();
}

function initWorkflowDemo() {
  const deck = document.getElementById('cull-deck');
  if (!deck) return;

  deck.querySelectorAll('[data-cull-key]').forEach((btn) => {
    btn.addEventListener('click', () => {
      handleCullAction(btn.dataset.cullKey);
      deck.focus({ preventScroll: true });
    });
  });

  const rendPill = document.getElementById('cull-rendition-pill');
  rendPill?.addEventListener('click', () => {
    handleCullAction('down');
    deck.focus({ preventScroll: true });
  });

  const importBtn = document.getElementById('cull-import-btn');
  importBtn?.addEventListener('click', () => {
    if (cullImportedCount !== null) {
      cullImportedCount = null;
    } else {
      const keepers = cullFrames.filter((f) => f.rating > 0).length;
      cullImportedCount = keepers > 0 ? keepers : cullFrames.length;
    }
    renderCullDeck();
  });

  deck.addEventListener('keydown', (e) => {
    const map = {
      ArrowLeft: 'left',
      ArrowRight: 'right',
      ArrowUp: 'up',
      ArrowDown: 'down',
    };
    const action = map[e.key];
    if (!action) return;
    e.preventDefault();
    handleCullAction(action);
  });

  renderCullDeck();
}

// ============================================================================
// Apply Language Across Static & Dynamic Elements
// ============================================================================
function applyLanguage(lang) {
  currentLang = lang === 'de' ? 'de' : 'en';
  document.documentElement.lang = currentLang;
  document.title = t('meta.title');
  const descMeta = document.querySelector('meta[name="description"]');
  if (descMeta) descMeta.setAttribute('content', t('meta.description'));

  try {
    localStorage.setItem('mirume-lang', currentLang);
  } catch {
    // ignore
  }

  document.querySelectorAll('[data-lang]').forEach((btn) => {
    const isOn = btn.dataset.lang === currentLang;
    btn.classList.toggle('on', isOn);
    btn.setAttribute('aria-pressed', String(isOn));
  });

  document.querySelectorAll('[data-i18n]').forEach((el) => {
    const val = t(el.dataset.i18n);
    if (val) el.textContent = val;
  });

  document.querySelectorAll('[data-i18n-html]').forEach((el) => {
    const val = t(el.dataset.i18nHtml);
    if (val) el.innerHTML = val;
  });

  renderHeroView(activeHeroView, { syncDial: false });
  renderDevelopTab(activeDevelopTab, { syncDial: false });
  renderWorkspaceView(activeWorkspaceView, { syncDial: false });
  renderZoneReadout(activeZone);
  renderShortcuts(activeShortcutCat);
  renderCullDeck();
  layersDemo?.rerender();
}

// ============================================================================
// Lightbox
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
      if (el.dataset.justSwiped === '1') return;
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
// Copy Terminal Build Snippet
// ============================================================================
function initCopyButton() {
  const btn = document.getElementById('copy-build-btn');
  if (!btn) return;
  const cmd = [
    'git clone https://github.com/marcolaux/mirume.git',
    'cd mirume',
    'brew install rust libraw jpeg-turbo',
    './scripts/build-app.sh',
    'cargo test --workspace',
  ].join('\n');

  btn.addEventListener('click', async () => {
    try {
      await navigator.clipboard.writeText(cmd);
      btn.textContent = t('close.copied');
      setTimeout(() => {
        btn.textContent = t('close.copy');
      }, 1600);
    } catch {
      btn.textContent = t('close.copy');
    }
  });
}

// ============================================================================
// Subtle Scroll Reveals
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
    { threshold: 0.1, rootMargin: '0px 0px -30px 0px' }
  );

  nodes.forEach((n) => io.observe(n));
}

// ============================================================================
// Boot
// ============================================================================
document.addEventListener('DOMContentLoaded', () => {
  // Initialize full-width SVG camera mode dials for visual showcases
  heroDial = createCameraDial({
    container: document.getElementById('dial-hero'),
    swipeTarget: document.getElementById('hero-stage-frame'),
    ariaLabel: 'Mirume workspace views',
    items: HERO_KEYS.map((key) => ({
      key,
      icon: key,
      labelI18n: `hero.tabs.${key}`,
      label: t(`hero.tabs.${key}`),
    })),
    initialIndex: 0,
    onChange: (idx) => renderHeroView(HERO_KEYS[idx], { syncDial: false }),
    onProgress: bindDialImageParallax('hero-stage-img'),
  });

  developDial = createCameraDial({
    container: document.getElementById('dial-develop'),
    swipeTarget: document.getElementById('develop-stage-frame'),
    ariaLabel: 'Develop workspaces',
    items: DEVELOP_KEYS.map((key) => ({
      key,
      icon: key,
      labelI18n: `develop.tabs.${key}`,
      label: t(`develop.tabs.${key}`),
    })),
    initialIndex: 0,
    onChange: (idx) => renderDevelopTab(DEVELOP_KEYS[idx], { syncDial: false }),
    onProgress: bindDialImageParallax('develop-stage-img'),
  });

  workspaceDial = createCameraDial({
    container: document.getElementById('dial-workspace'),
    swipeTarget: document.getElementById('workspace-stage-frame'),
    ariaLabel: 'Workspace layouts',
    items: WORKSPACE_KEYS.map((key) => ({
      key,
      icon: key,
      labelI18n: `workspace.tabs.${key}`,
      label: t(`workspace.tabs.${key}`),
    })),
    initialIndex: 0,
    onChange: (idx) => renderWorkspaceView(WORKSPACE_KEYS[idx], { syncDial: false }),
    onProgress: bindDialImageParallax('workspace-stage-img'),
  });

  document.querySelectorAll('[data-lang]').forEach((btn) => {
    btn.addEventListener('click', () => applyLanguage(btn.dataset.lang));
  });

  document.querySelectorAll('[data-hero-view]').forEach((btn) => {
    btn.addEventListener('click', () => renderHeroView(btn.dataset.heroView));
  });

  document.querySelectorAll('[data-develop-tab]').forEach((btn) => {
    btn.addEventListener('click', () => renderDevelopTab(btn.dataset.developTab));
  });

  document.querySelectorAll('[data-ws-view]').forEach((btn) => {
    btn.addEventListener('click', () => renderWorkspaceView(btn.dataset.wsView));
  });

  document.querySelectorAll('[data-shortcut-cat]').forEach((btn) => {
    btn.addEventListener('click', () => renderShortcuts(btn.dataset.shortcutCat));
  });

  initZoneSystem();
  initWorkflowDemo();
  layersDemo = initLayersDemo(t);
  initLightbox();
  initCopyButton();
  initReveals();
  applyLanguage(currentLang);
});
