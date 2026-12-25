#!/usr/bin/env node
// Behavioral regression test for BLOCKER_AT_JS in unbrowse-browser/cli/src/native/element.rs.
// Verifies that decorative empty non-interactive sibling overlays (e.g. button ripple layers)
// tightly scoped to the target element's bounding box do not block clicks, while real blockers
// (modals, text banners, interactive siblings, large backdrops, non-siblings) still block.

import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, '../..');
const elementRsPath = process.env.ELEMENT_RS_PATH || path.join(repoRoot, 'unbrowse-browser/cli/src/native/element.rs');

const src = fs.readFileSync(elementRsPath, 'utf8');
const match = src.match(/const BLOCKER_AT_JS: &str = r#"(.*?)^}"#;/ms);
assert.ok(match, `Could not extract BLOCKER_AT_JS from ${elementRsPath}`);

const blockerAt = eval(`(${match[1]}})`);
assert.equal(typeof blockerAt, 'function', 'BLOCKER_AT_JS must evaluate to a function');

function makeEl({
  tag = 'DIV',
  id = '',
  className = '',
  text = '',
  parent = null,
  rect = { left: 100, right: 200, top: 100, bottom: 140, width: 100, height: 40 },
  matchedSelectors = [],
} = {}) {
  return {
    tagName: tag.toUpperCase(),
    id,
    className,
    innerText: text,
    textContent: text,
    parentElement: parent,
    parentNode: parent,
    getBoundingClientRect: () => rect,
    matches: (selectorList) => {
      const tokens = selectorList.split(',').map((s) => s.trim());
      return matchedSelectors.some((sel) => tokens.includes(sel));
    },
    closest: () => null,
  };
}

function makeDoc(hit) {
  return {
    elementFromPoint: () => hit,
  };
}

const wrapper = makeEl({ tag: 'DIV', id: 'btn-wrap' });
const targetBtn = makeEl({
  tag: 'BUTTON',
  text: 'Continue',
  parent: wrapper,
  rect: { left: 100, right: 220, top: 200, bottom: 240, width: 120, height: 40 },
  matchedSelectors: ['button'],
});

// 1. Decorative empty non-interactive sibling ripple tightly scoped to button -> ALLOWED (null)
const ripple = makeEl({
  tag: 'DIV',
  className: 'VfPpkd-RLmnJb',
  text: '',
  parent: wrapper,
  rect: { left: 96, right: 224, top: 196, bottom: 244, width: 128, height: 48 },
});
assert.equal(
  blockerAt(makeDoc(ripple), targetBtn, 160, 220),
  null,
  'decorative sibling overlay tightly scoped to button must not block clicks'
);

// 2. Sibling with text (e.g. banner) -> BLOCKED
const textSibling = makeEl({
  tag: 'DIV',
  className: 'cookie-banner',
  text: 'Accept cookies',
  parent: wrapper,
  rect: { left: 100, right: 220, top: 200, bottom: 240, width: 120, height: 40 },
});
assert.equal(
  blockerAt(makeDoc(textSibling), targetBtn, 160, 220),
  'div.cookie-banner',
  'sibling overlay with text must still block clicks'
);

// 3. Sibling modal/dialog -> BLOCKED
const modalSibling = makeEl({
  tag: 'DIV',
  className: 'modal-box',
  text: '',
  parent: wrapper,
  rect: { left: 100, right: 220, top: 200, bottom: 240, width: 120, height: 40 },
  matchedSelectors: ['[role="dialog"]'],
});
assert.equal(
  blockerAt(makeDoc(modalSibling), targetBtn, 160, 220),
  'div.modal-box',
  'sibling dialog must still block clicks'
);

// 4. Sibling interactive element (e.g. icon-only role=button) -> BLOCKED
const iconBtnSibling = makeEl({
  tag: 'DIV',
  className: 'icon-close',
  text: '',
  parent: wrapper,
  rect: { left: 100, right: 220, top: 200, bottom: 240, width: 120, height: 40 },
  matchedSelectors: ['[role="button"]'],
});
assert.equal(
  blockerAt(makeDoc(iconBtnSibling), targetBtn, 160, 220),
  'div.icon-close',
  'interactive sibling must still block clicks'
);

// 5. Large sibling backdrop exceeding bounding box pad -> BLOCKED
const backdropSibling = makeEl({
  tag: 'DIV',
  className: 'scrim',
  text: '',
  parent: wrapper,
  rect: { left: 0, right: 1280, top: 0, bottom: 800, width: 1280, height: 800 },
});
assert.equal(
  blockerAt(makeDoc(backdropSibling), targetBtn, 160, 220),
  'div.scrim',
  'large sibling backdrop must still block clicks'
);

// 6. Unrelated non-sibling overlay -> BLOCKED
const otherParent = makeEl({ tag: 'DIV', id: 'toast-root' });
const nonSibling = makeEl({
  tag: 'DIV',
  className: 'toast',
  text: '',
  parent: otherParent,
  rect: { left: 100, right: 220, top: 200, bottom: 240, width: 120, height: 40 },
});
assert.equal(
  blockerAt(makeDoc(nonSibling), targetBtn, 160, 220),
  'div.toast',
  'non-sibling overlay must still block clicks'
);

console.log('DECORATIVE_SIBLING_OVERLAY_BLOCKER_OK');
