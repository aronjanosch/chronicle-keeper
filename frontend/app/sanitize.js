// Minimal HTML sanitizer for rendered markdown (vault pages, Keeper output,
// summaries). Pages and LLM text are untrusted: marked passes raw HTML through,
// so strip what can run script before it reaches dangerouslySetInnerHTML.
// Everything the app's own post-processing emits (wikilink anchors, embed
// spans, data-* attributes, callout blockquotes, <mark>) passes untouched.

// `noscript`/`template` parse differently when re-inserted with scripting on
// (mutation XSS), so they go too.
// SVG animation elements can set href to a javascript: URL after the fact
// (`<animate attributeName="href" to="javascript:…">`), and `use` can pull in
// external SVG; SVG type selectors are case-sensitive, hence the camelCase.
const DROP = 'script,iframe,object,embed,style,link,meta,base,form,noscript,template,frame,frameset,'
  + 'animate,set,animateMotion,animateTransform,use,foreignObject';
const URL_ATTRS = new Set(['href', 'src', 'xlink:href', 'action', 'formaction', 'poster', 'background']);

// True when a URL attribute value would run script or load an active document.
export function unsafeUrl(value) {
  // Browsers ignore control chars and whitespace inside the scheme.
  const v = String(value || '').replace(/[\u0000- \u007f-\u009f]/g, '').toLowerCase();
  if (v.startsWith('javascript:') || v.startsWith('vbscript:')) return true;
  return v.startsWith('data:') && !v.startsWith('data:image/');
}

export function unsafeAttr(name, value) {
  const n = String(name).toLowerCase();
  if (n.startsWith('on')) return true;
  return URL_ATTRS.has(n) && unsafeUrl(value);
}

export function sanitizeHtml(htmlStr) {
  if (!htmlStr) return '';
  // No DOM to parse with: fail closed and show the markup as text.
  if (typeof DOMParser === 'undefined') {
    return String(htmlStr).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
  }
  // A DOMParser document is inert: no scripts run, no images load.
  const doc = new DOMParser().parseFromString(`<body>${htmlStr}</body>`, 'text/html');
  const body = doc.body;
  for (const el of body.querySelectorAll(DROP)) el.remove();
  for (const el of body.querySelectorAll('*')) {
    for (const attr of [...el.attributes]) {
      if (unsafeAttr(attr.name, attr.value)) el.removeAttribute(attr.name);
    }
  }
  return body.innerHTML;
}
