// Screen 04 — Session Detail: pipeline strip, summary prose, speakers, and
// metadata. Preparation and post-session review run as Keeper skills.
import { html, useState, useEffect } from '../../vendor/htm-preact-standalone.mjs';
import { navigate, openModal, fmtDate, fmtDateTime, toneFor } from '../core.js';
import { deleteArtifact, artifactContent, deleteSession, openCampaign, runTranscribe, saveSessionMetadata, saveSummaryEdit, createManualSummary, loadSession, importTranscript, setSessionReviewed } from '../actions.js';
import { Shell, Sidebar, Topbar } from '../shell.js';
import { Icon, Sigil, Btn, Pipeline, Markdown, Empty, Menu, Card } from '../ui.js';
import { loadPrep, prepOps } from '../prep.js';
import { runSkillChat, reviewSessionChat, sessionLabel } from '../keeperPanel.js';

// Read a transcript file the user made elsewhere. Plain file input rather than a
// drop zone: this is a rare, deliberate action, not part of the normal flow.
function pickTranscriptFile() {
  const el = document.createElement('input');
  el.type = 'file';
  el.accept = '.txt,.md,.srt,.vtt,.json,text/plain';
  el.onchange = async () => {
    const file = el.files && el.files[0];
    if (!file) return;
    await importTranscript(await file.text(), file.name);
  };
  el.click();
}

// "manual" marks a summary written by hand (no model involved).
function artifactSource(a) {
  if (a.provider === 'manual') return 'written by hand';
  return [a.provider, a.model].filter(Boolean).join(' / ');
}

// Where a transcript came from: the bundled engine runs locally, `import` is
// a file the user brought, anything else is a cloud speech-to-text provider.
function transcriptOrigin(provider) {
  if (provider === 'sherpa') return 'on-device';
  if (provider === 'import') return 'imported';
  // The example world ships a sample transcript; nothing was transcribed.
  if (provider === 'example' || !provider) return '';
  return 'cloud';
}

function SpeakerChip({ s, gms = [] }) {
  const ch = s.character_name || s.player_name || `track ${s.track_id}`;
  // A configured GM (primary or co-GM) counts even when the label is their own name.
  const isGM = gms.some((g) => g.toLowerCase() === (s.player_name || '').trim().toLowerCase())
    || /game ?master|gm/i.test(ch);
  return html`<div style=${{ display: 'flex', alignItems: 'center', gap: 10, padding: '10px 12px', background: 'var(--surface)', border: '1px solid var(--rule-soft)', borderRadius: 6 }}>
    <${Sigil} ch=${isGM ? 'GM' : (ch[0] || '?').toUpperCase()} tone=${isGM ? 'ink' : toneFor(s.player_name || ch)} />
    <div style=${{ flex: 1, minWidth: 0 }}>
      <div style=${{ fontFamily: 'var(--font-display)', fontSize: 13.5, fontWeight: 500, color: 'var(--ink)', whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' }}>${ch}</div>
      <div style=${{ fontSize: 11, color: 'var(--ink-muted)', marginTop: 1 }}>
        ${s.player_name || '—'}${s.pronouns ? html` <span style=${{ color: 'var(--ink-ghost)' }}> · ${s.pronouns}</span>` : ''}
      </div>
    </div>
    <div style=${{ fontFamily: 'var(--font-mono)', fontSize: 11, color: 'var(--ink-faint)' }}>track-${s.track_id}</div>
  </div>`;
}

function ChipRow({ ic, tone, label, items }) {
  if (!items.length) return null;
  return html`<div style=${{ display: 'flex', alignItems: 'flex-start', gap: 12, padding: '10px 0', borderBottom: '1px solid var(--rule-soft)' }}>
    <div style=${{ width: 24, height: 24, borderRadius: 4, flex: '0 0 auto', background: `var(--${tone}-50)`, color: tone === 'ink-blue' ? 'var(--ink-blue)' : `var(--${tone})`, display: 'flex', alignItems: 'center', justifyContent: 'center' }}>
      <${Icon} name=${ic} size=${12} />
    </div>
    <div style=${{ width: 90, fontSize: 11.5, fontWeight: 600, color: 'var(--ink-muted)', letterSpacing: '0.06em', textTransform: 'uppercase', paddingTop: 4 }}>${label}</div>
    <div style=${{ flex: 1, display: 'flex', flexWrap: 'wrap', gap: 4 }}>
      ${items.map((it, i) => html`<span key=${i} style=${{ padding: '3px 8px', background: 'var(--paper-deep)', color: 'var(--ink-soft)', border: '1px solid var(--rule-soft)', borderRadius: 4, fontSize: 11.5 }}>${it}</span>`)}
    </div>
  </div>`;
}

// The five metadata lists shown (and now edited) in the "What happened" card.
const META_CATS = [
  { key: 'characters', ic: 'users', tone: 'burgundy', label: 'NPCs' },
  { key: 'locations', ic: 'map', tone: 'moss', label: 'Places' },
  { key: 'items', ic: 'gem', tone: 'ochre', label: 'Items' },
  { key: 'events', ic: 'flame', tone: 'ochre', label: 'Events' },
  { key: 'tags', ic: 'tag', tone: 'ink-blue', label: 'Tags', mono: true },
];

// One editable row: existing items as removable chips + an input that commits
// on Enter, comma, or blur. Comma-pasting several at once splits them.
function TagEditor({ ic, tone, label, items, mono, onChange }) {
  const [draft, setDraft] = useState('');
  const commit = (raw) => {
    const adds = raw.split(',').map((x) => x.trim()).filter((x) => x && !items.includes(x));
    if (adds.length) onChange([...items, ...adds]);
    setDraft('');
  };
  const onKey = (e) => {
    if (e.key === 'Enter' || e.key === ',') { e.preventDefault(); commit(draft); }
    else if (e.key === 'Backspace' && !draft && items.length) { onChange(items.slice(0, -1)); }
  };
  const chip = (it, i) => html`<span key=${i} style=${{ display: 'inline-flex', alignItems: 'center', gap: 4, padding: mono ? '2px 4px 2px 7px' : '3px 4px 3px 8px', background: 'var(--paper-deep)', color: 'var(--ink-soft)', border: '1px solid var(--rule-soft)', borderRadius: mono ? 3 : 4, fontSize: 11.5, fontFamily: mono ? 'var(--font-mono)' : 'inherit' }}>
    ${mono ? '#' : ''}${it}
    <button type="button" onClick=${() => onChange(items.filter((_, j) => j !== i))} title="Remove"
      style=${{ display: 'flex', alignItems: 'center', justifyContent: 'center', width: 14, height: 14, padding: 0, border: 'none', background: 'transparent', color: 'var(--ink-faint)', cursor: 'pointer', borderRadius: 3 }}>
      <${Icon} name="x" size=${9} />
    </button>
  </span>`;
  return html`<div style=${{ display: 'flex', alignItems: 'flex-start', gap: 12, padding: '10px 0', borderBottom: '1px solid var(--rule-soft)' }}>
    <div style=${{ width: 24, height: 24, borderRadius: 4, flex: '0 0 auto', background: `var(--${tone}-50)`, color: tone === 'ink-blue' ? 'var(--ink-blue)' : `var(--${tone})`, display: 'flex', alignItems: 'center', justifyContent: 'center' }}>
      <${Icon} name=${ic} size=${12} />
    </div>
    <div style=${{ width: 90, fontSize: 11.5, fontWeight: 600, color: 'var(--ink-muted)', letterSpacing: '0.06em', textTransform: 'uppercase', paddingTop: 6 }}>${label}</div>
    <div style=${{ flex: 1, display: 'flex', flexWrap: 'wrap', gap: 4, alignItems: 'center' }}>
      ${items.map(chip)}
      <input value=${draft} onInput=${(e) => setDraft(e.target.value)} onKeyDown=${onKey} onBlur=${() => commit(draft)}
        placeholder=${items.length ? 'Add…' : `Add ${label.toLowerCase()}…`}
        style=${{ flex: '1 0 80px', minWidth: 80, padding: '3px 4px', border: 'none', background: 'transparent', fontSize: 11.5, fontFamily: mono ? 'var(--font-mono)' : 'inherit', color: 'var(--ink)', outline: 'none' }} />
    </div>
  </div>`;
}

// "What happened" — read-only chip view with an inline editor toggled in place.
// Edits write the whole metadata object; the backend replaces it wholesale, so
// this is the single source of truth (the session modal no longer touches it).
function WhatHappened({ sess }) {
  const cam = sess.campaign || {};
  const md = sess.metadata || {};
  const [draft, setDraft] = useState(null); // null = view mode
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState(null);

  const start = () => { setErr(null); setDraft(Object.fromEntries(META_CATS.map((c) => [c.key, [...(md[c.key] || [])]]))); };
  const cancel = () => { setDraft(null); setErr(null); };
  const setCat = (key, list) => setDraft((d) => ({ ...d, [key]: list }));
  async function save() {
    setBusy(true); setErr(null);
    try {
      await saveSessionMetadata({
        session_id: sess.session_id, campaign_id: cam.campaign_id || null,
        session_number: cam.session_number || null, title: cam.title || null, date: cam.date || null,
        metadata: draft, notes: cam.notes || null,
      });
      await loadSession(sess.session_id);
      setDraft(null);
    } catch (e) { setErr(e.message); }
    setBusy(false);
  }

  const editing = draft !== null;
  const hasAny = META_CATS.some((c) => (md[c.key] || []).length);

  return html`<div style=${{ background: 'var(--surface)', border: '1px solid var(--rule)', borderRadius: 8, overflow: 'hidden' }}>
    <div style=${{ padding: '12px 16px', borderBottom: '1px solid var(--rule-soft)', display: 'flex', alignItems: 'center', gap: 8 }}>
      <${Icon} name="tag" size=${13} className="ck-ink-muted" />
      <h3 style=${{ fontFamily: 'var(--font-display)', fontSize: 15, fontWeight: 500 }}>What happened</h3>
      <span style=${{ flex: 1 }} />
      ${editing
        ? html`<${Btn} kind="ghost" size="sm" disabled=${busy} onClick=${cancel}>Cancel</${Btn}>
            <${Btn} kind="primary" size="sm" disabled=${busy} onClick=${save}>${busy ? 'Saving…' : 'Save'}</${Btn}>`
        : html`<${Btn} kind="ghost" size="sm" icon="edit" onClick=${start}>Edit</${Btn}>`}
    </div>
    <div style=${{ padding: '4px 16px 12px' }}>
      ${err && html`<div style=${{ color: 'var(--burgundy-700)', fontSize: 12.5, padding: '8px 0' }}>${err}</div>`}
      ${editing
        ? META_CATS.map((c) => html`<${TagEditor} key=${c.key} ic=${c.ic} tone=${c.tone} label=${c.label} mono=${c.mono} items=${draft[c.key]} onChange=${(list) => setCat(c.key, list)} />`)
        : hasAny
          ? html`
            <${ChipRow} ic="users" tone="burgundy" label="NPCs" items=${md.characters || []} />
            <${ChipRow} ic="map" tone="moss" label="Places" items=${md.locations || []} />
            <${ChipRow} ic="gem" tone="ochre" label="Items" items=${md.items || []} />
            <${ChipRow} ic="flame" tone="ochre" label="Events" items=${md.events || []} />
            ${(md.tags?.length) ? html`<div style=${{ display: 'flex', alignItems: 'flex-start', gap: 12, padding: '10px 0' }}>
              <div style=${{ width: 24, flex: '0 0 auto' }} />
              <div style=${{ width: 90, fontSize: 11.5, fontWeight: 600, color: 'var(--ink-muted)', letterSpacing: '0.06em', textTransform: 'uppercase', paddingTop: 4 }}>Tags</div>
              <div style=${{ flex: 1, display: 'flex', flexWrap: 'wrap', gap: 4 }}>
                ${md.tags.map((t, i) => html`<span key=${i} style=${{ padding: '3px 7px', borderRadius: 3, background: 'var(--paper-deep)', fontSize: 11, fontFamily: 'var(--font-mono)', color: 'var(--ink-muted)' }}>#${t}</span>`)}
              </div>
            </div>` : ''}`
          : html`<div style=${{ fontSize: 12.5, color: 'var(--ink-muted)', fontStyle: 'italic', padding: '8px 4px' }}>Nothing recorded yet — summarize, or add NPCs, places, items, events and tags by hand.</div>`}
    </div>
  </div>`;
}

function ArtifactList({ kind, items }) {
  if (!items.length) return null;
  const label = kind === 'transcripts' ? 'Transcripts' : 'Summaries';
  return html`<div style=${{ marginTop: 10 }}>
    <div style=${{ fontSize: 11, fontWeight: 600, letterSpacing: '0.08em', textTransform: 'uppercase', color: 'var(--ink-faint)', marginBottom: 6 }}>${label} · ${items.length}</div>
    <div style=${{ display: 'flex', flexDirection: 'column', gap: 6 }}>
      ${items.map((a) => html`<div key=${a.id} style=${{ display: 'flex', alignItems: 'center', gap: 10, padding: '8px 10px', background: 'var(--paper)', border: '1px solid var(--rule-soft)', borderRadius: 6 }}>
        <${Icon} name=${kind === 'transcripts' ? 'doc' : 'feather'} size=${13} className="ck-ink-muted" />
        <div style=${{ flex: 1, minWidth: 0 }}>
          <div style=${{ fontSize: 12.5, color: 'var(--ink)' }}>${artifactSource(a)}</div>
          <div style=${{ fontSize: 11, color: 'var(--ink-muted)', fontVariantNumeric: 'tabular-nums' }}>${fmtDateTime(a.created_at)}</div>
        </div>
        <${Btn} kind="ghost" size="sm" icon="eye" onClick=${async () => {
          try { openModal('viewer', { title: artifactSource(a), text: await artifactContent(kind, a.id) }); } catch (e) { openModal('viewer', { title: 'Error', text: e.message }); }
        }}>View</${Btn}>
        <${Btn} kind="danger" size="sm" icon="trash" onClick=${() => openModal('confirm', {
          title: `Delete ${kind === 'transcripts' ? 'transcript' : 'summary'}`,
          message: `Delete this ${kind === 'transcripts' ? 'transcript' : 'summary'}? This cannot be undone.`,
          onConfirm: () => deleteArtifact(kind, a.id),
        })} />
      </div>`)}
    </div>
  </div>`;
}

// Summary prose — read-only Markdown with an inline raw-text editor toggled in
// place. Manual edits persist via PUT; a later re-summary still overwrites them.
function SummaryCard({ store, hasS, hasT }) {
  const latest = store.summaries[0];
  const [draft, setDraft] = useState(null); // null = view mode
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState(null);

  const start = () => { setErr(null); setDraft(store.summaryPreview?.text || ''); };
  const cancel = () => { setDraft(null); setErr(null); };
  async function save() {
    if (!hasS && !draft.trim()) { setErr('Write something first.'); return; }
    setBusy(true); setErr(null);
    try {
      if (hasS) await saveSummaryEdit(latest.id, draft);
      else await createManualSummary(draft);
      setDraft(null);
    } catch (e) { setErr(e.message); }
    setBusy(false);
  }
  const editing = draft !== null;

  return html`<div style=${{ background: 'var(--surface)', border: '1px solid var(--rule)', borderRadius: 8, overflow: 'hidden' }}>
    <div style=${{ padding: '12px 18px', borderBottom: '1px solid var(--rule-soft)', display: 'flex', alignItems: 'center', gap: 10 }}>
      <${Icon} name="feather" size=${14} className="ck-ink-muted" />
      <h3 style=${{ fontFamily: 'var(--font-display)', fontSize: 16, fontWeight: 500, color: 'var(--ink)' }}>Summary</h3>
      ${hasS && html`<span style=${{ fontSize: 11, color: 'var(--ink-muted)', fontFamily: 'var(--font-mono)' }}>· ${artifactSource(latest)}</span>`}
      <span style=${{ flex: 1 }} />
      ${(hasS || editing) && (editing
        ? html`<${Btn} kind="ghost" size="sm" disabled=${busy} onClick=${cancel}>Cancel</${Btn}>
            <${Btn} kind="primary" size="sm" disabled=${busy} onClick=${save}>${busy ? 'Saving…' : 'Save'}</${Btn}>`
        : html`<${Btn} kind="ghost" size="sm" icon="edit" onClick=${start}>Edit</${Btn}>`)}
    </div>
    <div style=${{ padding: editing ? '16px 18px' : '24px 28px' }}>
      ${err && html`<div style=${{ color: 'var(--burgundy-700)', fontSize: 12.5, paddingBottom: 8 }}>${err}</div>`}
      ${editing
        ? html`<textarea value=${draft} onInput=${(e) => setDraft(e.target.value)}
            style=${{ width: '100%', minHeight: 360, resize: 'vertical', padding: '12px 14px', border: '1px solid var(--rule)', borderRadius: 6, background: 'var(--paper)', color: 'var(--ink)', fontFamily: 'var(--font-mono)', fontSize: 12.5, lineHeight: 1.6, outline: 'none', boxSizing: 'border-box' }} />`
        : store.summaryPreview
          ? html`<${Markdown} text=${store.summaryPreview.text}
              codex=${(store.vaultPages || []).map((p) => ({ name: p.title, page: p.path }))} />`
          : html`<${Empty} icon="feather" title=${hasT ? 'Not summarized yet' : 'No transcript yet'}>
              ${hasT ? 'Generate a summary with your chosen LLM.' : 'Transcribe the recording, then summarize — or, for a session you only have notes for, write the summary yourself.'}
              <div style=${{ marginTop: 12 }}>
                <${Btn} kind="secondary" size="sm" icon="edit" onClick=${start}>Write summary yourself</${Btn}>
              </div>
            </${Empty}>`}
    </div>
  </div>`;
}

// The prep is an ordinary Codex page; this card only finds, creates, and opens it.
function PrepCard({ store, sess }) {
  const [prep, setPrep] = useState(null);
  const [err, setErr] = useState(null);
  const cam = sess.campaign || {};
  useEffect(() => {
    loadPrep(sess.session_id).then(setPrep).catch((e) => setErr(e.message));
  }, [sess.session_id, store.dirty_vault]);

  const create = async () => {
    try {
      const r = await prepOps(sess.session_id, prep?.revision || '', [{ op: 'create' }]);
      if (r.page) navigate('page', { path: r.page });
    } catch (e) { setErr(e.message); }
  };
  const withKeeper = () => runSkillChat('Prepare session',
    `Prepare ${sessionLabel(cam)}.${prep?.page ? ` Its prep page is [[${prep.page.split('/').pop().replace(/\.md$/, '')}]].` : ' It has no prep page yet.'}`);

  const page = prep?.page;
  return html`<div style=${{ background: 'var(--surface)', border: '1px solid var(--rule)', borderRadius: 8, padding: '12px 16px' }}>
    <div style=${{ display: 'flex', alignItems: 'center', gap: 8, marginBottom: 8 }}>
      <${Icon} name="edit" size=${13} className="ck-ink-muted" />
      <h3 style=${{ fontFamily: 'var(--font-display)', fontSize: 15, fontWeight: 500 }}>Preparation</h3>
    </div>
    ${err
      ? html`<div style=${{ fontSize: 12.5, color: 'var(--burgundy-700)' }}>${err}</div>`
      : page
        ? html`<a href="#" style=${{ fontSize: 13, color: 'var(--burgundy)', textDecoration: 'underline', textUnderlineOffset: 2 }} onClick=${(e) => { e.preventDefault(); navigate('page', { path: page }); }}>${page.replace(/\.md$/, '')}</a>`
        : html`<div style=${{ fontSize: 12.5, color: 'var(--ink-muted)', fontStyle: 'italic' }}>Not prepared yet.</div>`}
    <div style=${{ display: 'flex', gap: 8, marginTop: 10, flexWrap: 'wrap' }}>
      ${prep && !page && html`<${Btn} kind="secondary" size="sm" icon="plus" onClick=${create}>Create prep page</${Btn}>`}
      <${Btn} kind="secondary" size="sm" icon="sparkle" onClick=${withKeeper}>Prepare with Keeper</${Btn}>
    </div>
  </div>`;
}

export function SessionScreen({ store }) {
  const sess = store.session;
  if (!sess) return html`<div />`;
  const c = store.campaign;
  const cam = sess.campaign || {};
  const tracks = sess.tracks || [];
  const speakers = sess.speakers || [];
  const hasT = store.transcripts.length > 0;
  const hasS = store.summaries.length > 0;
  const reviewedAt = sess.reviewed_at;
  const localModel = (store.config?.summary_provider || 'ollama').toLowerCase() === 'ollama';

  // A session written up from notes has a summary but no audio: nothing is pending.
  const notesOnly = hasS && !hasT && !tracks.length;
  const stages = [
    { key: 'u', label: 'Recording', done: tracks.length > 0, current: tracks.length === 0 && !hasT && !hasS, detail: tracks.length ? `${tracks.length} track${tracks.length === 1 ? '' : 's'}` : notesOnly ? 'None — from notes' : 'No upload', meta: tracks.length || notesOnly ? '' : 'Upload a recording' },
    { key: 't', label: 'Transcribed', done: hasT, current: tracks.length > 0 && !hasT, detail: hasT ? artifactSource(store.transcripts[0]) : notesOnly ? 'Not needed' : 'Pending', meta: hasT ? transcriptOrigin(store.transcripts[0].provider) : '' },
    { key: 's', label: 'Summarized', done: hasS, current: hasT && !hasS, detail: hasS ? artifactSource(store.summaries[0]) : 'Pending', meta: hasS ? fmtDateTime(store.summaries[0].created_at) : '' },
    {
      key: 'r', label: 'Reviewed', done: !!reviewedAt, current: hasS && !reviewedAt,
      detail: reviewedAt ? 'Marked as reviewed' : hasS ? 'Review with the Keeper' : 'Needs a summary first',
      // The review edits pages through Keeper tools; small local models often can't drive them.
      meta: reviewedAt ? fmtDateTime(reviewedAt) : (hasS && localModel ? 'needs a tool-capable model' : ''),
      action: hasS && html`<a href="#" style=${{ fontSize: 11.5, color: 'var(--ink-muted)', textDecoration: 'underline', textUnderlineOffset: 2 }}
        onClick=${(e) => { e.preventDefault(); setSessionReviewed(sess.session_id, !reviewedAt); }}>${reviewedAt ? 'Mark as not reviewed' : 'Mark as reviewed'}</a>`,
    },
  ];

  const reviewBtn = html`<${Btn} kind=${reviewedAt ? 'secondary' : 'primary'} icon="book" onClick=${() => reviewSessionChat(cam)}>Review session</${Btn}>`;

  // Existing transcript/summary dominate: an imported transcript with no audio
  // must offer Summarize, not Upload, as primary.
  const summarizeBtn = html`<${Btn} kind="primary" icon="sparkle" onClick=${() => navigate('summarize', { id: sess.session_id })}>Summarize</${Btn}>`;
  const recordPrimary = hasT
    ? (!hasS ? summarizeBtn : html`<${Btn} kind="secondary" icon="sparkle" onClick=${() => openModal('confirm', {
          title: 'Re-summarize',
          message: 'Re-summarizing replaces the current summary, including any manual edits. Continue?',
          confirmLabel: 'Re-summarize',
          onConfirm: () => navigate('summarize', { id: sess.session_id }),
        })}>Re-summarize</${Btn}>
        ${reviewBtn}`)
    : tracks.length
      ? html`<${Btn} kind=${hasS ? 'secondary' : 'primary'} icon="mic" onClick=${() => runTranscribe()}>Transcribe</${Btn}>
        ${hasS ? reviewBtn : ''}`
      : hasS
        ? reviewBtn
        : html`<${Btn} kind="primary" icon="upload" onClick=${() => navigate('newSession', { id: cam.campaign_id, attach: sess.session_id })}>Upload recording</${Btn}>`;

  const sessionMenu = html`<${Menu} items=${[
    { label: 'Edit session', icon: 'edit', onClick: () => openModal('session', { session: sess }) },
    { label: 'Export…', icon: 'export', disabled: !hasS, onClick: () => openModal('export', {}) },
    { label: 'Re-transcribe', icon: 'mic', hidden: !hasT, onClick: () => openModal('confirm', {
      title: 'Re-transcribe session',
      message: 'Run transcription again? A new transcript is added; existing transcripts are kept.',
      confirmLabel: 'Re-transcribe',
      onConfirm: () => runTranscribe(),
    }) },
    { label: 'Import transcript…', icon: 'upload', onClick: pickTranscriptFile },
    { label: 'Delete session', icon: 'trash', danger: true, onClick: () => openModal('confirm', {
      title: 'Delete session',
      message: 'Delete this session? This removes its transcripts and summaries permanently.',
      onConfirm: () => deleteSession(sess.session_id),
    }) },
  ]} />`;

  const primary = html`${tracks.length > 0 && !hasT ? html`<${Btn} kind="secondary" size="sm" icon="users" onClick=${() => navigate('newSession', { id: cam.campaign_id, attach: sess.session_id })}>Label speakers</${Btn}>` : ''}${recordPrimary}`;

  const sessionActions = html`<div style=${{ display: 'flex', gap: 8, alignItems: 'center' }}>
    ${primary}
    ${sessionMenu}
  </div>`;

  return html`<${Shell}
    sidebar=${html`<${Sidebar} variant="campaign" active="sessions" campaign=${c} />`}
    topbar=${html`<${Topbar} crumbs=${[
      { label: 'Worlds', onClick: () => navigate('library') },
      c && { label: c.name, onClick: () => openCampaign(c.campaign_id) },
      `Session ${cam.session_number || '?'}`,
    ]} right=${sessionActions} />`}
  >
    <div style=${{ display: 'flex', alignItems: 'flex-start', gap: 20, marginBottom: 22 }}>
      <div style=${{ width: 64, height: 64, flex: '0 0 auto', background: 'var(--burgundy-50)', color: 'var(--burgundy-700)', borderRadius: 8, border: '1px solid rgba(122,46,31,.18)', display: 'flex', alignItems: 'center', justifyContent: 'center', fontFamily: 'var(--font-display)' }}>
        <div style=${{ textAlign: 'center', lineHeight: 1 }}>
          <div style=${{ fontSize: 11, fontWeight: 600, letterSpacing: '0.1em', textTransform: 'uppercase' }}>Session</div>
          <div style=${{ fontSize: 24, fontWeight: 500, marginTop: 4 }}>${cam.session_number || '?'}</div>
        </div>
      </div>
      <div style=${{ flex: 1 }}>
        <div style=${{ fontSize: 11, fontWeight: 600, letterSpacing: '0.1em', textTransform: 'uppercase', color: 'var(--ink-faint)' }}>${c?.name || 'Chronicle'}</div>
        <h1 style=${{ fontFamily: 'var(--font-display)', fontSize: 28, fontWeight: 500, letterSpacing: '-0.015em', color: 'var(--ink)', lineHeight: 1.15, marginTop: 2 }}>
          ${cam.title || html`<span style=${{ fontStyle: 'italic', color: 'var(--ink-muted)' }}>Untitled session</span>`}
        </h1>
        <div style=${{ display: 'flex', alignItems: 'center', gap: 14, marginTop: 8, fontSize: 12.5, color: 'var(--ink-muted)' }}>
          ${cam.date && html`<span style=${{ display: 'flex', alignItems: 'center', gap: 5 }}><${Icon} name="cal" size=${12} /> ${fmtDate(cam.date)}</span>`}
          <span style=${{ display: 'flex', alignItems: 'center', gap: 5 }}><${Icon} name="users" size=${12} /> ${speakers.length || tracks.length} speaker${(speakers.length || tracks.length) === 1 ? '' : 's'}</span>
          ${hasS && html`<span style=${{ display: 'flex', alignItems: 'center', gap: 5, color: 'var(--moss)' }}><span style=${{ width: 6, height: 6, borderRadius: '50%', background: 'var(--moss)' }} /> Summary ready</span>`}
        </div>
      </div>
    </div>

    <div class="ck-session-record">
    <${Pipeline} stages=${stages} />

    <div class="ck-session-body" style=${{ display: 'grid', gridTemplateColumns: '1fr 360px', gap: 16, marginTop: 22 }}>
      <${SummaryCard} store=${store} hasS=${hasS} hasT=${hasT} />

      <div style=${{ display: 'flex', flexDirection: 'column', gap: 16 }}>
        ${(c?.campaign_id || cam.campaign_id) && html`<${PrepCard} store=${store} sess=${sess} />`}

        <div style=${{ background: 'var(--surface)', border: '1px solid var(--rule)', borderRadius: 8, overflow: 'hidden' }}>
          <div style=${{ padding: '12px 16px', borderBottom: '1px solid var(--rule-soft)', display: 'flex', alignItems: 'center', gap: 8 }}>
            <${Icon} name="users" size=${13} className="ck-ink-muted" />
            <h3 style=${{ fontFamily: 'var(--font-display)', fontSize: 15, fontWeight: 500 }}>At the table</h3>
            <span style=${{ flex: 1 }} />
            <span style=${{ fontSize: 11, color: 'var(--ink-faint)', fontVariantNumeric: 'tabular-nums' }}>${speakers.length}/${tracks.length || speakers.length}</span>
          </div>
          <div style=${{ padding: 10, display: 'flex', flexDirection: 'column', gap: 6 }}>
            ${speakers.length
              ? speakers.map((s) => html`<${SpeakerChip} key=${s.track_id} s=${s} gms=${c?.gms || []} />`)
              : tracks.length
                ? html`<div style=${{ display: 'flex', flexDirection: 'column', gap: 8, alignItems: 'flex-start', padding: '8px 4px' }}>
                    <div style=${{ fontSize: 12.5, color: 'var(--ink-muted)', fontStyle: 'italic' }}>${tracks.length} track${tracks.length === 1 ? '' : 's'} uploaded, not labelled yet.</div>
                    <${Btn} kind="secondary" size="sm" icon="users" onClick=${() => navigate('newSession', { id: cam.campaign_id, attach: sess.session_id })}>Label speakers</${Btn}>
                  </div>`
                : html`<div style=${{ fontSize: 12.5, color: 'var(--ink-muted)', fontStyle: 'italic', padding: '8px 4px' }}>No speakers labelled.</div>`}
          </div>
        </div>

        <${WhatHappened} sess=${sess} />

        <div style=${{ background: 'var(--surface)', border: '1px solid var(--rule)', borderRadius: 8, padding: '12px 16px' }}>
          <${ArtifactList} kind="transcripts" items=${store.transcripts} />
          <${ArtifactList} kind="summaries" items=${store.summaries} />
          ${(!store.transcripts.length && !store.summaries.length) && html`<div style=${{ fontSize: 12.5, color: 'var(--ink-muted)', fontStyle: 'italic' }}>No transcripts or summaries yet.</div>`}
        </div>
      </div>
    </div>
    </div>
  </${Shell}>`;
}
