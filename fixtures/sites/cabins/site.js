// Larchwick: a made-up cabin-booking fixture. Everything is static and offline: the cabins are
// below, the photos are SVG landscapes drawn from a seed, and the dates are the weekends after
// today. Exactly one cabin is on a lake, sleeps 2 and costs under $200 a night: Alder Point.

const CLEANING_FEE = 45;

const CABINS = [
  { id: 'alder-point', name: 'Alder Point Cabin', region: 'Wren Lake', lake: true, view: 'Lake view',
    price: 184, sleeps: 4, beds: 2, baths: 1, rating: 4.94, reviews: 128, stove: true, sauna: false,
    host: 'Maren', scene: { kind: 'lake', palette: 'dusk', seed: 11, cabin: 'gable' },
    blurb: 'A cedar cabin on its own small point, with a private dock, a canoe and a wood stove.',
    about: 'Alder Point sits at the end of a pine-needle path, twenty steps from the water. Mornings are for coffee on the dock; evenings for the stove and the loons. The canoe, paddles and life jackets are in the boathouse.' },
  { id: 'heron-dock', name: 'Heron Dock House', region: 'Wren Lake', lake: true, view: 'Lake view',
    price: 236, sleeps: 4, beds: 2, baths: 1, rating: 4.97, reviews: 86, stove: true, sauna: true,
    host: 'Ilse', scene: { kind: 'lake', palette: 'dawn', seed: 23, cabin: 'gable' },
    blurb: 'Floor-to-ceiling glass over the east bay, and a barrel sauna by the shore.',
    about: 'Built by a boatwright, the Dock House faces the sunrise across the east bay.' },
  { id: 'loon-bay', name: 'Loon Bay A-Frame', region: 'Wren Lake', lake: true, view: 'Lake view',
    price: 212, sleeps: 2, beds: 1, baths: 1, rating: 4.89, reviews: 203, stove: true, sauna: false,
    host: 'Tomas', scene: { kind: 'lake', palette: 'golden', seed: 37, cabin: 'aframe' },
    blurb: 'A tall, bright A-frame for two above a quiet bay of lily pads.',
    about: 'A loft bed under the eaves, a deck over the water and a hammock in the birches.' },
  { id: 'stillwater', name: 'The Stillwater Boathouse', region: 'Wren Lake', lake: true, view: 'Lake view',
    price: 298, sleeps: 2, beds: 1, baths: 1, rating: 4.98, reviews: 64, stove: false, sauna: true,
    host: 'Ada', scene: { kind: 'lake', palette: 'night', seed: 41, cabin: 'boathouse' },
    blurb: 'A converted boathouse with a bath that looks straight out at the stars.',
    about: 'Sleep above the water in a restored 1930s boathouse.' },
  { id: 'northshore', name: 'Northshore Lodge', region: 'Wren Lake', lake: true, view: 'Lake view',
    price: 345, sleeps: 8, beds: 4, baths: 2, rating: 4.91, reviews: 57, stove: true, sauna: true,
    host: 'Henrik', scene: { kind: 'lake', palette: 'overcast', seed: 53, cabin: 'lodge' },
    blurb: 'A big log lodge for families, with a sand beach and two canoes.',
    about: 'Four bedrooms, a long table and a beach the kids will not want to leave.' },
  { id: 'cedar-hollow', name: 'Cedar Hollow', region: 'Tamarack Hills', lake: false, view: 'Forest view',
    price: 158, sleeps: 4, beds: 2, baths: 1, rating: 4.88, reviews: 142, stove: true, sauna: false,
    host: 'Wren', scene: { kind: 'forest', palette: 'mist', seed: 67, cabin: 'gable' },
    blurb: 'Deep in old cedars, with a fire pit and a creek you can hear from bed.',
    about: 'A quiet hollow among old cedars, ten minutes from the trailhead.' },
  { id: 'juniper-ridge', name: 'Juniper Ridge Hut', region: 'Tamarack Hills', lake: false, view: 'Mountain view',
    price: 175, sleeps: 3, beds: 1, baths: 1, rating: 4.86, reviews: 97, stove: true, sauna: false,
    host: 'Oskar', scene: { kind: 'mountain', palette: 'golden', seed: 71, cabin: 'aframe' },
    blurb: 'A hikers’ hut on the ridge, with the whole range out of the window.',
    about: 'Park at the gate and walk the last ten minutes up the ridge.' },
  { id: 'fernbrook', name: 'Fernbrook Bunkie', region: 'Cold River Valley', lake: false, view: 'Creek view',
    price: 129, sleeps: 2, beds: 1, baths: 1, rating: 4.79, reviews: 311, stove: false, sauna: false,
    host: 'Nell', scene: { kind: 'river', palette: 'dawn', seed: 83, cabin: 'gable' },
    blurb: 'A tiny bunkie by a fern-lined brook. Simple, warm and very quiet.',
    about: 'One room, one big bed, a kettle and the brook.' },
  { id: 'birch-meadow', name: 'Birch Meadow House', region: 'Cold River Valley', lake: false, view: 'Meadow view',
    price: 146, sleeps: 5, beds: 3, baths: 1, rating: 4.83, reviews: 118, stove: true, sauna: false,
    host: 'Sol', scene: { kind: 'meadow', palette: 'golden', seed: 97, cabin: 'lodge' },
    blurb: 'An old farmhouse at the edge of a birch wood and a wildflower meadow.',
    about: 'Room for five, a porch swing and a meadow full of fireflies in June.' },
  { id: 'cold-river', name: 'Cold River Cabin', region: 'Cold River Valley', lake: false, view: 'River view',
    price: 192, sleeps: 4, beds: 2, baths: 1, rating: 4.9, reviews: 74, stove: true, sauna: true,
    host: 'Arvid', scene: { kind: 'river', palette: 'overcast', seed: 101, cabin: 'gable' },
    blurb: 'A riverside cabin above the rapids, with a cold plunge and a hot sauna.',
    about: 'The river runs fast below the deck; the sauna sits right on the bank.' },
];

const REGIONS = ['Wren Lake', 'Tamarack Hills', 'Cold River Valley'];

// ---- dates: the next six Friday-to-Sunday weekends ----------------------------------------------

const DAY = 864e5;
const iso = (d) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
const parseIso = (s) => { const [y, m, d] = s.split('-').map(Number); return new Date(y, m - 1, d); };
const MON = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
const WD = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
const fmtDay = (d) => `${WD[d.getDay()]} ${d.getDate()} ${MON[d.getMonth()]}`;

function weekends() {
  const now = new Date();
  const fri = new Date(now.getFullYear(), now.getMonth(), now.getDate() + ((5 - now.getDay() + 7) % 7));
  return Array.from({ length: 6 }, (_, i) => {
    const a = new Date(fri.getTime() + i * 7 * DAY);
    const b = new Date(a.getFullYear(), a.getMonth(), a.getDate() + 2);
    return { checkin: iso(a), checkout: iso(b), label: `${fmtDay(a)} – ${fmtDay(b)}`,
             hint: i === 0 ? 'This weekend' : i === 1 ? 'Next weekend' : '' };
  });
}

function stay(params) {
  const w = weekends()[0];
  const checkin = params.get('checkin') || w.checkin;
  const checkout = params.get('checkout') || w.checkout;
  const a = parseIso(checkin), b = parseIso(checkout);
  const nights = Math.max(1, Math.round((b - a) / DAY));
  const guests = Math.max(1, Math.min(8, Number(params.get('guests')) || 2));
  return { checkin, checkout, nights, guests, label: `${fmtDay(a)} – ${fmtDay(b)}`,
           long: `${fmtDay(a)} – ${fmtDay(b)} ${b.getFullYear()}` };
}

const usd = (n) => `$${n.toLocaleString('en-US')}`;
const quote = (cabin, s) => ({ nightly: cabin.price * s.nights, fee: CLEANING_FEE,
                                total: cabin.price * s.nights + CLEANING_FEE });
const stayQuery = (s) => `checkin=${s.checkin}&checkout=${s.checkout}&guests=${s.guests}`;

// ---- photos: layered SVG landscapes -------------------------------------------------------------

const PALETTES = {
  dusk:     { sky: ['#2E3A5C', '#9A6A86', '#F2B38B'], sun: '#FFD9A8', far: '#6E6488', mid: '#4A4566', near: '#2A2C40',
              tree: '#1C1F2E', water: ['#C98F8A', '#3A3E5C'], glow: '#FFC46B', mist: '#F6C9B0' },
  dawn:     { sky: ['#B8C7D9', '#E9CFC4', '#F7E3C9'], sun: '#FFF1D6', far: '#A9B3C6', mid: '#7F8CA3', near: '#4F5D73',
              tree: '#2F3B4A', water: ['#E6D3CB', '#8796AE'], glow: '#FFD08A', mist: '#FFFFFF' },
  golden:   { sky: ['#F4C98A', '#F7DDB0', '#FBEBD0'], sun: '#FFF4DC', far: '#C9A27A', mid: '#94704F', near: '#5E4532',
              tree: '#3A2B20', water: ['#F0CF9C', '#7C6248'], glow: '#FFE0A3', mist: '#FFF3DF' },
  night:    { sky: ['#0C1426', '#1C2A48', '#3B4A6B'], sun: '#F2F0E6', far: '#2B3756', mid: '#1E2842', near: '#131A2D',
              tree: '#0B1020', water: ['#2C3A5C', '#0E1528'], glow: '#FFC46B', mist: '#8EA0C4', stars: true },
  overcast: { sky: ['#AEB8BC', '#CBD2D2', '#E3E6E2'], sun: '#F4F4EE', far: '#9AA7A9', mid: '#6F7F80', near: '#46585A',
              tree: '#2D3C3D', water: ['#C9D1CF', '#6F8081'], glow: '#FFD08A', mist: '#FFFFFF' },
  mist:     { sky: ['#B9C4B4', '#D6DCCD', '#EEF0E6'], sun: '#FBFBF2', far: '#A4B09F', mid: '#76866F', near: '#4C5C48',
              tree: '#2C3829', water: ['#CBD3C4', '#6E7D69'], glow: '#FFD08A', mist: '#FFFFFF' },
};

function rng(seed) {
  let a = seed >>> 0;
  return () => { a = (a + 0x6D2B79F5) >>> 0; let t = a; t = Math.imul(t ^ (t >>> 15), t | 1);
                 t ^= t + Math.imul(t ^ (t >>> 7), t | 61); return ((t ^ (t >>> 14)) >>> 0) / 4294967296; };
}

let uid = 0;

function ridge(r, y, amp, color, opacity = 1) {
  const waves = [0, 1, 2].map((i) => ({ f: (0.004 + r() * 0.006) * (i + 1), p: r() * 7, a: amp / (i + 1.3) }));
  let d = `M0 600 L0 ${y}`;
  for (let x = 0; x <= 800; x += 8) {
    const h = waves.reduce((s, w) => s + Math.sin(x * w.f + w.p) * w.a, 0);
    d += ` L${x} ${(y - Math.abs(h)).toFixed(1)}`;
  }
  return `<path d="${d} L800 600 Z" fill="${color}" opacity="${opacity}"/>`;
}

function pine(x, base, h, color) {
  const w = h * 0.42;
  let d = `M${x} ${base - h}`;
  for (let i = 1; i <= 4; i++) {
    const y = base - h + (h * 0.86 * i) / 4, k = (w / 2) * (i / 4) * 1.15;
    d += ` L${x + k} ${y} L${x + k * 0.55} ${y}`;
  }
  for (let i = 4; i >= 1; i--) {
    const y = base - h + (h * 0.86 * i) / 4, k = (w / 2) * (i / 4) * 1.15;
    d += ` L${x - k * 0.55} ${y} L${x - k} ${y}`;
  }
  return `<path d="${d} Z" fill="${color}"/><rect x="${x - h * 0.02}" y="${base - h * 0.15}" width="${h * 0.04}" height="${h * 0.15}" fill="${color}"/>`;
}

function treeline(r, from, to, base, hMin, hMax, color, gap = 14) {
  let s = '';
  for (let x = from; x < to; x += gap * (0.5 + r())) s += pine(x, base + r() * 6, hMin + r() * (hMax - hMin), color);
  return s;
}

function house(kind, x, base, s, p) {
  const wall = p.tree, win = p.glow, id = `g${uid}`;
  const glow = `<circle cx="${x}" cy="${base - 22 * s}" r="${60 * s}" fill="url(#${id}-glow)"/>`;
  if (kind === 'aframe') {
    return `${glow}<path d="M${x - 46 * s} ${base} L${x} ${base - 92 * s} L${x + 46 * s} ${base} Z" fill="${wall}"/>
      <path d="M${x - 16 * s} ${base} L${x} ${base - 34 * s} L${x + 16 * s} ${base} Z" fill="${win}"/>
      <rect x="${x - 6 * s}" y="${base - 56 * s}" width="${12 * s}" height="${12 * s}" fill="${win}" opacity=".9"/>`;
  }
  if (kind === 'boathouse') {
    return `${glow}<rect x="${x - 54 * s}" y="${base - 44 * s}" width="${108 * s}" height="${44 * s}" fill="${wall}"/>
      <path d="M${x - 62 * s} ${base - 44 * s} L${x} ${base - 80 * s} L${x + 62 * s} ${base - 44 * s} Z" fill="${wall}"/>
      <rect x="${x - 40 * s}" y="${base - 34 * s}" width="${22 * s}" height="${16 * s}" fill="${win}"/>
      <rect x="${x + 18 * s}" y="${base - 34 * s}" width="${22 * s}" height="${16 * s}" fill="${win}"/>
      <path d="M${x - 14 * s} ${base} L${x - 14 * s} ${base - 18 * s} Q${x} ${base - 30 * s} ${x + 14 * s} ${base - 18 * s} L${x + 14 * s} ${base} Z" fill="${p.water[1]}" opacity=".8"/>`;
  }
  const w = kind === 'lodge' ? 120 : 76;
  return `${glow}<rect x="${x - (w / 2) * s}" y="${base - 40 * s}" width="${w * s}" height="${40 * s}" fill="${wall}"/>
    <path d="M${x - (w / 2 + 10) * s} ${base - 40 * s} L${x - (w / 2 - 22) * s} ${base - 74 * s} L${x + (w / 2 - 22) * s} ${base - 74 * s} L${x + (w / 2 + 10) * s} ${base - 40 * s} Z" fill="${wall}"/>
    <rect x="${x + (w / 2 - 24) * s}" y="${base - 88 * s}" width="${8 * s}" height="${20 * s}" fill="${wall}"/>
    <rect x="${x - (w / 2 - 12) * s}" y="${base - 30 * s}" width="${16 * s}" height="${13 * s}" fill="${win}"/>
    <rect x="${x - 6 * s}" y="${base - 28 * s}" width="${12 * s}" height="${28 * s}" fill="${win}" opacity=".85"/>
    <rect x="${x + (w / 2 - 28) * s}" y="${base - 30 * s}" width="${16 * s}" height="${13 * s}" fill="${win}"/>`;
}

// One landscape. `shot` varies the framing for the gallery: 0 wide, 1 dock/closer, 2 dusk glow,
// 3 interior window, 4 detail of the treeline.
function scene(cabin, shot = 0) {
  const { kind, seed, cabin: hk } = cabin.scene;
  const palette = shot === 2 ? (cabin.scene.palette === 'night' ? 'dusk' : 'night') : cabin.scene.palette;
  if (shot === 3) return interior(cabin, palette);
  const p = PALETTES[palette], r = rng(seed * 7 + shot * 131), id = `g${++uid}`;
  const water = kind === 'lake' ? 400 + r() * 30 : kind === 'river' ? 470 : 620;
  const zoom = shot === 1 ? 1.35 : shot === 4 ? 1.6 : 1;
  let s = `<defs>
    <linearGradient id="${id}-sky" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="${p.sky[0]}"/><stop offset=".62" stop-color="${p.sky[1]}"/><stop offset="1" stop-color="${p.sky[2]}"/></linearGradient>
    <linearGradient id="${id}-water" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="${p.water[0]}"/><stop offset="1" stop-color="${p.water[1]}"/></linearGradient>
    <radialGradient id="${id}-sun"><stop offset="0" stop-color="${p.sun}"/><stop offset=".18" stop-color="${p.sun}" stop-opacity=".95"/><stop offset="1" stop-color="${p.sun}" stop-opacity="0"/></radialGradient>
    <radialGradient id="${id}-glow"><stop offset="0" stop-color="${p.glow}" stop-opacity=".55"/><stop offset="1" stop-color="${p.glow}" stop-opacity="0"/></radialGradient>
    <filter id="${id}-blur" x="-20%" y="-50%" width="140%" height="200%"><feGaussianBlur stdDeviation="14"/></filter>
    <clipPath id="${id}-wclip"><rect x="0" y="${water}" width="800" height="${600 - water}"/></clipPath>
  </defs>
  <rect width="800" height="600" fill="url(#${id}-sky)"/>`;
  if (p.stars) for (let i = 0; i < 70; i++) s += `<circle cx="${(r() * 800).toFixed(0)}" cy="${(r() * 300).toFixed(0)}" r="${(0.4 + r() * 1.1).toFixed(2)}" fill="#fff" opacity="${(0.3 + r() * 0.6).toFixed(2)}"/>`;
  const sunX = 150 + r() * 500, sunY = water - 150 - r() * 90;
  s += `<circle cx="${sunX}" cy="${sunY}" r="${palette === 'night' ? 70 : 150}" fill="url(#${id}-sun)"/>`;
  let land = ridge(r, water - (kind === 'mountain' ? 250 : 120), kind === 'mountain' ? 150 : 50, p.far, 0.9)
    + `<ellipse cx="400" cy="${water - 60}" rx="520" ry="40" fill="${p.mist}" opacity=".28" filter="url(#${id}-blur)"/>`
    + ridge(r, water - (kind === 'mountain' ? 140 : 60), kind === 'mountain' ? 90 : 30, p.mid)
    + treeline(r, -10, 810, water + 2, 26, 54, p.near, 11);
  s += `<g transform="translate(400 ${water}) scale(${zoom}) translate(-400 ${-water})">${land}`;
  if (kind === 'lake' || kind === 'river') {
    s += kind === 'lake'
      ? `<rect y="${water}" width="800" height="${600 - water}" fill="url(#${id}-water)"/>`
      : `<rect y="${water}" width="800" height="${600 - water}" fill="${p.near}"/><path d="M0 ${water + 30} C200 ${water + 10} 300 ${water + 80} 420 ${water + 70} S700 ${water + 20} 800 ${water + 40} L800 ${water + 100} C640 ${water + 80} 520 ${water + 140} 380 ${water + 130} S120 ${water + 80} 0 ${water + 110} Z" fill="url(#${id}-water)"/>`;
    s += `<g clip-path="url(#${id}-wclip)" opacity="${kind === 'lake' ? 0.32 : 0.15}"><g transform="translate(0 ${2 * water}) scale(1 -1)">${land}</g></g>`;
    s += `<circle cx="${sunX}" cy="${2 * water - sunY}" r="90" fill="url(#${id}-sun)" opacity=".35" clip-path="url(#${id}-wclip)"/>`;
    for (let i = 0; i < 14; i++) {
      const y = water + 14 + r() * (600 - water - 20), x = r() * 760;
      s += `<rect x="${x.toFixed(0)}" y="${y.toFixed(0)}" width="${(20 + r() * 70).toFixed(0)}" height="1.4" rx=".7" fill="#fff" opacity="${(0.12 + r() * 0.2).toFixed(2)}"/>`;
    }
  } else {
    s += ridge(r, water - 20, 24, p.mid) + ridge(r, water + 20, 18, p.near);
  }
  const hx = shot === 1 ? 330 : 470 + r() * 120, hs = kind === 'lake' ? 0.9 : 1;
  const base = kind === 'lake' ? water - 4 : kind === 'river' ? water + 2 : water - 10;
  if (shot !== 4) {
    s += house(hk, hx, base, hs, p);
    s += treeline(r, hx + 70, hx + 160, base + 6, 60, 110, p.tree, 22) + treeline(r, hx - 170, hx - 70, base + 6, 60, 120, p.tree, 24);
  }
  if (kind === 'lake' && shot !== 4) {
    // A jetty running from the shore towards the viewer, widening with perspective.
    const tx = hx - 64, bx = hx - 150, ty = water + 2, by = water + 150;
    s += `<path d="M${tx - 5} ${ty} L${tx + 5} ${ty} L${bx + 30} ${by} L${bx - 30} ${by} Z" fill="${p.tree}"/>`;
    for (let i = 1; i < 9; i++) {
      const t = (i / 9) ** 1.4, y = ty + (by - ty) * t, x = tx + (bx - tx) * t, w = 5 + 25 * t;
      s += `<path d="M${x - w} ${y} L${x + w} ${y}" stroke="${p.mist}" stroke-opacity=".16" stroke-width="${0.6 + t}"/>`;
    }
    s += `<rect x="${bx - 29}" y="${by}" width="4" height="22" fill="${p.tree}"/><rect x="${bx + 25}" y="${by}" width="4" height="22" fill="${p.tree}"/>
      <path d="M${bx - 30} ${by + 22} L${bx + 30} ${by + 22} L${bx + 24} ${by + 40} L${bx - 24} ${by + 40} Z" fill="${p.tree}" opacity=".25"/>`;
  }
  s += `</g>`;
  s += treeline(r, -40, 160, 640, 220, 330, p.tree, 34) + treeline(r, 680, 860, 640, 200, 320, p.tree, 36);
  s += `<ellipse cx="400" cy="${water + 10}" rx="600" ry="26" fill="${p.mist}" opacity=".18" filter="url(#${id}-blur)"/>`;
  return `<svg viewBox="0 0 800 600" preserveAspectRatio="xMidYMid slice" aria-hidden="true">${s}</svg>`;
}

function interior(cabin, palette) {
  const id = `g${++uid}`, view = scene({ ...cabin, scene: { ...cabin.scene, palette } }, 0)
    .replace('<svg ', '<svg x="250" y="110" width="300" height="290" ');
  let planks = '';
  for (let x = 0; x < 800; x += 46) planks += `<rect x="${x}" y="0" width="1.5" height="470" fill="#3B2619" opacity=".35"/>`;
  return `<svg viewBox="0 0 800 600" preserveAspectRatio="xMidYMid slice" aria-hidden="true"><defs>
      <linearGradient id="${id}-wall" x1="0" y1="0" x2="1" y2="0"><stop offset="0" stop-color="#5A3A27"/><stop offset=".5" stop-color="#8A5E40"/><stop offset="1" stop-color="#4E3222"/></linearGradient>
      <radialGradient id="${id}-lamp"><stop offset="0" stop-color="#FFD9A0" stop-opacity=".75"/><stop offset="1" stop-color="#FFD9A0" stop-opacity="0"/></radialGradient></defs>
    <rect width="800" height="600" fill="url(#${id}-wall)"/>${planks}
    <rect y="470" width="800" height="130" fill="#3A281D"/><rect y="470" width="800" height="4" fill="#2A1C14"/>
    ${view}
    <rect x="240" y="100" width="320" height="310" fill="none" stroke="#2E1E14" stroke-width="20"/>
    <rect x="396" y="100" width="8" height="310" fill="#2E1E14"/><rect x="240" y="252" width="320" height="8" fill="#2E1E14"/>
    <rect x="226" y="408" width="348" height="16" rx="3" fill="#2E1E14"/>
    <circle cx="660" cy="300" r="190" fill="url(#${id}-lamp)"/>
    <path d="M630 250 L690 250 L676 210 L644 210 Z" fill="#F3E2C4"/><rect x="657" y="250" width="6" height="150" fill="#2A1C14"/>
    <rect x="70" y="360" width="150" height="70" rx="22" fill="#B7784E"/><rect x="60" y="410" width="170" height="70" rx="20" fill="#A0663F"/>
    <rect x="70" y="478" width="10" height="26" fill="#2A1C14"/><rect x="210" y="478" width="10" height="26" fill="#2A1C14"/>
    <rect x="300" y="520" width="200" height="60" rx="30" fill="#C9A27A" opacity=".55"/></svg>`;
}

const SHOT_NAMES = ['The view from the deck', 'Down by the water', 'After dark', 'By the window', 'The treeline'];

// ---- shared bits --------------------------------------------------------------------------------

const $ = (s, root = document) => root.querySelector(s);
const el = (html) => { const t = document.createElement('template'); t.innerHTML = html.trim(); return t.content.firstChild; };
const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
const star = '<svg class="star" viewBox="0 0 16 16" aria-hidden="true"><path d="M8 1.2l2.1 4.3 4.7.7-3.4 3.3.8 4.7L8 12l-4.2 2.2.8-4.7L1.2 6.2l4.7-.7z"/></svg>';

const LOGO = '<svg viewBox="0 0 32 32" aria-hidden="true"><circle cx="16" cy="16" r="15" fill="#B4542D"/><path d="M16 6l6 8h-3.2l4.2 6h-3.6l3.6 5H9l3.6-5H9l4.2-6H10z" fill="#FBF3E8"/><rect x="15" y="25" width="2" height="3" fill="#FBF3E8"/></svg>';

// The header every page shares; `here` marks the current nav item.
function header(here) {
  const nav = [['index.html', 'Stays'], ['index.html#regions', 'Regions'], ['#', 'Gift cards']];
  document.getElementById('top').innerHTML = `
    <a class="brand" href="index.html" aria-label="Larchwick home">${LOGO}<span>Larchwick</span></a>
    <nav class="nav" aria-label="Main">${nav.map(([h, t]) => `<a href="${h}"${t === here ? ' aria-current="page"' : ''}>${t}</a>`).join('')}</nav>
    <a class="account" href="#" aria-label="Your account, Dana">Trips <span class="avatar" aria-hidden="true">D</span></a>`;
}
