// Full-text popovers for clipped error notes, reusing the shared floating tooltip.

import { esc } from './format.js';
import { hideTooltip, showTooltip } from './charts.js';

const wiredNotes = new WeakSet();
let activeNote = null;

function showNote(el, mode, x, y) {
  const tip = document.getElementById('tip');
  if (!tip) return;
  const owner = `note:${el.dataset.noteKey || 'error'}`;
  const text = el.dataset.noteTip || '';
  activeNote = { owner, el, mode, x, y };
  showTooltip(
    tip,
    `<div class="tip-head">Error details</div><div class="tip-note">${esc(text)}</div>`,
    x,
    y,
    owner,
    true,
  );
}

function clearNote() {
  if (!activeNote) return;
  hideTooltip(document.getElementById('tip'), activeNote.owner);
  activeNote = null;
}

function wireNote(el) {
  if (!el || wiredNotes.has(el)) return;
  wiredNotes.add(el);
  el.addEventListener('pointermove', (event) => {
    if (!el.isConnected) return;
    showNote(el, 'pointer', event.clientX, event.clientY);
  });
  el.addEventListener('pointerleave', () => {
    if (!activeNote || activeNote.el !== el || activeNote.mode !== 'pointer') return;
    clearNote();
  });
  el.addEventListener('focus', () => {
    if (!el.isConnected) return;
    const rect = el.getBoundingClientRect();
    showNote(el, 'focus', rect.left + Math.min(24, rect.width / 2), rect.top - 2);
  });
  el.addEventListener('blur', () => {
    if (!activeNote || activeNote.el !== el || activeNote.mode !== 'focus') return;
    clearNote();
  });
  el.addEventListener('click', () => {
    if (activeNote?.el === el) return;
    const rect = el.getBoundingClientRect();
    showNote(el, 'focus', rect.left + Math.min(24, rect.width / 2), rect.top - 2);
  });
}

/** Wires clipped error notes inside a freshly rendered root and refreshes any active popover. */
export function mountNoteTips(root) {
  if (!root) return;
  for (const el of root.querySelectorAll('[data-note-tip]')) wireNote(el);
  const prior = activeNote;
  if (!prior) return;
  if (prior.el.isConnected) return;
  if (prior.mode === 'pointer' && Number.isFinite(prior.x) && Number.isFinite(prior.y)) {
    const target = document.elementFromPoint(prior.x, prior.y);
    const next = target?.closest?.('[data-note-tip]');
    if (next) {
      wireNote(next);
      showNote(next, 'pointer', prior.x, prior.y);
      return;
    }
  }
  clearNote();
}
