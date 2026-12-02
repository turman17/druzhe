// Activity overlay, evaluated in the `bagent-overlay` isolated world of each document. Idempotent:
// re-evaluating it keeps the existing instance. Page scripts cannot see this world's globals, and
// the UI lives in a closed shadow root on an aria-hidden, pointer-events:none host.
(() => {
  const KEY = '__bagentOverlay';
  if (globalThis[KEY]) return;
  const GLIDE_MS = 320;
  // After the last action the glow and caption fade, so an idle tab looks like any other.
  const IDLE_MS = 2000;
  const CSS = `
    .border { position: fixed; inset: 0; opacity: 0; transition: opacity 400ms ease;
      box-shadow: inset 0 0 0 1px rgba(217, 119, 87, .55), inset 0 0 18px 2px rgba(217, 119, 87, .18); }
    .border.on { opacity: 1; }
    .cursor { position: fixed; left: 0; top: 0; width: 22px; height: 22px;
      transition: transform ${GLIDE_MS}ms cubic-bezier(.22, .61, .36, 1);
      filter: drop-shadow(0 1px 2px rgba(0, 0, 0, .35)); }
    .ripple { position: fixed; width: 36px; height: 36px; margin: -18px 0 0 -18px; border-radius: 50%;
      border: 2px solid rgba(217, 119, 87, .9); animation: ripple 500ms ease-out forwards; }
    .chip { position: fixed; left: 50%; bottom: 16px; transform: translateX(-50%); display: none;
      max-width: min(60vw, 480px); padding: 6px 12px; border-radius: 999px;
      background: rgba(28, 25, 23, .88); color: #fff; font: 500 12px/1.4 system-ui, sans-serif;
      white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
    @keyframes ripple { from { transform: scale(.3); opacity: 1; } to { transform: scale(1.4); opacity: 0; } }
    @media (prefers-reduced-motion: reduce) {
      * { transition: none !important; animation: none !important; }
    }`;
  const ARROW = '<svg viewBox="0 0 22 22" width="22" height="22"><path d="M2 1l17 9.5-7.5 1.7L8 19.5z" ' +
    'fill="#d97757" stroke="#fff" stroke-width="1.5" stroke-linejoin="round"/></svg>';

  const host = document.createElement('bagent-overlay');
  host.setAttribute('aria-hidden', 'true');
  host.setAttribute('role', 'presentation');
  host.style.cssText = 'all: initial !important; position: fixed !important; inset: 0 !important; ' +
    'display: block !important; pointer-events: none !important; z-index: 2147483647 !important;';
  const root = host.attachShadow({ mode: 'closed' });
  root.innerHTML = `<style>${CSS}</style><div class="border"></div>` +
    `<div class="cursor">${ARROW}</div><div class="chip"></div>`;
  const [border, cursor, chip] = ['.border', '.cursor', '.chip'].map((s) => root.querySelector(s));
  const reduced = () => matchMedia('(prefers-reduced-motion: reduce)').matches;
  const s = { cursor: null, down: null, idle: 0 };

  const attach = () => {
    if (!host.isConnected && document.documentElement) document.documentElement.appendChild(host);
  };
  const moveCursor = (x, y) => {
    cursor.style.transform = `translate(${x}px, ${y}px)`;
    s.cursor = { x, y };
  };
  const say = (text) => {
    chip.textContent = text || '';
    chip.style.display = text ? 'block' : 'none';
  };
  // Shows the glow while acting; hides it and the caption once nothing happened for IDLE_MS.
  const busy = () => {
    border.classList.add('on');
    clearTimeout(s.idle);
    s.idle = setTimeout(() => { border.classList.remove('on'); say(''); }, IDLE_MS);
  };
  // Where the cursor is drawn right now (mid-glide too), for checks at mousedown.
  const drawn = () => {
    const m = new DOMMatrixReadOnly(getComputedStyle(cursor).transform);
    return { x: m.m41, y: m.m42 };
  };

  const off = new AbortController();
  addEventListener('pointerdown', () => { s.down = drawn(); }, { capture: true, signal: off.signal });
  if (document.documentElement) attach();
  else document.addEventListener('readystatechange', attach, { once: true });

  globalThis[KEY] = {
    // Glides the cursor to the center of `r` (viewport rect) and returns how long the glide
    // takes in ms. The element itself is not marked: the cursor and caption say what happens.
    point(r, text) {
      attach();
      busy();
      say(text);
      const x = Math.round(r.x + r.w / 2);
      const y = Math.round(r.y + r.h / 2);
      if (!s.cursor) {
        cursor.style.transition = 'none';
        moveCursor(innerWidth / 2, innerHeight / 2);
        void cursor.offsetWidth;
        cursor.style.transition = '';
      }
      const moved = s.cursor.x !== x || s.cursor.y !== y;
      moveCursor(x, y);
      return moved && !reduced() ? GLIDE_MS : 0;
    },
    say(text) {
      attach();
      busy();
      say(text);
    },
    ripple() {
      if (!s.cursor) return;
      const r = document.createElement('div');
      r.className = 'ripple';
      Object.assign(r.style, { left: `${s.cursor.x}px`, top: `${s.cursor.y}px` });
      root.appendChild(r);
      setTimeout(() => r.remove(), reduced() ? 150 : 500);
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
        caption: chip.style.display !== 'block' ? '' : chip.textContent,
      };
    },
  };
})();
