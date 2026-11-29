// Static check for the shared visual layer: builds the payload the app sends and renders the same
// layers as real message rows, then asserts there is exactly one panel per message and a transparent
// canvas when the style says transparent.
const fs = require('fs');
const path = require('path');

const appRoot = path.resolve(__dirname, '..');
const repoRoot = path.resolve(appRoot, '..', 'app');
const visualPath = fs.existsSync(path.join(repoRoot, 'shared', 'overlay-visual.js'))
  ? path.join(repoRoot, 'shared', 'overlay-visual.js')
  : path.join(appRoot, 'shared', 'overlay-visual.js');
const src = fs.readFileSync(visualPath, 'utf8');

// Minimal DOM shim: only what the layer touches.
function makeDocument() {
  const nodes = [];
  const document = {
    readyState: 'complete',
    documentElement: { attributes: {}, setAttribute(k, v) { this.attributes[k] = v; } },
    head: {
      children: [],
      appendChild(node) { nodes.push(node); this.children.push(node); return node; },
    },
    getElementById(id) { return nodes.find(n => n.id === id) || null; },
    createElement() { return { id: '', textContent: '' }; },
    addEventListener() {},
  };
  return { document, nodes };
}

function run(payload) {
  const { document, nodes } = makeDocument();
  const window = { location: { search: '?gdvvisual=' + encodeURIComponent(Buffer.from(JSON.stringify(payload), 'utf8').toString('base64')) } };
  const fn = new Function('window', 'document', 'URLSearchParams', 'console', src);
  fn(window, document, URLSearchParams, { warn() {} });
  const css = nodes.map(n => n.textContent).join('\n');
  return { css, html: document.documentElement.attributes['data-gdv-visual'] };
}

// Splits "selector{decls}" rules so assertions can look at one rule instead of the whole sheet.
function rules(css) {
  const out = [];
  const re = /([^{}\n]+)\{([^}]*)\}/g;
  let m;
  while ((m = re.exec(css))) out.push({ selector: m[1].trim(), body: m[2] });
  return out;
}

function check(name, condition, detail) {
  if (!condition) {
    console.error(`FAIL ${name}${detail ? ': ' + detail : ''}`);
    process.exitCode = 1;
    return;
  }
  console.log(`PASS ${name}`);
}

const baseStyle = {
  font: 'Inter / system', fontFamily: 'Inter, system-ui, sans-serif', foreground: '#faf1cc', accentColor: '#ee9a3a',
  panelColor: '#2a1b3d', borderColor: '#6e5940', radius: 12, borderWidth: 1, padding: 10, spacing: 8,
  shadow: 'Soft', authorColor: 'Accent', panelAlpha: 90, background: 'transparent',
};
const typography = { fontWeight: 500, nameWeight: 700, strokeWidth: 0, strokeColor: '#110e16', sidePadding: 0, nameColorMode: 'Platform', customNameColor: '' };
const canvas = { bgOpacity: 0, opacity: 100, bgImage: '', bgFit: 'Cover', bgPosition: 'Center', bgImageOpacity: 100 };

// 1. Chat overlay with an opaque bubble on a transparent canvas.
const chat = run({ widget: 'Chat overlay', size: 20, layout: 'Bubble', style: { ...baseStyle, background: 'bubble' }, typography, canvas });
check('chat: layer applied', chat.html === '1');
check('chat: canvas transparent', /html,body\{background:transparent!important\}/.test(chat.css), 'canvas must not paint a background');
check('chat: no canvas image layer', !/body::before/.test(chat.css), 'no ::before when there is no bg image/opacity');
check('chat: outer row never draws a panel', !/#output > \.highlight-chat, #output > \.highlight-chat \.hl-message\{[^}]*background:#/.test(chat.css));
check('chat: row itself is never a panel', !rules(chat.css).some(r => /^#output > \.highlight-chat\{/.test(r.selector) && /background:#[0-9a-f]{8}/i.test(r.body)));
const chatPanels = rules(chat.css).filter(r => /\.hl-message\.bubble/.test(r.selector) && /background:#[0-9a-f]{8}/i.test(r.body));
check('chat: exactly one panel rule', chatPanels.length === 1, JSON.stringify(chatPanels.map(r => r.selector)));
const chatBg = chatPanels.length ? /background:(#[0-9a-f]{8})/i.exec(chatPanels[0].body)[1] : '';
check('chat: panel is opaque at default alpha', chatBg.slice(7) === 'e5', 'got ' + (chatBg || 'none'));
check('chat: odd copies do not add a second box', /--bgcolor-bubble-odd:#[0-9a-f]{8}/.test(chat.css));
// dock.html paints these per row; each one is the "second panel" seen in OBS.
check('chat: alternating row colour neutralised', /--highlight-base2:transparent/.test(chat.css));
check('chat: compact row colour neutralised', /--highlight-compact2:transparent/.test(chat.css));
check('chat: odd/compact/member rows cleared', /#output > \.highlight-chat\.odd, [^\n{]*\.compactmode[^\n{]*\{background:transparent!important;background-color:transparent!important;box-shadow:none!important\}/.test(chat.css));
check('chat: hover glow removed', /#output > \.highlight-chat:hover\{box-shadow:none!important\}/.test(chat.css));
check('chat: bubble background also set via background-color', rules(chat.css).some(r => /\.hl-message\.bubble/.test(r.selector) && /background-color:#[0-9a-f]{8}/i.test(r.body)));

// 1b. The UI "Background" setting = "Transparent" removes the bubble (same rule as the preview).
const clearBg = run({ widget: 'Chat overlay', size: 20, layout: 'Bubble', style: baseStyle, typography, canvas });
const clearBgPanels = rules(clearBg.css).filter(r => /\.hl-message\.bubble/.test(r.selector) && /background:#[0-9a-f]{8}/i.test(r.body));
check('transparent setting: no bubble', clearBgPanels.length === 0, 'background:transparent must remove the panel');
check('transparent setting: text still styled', /#output > \.highlight-chat, [^\n{]*\{[^}]*color:#faf1cc!important/.test(clearBg.css));
check('canvas is always transparent regardless of the bubble', /html,body\{background:transparent!important\}/.test(clearBg.css));

// 2. Panel opacity 0 keeps the bubble (alpha 00), exactly like the preview.
const flat = run({ widget: 'Chat overlay', size: 18, layout: 'Bubble', style: { ...baseStyle, background: 'bubble', panelAlpha: 0, borderWidth: 3 }, typography, canvas });
const flatPanel = rules(flat.css).find(r => /\.hl-message\.bubble/.test(r.selector) && /background:#[0-9a-f]{8}/i.test(r.body));
check('flat: bubble drawn with alpha 00', !!flatPanel && /background:#[0-9a-f]{6}00/i.test(flatPanel.body), flatPanel ? flatPanel.body.slice(0, 60) : 'no panel');

// 3. Featured message keeps exactly one box, and its wrapper gets it.
const featured = run({ widget: 'Featured message', size: 24, style: { ...baseStyle, background: 'bubble' }, typography, canvas });
const featuredPanels = rules(featured.css).filter(r => /highlighted-comment/.test(r.selector) && !/\.hl-message|\.hl-content/.test(r.selector) && /background:#[0-9a-f]{8}/i.test(r.body));
check('featured: single panel on the wrapper', featuredPanels.length === 1, JSON.stringify(featuredPanels.map(r => r.selector)));
check('featured: inner message is transparent', /\.highlighted-comment \.hl-message, #output > \.highlighted-comment \.hl-content\{background:transparent!important/.test(featured.css));

// 4. Settings that must reach the overlay regardless of widget.
const styled = run({
  widget: 'Poll', size: 22,
  style: { ...baseStyle, background: 'bubble', font: 'Georgia', fontFamily: 'Georgia, serif', foreground: '#00ff88', accentColor: '#ff0077', radius: 20, borderWidth: 2, spacing: 14, panelAlpha: 55 },
  typography: { ...typography, fontWeight: 600, nameWeight: 800, strokeWidth: 1, sidePadding: 24 },
  canvas: { ...canvas, opacity: 80, bgOpacity: 25 },
});
check('poll: font family applied', /--font-family:Georgia, serif/.test(styled.css));
check('poll: text colour applied', /--font-color:#00ff88/.test(styled.css));
check('poll: accent applied', /--v13-accent:#ff0077/.test(styled.css));
check('poll: spacing applied', /--v13-gap:14px/.test(styled.css));
check('poll: side padding applied', /padding-left:24px/.test(styled.css));
check('poll: canvas opacity applied', /#output\{opacity:0\.8/.test(styled.css));
check('poll: canvas dim layer applied', /linear-gradient\(rgba\(0,0,0,0\.25\)/.test(styled.css));
const pollPanel = rules(styled.css).find(r => /highlighted-comment/.test(r.selector) && /background:#[0-9a-f]{8}/i.test(r.body));
check('poll: half-transparent panel encoded', !!pollPanel && /8c/i.test(/background:(#[0-9a-f]{8})/i.exec(pollPanel.body)[1]), pollPanel ? 'expected alpha 8c' : 'no panel rule');

if (!process.exitCode) console.log('\nvisual-layer check: ALL PASS');
