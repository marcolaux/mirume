import {
  AmbientLight,
  BoxGeometry,
  CylinderGeometry,
  DirectionalLight,
  Group,
  InstancedMesh,
  Mesh,
  MeshStandardMaterial,
  Object3D,
  PerspectiveCamera,
  Scene,
  TorusGeometry,
  WebGLRenderer,
} from 'three';

/**
 * Abstract Three.js machined camera command wheel.
 *
 * Renders an anodized graphite + brushed-brass knurled thumb-wheel with
 * magnetic detent snapping, spring physics, pointer-drag rotation, keyboard
 * support, and on-demand rendering (0% GPU/CPU when settled).
 */
export function createCameraDial({ container, count, initialIndex = 0, onChange }) {
  if (!container) return null;

  const STEP_ANGLE = 0.42; // radians between engraved mode detents
  const DRAG_SENSITIVITY = 0.0115;

  let currentIndex = initialIndex;
  let angle = -initialIndex * STEP_ANGLE;
  let targetAngle = angle;
  let velocity = 0;
  let isDragging = false;
  let dragStartX = 0;
  let dragStartAngle = 0;
  let lastPointerX = 0;
  let dragMoved = false;
  let keyLightTargetX = -2.4;
  let keyLightX = -2.4;
  let rafId = null;
  let lastTime = 0;
  let disposed = false;

  const reducedMotion = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches;

  // Build WebGL scene inside the mount element
  const mount = container.querySelector('.dial-canvas-mount');
  const prevBtn = container.querySelector('[data-dial-prev]');
  const nextBtn = container.querySelector('[data-dial-next]');
  const readoutEl = container.querySelector('[data-dial-readout]');

  let renderer = null;
  let scene = null;
  let camera = null;
  let drum = null;
  let keyLight = null;

  function initWebGL() {
    if (!mount) return false;
    try {
      renderer = new WebGLRenderer({
        antialias: true,
        alpha: true,
        powerPreference: 'high-performance',
      });
    } catch {
      return false;
    }

    renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
    renderer.setClearColor(0x000000, 0);

    const w = mount.clientWidth || 220;
    const h = mount.clientHeight || 46;
    renderer.setSize(w, h, false);
    renderer.domElement.className = 'dial-canvas';
    renderer.domElement.setAttribute('aria-hidden', 'true');
    mount.appendChild(renderer.domElement);

    scene = new Scene();
    camera = new PerspectiveCamera(24, w / h, 0.1, 30);
    camera.position.set(0, 0.42, 4.45);
    camera.lookAt(0, -0.02, 0);

    // Darkroom studio lighting: warm tungsten amber key + twilight plum rim
    const ambient = new AmbientLight(0xe4ddd2, 0.72);
    scene.add(ambient);

    keyLight = new DirectionalLight(0xf3b278, 3.6);
    keyLight.position.set(keyLightX, 2.8, 3.4);
    scene.add(keyLight);

    const rimLight = new DirectionalLight(0x9a75c4, 1.9);
    rimLight.position.set(3.2, -1.6, 2.2);
    scene.add(rimLight);

    const topFill = new DirectionalLight(0xf5efe6, 1.15);
    topFill.position.set(0.2, 3.6, 1.2);
    scene.add(topFill);

    // Wheel assembly: a vertical-axis horizontal command dial tilted slightly
    // toward the viewer, like a Leica/Fujifilm top-plate shutter/mode wheel
    // viewed cleanly from the edge.
    drum = new Group();
    drum.rotation.x = 0.14;
    scene.add(drum);

    const RADIUS = 1.62;
    const HEIGHT = 0.62;

    // 1. Anodized warm-graphite cylindrical body
    const bodyGeo = new CylinderGeometry(RADIUS, RADIUS, HEIGHT, 72, 1, false);
    const bodyMat = new MeshStandardMaterial({
      color: 0x1b1917,
      metalness: 0.78,
      roughness: 0.42,
    });
    const bodyMesh = new Mesh(bodyGeo, bodyMat);
    drum.add(bodyMesh);

    // 2. Machined knurling flutes (InstancedMesh of 64 precision vertical ridges)
    const FLUTES = 64;
    const fluteGeo = new BoxGeometry(0.036, HEIGHT * 0.76, 0.055);
    const fluteMat = new MeshStandardMaterial({
      color: 0x35312d,
      metalness: 0.86,
      roughness: 0.28,
    });
    const flutes = new InstancedMesh(fluteGeo, fluteMat, FLUTES);
    const dummy = new Object3D();
    for (let i = 0; i < FLUTES; i++) {
      const theta = (i / FLUTES) * Math.PI * 2;
      dummy.position.set(Math.sin(theta) * (RADIUS + 0.014), 0, Math.cos(theta) * (RADIUS + 0.014));
      dummy.rotation.set(0, theta, 0);
      dummy.updateMatrix();
      flutes.setMatrixAt(i, dummy.matrix);
    }
    flutes.instanceMatrix.needsUpdate = true;
    drum.add(flutes);

    // 3. Chamfered brushed-brass top and bottom bevel rings
    const ringGeo = new TorusGeometry(RADIUS + 0.008, 0.022, 12, 72);
    const ringMat = new MeshStandardMaterial({
      color: 0xc28a59,
      metalness: 0.9,
      roughness: 0.26,
    });
    const topRing = new Mesh(ringGeo, ringMat);
    topRing.rotation.x = Math.PI / 2;
    topRing.position.y = HEIGHT * 0.47;
    drum.add(topRing);

    const botRing = new Mesh(ringGeo, ringMat);
    botRing.rotation.x = Math.PI / 2;
    botRing.position.y = -HEIGHT * 0.47;
    drum.add(botRing);

    // 4. Engraved luminous detent markers at each mode stop around the front arc
    const markerGeo = new BoxGeometry(0.048, HEIGHT * 0.88, 0.072);
    const markerMat = new MeshStandardMaterial({
      color: 0xf4d8a8,
      emissive: 0xd8925a,
      emissiveIntensity: 0.52,
      metalness: 0.45,
      roughness: 0.2,
    });
    for (let i = 0; i < count; i++) {
      const theta = i * STEP_ANGLE;
      const m = new Mesh(markerGeo, markerMat);
      m.position.set(Math.sin(theta) * (RADIUS + 0.024), 0, Math.cos(theta) * (RADIUS + 0.024));
      m.rotation.y = theta;
      drum.add(m);
    }

    // Subtle secondary quarter-stop engraved ticks between primary detents
    const subGeo = new BoxGeometry(0.022, HEIGHT * 0.36, 0.062);
    const subMat = new MeshStandardMaterial({
      color: 0x7c7369,
      metalness: 0.72,
      roughness: 0.32,
    });
    for (let i = 0; i < count - 1; i++) {
      const theta = (i + 0.5) * STEP_ANGLE;
      const s = new Mesh(subGeo, subMat);
      s.position.set(Math.sin(theta) * (RADIUS + 0.02), HEIGHT * 0.14, Math.cos(theta) * (RADIUS + 0.02));
      s.rotation.y = theta;
      drum.add(s);
    }

    drum.rotation.y = angle;
    renderer.render(scene, camera);

    const ro = new ResizeObserver(() => {
      if (!renderer || !camera || !mount) return;
      const nw = mount.clientWidth || 220;
      const nh = mount.clientHeight || 46;
      camera.aspect = nw / nh;
      camera.updateProjectionMatrix();
      renderer.setSize(nw, nh, false);
      renderOnce();
    });
    ro.observe(mount);

    return true;
  }

  function renderOnce() {
    if (!renderer || !scene || !camera || !drum) return;
    drum.rotation.y = angle;
    if (keyLight) keyLight.position.x = keyLightX;
    renderer.render(scene, camera);
  }

  function tick(now) {
    rafId = null;
    if (disposed) return;

    const dt = lastTime ? Math.min((now - lastTime) / 1000, 0.05) : 0.016;
    lastTime = now;

    let needsMore = false;

    if (!isDragging) {
      if (reducedMotion) {
        angle = targetAngle;
        velocity = 0;
      } else {
        // Tactile mechanical detent spring
        const stiffness = 230;
        const damping = 22;
        const force = (targetAngle - angle) * stiffness;
        velocity = (velocity + force * dt) * Math.max(0, 1 - damping * dt);
        angle += velocity * dt;

        if (Math.abs(targetAngle - angle) > 0.0005 || Math.abs(velocity) > 0.0008) {
          needsMore = true;
        } else {
          angle = targetAngle;
          velocity = 0;
        }
      }
    } else {
      needsMore = true;
    }

    // Smoothly track subtle key-light glint
    const lightDiff = keyLightTargetX - keyLightX;
    if (Math.abs(lightDiff) > 0.005) {
      keyLightX += lightDiff * Math.min(1, dt * 10);
      needsMore = true;
    } else {
      keyLightX = keyLightTargetX;
    }

    renderOnce();

    if (needsMore) {
      rafId = requestAnimationFrame(tick);
    } else {
      lastTime = 0;
    }
  }

  function requestTick() {
    if (!rafId && !disposed) {
      lastTime = 0;
      rafId = requestAnimationFrame(tick);
    }
  }

  function updateReadout() {
    if (readoutEl) {
      const cur = String(currentIndex + 1).padStart(2, '0');
      const tot = String(count).padStart(2, '0');
      readoutEl.textContent = `${cur} / ${tot}`;
    }
    if (prevBtn) prevBtn.disabled = false;
    if (nextBtn) nextBtn.disabled = false;
    if (mount) {
      mount.setAttribute('aria-valuenow', String(currentIndex + 1));
    }
  }

  function setIndex(idx, { notify = false, wrap = false } = {}) {
    const nextIdx = wrap ? ((idx % count) + count) % count : Math.max(0, Math.min(count - 1, idx));
    const changed = nextIdx !== currentIndex;
    currentIndex = nextIdx;
    targetAngle = -currentIndex * STEP_ANGLE;
    updateReadout();
    requestTick();
    if (notify && changed && typeof onChange === 'function') {
      onChange(currentIndex);
    }
  }

  // Pointer drag interaction on the 3D machined wheel
  if (mount) {
    mount.setAttribute('tabindex', '0');
    mount.setAttribute('role', 'slider');
    mount.setAttribute('aria-valuemin', '1');
    mount.setAttribute('aria-valuemax', String(count));
    mount.setAttribute('aria-valuenow', String(currentIndex + 1));

    mount.addEventListener('pointerdown', (e) => {
      if (e.button !== 0) return;
      isDragging = true;
      dragMoved = false;
      dragStartX = e.clientX;
      lastPointerX = e.clientX;
      dragStartAngle = angle;
      velocity = 0;
      mount.classList.add('is-dragging');
      mount.setPointerCapture?.(e.pointerId);
      requestTick();
    });

    mount.addEventListener('pointermove', (e) => {
      const rect = mount.getBoundingClientRect();
      if (rect.width > 0) {
        const norm = ((e.clientX - rect.left) / rect.width) * 2 - 1;
        keyLightTargetX = -1.6 + norm * 2.6;
        requestTick();
      }

      if (!isDragging) return;
      const dx = e.clientX - dragStartX;
      if (Math.abs(dx) > 4) dragMoved = true;

      // Natural camera wheel feel: dragging left advances to next stop (01 -> 02)
      const minAngle = -(count - 1) * STEP_ANGLE - 0.16;
      const maxAngle = 0.16;
      let raw = dragStartAngle + dx * DRAG_SENSITIVITY;
      if (raw < minAngle) raw = minAngle + (raw - minAngle) * 0.25;
      if (raw > maxAngle) raw = maxAngle + (raw - maxAngle) * 0.25;

      const stepDx = e.clientX - lastPointerX;
      velocity = stepDx * 0.18;
      lastPointerX = e.clientX;
      angle = raw;

      const nearest = Math.max(0, Math.min(count - 1, Math.round(-angle / STEP_ANGLE)));
      if (nearest !== currentIndex) {
        currentIndex = nearest;
        targetAngle = -currentIndex * STEP_ANGLE;
        updateReadout();
        if (typeof onChange === 'function') onChange(currentIndex);
      }
    });

    const endDrag = (e) => {
      if (!isDragging) return;
      isDragging = false;
      mount.classList.remove('is-dragging');
      if (e && mount.hasPointerCapture?.(e.pointerId)) {
        mount.releasePointerCapture(e.pointerId);
      }

      // If it was a crisp tap rather than a drag, step left/right by side tapped
      if (!dragMoved && e) {
        const rect = mount.getBoundingClientRect();
        const clickX = e.clientX - rect.left;
        if (clickX < rect.width * 0.42) {
          setIndex(currentIndex - 1, { notify: true, wrap: true });
        } else if (clickX > rect.width * 0.58) {
          setIndex(currentIndex + 1, { notify: true, wrap: true });
        }
      } else {
        targetAngle = -currentIndex * STEP_ANGLE;
      }
      requestTick();
    };

    mount.addEventListener('pointerup', endDrag);
    mount.addEventListener('pointercancel', endDrag);

    mount.addEventListener('pointerleave', () => {
      keyLightTargetX = -2.4;
      requestTick();
    });

    // Horizontal trackpad / shift-wheel support without hijacking normal vertical page scroll
    mount.addEventListener(
      'wheel',
      (e) => {
        if (Math.abs(e.deltaX) > Math.abs(e.deltaY) && Math.abs(e.deltaX) > 12) {
          e.preventDefault();
          setIndex(currentIndex + (e.deltaX > 0 ? 1 : -1), { notify: true, wrap: true });
        }
      },
      { passive: false }
    );

    mount.addEventListener('keydown', (e) => {
      if (e.key === 'ArrowRight' || e.key === 'ArrowUp') {
        e.preventDefault();
        setIndex(currentIndex + 1, { notify: true, wrap: true });
      } else if (e.key === 'ArrowLeft' || e.key === 'ArrowDown') {
        e.preventDefault();
        setIndex(currentIndex - 1, { notify: true, wrap: true });
      } else if (e.key === 'Home') {
        e.preventDefault();
        setIndex(0, { notify: true });
      } else if (e.key === 'End') {
        e.preventDefault();
        setIndex(count - 1, { notify: true });
      }
    });
  }

  prevBtn?.addEventListener('click', () => setIndex(currentIndex - 1, { notify: true, wrap: true }));
  nextBtn?.addEventListener('click', () => setIndex(currentIndex + 1, { notify: true, wrap: true }));

  const webglOk = initWebGL();
  if (!webglOk && mount) {
    mount.classList.add('dial-fallback');
  }
  updateReadout();

  return {
    setIndex(idx) {
      setIndex(idx, { notify: false });
    },
    dispose() {
      disposed = true;
      if (rafId) cancelAnimationFrame(rafId);
      renderer?.dispose();
    },
  };
}
