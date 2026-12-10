const still = matchMedia('(prefers-reduced-motion: reduce)').matches;

// Copy buttons
const said = document.getElementById('said');
async function copy(button, text) {
  try { await navigator.clipboard.writeText(text); } catch { return; }
  const use = button.querySelector('svg:last-child use');
  use.setAttribute('href', '#check');
  said.textContent = 'Copied';
  setTimeout(() => { use.setAttribute('href', '#copy'); said.textContent = ''; }, 1600);
}
for (const b of document.querySelectorAll('[data-copy]')) b.addEventListener('click', () => copy(b, b.dataset.copy));
const paneCopy = document.querySelector('[data-copy-pane]');
paneCopy.addEventListener('click', () => copy(paneCopy, document.querySelector('pre:not([hidden])').textContent));

// Syntax colour
for (const code of document.querySelectorAll('pre code')) {
  code.innerHTML = code.innerHTML.replace(
    /(\/\/.*)|('[^']*')|\b(const|await|import|from|if|return)\b/g,
    (m, c, s) => `<span class="${c ? 'c' : s ? 's' : 'w'}">${m}</span>`,
  );
}

// Code tabs
const tabs = [...document.querySelectorAll('[role=tab]')];
const select = (tab) => {
  for (const t of tabs) {
    const on = t === tab;
    t.setAttribute('aria-selected', on);
    t.tabIndex = on ? 0 : -1;
    document.getElementById(t.getAttribute('aria-controls')).hidden = !on;
  }
};
tabs.forEach((tab, i) => {
  tab.addEventListener('click', () => select(tab));
  tab.addEventListener('keydown', (e) => {
    const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
    if (!step) return;
    const next = tabs[(i + step + tabs.length) % tabs.length];
    select(next);
    next.focus();
  });
});

// Hero backdrop: parallel rails that switch track, with a pulse on two of them
const rails = document.querySelector('.rails');
const NS = 'http://www.w3.org/2000/svg';
for (let i = 0; i < 16; i++) {
  const y = 240 + i * 34;
  const d = `M-20 ${y}H${430 + i * 14}c150 0 150 -300 300 -300H1460`;
  const path = document.createElementNS(NS, 'path');
  path.setAttribute('d', d);
  path.setAttribute('stroke', '#ffffff');
  path.setAttribute('stroke-opacity', '.075');
  rails.append(path);
  if ((i === 4 || i === 11) && !still) {
    const pulse = path.cloneNode();
    pulse.setAttribute('stroke', '#00ffc4');
    pulse.setAttribute('stroke-opacity', '.9');
    pulse.setAttribute('stroke-dasharray', '90 3000');
    rails.append(pulse);
    pulse.animate([{ strokeDashoffset: 90 }, { strokeDashoffset: -1900 }], { duration: 5200, delay: i * 230, iterations: Infinity, easing: 'cubic-bezier(.5,0,.5,1)' });
  }
}

// Tab meter
document.querySelector('.meter').innerHTML = Array.from({ length: 22 }, (_, i) => `<i class="${i < 14 ? 'on' : ''}"></i>`).join('');

// Example payments arriving in the hero panel
const feed = document.getElementById('feed');
const EVENTS = [
  ['search', 'Web search', 'Receipt on-chain', 2],
  ['chart', 'Market data', 'Over the 0.10 limit', 0],
  ['lang', 'Translation', 'Receipt on-chain', 5],
  ['search', 'Web search', 'Receipt on-chain', 2],
  ['chart', 'Market data', 'Receipt on-chain', 8],
  ['help', 'Unknown service', 'Not an approved payee', 0],
  ['search', 'Web search', 'Receipt on-chain', 2],
];
let cents = 42, n = 0;
function next() {
  const [icon, name, note, cost] = EVENTS[n++];
  const li = document.createElement('li');
  li.className = cost ? 'in' : 'in no';
  li.innerHTML = `<span class="av"><svg><use href="#${icon}"/></svg></span><div><b>${name}</b><small>${note}</small></div><span>${cost ? (cost / 100).toFixed(2) : 'Declined'}</span>`;
  feed.querySelector('.in')?.classList.remove('in');
  feed.lastElementChild.remove();
  feed.prepend(li);
  cents += cost;
  document.getElementById('spent').textContent = (cents / 100).toFixed(2);
  document.getElementById('bar').style.transform = `scaleX(${cents / 100})`;
  if (n < EVENTS.length) setTimeout(next, 2800);
}
if (!still) setTimeout(next, 1800);
