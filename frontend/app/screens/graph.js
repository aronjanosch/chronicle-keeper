// Graph view (Phase 9D): the whole world as a force-directed map. Nodes =
// pages (kind-colored), edges = wikilinks (gray) + typed relations (burgundy).
// Overlays: search (focus a page), kind/orphan filters, zoom/fit controls.
import { html, useEffect, useMemo, useRef, useState } from '../../vendor/htm-preact-standalone.mjs';
import { navigate, useStore } from '../core.js';
import { Shell, Sidebar, Topbar } from '../shell.js';
import { Empty, openContextMenu } from '../ui.js';
import { loadVaultTree, loadVaultLinks, loadRelations } from '../actions.js';
import { buildGraph, GraphCanvas, colorForKind, localScope, HIERARCHY_PREDICATES } from '../graph.js';
import { KINDS } from './codex.js';
import { openPageEvt } from '../tabs.js';
import { openInNewTab } from '../core.js';

const overlayBox = {
  position: 'absolute', display: 'flex', alignItems: 'center', gap: 8,
  padding: '7px 12px', background: 'var(--surface-raised)', border: '1px solid var(--rule)',
  borderRadius: 8, fontSize: 11.5, color: 'var(--ink-soft)', boxShadow: 'var(--shadow-raised)',
};

function Legend({ hiddenKinds, onToggleKind, hideOrphans, onToggleOrphans, predicates, hiddenPredicates, onTogglePredicate, showLinks, onToggleLinks }) {
  return html`<div style=${{ ...overlayBox, left: 14, bottom: 12, gap: 12, flexWrap: 'wrap', maxWidth: 640 }}>
    ${KINDS.map((k) => {
      const off = hiddenKinds.has(k.value);
      return html`<span key=${k.value} title=${off ? `Show ${k.label}` : `Hide ${k.label}`}
        onClick=${() => onToggleKind(k.value)}
        style=${{ display: 'flex', alignItems: 'center', gap: 5, cursor: 'pointer', opacity: off ? 0.35 : 1, textDecoration: off ? 'line-through' : 'none' }}>
        <span style=${{ width: 8, height: 8, borderRadius: 999, background: colorForKind(k.value) }} />${k.label}
      </span>`;
    })}
    <span onClick=${onToggleLinks} title=${showLinks ? 'Hide wikilinks' : 'Show wikilinks'}
      style=${{ display: 'flex', alignItems: 'center', gap: 5, cursor: 'pointer', borderLeft: '1px solid var(--rule-soft)', paddingLeft: 12, opacity: showLinks ? 1 : 0.35, textDecoration: showLinks ? 'none' : 'line-through' }}>
      <span style=${{ width: 14, height: 2, background: 'rgba(31,24,19,.35)' }} />links
    </span>
    ${predicates.map((p) => {
      const off = hiddenPredicates.has(p);
      return html`<span key=${p} title=${off ? `Show ${p} edges` : `Hide ${p} edges`}
        onClick=${() => onTogglePredicate(p)}
        style=${{ display: 'flex', alignItems: 'center', gap: 5, cursor: 'pointer', opacity: off ? 0.35 : 1, textDecoration: off ? 'line-through' : 'none' }}>
        <span style=${{ width: 14, height: 2, background: 'rgba(90,72,65,.45)' }} />${p}
      </span>`;
    })}
    <span onClick=${onToggleOrphans} title="Pages without any links"
      style=${{ display: 'flex', alignItems: 'center', gap: 5, cursor: 'pointer', borderLeft: '1px solid var(--rule-soft)', paddingLeft: 12, color: hideOrphans ? 'var(--burgundy)' : 'inherit' }}>
      ${hideOrphans ? 'orphans hidden' : 'hide orphans'}
    </span>
  </div>`;
}

// Phase 21C: presets are just saved knob settings — a preset button sets
// showLinks + which predicates are visible, nothing else. Family/Containment
// land on hierarchy predicates, so the layout auto-switches to tree.
const PRESETS = [
  { label: 'World', links: true, predicates: null },
  { label: 'Family', links: false, predicates: ['parent', 'child', 'spouse'] },
  { label: 'Allegiances', links: false, predicates: ['member_of', 'ally', 'enemy'] },
  { label: 'Containment', links: false, predicates: ['part_of'] },
];

function Presets({ onApply }) {
  return html`<span style=${{ display: 'flex', alignItems: 'center', gap: 4 }}>
    ${PRESETS.map((p) => html`<button key=${p.label} title=${`Preset: ${p.label}`} onClick=${() => onApply(p)}
      style=${{ fontFamily: 'var(--font-mono)', fontSize: 11, padding: '2px 8px', borderRadius: 999,
        border: '1px solid var(--rule)', background: 'none', color: 'var(--ink-soft)', cursor: 'pointer' }}>
      ${p.label}
    </button>`)}
  </span>`;
}

const ctlBtn = {
  width: 26, height: 26, display: 'flex', alignItems: 'center', justifyContent: 'center',
  background: 'none', border: 'none', borderRadius: 5, cursor: 'pointer',
  color: 'var(--ink-soft)', fontSize: 14, lineHeight: 1, padding: 0,
};

function Controls({ api }) {
  const btn = (label, title, run) => html`<button style=${ctlBtn} title=${title} onClick=${run}
    onMouseEnter=${(e) => { e.currentTarget.style.background = 'rgba(120,90,40,.1)'; }}
    onMouseLeave=${(e) => { e.currentTarget.style.background = 'none'; }}>${label}</button>`;
  return html`<div style=${{ ...overlayBox, right: 14, top: 12, padding: 4, gap: 2 }}>
    ${btn('+', 'Zoom in', () => api.current?.zoom(1.25))}
    ${btn('−', 'Zoom out', () => api.current?.zoom(0.8))}
    ${btn('⤢', 'Fit to view', () => api.current?.fit())}
    ${btn('↺', 'Re-run layout', () => api.current?.relayout())}
  </div>`;
}

const MAX_DEPTH = 4;

export function GraphScreen() {
  const store = useStore();
  const c = store.campaign;
  const apiRef = useRef(null);
  const [hiddenKinds, setHiddenKinds] = useState(() => new Set());
  const [hiddenNodes, setHiddenNodes] = useState(() => new Set());
  const [hideOrphans, setHideOrphans] = useState(false);
  // Phase 21B: which typed-relation predicates to draw, plus untyped wikilinks.
  const [hiddenPredicates, setHiddenPredicates] = useState(() => new Set());
  const [showLinks, setShowLinks] = useState(true);
  const [query, setQuery] = useState('');
  // Phase 21A: default to standing on whatever page you came from (an explicit
  // centerPath route param wins — set by "Open in full graph" — else the last
  // page you had open). No prior page (fresh world) → global is the only option.
  const [centerPath, setCenterPath] = useState(() => store.route?.params?.centerPath || store.currentPage?.path || null);
  const [scope, setScope] = useState(() => (store.route?.params?.centerPath || store.currentPage?.path ? 'local' : 'global'));
  const [depth, setDepth] = useState(1);

  useEffect(() => {
    if (!c) return;
    loadVaultTree(c.campaign_id);
    loadVaultLinks(c.campaign_id);
    loadRelations(c.campaign_id);
  }, [c?.campaign_id, store.dirty_vault]);

  const pages = store.vaultPages || [];
  const links = (store.vaultLinks || {}).links || [];
  const relations = (store.vaultRelations || []);
  // Rebuild on any rename or kind change, not just when counts move — but not
  // on every reload with identical content, which would restart the layout.
  const graphKey = useMemo(() => [
    pages.map((p) => `${p.path}|${p.title}|${p.kind}`).join('\n'),
    links.map((l) => `${l.source_path}>${l.target_path}`).join('\n'),
    relations.map((r) => `${r.source_path}>${r.predicate}>${r.target_path}`).join('\n'),
  ].join('\u0000'), [pages, links, relations]);
  const graph = useMemo(() => buildGraph(pages, links, relations), [graphKey]);

  const matches = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return null;
    return new Set(graph.nodes.filter((n) => (n.title || '').toLowerCase().includes(q)).map((n) => n.path));
  }, [query, graph]);

  const toggleKind = (k) => setHiddenKinds((prev) => {
    const next = new Set(prev);
    if (next.has(k)) next.delete(k); else next.add(k);
    return next;
  });

  // Phase 21B: predicate vocabulary is a frontmatter convention, not a fixed
  // enum — list whatever the world actually uses.
  const predicates = useMemo(
    () => [...new Set(relations.map((r) => r.predicate).filter(Boolean))].sort(),
    [relations],
  );
  const togglePredicate = (p) => setHiddenPredicates((prev) => {
    const next = new Set(prev);
    if (next.has(p)) next.delete(p); else next.add(p);
    return next;
  });
  const applyPreset = (p) => {
    setShowLinks(p.links);
    setHiddenPredicates(p.predicates ? new Set(predicates.filter((x) => !p.predicates.includes(x))) : new Set());
  };
  // Links off + a hierarchy predicate (parent/part_of) visible → tree reads
  // better than force; any other combination (incl. "World") stays force.
  const layoutMode = !showLinks && predicates.some((p) => !hiddenPredicates.has(p) && HIERARCHY_PREDICATES.has(p))
    ? 'tree' : 'force';

  const centerNode = centerPath ? graph.nodes.find((n) => n.path === centerPath) : null;
  // A stale centerPath (its page got deleted) makes localScope return null —
  // same as global, no separate error state to design for.
  const effectiveScope = centerNode ? scope : 'global';
  const scopePaths = useMemo(
    () => (effectiveScope === 'local' ? localScope(graph.nodes, graph.edges, centerPath, depth) : null),
    [effectiveScope, centerPath, depth, graph],
  );

  const outOfScopeHidden = useMemo(() => {
    if (!scopePaths) return hiddenNodes;
    const s = new Set(hiddenNodes);
    for (const n of graph.nodes) if (!scopePaths.has(n.path)) s.add(n.path);
    return s;
  }, [scopePaths, hiddenNodes, graph]);

  // Re-fit once the scoped node set settles so switching center/depth doesn't
  // strand the view on empty canvas.
  useEffect(() => {
    const t = setTimeout(() => apiRef.current?.fit(), 60);
    return () => clearTimeout(t);
  }, [scopePaths]);

  const visible = graph.nodes.filter((n) => !hiddenKinds.has(n.kind) && !outOfScopeHidden.has(n.path) && !(hideOrphans && n.degree === 0));
  const filtered = visible.length !== graph.nodes.length;

  const nodeMenu = (n, e) => openContextMenu(e, [
    { label: 'Open', icon: 'book', onClick: () => navigate('page', { path: n.path }) },
    { label: 'Open in new tab', icon: 'plus', onClick: () => openInNewTab(n.path) },
    { label: 'Focus', icon: 'search', onClick: () => apiRef.current?.focus(n.path) },
    { label: 'Center graph here', icon: 'link', onClick: () => { setCenterPath(n.path); setScope('local'); } },
    '-',
    { label: 'Hide from graph', icon: 'eye', onClick: () => setHiddenNodes((prev) => new Set(prev).add(n.path)) },
  ]);

  const topbar = html`<${Topbar} crumbs=${[
    { label: 'Worlds', onClick: () => navigate('library') },
    { label: c.name, onClick: () => navigate('campaign', { id: c.campaign_id }) },
    'Graph',
  ]} right=${html`<span style=${{ fontSize: 11.5, fontFamily: 'var(--font-mono)', color: 'var(--ink-faint)' }}>
    ${filtered ? `${visible.length} of ${graph.nodes.length}` : graph.nodes.length} pages · ${graph.edges.length} links
  </span>`} />`;

  if (!c) { navigate('library'); return null; }

  return html`<${Shell} sidebar=${html`<${Sidebar} variant="campaign" active="graph" campaign=${c} />`}
    topbar=${topbar} bodyStyle=${{ padding: 0 }}>
    <div style=${{ position: 'relative', height: '100%', background: 'var(--paper)' }}>
      ${graph.nodes.length
        ? html`<${GraphCanvas} nodes=${graph.nodes} edges=${graph.edges}
            hiddenKinds=${hiddenKinds} hiddenPaths=${outOfScopeHidden} hideOrphans=${hideOrphans}
            hiddenPredicates=${hiddenPredicates} showLinks=${showLinks} layoutMode=${layoutMode}
            matches=${matches} apiRef=${apiRef}
            onOpen=${(path, e) => openPageEvt(path, e)} onNodeMenu=${nodeMenu} />
          ${hiddenNodes.size > 0 && html`<div style=${{ ...overlayBox, right: 14, top: 50, padding: '5px 10px', cursor: 'pointer' }}
            title="Show the individually hidden pages again" onClick=${() => setHiddenNodes(new Set())}>
            ${hiddenNodes.size} hidden · show
          </div>`}
          <div style=${{ ...overlayBox, left: 14, top: 12, padding: '5px 10px', flexWrap: 'wrap', rowGap: 6, maxWidth: 520 }}>
            <button title=${centerNode ? (effectiveScope === 'local' ? 'Show the whole world' : `Center on ${centerNode.title}`) : 'Open a page first to center on it'}
              disabled=${!centerNode}
              onClick=${() => setScope((s) => (s === 'local' ? 'global' : 'local'))}
              style=${{ fontFamily: 'var(--font-mono)', fontSize: 11, padding: '2px 8px', borderRadius: 999,
                border: '1px solid var(--rule)', background: effectiveScope === 'local' ? 'var(--burgundy)' : 'none',
                color: effectiveScope === 'local' ? 'var(--paper)' : 'var(--ink-soft)',
                cursor: centerNode ? 'pointer' : 'default', opacity: centerNode ? 1 : 0.4 }}>
              ${effectiveScope === 'local' ? 'Local' : 'Global'}
            </button>
            ${effectiveScope === 'local' && centerNode && html`<span style=${{ fontSize: 11.5, color: 'var(--ink-soft)', maxWidth: 140, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}
              title=${centerNode.title}>${centerNode.title}</span>
              <span style=${{ display: 'flex', alignItems: 'center', gap: 3 }}>
                <button title="Fewer hops" disabled=${depth <= 1} onClick=${() => setDepth((d) => Math.max(1, d - 1))} style=${ctlBtn}>−</button>
                <span style=${{ fontVariantNumeric: 'tabular-nums', fontSize: 11, minWidth: 46, textAlign: 'center' }}>${depth} hop${depth > 1 ? 's' : ''}</span>
                <button title="More hops" disabled=${depth >= MAX_DEPTH} onClick=${() => setDepth((d) => Math.min(MAX_DEPTH, d + 1))} style=${ctlBtn}>+</button>
              </span>`}
            <span style=${{ width: 1, height: 14, background: 'var(--rule-soft)' }} />
            <input value=${query} placeholder="Find page…"
              onInput=${(e) => setQuery(e.target.value)}
              onKeyDown=${(e) => {
                if (e.key === 'Enter' && matches && matches.size) apiRef.current?.focus(matches.values().next().value);
                if (e.key === 'Escape') setQuery('');
              }}
              style=${{ background: 'none', border: 'none', outline: 'none', fontSize: 12.5, color: 'var(--ink)', width: 130, fontFamily: 'inherit' }} />
            ${matches && html`<span style=${{ fontVariantNumeric: 'tabular-nums', fontSize: 11, color: matches.size ? 'var(--ochre)' : 'var(--ink-faint)' }}>
              ${matches.size ? `${matches.size} ⏎` : 'no match'}
            </span>`}
            ${predicates.length > 0 && html`<span style=${{ width: 1, height: 14, background: 'var(--rule-soft)' }} />
              <${Presets} onApply=${applyPreset} />`}
          </div>
          <${Controls} api=${apiRef} />
          <div style=${{ position: 'absolute', right: 14, bottom: 12, fontSize: 11, color: 'var(--ink-faint)', fontFamily: 'var(--font-mono)' }}>
            click select · double-click open · drag moves
          </div>
          <${Legend} hiddenKinds=${hiddenKinds} onToggleKind=${toggleKind}
            hideOrphans=${hideOrphans} onToggleOrphans=${() => setHideOrphans((v) => !v)}
            predicates=${predicates} hiddenPredicates=${hiddenPredicates} onTogglePredicate=${togglePredicate}
            showLinks=${showLinks} onToggleLinks=${() => setShowLinks((v) => !v)} />`
        : html`<div style=${{ padding: 40 }}><${Empty} icon="link" title="Nothing to map yet">Create some pages and link them with <code>[[wikilinks]]</code>.</${Empty}></div>`}
    </div>
  </${Shell}>`;
}
