/*
  The language picker's behaviour, on every language page (site/build.py writes the pages; this file
  is not part of the design kit in assets/).
  - A language picked in the nav picker, the phone menu or the footer picker is saved, so the root page
    never sends this visitor to another language (the redirect is in the root page's <head>).
  - One picker open at a time; Escape, a click elsewhere or focus leaving it closes it. Without
    this script the picker still works: a <details> of plain links.
  - The kit's own controls (the animation pause buttons, the phone menu's expand buttons) are
    labelled in English by its scripts; they get the page's language from #lang-strings.
*/
const strings = (() => {
  try { return JSON.parse(document.getElementById('lang-strings').textContent); } catch { return {}; }
})();

document.addEventListener('click', e => {
  const a = e.target.closest?.('a[hreflang]');
  if (!a || !a.closest('.lang, .nav__item--lang')) return;
  try { localStorage.setItem('lang', a.hreflang.toLowerCase()); } catch { /* storage off: nothing to save */ }
});

const pickers = [...document.querySelectorAll('details.lang')];
const close = (d, focus) => { if (!d.open) return; d.open = false; if (focus) d.querySelector('summary')?.focus(); };
document.addEventListener('click', e => pickers.forEach(d => { if (!d.contains(e.target)) close(d); }));
document.addEventListener('keydown', e => {
  if (e.key === 'Escape') pickers.forEach(d => { if (d.open) close(d, true); });
});
pickers.forEach(d => {
  d.addEventListener('focusout', e => { if (e.relatedTarget && !d.contains(e.relatedTarget)) close(d); });
});

const KIT = { 'Pause animation': strings['Pause animation'], 'Play animation': strings['Play animation'] };
const relabel = el => {
  for (const attr of ['aria-label', 'title']) {
    const v = el.getAttribute(attr);
    if (!v) continue;
    let t = null;
    if (el.matches('.nav__item--lang > .nav__expand')) t = strings['Show languages'];
    else if (KIT[v]) t = KIT[v];
    else {
      const m = /^Show (.+) links$/.exec(v);
      if (m && strings['Show {label} links']) t = strings['Show {label} links'].replace('{label}', m[1]);
    }
    if (t && t !== v) el.setAttribute(attr, t);
  }
};
document.querySelectorAll('[aria-label], [title]').forEach(relabel);
new MutationObserver(list => {
  for (const m of list) {
    if (m.type === 'attributes') relabel(m.target);
    else m.addedNodes.forEach(n => { if (n.nodeType === 1) [n, ...n.querySelectorAll('[aria-label], [title]')].forEach(relabel); });
  }
}).observe(document.documentElement, { subtree: true, childList: true, attributes: true, attributeFilter: ['aria-label', 'title'] });
