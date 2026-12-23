// Activity overlay, evaluated in the `bagent-overlay` isolated world of each document. Idempotent:
// re-evaluating it keeps the existing instance. Page scripts cannot see this world's globals, and
// the UI lives in a closed shadow root on an aria-hidden, pointer-events:none host. Only the dock
// takes pointer events, and its Stop calls the `__druzheStop` binding, which exists in this world
// alone; a page can neither reach the button nor fake a trusted click on it.
(() => {
  const KEY = '__bagentOverlay';
  if (globalThis[KEY]) return;
  // Glide time grows with distance so the eye can follow it, within these bounds.
  const GLIDE_MIN = 120;
  const GLIDE_MAX = 320;
  // After the last action the ring and step fade and the cursor dims, so an idle tab looks calm
  // while still showing where Druzhe is.
  const IDLE_MS = 2000;
  // Comet trail: dots that follow the cursor, each a little later and fainter.
  const TRAIL = 4;
  // Druzhe tokens (design/tokens.css): teal is Druzhe, amber means "needs you".
  const TEAL = '15, 118, 110'; // --druzhe-teal-600
  const GLOW = '45, 212, 191'; // --druzhe-teal-400
  const AMBER = '251, 191, 36'; // --druzhe-amber-400
  const CSS = `
    .cursor { position: fixed; left: 0; top: 0; transition-property: transform, opacity;
      transition-timing-function: cubic-bezier(.22, .61, .36, 1), ease; transition-duration: ${GLIDE_MIN}ms, 400ms; }
    .cursor.idle { opacity: .45; }
    /* The cursor floats: a bob and tilt on the inner part only, so the wrapper's translate (where
       a click lands) stays exact. Gliding pauses it. */
    .float { animation: float 2.4s ease-in-out infinite; transform-origin: 3px 2px; }
    .cursor.gliding .float { animation-play-state: paused; }
    .cursor.waiting .arrow { animation: breathe 1.6s ease-in-out infinite; }
    @keyframes float { 0%, 100% { transform: translate(0, 0) rotate(0deg); }
      50% { transform: translate(1px, -4px) rotate(-4deg); } }
    @keyframes breathe { 0%, 100% { filter: drop-shadow(0 2px 4px rgba(0, 0, 0, .35))
        drop-shadow(0 0 6px rgba(${AMBER}, .35)); }
      50% { filter: drop-shadow(0 2px 4px rgba(0, 0, 0, .35)) drop-shadow(0 0 16px rgba(${AMBER}, .9)); } }
    .arrow { display: block; width: 30px; height: 30px; transform-origin: 3px 2px;
      transition: transform 120ms ease; filter: drop-shadow(0 2px 4px rgba(0, 0, 0, .35))
        drop-shadow(0 0 10px rgba(${GLOW}, .5)); }
    .arrow.press { transform: scale(.82); }
    .trail { position: fixed; left: 0; top: 0; width: 8px; height: 8px; margin: -1px 0 0 -1px;
      border-radius: 50%; background: rgb(${GLOW}); opacity: 0;
      transition-property: transform, opacity; transition-timing-function: cubic-bezier(.22, .61, .36, 1), ease; }
    .ring { position: fixed; left: 0; top: 0; border-radius: 10px; opacity: 0;
      box-shadow: 0 0 0 2px rgba(${GLOW}, .75), 0 0 0 6px rgba(${GLOW}, .18), 0 0 24px 6px rgba(${TEAL}, .25);
      transition: opacity 300ms ease; }
    .ring.on { opacity: 1; animation: ring 600ms ease-out; }
    @keyframes ring { from { box-shadow: 0 0 0 10px rgba(${GLOW}, 0), 0 0 0 18px rgba(${GLOW}, 0), 0 0 24px 6px rgba(${TEAL}, 0); } }
    .ripple { position: fixed; width: 44px; height: 44px; margin: -22px 0 0 -22px; border-radius: 50%;
      border: 2px solid rgba(${GLOW}, .9); background: rgba(${GLOW}, .14);
      animation: ripple 550ms ease-out forwards; }
    @keyframes ripple { from { transform: scale(.3); opacity: 1; } to { transform: scale(1.5); opacity: 0; } }
    .dock { position: fixed; right: 16px; bottom: 16px; display: flex; align-items: center; gap: 10px;
      max-width: min(70vw, 360px); padding: 8px 8px 8px 12px; border-radius: 14px;
      background: rgba(11, 21, 20, .92); color: #F7FBFA; pointer-events: auto;
      font: 500 12px/1.35 "Inter", system-ui, -apple-system, "Segoe UI", sans-serif;
      box-shadow: 0 8px 28px rgba(11, 21, 20, .28), 0 1px 3px rgba(11, 21, 20, .2),
        inset 0 0 0 1px rgba(${GLOW}, .28); transition: opacity 400ms ease; }
    .dock.left { right: auto; left: 16px; }
    .dock.top { bottom: auto; top: 16px; }
    .dock.idle { opacity: .72; }
    .dock.waiting { box-shadow: 0 8px 28px rgba(11, 21, 20, .28), inset 0 0 0 1px rgba(${AMBER}, .6); }
    .dot { flex: none; width: 8px; height: 8px; border-radius: 50%; background: rgb(${GLOW});
      box-shadow: 0 0 0 3px rgba(${GLOW}, .2); }
    .dock:not(.idle) .dot { animation: pulse 1.4s ease-in-out infinite; }
    .dock.waiting .dot { background: rgb(${AMBER}); box-shadow: 0 0 0 3px rgba(${AMBER}, .25); }
    @keyframes pulse { 50% { box-shadow: 0 0 0 6px rgba(${GLOW}, 0); } }
    .text { min-width: 0; }
    .status { font-weight: 600; color: rgb(${GLOW}); white-space: nowrap; }
    .dock.waiting .status { color: rgb(${AMBER}); }
    .step { color: rgba(247, 251, 250, .78); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
    .step:empty { display: none; }
    .stop { flex: none; margin-left: 2px; padding: 5px 10px; border: 0; border-radius: 9px; cursor: pointer;
      background: rgba(239, 68, 68, .16); color: #FCA5A5; font: 600 12px/1.2 inherit; font-family: inherit; }
    .stop:hover { background: rgba(239, 68, 68, .3); color: #fff; }
    .stop:disabled { opacity: .5; cursor: default; }
    @media (prefers-reduced-motion: reduce) {
      * { transition: none !important; animation: none !important; }
      .trail { display: none; }
    }`;
  const ARROW = '<svg class="arrow" viewBox="0 0 30 30"><path d="M3 2l22 12.5-10 2.3L9.6 27z" ' +
    `fill="rgb(${TEAL})" stroke="#fff" stroke-width="2" stroke-linejoin="round"/></svg>`;

  const host = document.createElement('bagent-overlay');
  host.setAttribute('aria-hidden', 'true');
  host.setAttribute('role', 'presentation');
  host.style.cssText = 'all: initial !important; position: fixed !important; inset: 0 !important; ' +
    'display: block !important; pointer-events: none !important; z-index: 2147483647 !important;';
  const root = host.attachShadow({ mode: 'closed' });
  root.innerHTML = `<style>${CSS}</style><div class="ring"></div>` +
    '<div class="trail"></div>'.repeat(TRAIL) +
    `<div class="cursor"><div class="float">${ARROW}</div></div>` +
    '<div class="dock idle"><span class="dot"></span><div class="text"><div class="status">Druzhe</div>' +
    '<div class="step"></div></div><button class="stop" type="button">Stop</button></div>';
  const [ring, cursor, arrow, dock, status, step, stop] =
    ['.ring', '.cursor', '.arrow', '.dock', '.status', '.step', '.stop'].map((q) => root.querySelector(q));
  const trail = [...root.querySelectorAll('.trail')];
  const reduced = () => matchMedia('(prefers-reduced-motion: reduce)').matches;
  const s = { cursor: null, down: null, idle: 0, glide: 0, glideEnd: 0, trailEnd: 0, comet: 0, stops: 0 };

  const attach = () => {
    if (!host.isConnected && document.documentElement) document.documentElement.appendChild(host);
  };
  // Where the cursor waits before its first move: a little right of and below the middle, so it
  // is in view and glides to the first target from there.
  const home = () => ({ x: Math.round(innerWidth * 0.6), y: Math.round(innerHeight * 0.62) });
  // Moves `el` to `t` with no transition.
  const jump = (el, t) => {
    el.style.transition = 'none';
    el.style.transform = t;
    void el.offsetWidth;
    el.style.transition = '';
  };
  // Puts the cursor at home at once and fades it in; it floats from then on.
  const appear = () => {
    if (s.cursor) return;
    const h = home();
    cursor.style.transition = 'none';
    cursor.style.opacity = '0';
    moveCursor(h.x, h.y);
    trail.forEach((t) => jump(t, cursor.style.transform));
    void cursor.offsetWidth;
    cursor.style.transition = '';
    requestAnimationFrame(() => { cursor.style.opacity = ''; });
  };
  const moveCursor = (x, y) => {
    cursor.style.transform = `translate(${x}px, ${y}px)`;
    s.cursor = { x, y };
  };
  // The trail follows a glide of `ms`, each dot later and fainter, then fades; a jump (0 ms)
  // leaves it hidden where the cursor landed.
  const comet = (ms) => {
    clearTimeout(s.trailEnd);
    s.comet = ms && !reduced() ? TRAIL : 0;
    trail.forEach((t, i) => {
      if (!ms) {
        t.style.opacity = '0';
        jump(t, cursor.style.transform);
        return;
      }
      const k = i + 1;
      t.style.transitionDuration = `${Math.round(ms * (1 + 0.14 * k))}ms, 160ms`;
      t.style.opacity = String(0.55 - 0.11 * i);
      const size = 8 - i * 1.4;
      t.style.width = t.style.height = `${size}px`;
      t.style.transform = cursor.style.transform;
    });
    if (ms) {
      s.trailEnd = setTimeout(() => trail.forEach((t) => { t.style.opacity = '0'; }), ms * (1 + 0.14 * TRAIL));
    }
  };
  // A soft ring around the target, a few pixels out.
  const spotlight = (r) => {
    const pad = 6;
    Object.assign(ring.style, {
      transform: `translate(${Math.round(r.x - pad)}px, ${Math.round(r.y - pad)}px)`,
      width: `${Math.round(r.w + pad * 2)}px`,
      height: `${Math.round(r.h + pad * 2)}px`,
    });
    ring.classList.remove('on');
    void ring.offsetWidth;
    ring.classList.add('on');
  };
  // Keeps the dock off the target, so neither the user's eye nor the click's hit-test lands on it:
  // bottom right, else bottom left, else top right.
  const dodge = (r) => {
    const m = 12;
    const hits = () => {
      const d = dock.getBoundingClientRect();
      return r.x < d.right + m && r.x + r.w > d.left - m && r.y < d.bottom + m && r.y + r.h > d.top - m;
    };
    for (const [left, top] of [[false, false], [true, false], [false, true], [true, true]]) {
      dock.classList.toggle('left', left);
      dock.classList.toggle('top', top);
      if (!hits()) return;
    }
  };
  const setStatus = (word, text) => {
    status.textContent = word ? `Druzhe · ${word}` : 'Druzhe';
    step.textContent = text || '';
    step.title = text || '';
  };
  // Working: the dock shows the step; once nothing happened for IDLE_MS, the step and ring fade
  // and the cursor dims.
  const busy = (text) => {
    cursor.classList.remove('idle');
    dock.classList.remove('idle');
    stop.disabled = false;
    setStatus('working', text);
    clearTimeout(s.idle);
    s.idle = setTimeout(() => {
      cursor.classList.add('idle');
      dock.classList.add('idle');
      ring.classList.remove('on');
      setStatus('', '');
    }, IDLE_MS);
  };
  // Where the cursor is drawn right now (mid-glide too), for checks at mousedown.
  const drawn = () => {
    const m = new DOMMatrixReadOnly(getComputedStyle(cursor).transform);
    return { x: m.m41, y: m.m42 };
  };

  const off = new AbortController();
  addEventListener('pointerdown', () => { s.down = drawn(); }, { capture: true, signal: off.signal });
  // Only a real click reaches the daemon: page scripts can't reach this closed root, and a
  // synthetic event is not trusted.
  stop.addEventListener('click', (e) => {
    if (!e.isTrusted || typeof globalThis.__druzheStop !== 'function') return;
    s.stops += 1;
    globalThis.__druzheStop('stop');
    stop.disabled = true;
    clearTimeout(s.idle);
    setStatus('stopping', '');
  }, { signal: off.signal });
  const show = () => { attach(); appear(); };
  if (document.documentElement) show();
  else document.addEventListener('readystatechange', show, { once: true });

  globalThis[KEY] = {
    // Glides the cursor to the center of `r` (viewport rect), rings the target and returns how
    // long the glide takes in ms.
    point(r, text) {
      attach();
      busy(text);
      dodge(r);
      spotlight(r);
      const x = Math.round(r.x + r.w / 2);
      const y = Math.round(r.y + r.h / 2);
      appear();
      const dist = Math.hypot(x - s.cursor.x, y - s.cursor.y);
      if (dist === 0 || reduced()) {
        moveCursor(x, y);
        comet(0);
        s.glide = 0;
        return 0;
      }
      const ms = Math.round(Math.min(GLIDE_MAX, Math.max(GLIDE_MIN, GLIDE_MIN + dist * 0.25)));
      cursor.style.transitionDuration = `${ms}ms, 400ms`;
      cursor.classList.add('gliding');
      clearTimeout(s.glideEnd);
      s.glideEnd = setTimeout(() => cursor.classList.remove('gliding'), ms);
      moveCursor(x, y);
      comet(ms);
      s.glide = ms;
      return ms;
    },
    // Ends a glide where it was headed: a busy machine can paint the transition late, and the
    // click must land under the drawn cursor.
    land() {
      if (!s.cursor) return;
      clearTimeout(s.glideEnd);
      cursor.classList.remove('gliding');
      cursor.style.transition = 'none';
      moveCursor(s.cursor.x, s.cursor.y);
      void cursor.offsetWidth;
      cursor.style.transition = '';
    },
    say(text) {
      attach();
      busy(text);
    },
    // Waiting for the user (an approval, a CAPTCHA): amber dock and a breathing cursor, the
    // step stays until cleared.
    waiting(text) {
      attach();
      appear();
      clearTimeout(s.idle);
      cursor.classList.remove('idle');
      cursor.classList.toggle('waiting', !!text);
      dock.classList.toggle('waiting', !!text);
      dock.classList.toggle('idle', !text);
      setStatus(text ? 'needs you' : '', text || '');
    },
    ripple() {
      if (!s.cursor) return;
      arrow.classList.add('press');
      setTimeout(() => arrow.classList.remove('press'), 140);
      const r = document.createElement('div');
      r.className = 'ripple';
      Object.assign(r.style, { left: `${s.cursor.x}px`, top: `${s.cursor.y}px` });
      root.appendChild(r);
      setTimeout(() => r.remove(), reduced() ? 150 : 550);
    },
    // The user pressed Stop (here or in the side panel) and Druzhe has stopped: say so, then
    // calm down like an idle dock. The next action brings it back to work.
    stopped() {
      stop.disabled = true;
      clearTimeout(s.idle);
      cursor.classList.add('idle');
      ring.classList.remove('on');
      setStatus('stopped', '');
      s.idle = setTimeout(() => {
        dock.classList.add('idle');
        setStatus('', '');
      }, IDLE_MS);
    },
    remove() {
      off.abort();
      clearTimeout(s.idle);
      clearTimeout(s.trailEnd);
      host.remove();
      delete globalThis[KEY];
    },
    state() {
      const d = dock.getBoundingClientRect();
      const box = (el) => { const b = el.getBoundingClientRect(); return { x: b.x, y: b.y, w: b.width, h: b.height }; };
      return {
        attached: host.isConnected,
        working: !dock.classList.contains('idle') && !dock.classList.contains('waiting'),
        cursor: s.cursor,
        down: s.down,
        // How long the last move glided (ms); 0 when it jumped.
        glide: s.glide,
        floating: !reduced() && getComputedStyle(root.querySelector('.float')).animationName === 'float',
        waiting: cursor.classList.contains('waiting'),
        caption: step.textContent,
        dock: {
          status: status.textContent,
          rect: { x: d.x, y: d.y, w: d.width, h: d.height },
          stop: !stop.disabled && getComputedStyle(dock).pointerEvents === 'auto',
          stopAt: (({ x, y, width, height }) => ({ x: x + width / 2, y: y + height / 2 }))(stop.getBoundingClientRect()),
          color: getComputedStyle(dock.querySelector('.dot')).backgroundColor,
        },
        ring: ring.classList.contains('on') ? box(ring) : null,
        // Trail dots that followed the last move; 0 when it jumped.
        trail: s.comet,
        stops: s.stops,
        // Nothing frames the page: no border glow, no bottom bar.
        frame: !!root.querySelector('.border, .chip'),
      };
    },
  };
})();
