/**
 * Full-width machined camera mode dial.
 *
 * Renders the upper arc of a circular camera mode dial (inspired by top-plate
 * camera mode wheels like Ricoh GR / Leica / Fujifilm) with:
 *   - Machined knurled rim + engraved degree ticks via crisp inline SVG
 *   - Radial engraved camera-style SVG icons & labels directly on the dial
 *   - Click-any-stop, pointer drag with spring-damper detent snapping,
 *     prev/next steppers, and full keyboard/tablist accessibility
 *   - Zero WebGL / Three.js overhead, retina-sharp on every display
 */

const SVG_NS = 'http://www.w3.org/2000/svg';

/** Crisp 24x24 camera-engraved stroke icons */
export const DIAL_ICONS = {
  // Wipe Compare: split frame with vertical divider & wipe chevrons
  compare: `
    <rect x="3" y="4.5" width="18" height="15" rx="2" />
    <line x1="12" y1="2.5" x2="12" y2="21.5" />
    <path d="M8.5 10l-2 2 2 2" />
    <path d="M15.5 10l2 2-2 2" />
  `,
  // Library Grid: 2x2 contact sheet
  grid: `
    <rect x="3.5" y="4" width="7" height="6.5" rx="1.2" />
    <rect x="13.5" y="4" width="7" height="6.5" rx="1.2" />
    <rect x="3.5" y="13.5" width="7" height="6.5" rx="1.2" />
    <rect x="13.5" y="13.5" width="7" height="6.5" rx="1.2" />
  `,
  // 3-Way Color: triad of color balance wheels
  color: `
    <circle cx="12" cy="8" r="4.2" />
    <circle cx="8.2" cy="14.8" r="4.2" />
    <circle cx="15.8" cy="14.8" r="4.2" />
  `,
  // Film Stocks: 35mm film frame with sprockets
  looks: `
    <rect x="3" y="4.5" width="18" height="15" rx="1.8" />
    <line x1="7" y1="4.5" x2="7" y2="19.5" />
    <line x1="17" y1="4.5" x2="17" y2="19.5" />
    <line x1="3" y1="9.5" x2="7" y2="9.5" />
    <line x1="3" y1="14.5" x2="7" y2="14.5" />
    <line x1="17" y1="9.5" x2="21" y2="9.5" />
    <line x1="17" y1="14.5" x2="21" y2="14.5" />
  `,
  // Easy Mode: clean minimal sliders
  easy: `
    <line x1="4" y1="7.5" x2="20" y2="7.5" />
    <circle cx="9.5" cy="7.5" r="2" fill="currentColor" stroke="none" />
    <line x1="4" y1="12" x2="20" y2="12" />
    <circle cx="15.5" cy="12" r="2" fill="currentColor" stroke="none" />
    <line x1="4" y1="16.5" x2="20" y2="16.5" />
    <circle cx="11" cy="16.5" r="2" fill="currentColor" stroke="none" />
  `,
  // Exposure & Layers: classic camera +/- EV badge
  exposure: `
    <rect x="3.5" y="4" width="17" height="16" rx="2.2" />
    <line x1="17.5" y1="6.5" x2="6.5" y2="17.5" />
    <path d="M7.5 9.5h3.5M9.25 7.75v3.5" />
    <line x1="13" y1="15.5" x2="16.5" y2="15.5" />
  `,
  // Crop & Keystone: classic crop frame marks
  geometry: `
    <path d="M7 3.5v13.5h13.5" />
    <path d="M3.5 7H17v13.5" />
  `,
  // Detail & Grain: crisp sharpness diamond + grain dots
  detail: `
    <path d="M12 3.5l7 8.5-7 8.5-7-8.5z" />
    <circle cx="12" cy="12" r="1.6" fill="currentColor" stroke="none" />
  `,
  // Portrait & Heal: face inside AF viewfinder brackets
  portrait: `
    <path d="M4 8V5.5A1.5 1.5 0 0 1 5.5 4H8" />
    <path d="M16 4h2.5A1.5 1.5 0 0 1 20 5.5V8" />
    <path d="M4 16v2.5A1.5 1.5 0 0 0 5.5 20H8" />
    <path d="M16 20h2.5a1.5 1.5 0 0 0 1.5-1.5V16" />
    <circle cx="12" cy="10" r="2.6" />
    <path d="M7.8 16.5a4.5 4.5 0 0 1 8.4 0" />
  `,
  // Split Panes: side-by-side layout
  splits: `
    <rect x="3" y="4.5" width="18" height="15" rx="2" />
    <line x1="11.5" y1="4.5" x2="11.5" y2="19.5" />
  `,
  // Multi-Tab Splits: 3-pane layout
  tabs: `
    <rect x="3" y="4.5" width="18" height="15" rx="2" />
    <line x1="11.5" y1="4.5" x2="11.5" y2="19.5" />
    <line x1="11.5" y1="12" x2="21" y2="12" />
  `,
  // Multi-Window: dual floating windows
  multi: `
    <rect x="3" y="5" width="11.5" height="9.5" rx="1.6" />
    <path d="M9.5 14.5v2.9A1.6 1.6 0 0 0 11.1 19h8.3a1.6 1.6 0 0 0 1.6-1.6v-6.3a1.6 1.6 0 0 0-1.6-1.6H14.5" />
  `,
  // Focus Mode: clean full-frame viewfinder corners
  focus: `
    <path d="M4 9V5.5A1.5 1.5 0 0 1 5.5 4H9" />
    <path d="M15 4h3.5A1.5 1.5 0 0 1 20 5.5V9" />
    <path d="M4 15v3.5A1.5 1.5 0 0 0 5.5 20H9" />
    <path d="M15 20h3.5a1.5 1.5 0 0 0 1.5-1.5V15" />
    <circle cx="12" cy="12" r="1.5" />
  `,
};

function createSvgEl(tag, attrs = {}) {
  const el = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) {
    el.setAttribute(k, String(v));
  }
  return el;
}

/**
 * Builds the machined knurled circular dial face + degree ticks as crisp SVG.
 * Drawn centered at (R, R) inside a (2R x 2R) viewBox.
 */
function buildDialPlateSvg(radius, count, stepDeg) {
  const size = radius * 2;
  const cx = radius;
  const cy = radius;
  const svg = createSvgEl('svg', {
    class: 'mode-dial-plate-svg',
    viewBox: `0 0 ${size} ${size}`,
    width: size,
    height: size,
    'aria-hidden': 'true',
  });

  // Concentric anodized metal rings
  const defs = createSvgEl('defs');
  const gradId = `dial-face-${Math.random().toString(36).slice(2, 8)}`;
  const grad = createSvgEl('radialGradient', {
    id: gradId,
    cx: '50%',
    cy: '50%',
    r: '50%',
  });
  grad.appendChild(createSvgEl('stop', { offset: '84%', 'stop-color': '#141210' }));
  grad.appendChild(createSvgEl('stop', { offset: '95.5%', 'stop-color': '#1e1b18' }));
  grad.appendChild(createSvgEl('stop', { offset: '98.4%', 'stop-color': '#2b2622' }));
  grad.appendChild(createSvgEl('stop', { offset: '100%', 'stop-color': '#12100e' }));
  defs.appendChild(grad);
  svg.appendChild(defs);

  // Main disc fill
  svg.appendChild(
    createSvgEl('circle', {
      cx,
      cy,
      r: radius - 2,
      fill: `url(#${gradId})`,
      stroke: 'rgba(244, 236, 224, 0.14)',
      'stroke-width': 1.2,
    })
  );

  // Inner chamfered brass hairline ring below the knurling
  const knurlInner = radius - 14;
  svg.appendChild(
    createSvgEl('circle', {
      cx,
      cy,
      r: knurlInner,
      fill: 'none',
      stroke: 'rgba(214, 152, 92, 0.28)',
      'stroke-width': 1,
    })
  );

  // Secondary subtle engraved track ring behind the icons
  svg.appendChild(
    createSvgEl('circle', {
      cx,
      cy,
      r: radius - 96,
      fill: 'none',
      stroke: 'rgba(244, 236, 224, 0.06)',
      'stroke-width': 1,
    })
  );

  // Machined knurling ridges around the top arc (cover plenty of span so edges never run bare)
  const knurlGroup = createSvgEl('g', {
    stroke: 'rgba(244, 236, 224, 0.22)',
    'stroke-width': 1.25,
    'stroke-linecap': 'round',
  });
  const spanDeg = Math.max(54, (count + 4) * stepDeg);
  const knurlStep = 0.52;
  const totalKnurlSteps = Math.ceil((spanDeg * 2) / knurlStep);
  for (let i = 0; i <= totalKnurlSteps; i++) {
    const deg = -spanDeg + i * knurlStep;
    const rad = ((deg - 90) * Math.PI) / 180;
    const r1 = radius - 12;
    const r2 = radius - 3;
    knurlGroup.appendChild(
      createSvgEl('line', {
        x1: (cx + Math.cos(rad) * r1).toFixed(1),
        y1: (cy + Math.sin(rad) * r1).toFixed(1),
        x2: (cx + Math.cos(rad) * r2).toFixed(1),
        y2: (cy + Math.sin(rad) * r2).toFixed(1),
      })
    );
  }
  svg.appendChild(knurlGroup);

  // Engraved vernier degree ticks along the rim between mode stops
  const tickGroup = createSvgEl('g', {
    stroke: 'rgba(244, 236, 224, 0.2)',
    'stroke-width': 1,
    'stroke-linecap': 'round',
  });
  const subPerStep = 4;
  const minStopDeg = -stepDeg * 1.5;
  const maxStopDeg = (count - 1 + 1.5) * stepDeg;
  const tickStep = stepDeg / subPerStep;
  for (let deg = minStopDeg; deg <= maxStopDeg + 0.01; deg += tickStep) {
    const nearestStop = Math.round(deg / stepDeg) * stepDeg;
    const isStop = Math.abs(deg - nearestStop) < 0.08 && nearestStop >= 0 && nearestStop <= (count - 1) * stepDeg;
    if (isStop) continue; // stop buttons render their own active/inactive rim notch
    const isHalf = Math.abs(Math.abs(deg - nearestStop) - stepDeg / 2) < 0.08;
    const rad = ((deg - 90) * Math.PI) / 180;
    const rOuter = knurlInner - 3;
    const rInner = rOuter - (isHalf ? 8 : 4.5);
    tickGroup.appendChild(
      createSvgEl('line', {
        x1: (cx + Math.cos(rad) * rInner).toFixed(1),
        y1: (cy + Math.sin(rad) * rInner).toFixed(1),
        x2: (cx + Math.cos(rad) * rOuter).toFixed(1),
        y2: (cy + Math.sin(rad) * rOuter).toFixed(1),
      })
    );
  }
  svg.appendChild(tickGroup);

  return svg;
}

export function createCameraDial({
  container,
  items,
  initialIndex = 0,
  ariaLabel = 'Mode dial',
  swipeTarget = null,
  onChange,
  onProgress,
}) {
  if (!container || !items?.length) return null;

  const count = items.length;
  const reducedMotion = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;

  // Responsive wheel geometry (large gentle arc on desktop, tighter on mobile)
  function getGeometry() {
    const w = container.clientWidth || window.innerWidth || 1000;
    if (w < 640) {
      return { radius: 880, stepDeg: 9.2 };
    }
    if (w < 960) {
      return { radius: 1320, stepDeg: 7.4 };
    }
    return { radius: 1720, stepDeg: 6.4 };
  }

  let geom = getGeometry();
  let currentIndex = Math.max(0, Math.min(count - 1, initialIndex));
  let angleDeg = -currentIndex * geom.stepDeg;
  let targetAngleDeg = angleDeg;
  let velocity = 0;
  let isDragging = false;
  let pointerCaptured = false;
  let activePointerId = null;
  let dragStartX = 0;
  let dragStartAngle = 0;
  let lastPointerX = 0;
  let dragMoved = false;
  let rafId = null;
  let lastTime = 0;
  let disposed = false;

  const viewport = container.querySelector('.mode-dial-viewport');
  const prevBtn = container.querySelector('[data-dial-prev]');
  const nextBtn = container.querySelector('[data-dial-next]');
  const readoutEl = container.querySelector('[data-dial-readout]');

  if (!viewport) return null;

  // Build rotating wheel element
  const wheelEl = document.createElement('div');
  wheelEl.className = 'mode-dial-wheel';
  wheelEl.setAttribute('role', 'tablist');
  wheelEl.setAttribute('aria-label', ariaLabel);

  let plateSvg = null;
  const stopButtons = [];

  function buildWheelContent() {
    wheelEl.innerHTML = '';
    stopButtons.length = 0;

    const size = geom.radius * 2;
    wheelEl.style.width = `${size}px`;
    wheelEl.style.height = `${size}px`;
    wheelEl.style.marginLeft = `${-geom.radius}px`;

    plateSvg = buildDialPlateSvg(geom.radius, count, geom.stepDeg);
    wheelEl.appendChild(plateSvg);

    items.forEach((item, idx) => {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'mode-dial-stop';
      btn.setAttribute('role', 'tab');
      btn.setAttribute('aria-selected', String(idx === currentIndex));
      btn.dataset.dialIndex = String(idx);
      btn.dataset.dialKey = item.key;

      const stopDeg = idx * geom.stepDeg;
      btn.style.setProperty('--stop-deg', `${stopDeg}deg`);
      btn.style.setProperty('--wheel-r', `${geom.radius}px`);

      const iconPath = DIAL_ICONS[item.icon] || DIAL_ICONS.focus;
      const idxStr = String(idx + 1).padStart(2, '0');

      btn.innerHTML = `
        <span class="mode-dial-notch" aria-hidden="true"></span>
        <span class="mode-dial-icon" aria-hidden="true">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">
            ${iconPath}
          </svg>
        </span>
        <span class="mode-dial-label" ${item.labelI18n ? `data-i18n="${item.labelI18n}"` : ''}>${item.label || ''}</span>
        <span class="mode-dial-idx" aria-hidden="true">${idxStr}</span>
      `;

      btn.addEventListener('click', (e) => {
        if (dragMoved) {
          e.preventDefault();
          return;
        }
        setIndex(idx, { emit: true });
      });

      wheelEl.appendChild(btn);
      stopButtons.push(btn);
    });
  }

  viewport.innerHTML = '';
  viewport.appendChild(wheelEl);
  buildWheelContent();

  function formatReadout(idx) {
    const a = String(idx + 1).padStart(2, '0');
    const b = String(count).padStart(2, '0');
    return `${a} / ${b}`;
  }

  function updateReadout() {
    if (readoutEl) readoutEl.textContent = formatReadout(currentIndex);
    if (prevBtn) prevBtn.disabled = currentIndex === 0;
    if (nextBtn) nextBtn.disabled = currentIndex === count - 1;
    stopButtons.forEach((btn, idx) => {
      const isSelected = idx === currentIndex;
      btn.setAttribute('aria-selected', String(isSelected));
      btn.tabIndex = isSelected ? 0 : -1;
    });
  }

  function applyTransform() {
    wheelEl.style.transform = `rotate(${angleDeg.toFixed(3)}deg)`;
    if (typeof onProgress === 'function') {
      const centerAngle = -currentIndex * geom.stepDeg;
      const offset = (angleDeg - centerAngle) / geom.stepDeg;
      onProgress(offset, isDragging);
    }
  }

  function clampIndex(idx) {
    return Math.max(0, Math.min(count - 1, idx));
  }

  function startLoop() {
    if (rafId !== null || disposed) return;
    lastTime = performance.now();
    rafId = requestAnimationFrame(tick);
  }

  function tick(now) {
    rafId = null;
    if (disposed) return;

    const dt = Math.min((now - lastTime) / 1000, 0.05);
    lastTime = now;

    if (!isDragging) {
      const STIFFNESS = 210;
      const DAMPING = 24;
      const force = (targetAngleDeg - angleDeg) * STIFFNESS;
      velocity += force * dt;
      velocity *= Math.exp(-DAMPING * dt);
      angleDeg += velocity * dt;
    }

    applyTransform();

    const settled =
      !isDragging &&
      Math.abs(targetAngleDeg - angleDeg) < 0.015 &&
      Math.abs(velocity) < 0.03;

    if (settled) {
      angleDeg = targetAngleDeg;
      velocity = 0;
      applyTransform();
      return;
    }

    rafId = requestAnimationFrame(tick);
  }

  function setIndex(idx, { emit = false, immediate = false } = {}) {
    const next = clampIndex(idx);
    const changed = next !== currentIndex;
    currentIndex = next;
    targetAngleDeg = -currentIndex * geom.stepDeg;
    updateReadout();

    if (reducedMotion || immediate) {
      angleDeg = targetAngleDeg;
      velocity = 0;
      applyTransform();
    } else {
      startLoop();
    }

    if (emit && changed && typeof onChange === 'function') {
      onChange(currentIndex);
    }
  }

  function step(delta) {
    const next = clampIndex(currentIndex + delta);
    if (next !== currentIndex) {
      setIndex(next, { emit: true });
    }
  }

  // Pointer drag interaction across the full-width dial
  function pxToDeg(dx) {
    // Arc length s = R * theta(rad) => deg = (dx / R) * (180 / PI)
    return (dx / geom.radius) * (180 / Math.PI) * 1.18;
  }

  function onPointerDown(e) {
    if (e.button !== 0 && e.pointerType === 'mouse') return;
    isDragging = true;
    pointerCaptured = false;
    activePointerId = e.pointerId;
    dragMoved = false;
    dragStartX = e.clientX;
    lastPointerX = e.clientX;
    dragStartAngle = angleDeg;
    velocity = 0;
  }

  function onPointerMove(e) {
    if (!isDragging) return;
    const dxTotal = e.clientX - dragStartX;
    const dxFrame = e.clientX - lastPointerX;
    lastPointerX = e.clientX;

    if (!dragMoved && Math.abs(dxTotal) > 6) {
      dragMoved = true;
      viewport.classList.add('is-dragging');
      try {
        viewport.setPointerCapture(activePointerId);
        pointerCaptured = true;
      } catch {
        // ignore
      }
      startLoop();
    }

    if (!dragMoved) return;

    const minAngle = -(count - 1) * geom.stepDeg;
    const maxAngle = 0;
    let rawAngle = dragStartAngle + pxToDeg(dxTotal);

    // Tactile rubber-band resistance beyond ends
    if (rawAngle > maxAngle) rawAngle = maxAngle + (rawAngle - maxAngle) * 0.25;
    if (rawAngle < minAngle) rawAngle = minAngle + (rawAngle - minAngle) * 0.25;

    angleDeg = rawAngle;
    velocity = pxToDeg(dxFrame) * 32;

    const liveIdx = clampIndex(Math.round(-angleDeg / geom.stepDeg));
    if (liveIdx !== currentIndex) {
      currentIndex = liveIdx;
      updateReadout();
      if (typeof onChange === 'function') onChange(currentIndex);
    }
  }

  function onPointerUp(e) {
    if (!isDragging) return;
    isDragging = false;
    viewport.classList.remove('is-dragging');
    if (pointerCaptured) {
      try {
        viewport.releasePointerCapture(e.pointerId);
      } catch {
        // ignore
      }
      pointerCaptured = false;
    }
    activePointerId = null;

    if (dragMoved) {
      // Subtle flick projection for snappy detent snapping
      const projected = angleDeg + velocity * 0.06;
      const snappedIdx = clampIndex(Math.round(-projected / geom.stepDeg));
      const changed = snappedIdx !== currentIndex;
      currentIndex = snappedIdx;
      targetAngleDeg = -currentIndex * geom.stepDeg;
      updateReadout();
      if (changed && typeof onChange === 'function') {
        onChange(currentIndex);
      }
      startLoop();
      // Reset dragMoved on next tick so subsequent clicks work normally
      setTimeout(() => {
        dragMoved = false;
      }, 0);
    }
  }

  function onKeyDown(e) {
    if (e.key === 'ArrowRight' || e.key === 'ArrowDown') {
      e.preventDefault();
      step(1);
      stopButtons[currentIndex]?.focus();
    } else if (e.key === 'ArrowLeft' || e.key === 'ArrowUp') {
      e.preventDefault();
      step(-1);
      stopButtons[currentIndex]?.focus();
    } else if (e.key === 'Home') {
      e.preventDefault();
      setIndex(0, { emit: true });
      stopButtons[0]?.focus();
    } else if (e.key === 'End') {
      e.preventDefault();
      setIndex(count - 1, { emit: true });
      stopButtons[count - 1]?.focus();
    }
  }

  viewport.addEventListener('pointerdown', onPointerDown);
  viewport.addEventListener('pointermove', onPointerMove);
  viewport.addEventListener('pointerup', onPointerUp);
  viewport.addEventListener('pointercancel', onPointerUp);
  wheelEl.addEventListener('keydown', onKeyDown);

  // Horizontal swipe directly on the linked image frame
  if (swipeTarget) {
    let imgSwiping = false;
    let imgSwipeLocked = false;
    let imgPointerCaptured = false;
    let imgPointerId = null;
    let imgStartX = 0;
    let imgStartY = 0;
    let imgLastX = 0;
    let imgStartAngle = 0;

    function onImgPointerDown(e) {
      if (e.button !== 0 && e.pointerType === 'mouse') return;
      imgSwiping = true;
      imgSwipeLocked = false;
      imgPointerCaptured = false;
      imgPointerId = e.pointerId;
      imgStartX = e.clientX;
      imgStartY = e.clientY;
      imgLastX = e.clientX;
      imgStartAngle = angleDeg;
      velocity = 0;
    }

    function onImgPointerMove(e) {
      if (!imgSwiping) return;
      const dxTotal = e.clientX - imgStartX;
      const dyTotal = e.clientY - imgStartY;
      const dxFrame = e.clientX - imgLastX;
      imgLastX = e.clientX;

      if (!imgSwipeLocked) {
        if (Math.abs(dyTotal) > 10 && Math.abs(dyTotal) > Math.abs(dxTotal)) {
          // Vertical scroll intent — release immediately
          imgSwiping = false;
          return;
        }
        if (Math.abs(dxTotal) > 10 && Math.abs(dxTotal) > Math.abs(dyTotal) * 1.15) {
          imgSwipeLocked = true;
          isDragging = true;
          swipeTarget.classList.add('is-swiping');
          try {
            swipeTarget.setPointerCapture(imgPointerId);
            imgPointerCaptured = true;
          } catch {
            // ignore
          }
          startLoop();
        } else {
          return;
        }
      }

      const minAngle = -(count - 1) * geom.stepDeg;
      const maxAngle = 0;
      let rawAngle = imgStartAngle + pxToDeg(dxTotal * 1.35);

      if (rawAngle > maxAngle) rawAngle = maxAngle + (rawAngle - maxAngle) * 0.25;
      if (rawAngle < minAngle) rawAngle = minAngle + (rawAngle - minAngle) * 0.25;

      angleDeg = rawAngle;
      velocity = pxToDeg(dxFrame * 1.35) * 32;

      const liveIdx = clampIndex(Math.round(-angleDeg / geom.stepDeg));
      if (liveIdx !== currentIndex) {
        currentIndex = liveIdx;
        updateReadout();
        if (typeof onChange === 'function') onChange(currentIndex);
      }
    }

    function onImgPointerUp(e) {
      if (!imgSwiping) return;
      imgSwiping = false;
      swipeTarget.classList.remove('is-swiping');
      if (imgPointerCaptured) {
        try {
          swipeTarget.releasePointerCapture(e.pointerId);
        } catch {
          // ignore
        }
        imgPointerCaptured = false;
      }
      imgPointerId = null;

      if (imgSwipeLocked) {
        isDragging = false;
        swipeTarget.dataset.justSwiped = '1';
        setTimeout(() => {
          delete swipeTarget.dataset.justSwiped;
        }, 60);

        const projected = angleDeg + velocity * 0.08;
        const snappedIdx = clampIndex(Math.round(-projected / geom.stepDeg));
        const changed = snappedIdx !== currentIndex;
        currentIndex = snappedIdx;
        targetAngleDeg = -currentIndex * geom.stepDeg;
        updateReadout();
        if (changed && typeof onChange === 'function') {
          onChange(currentIndex);
        }
        startLoop();
      }
      imgSwipeLocked = false;
    }

    swipeTarget.addEventListener('pointerdown', onImgPointerDown);
    swipeTarget.addEventListener('pointermove', onImgPointerMove);
    swipeTarget.addEventListener('pointerup', onImgPointerUp);
    swipeTarget.addEventListener('pointercancel', onImgPointerUp);
  }

  prevBtn?.addEventListener('click', () => step(-1));
  nextBtn?.addEventListener('click', () => step(1));

  // Responsive rebuild only when breakpoint geometry changes
  const ro = new ResizeObserver(() => {
    if (disposed) return;
    const nextGeom = getGeometry();
    if (nextGeom.radius !== geom.radius || nextGeom.stepDeg !== geom.stepDeg) {
      const savedLabels = stopButtons.map((b) => b.querySelector('.mode-dial-label')?.textContent || '');
      geom = nextGeom;
      buildWheelContent();
      // Preserve currently translated labels
      stopButtons.forEach((b, idx) => {
        const lbl = b.querySelector('.mode-dial-label');
        if (lbl && savedLabels[idx]) lbl.textContent = savedLabels[idx];
      });
      angleDeg = -currentIndex * geom.stepDeg;
      targetAngleDeg = angleDeg;
      velocity = 0;
      updateReadout();
      applyTransform();
    }
  });
  ro.observe(container);

  updateReadout();
  applyTransform();

  return {
    setIndex: (idx) => setIndex(idx, { emit: false }),
    step: (delta) => step(delta),
    getIndex: () => currentIndex,
    count,
    destroy: () => {
      disposed = true;
      if (rafId !== null) cancelAnimationFrame(rafId);
      ro.disconnect();
    },
  };
}
