import assert from 'node:assert/strict';
import { unsafeUrl, unsafeAttr, sanitizeHtml } from './sanitize.js';

assert.ok(unsafeUrl('javascript:alert(1)'));
assert.ok(unsafeUrl(' JaVa\tScRiPt:alert(1)'));
assert.ok(unsafeUrl('vbscript:msgbox'));
assert.ok(unsafeUrl('data:text/html,<script>alert(1)</script>'));
assert.ok(!unsafeUrl('data:image/png;base64,AAAA'));
assert.ok(!unsafeUrl('https://example.com/a.png'));
assert.ok(!unsafeUrl('#heading'));
assert.ok(!unsafeUrl(''));

assert.ok(unsafeAttr('onerror', 'x'));
assert.ok(unsafeAttr('ONCLICK', 'x'));
assert.ok(unsafeAttr('xlink:href', 'javascript:x'));
assert.ok(!unsafeAttr('data-path', 'javascript:x')); // inert data attribute
assert.ok(!unsafeAttr('class', 'ck-wikilink'));
assert.ok(!unsafeAttr('href', 'https://example.com'));

// Without a DOM (node) the sanitizer fails closed: markup becomes text.
assert.equal(sanitizeHtml(''), '');
assert.equal(sanitizeHtml('<img src=x onerror=alert(1)>'), '&lt;img src=x onerror=alert(1)&gt;');
