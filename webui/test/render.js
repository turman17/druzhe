// Renders a page to text in node, no DOM: the JSX is compiled with the vendored Babel (as the build
// does), React is a stub whose hooks return their initial values, and useAsync reads `api` results
// synchronously. Enough to check what a page shows for given data; effects and clicks don't run.
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const web = path.join(__dirname, '..');
const babelCtx = { console };
vm.createContext(babelCtx);
vm.runInContext(fs.readFileSync(path.join(web, 'vendor/babel.min.js'), 'utf8'), babelCtx);

const Fragment = Symbol('Fragment');
const React = {
  Fragment,
  createElement: (type, props, ...children) => ({ type, props: props || {}, children: children.flat(Infinity) }),
  useState: (init) => [typeof init === 'function' ? init() : init, () => {}],
  useEffect: () => {},
  useCallback: (f) => f,
  useMemo: (f) => f(),
  useRef: (v) => ({ current: v }),
};

// api methods in tests return sync(value): useAsync unwraps it without a promise.
const sync = (value) => ({ value, then: () => {} });

function load(files) {
  const window = {};
  const ctx = { window, React, console, URL, URLSearchParams, Date, Math, JSON, Object, Array, Set, String, Number };
  ctx.globalThis = ctx;
  vm.createContext(ctx);
  for (const rel of ['lib/view.js']) vm.runInContext(fs.readFileSync(path.join(web, 'src', rel), 'utf8'), ctx);
  window.BA = ctx.BA;
  for (const rel of ['ui/components.jsx'].concat(files)) {
    const { code } = babelCtx.Babel.transform(fs.readFileSync(path.join(web, 'src', rel), 'utf8'), { presets: ['react'], filename: rel });
    vm.runInContext(code, ctx, { filename: rel });
    if (rel === 'ui/components.jsx') {
      window.BA.ui.useAsync = (fn) => {
        const r = fn();
        return { data: r && 'value' in r ? r.value : null, error: null, loading: false, reload() {}, setData() {} };
      };
    }
  }
  return window.BA;
}

// Element tree -> text, one line per block-ish element; attributes that carry meaning (title,
// aria-label) are kept in brackets so tooltips can be asserted.
function text(node) {
  if (node == null || node === false || node === true) return '';
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (Array.isArray(node)) return node.map(text).join('');
  const { type, props, children } = node;
  const kids = children && children.length ? children : props.children == null ? [] : [].concat(props.children);
  if (typeof type === 'function') return text(type({ ...props, children: kids.length === 1 ? kids[0] : kids }));
  const inner = kids.map(text).join('');
  const attrs = ['title', 'aria-label'].filter((k) => props[k]).map((k) => `[${k}=${props[k]}]`).join('');
  const block = ['div', 'section', 'tr', 'h1', 'h2', 'p', 'header', 'table'].includes(type);
  return (attrs ? attrs : '') + inner + (block ? '\n' : type === 'td' || type === 'th' ? ' | ' : '');
}

function render(BA, Page, props) {
  const base = { live: { confirmations: [], recaps: [], connection: null, run: null }, go: () => {}, toast: () => {}, params: {}, setParams: () => {} };
  return text(React.createElement(BA.pages[Page], { ...base, ...props }));
}

// The element tree with function components expanded, for finding a control and calling its handler.
function expand(node) {
  if (node == null || typeof node !== 'object') return node;
  if (Array.isArray(node)) return node.map(expand);
  const { type, props, children } = node;
  const kids = children && children.length ? children : props.children == null ? [] : [].concat(props.children);
  if (typeof type === 'function') return expand(type({ ...props, children: kids.length === 1 ? kids[0] : kids }));
  return { type, props, children: kids.map(expand) };
}

function tree(BA, Page, props) {
  const base = { live: { confirmations: [], recaps: [], connection: null, run: null }, go: () => {}, toast: () => {}, params: {}, setParams: () => {} };
  return expand(React.createElement(BA.pages[Page], { ...base, ...props }));
}

// The first host element in `node` for which `pred(props)` holds.
function find(node, pred) {
  if (node == null || typeof node !== 'object') return null;
  if (Array.isArray(node)) {
    for (const n of node) { const f = find(n, pred); if (f) return f; }
    return null;
  }
  if (pred(node.props || {}, node)) return node;
  return find(node.children, pred);
}

module.exports = { load, render, sync, tree, find };
