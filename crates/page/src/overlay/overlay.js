// Activity overlay, evaluated in the `bagent-overlay` isolated world of each document. Idempotent:
// re-evaluating it keeps the existing instance. Page scripts cannot see this world's globals, and
// the UI lives in a closed shadow root on an aria-hidden, pointer-events:none host.
(() => {
  const KEY = '__bagentOverlay';
  if (globalThis[KEY]) return;
  // Glide time grows with distance so the eye can follow it, within these bounds.
  const GLIDE_MIN = 120;
  const GLIDE_MAX = 320;
  // After the last action the glow and caption fade and the cursor dims, so an idle tab looks
  // calm while still showing where Druzhe is.
  const IDLE_MS = 2000;
  const ACCENT = '184, 64, 28'; // Druzhe vermilion #B8401C
  const CSS = `
    .border { position: fixed; inset: 0; opacity: 0; transition: opacity 400ms ease;
      box-shadow: inset 0 0 0 1px rgba(${ACCENT}, .5), inset 0 0 18px 2px rgba(${ACCENT}, .16); }
    .border.on { opacity: 1; }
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
        drop-shadow(0 0 6px rgba(${ACCENT}, .35)); }
      50% { filter: drop-shadow(0 2px 4px rgba(0, 0, 0, .35)) drop-shadow(0 0 16px rgba(${ACCENT}, .85)); } }
    .arrow { display: block; width: 30px; height: 30px; transform-origin: 3px 2px;
      transition: transform 120ms ease; filter: drop-shadow(0 2px 4px rgba(0, 0, 0, .35))
        drop-shadow(0 0 10px rgba(${ACCENT}, .45)); }
    .arrow.press { transform: scale(.82); }
    .tag { position: absolute; left: 24px; top: 26px; padding: 3px 8px; border-radius: 999px;
      background: rgb(${ACCENT}); color: #fff; font: 600 11px/1.3 system-ui, sans-serif;
      white-space: nowrap; box-shadow: 0 1px 3px rgba(0, 0, 0, .3); }
    .ripple { position: fixed; width: 44px; height: 44px; margin: -22px 0 0 -22px; border-radius: 50%;
      border: 2px solid rgba(${ACCENT}, .9); background: rgba(${ACCENT}, .12);
      animation: ripple 550ms ease-out forwards; }
    .chip { position: fixed; left: 50%; bottom: 16px; transform: translateX(-50%); display: none;
      max-width: min(60vw, 480px); padding: 6px 12px; border-radius: 999px;
      background: rgba(28, 25, 23, .88); color: #fff; font: 500 12px/1.4 system-ui, sans-serif;
      white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
    @keyframes ripple { from { transform: scale(.3); opacity: 1; } to { transform: scale(1.5); opacity: 0; } }
    @media (prefers-reduced-motion: reduce) {
      * { transition: none !important; animation: none !important; }
    }`;
  const ARROW = '<svg class="arrow" viewBox="0 0 30 30"><path d="M3 2l22 12.5-10 2.3L9.6 27z" ' +
    `fill="rgb(${ACCENT})" stroke="#fff" stroke-width="2" stroke-linejoin="round"/></svg>`;

  const host = document.createElement('bagent-overlay');
  host.setAttribute('aria-hidden', 'true');
  host.setAttribute('role', 'presentation');
  host.style.cssText = 'all: initial !important; position: fixed !important; inset: 0 !important; ' +
    'display: block !important; pointer-events: none !important; z-index: 2147483647 !important;';
  const root = host.attachShadow({ mode: 'closed' });
  root.innerHTML = `<style>${CSS}</style><div class="border"></div>` +
    `<div class="cursor"><div class="float">${ARROW}<span class="tag">Druzhe</span></div></div>` +
    `<div class="chip"></div>`;
  const [border, cursor, arrow, tag, chip] = ['.border', '.cursor', '.arrow', '.tag', '.chip']
    .map((s) => root.querySelector(s));
  const reduced = () => matchMedia('(prefers-reduced-motion: reduce)').matches;
  const s = { cursor: null, down: null, idle: 0, glide: 0, glideEnd: 0 };

  const attach = () => {
    if (!host.isConnected && document.documentElement) document.documentElement.appendChild(host);
  };
  // Where the cursor waits before its first move: a little right of and below the middle, so it
  // is in view and glides to the first target from there.
  const home = () => ({ x: Math.round(innerWidth * 0.6), y: Math.round(innerHeight * 0.62) });
  // Puts the cursor at home at once and fades it in; it floats from then on.
  const appear = () => {
    if (s.cursor) return;
    const h = home();
    cursor.style.transition = 'none';
    cursor.style.opacity = '0';
    moveCursor(h.x, h.y);
    void cursor.offsetWidth;
    cursor.style.transition = '';
    requestAnimationFrame(() => { cursor.style.opacity = ''; });
  };
  const moveCursor = (x, y) => {
    cursor.style.transform = `translate(${x}px, ${y}px)`;
    s.cursor = { x, y };
  };
  const say = (text) => {
    chip.textContent = text || '';
    chip.style.display = text ? 'block' : 'none';
    tag.textContent = /^Typing/.test(text || '') ? 'Druzhe · typing…' : 'Druzhe';
  };
  // Shows the glow while acting; once nothing happened for IDLE_MS, hides it and the caption and
  // dims the cursor.
  const busy = () => {
    border.classList.add('on');
    cursor.classList.remove('idle');
    clearTimeout(s.idle);
    s.idle = setTimeout(() => {
      border.classList.remove('on');
      cursor.classList.add('idle');
      say('');
    }, IDLE_MS);
  };
  // Where the cursor is drawn right now (mid-glide too), for checks at mousedown.
  const drawn = () => {
    const m = new DOMMatrixReadOnly(getComputedStyle(cursor).transform);
    return { x: m.m41, y: m.m42 };
  };

  const off = new AbortController();
  addEventListener('pointerdown', () => { s.down = drawn(); }, { capture: true, signal: off.signal });
  const show = () => { attach(); appear(); };
  if (document.documentElement) show();
  else document.addEventListener('readystatechange', show, { once: true });

  globalThis[KEY] = {
    // Glides the cursor to the center of `r` (viewport rect) and returns how long the glide
    // takes in ms. The element itself is not marked: the cursor and caption say what happens.
    point(r, text) {
      attach();
      busy();
      say(text);
      const x = Math.round(r.x + r.w / 2);
      const y = Math.round(r.y + r.h / 2);
      appear();
      const dist = Math.hypot(x - s.cursor.x, y - s.cursor.y);
      if (dist === 0 || reduced()) {
        moveCursor(x, y);
        s.glide = 0;
        return 0;
      }
      const ms = Math.round(Math.min(GLIDE_MAX, Math.max(GLIDE_MIN, GLIDE_MIN + dist * 0.25)));
      cursor.style.transitionDuration = `${ms}ms, 400ms`;
      cursor.classList.add('gliding');
      clearTimeout(s.glideEnd);
      s.glideEnd = setTimeout(() => cursor.classList.remove('gliding'), ms);
      moveCursor(x, y);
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
      busy();
      say(text);
    },
    // Waiting for the user (a CAPTCHA): the cursor breathes and the caption stays until cleared.
    waiting(text) {
      attach();
      appear();
      clearTimeout(s.idle);
      cursor.classList.remove('idle');
      cursor.classList.toggle('waiting', !!text);
      border.classList.toggle('on', !!text);
      say(text || '');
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
    remove() {
      off.abort();
      clearTimeout(s.idle);
      host.remove();
      delete globalThis[KEY];
    },
    state() {
      return {
        attached: host.isConnected,
        working: border.classList.contains('on'),
        cursor: s.cursor,
        down: s.down,
        // How long the last move glided (ms); 0 when it jumped.
        glide: s.glide,
        floating: !reduced() && getComputedStyle(root.querySelector('.float')).animationName === 'float',
        waiting: cursor.classList.contains('waiting'),
        caption: chip.style.display !== 'block' ? '' : chip.textContent,
      };
    },
  };
})();
