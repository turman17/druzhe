// Activity overlay, evaluated in the `bagent-overlay` isolated world of each document. Idempotent:
// re-evaluating it keeps the existing instance. Page scripts cannot see this world's globals, and
// the UI lives in a closed shadow root on an aria-hidden, pointer-events:none host.
(() => {
  const KEY = '__bagentOverlay';
  if (globalThis[KEY]) return;
  const GLIDE_MS = 320;
  const CSS = `
    .border { position: fixed; inset: 0; border-radius: 6px;
      box-shadow: inset 0 0 0 2px rgba(217, 119, 87, .9), inset 0 0 28px 6px rgba(217, 119, 87, .35);
      animation: glow 2.4s ease-in-out infinite; }
    .box { position: fixed; display: none; box-sizing: border-box; border-radius: 4px;
      border: 2px solid rgba(217, 119, 87, .95); background: rgba(217, 119, 87, .08);
      box-shadow: 0 0 0 4px rgba(217, 119, 87, .18); }
    .cursor { position: fixed; left: 0; top: 0; width: 22px; height: 22px;
      transition: transform ${GLIDE_MS}ms cubic-bezier(.22, .61, .36, 1);
      filter: drop-shadow(0 1px 2px rgba(0, 0, 0, .35)); }
    .ripple { position: fixed; width: 36px; height: 36px; margin: -18px 0 0 -18px; border-radius: 50%;
      border: 2px solid rgba(217, 119, 87, .9); animation: ripple 500ms ease-out forwards; }
    .chip { position: fixed; left: 50%; bottom: 16px; transform: translateX(-50%); display: none;
      max-width: min(60vw, 480px); padding: 6px 12px; border-radius: 999px;
      background: rgba(28, 25, 23, .88); color: #fff; font: 500 12px/1.4 system-ui, sans-serif;
      white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
    @keyframes glow { 50% { opacity: .55; } }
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
  root.innerHTML = `<style>${CSS}</style><div class="border"></div><div class="box"></div>` +
    `<div class="cursor">${ARROW}</div><div class="chip"></div>`;
  const [box, cursor, chip] = ['.box', '.cursor', '.chip'].map((s) => root.querySelector(s));
  const reduced = () => matchMedia('(prefers-reduced-motion: reduce)').matches;
  const s = { cursor: null, down: null, at: 0 };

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
  // Where the cursor is drawn right now (mid-glide too), for checks at mousedown.
  const drawn = () => {
    const m = new DOMMatrixReadOnly(getComputedStyle(cursor).transform);
    return { x: m.m41, y: m.m42 };
  };

  const off = new AbortController();
  addEventListener('pointerdown', () => { s.down = drawn(); }, { capture: true, signal: off.signal });
  // The highlight goes stale when the page scrolls, but not on the scroll that brought the target
  // into view just before `point`: that event arrives a frame later.
  addEventListener('scroll', () => { if (performance.now() - s.at > 200) box.style.display = 'none'; },
    { capture: true, passive: true, signal: off.signal });
  if (document.documentElement) attach();
  else document.addEventListener('readystatechange', attach, { once: true });

  globalThis[KEY] = {
    // Highlights `r` (viewport rect), glides the cursor to its center and returns how long the
    // glide takes in ms.
    point(r, text) {
      attach();
      say(text);
      Object.assign(box.style, { display: 'block', left: `${r.x}px`, top: `${r.y}px`,
        width: `${r.w}px`, height: `${r.h}px` });
      const x = Math.round(r.x + r.w / 2);
      const y = Math.round(r.y + r.h / 2);
      if (!s.cursor) {
        cursor.style.transition = 'none';
        moveCursor(innerWidth / 2, innerHeight / 2);
        void cursor.offsetWidth;
        cursor.style.transition = '';
      }
      s.at = performance.now();
      const moved = s.cursor.x !== x || s.cursor.y !== y;
      moveCursor(x, y);
      return moved && !reduced() ? GLIDE_MS : 0;
    },
    say(text) {
      attach();
      box.style.display = 'none';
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
      host.remove();
      delete globalThis[KEY];
    },
    state() {
      const b = box.style.display !== 'block' ? null : box.getBoundingClientRect();
      return {
        attached: host.isConnected,
        cursor: s.cursor,
        down: s.down,
        box: b && { x: b.x, y: b.y, w: b.width, h: b.height },
        caption: chip.style.display !== 'block' ? '' : chip.textContent,
      };
    },
  };
})();
