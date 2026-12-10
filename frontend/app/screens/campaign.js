// Screen 02 — Campaign Overview. Hero + party + codex teaser + sessions list.
import { html, useState, useEffect } from '../../vendor/htm-preact-standalone.mjs';
import { navigate, openModal, fmtDate, fmtDateTime, toneFor } from '../core.js';
import { deleteCampaign, generateRecap, savePrologue, revealPath, refreshCampaignSessions, backupWorld } from '../actions.js';
import { Shell, Sidebar, Topbar } from '../shell.js';
import { Icon, Avatar, Btn, StagePill, Empty, Markdown, Menu } from '../ui.js';
import { KINDS, iconForKind } from './codex.js';
import { UnfinishedCard } from '../unfinished.js';

// Collapsed height cap for the recap body. Tall recaps would otherwise push
// the whole page down; we clamp + fade and offer an Expand toggle.
const RECAP_COLLAPSED_MAX = 180;

// The hand-written prologue: everything that happened before the table started
// using Chronicle Keeper. Pasted as-is (any shape); the recap and Keeper read it.
export function editPrologue(campaign) {
  openModal('longText', {
    title: 'What happened before',
    intro: html`For a campaign that was already running: write or paste what happened so far, in whatever
      shape your notes are in — by session, by place, bullet points. It is kept exactly as written and
      becomes the start of <em>The Story So Far</em>; the Keeper reads it too. To turn the people and
      places in it into Codex pages, use <strong>Codex → Import notes with AI</strong> as well.`,
    initial: campaign.prologue || '',
    placeholder: '## Neverwinter\nWe arrived as caravan guards and…',
    allowEmpty: true,
    onSubmit: savePrologue,
  });
}

function PrologueStrip({ campaign }) {
  const prologue = (campaign.prologue || '').trim();
  const words = prologue ? prologue.split(/\s+/).length : 0;
  return html`<div style=${{ padding: '8px 18px', display: 'flex', alignItems: 'center', gap: 8, borderBottom: '1px solid var(--rule-soft)', background: 'var(--paper)', fontSize: 12.5, color: 'var(--ink-muted)' }}>
    <${Icon} name="scroll" size=${12} />
    ${prologue
      ? html`<span><strong style=${{ fontWeight: 600, color: 'var(--ink-soft)' }}>Before the recorded sessions</strong> · ${words} words of your own notes</span>`
      : html`<span>Joined mid-campaign? Add what happened before your first recorded session.</span>`}
    <span style=${{ flex: 1 }} />
    <${Btn} kind="ghost" size="sm" icon=${prologue ? 'edit' : 'plus'} onClick=${() => editPrologue(campaign)}>${prologue ? 'Edit' : 'Add'}</${Btn}>
  </div>`;
}

function StorySoFar({ campaign, sessions }) {
  const [expanded, setExpanded] = useState(false);
  const recap = (campaign.recap || '').trim();
  const hasPrologue = !!(campaign.prologue || '').trim();
  const canBuild = hasPrologue || sessions.some((s) => s.has_summary);
  return html`<div style=${{ background: 'var(--surface)', border: '1px solid var(--rule)', borderRadius: 8, overflow: 'hidden', marginBottom: 24 }}>
    <div style=${{ padding: '14px 18px 12px', display: 'flex', alignItems: 'baseline', gap: 10, borderBottom: '1px solid var(--rule-soft)' }}>
      <h3 style=${{ fontFamily: 'var(--font-display)', fontSize: 17, fontWeight: 500, color: 'var(--ink)' }}>The Story So Far</h3>
      <span style=${{ fontSize: 12, color: 'var(--ink-muted)' }}>· the whole arc at a glance</span>
      <span style=${{ flex: 1 }} />
      ${recap && campaign.recap_updated_at && html`<span style=${{ fontSize: 11, color: 'var(--ink-faint)', fontVariantNumeric: 'tabular-nums' }}>updated ${fmtDateTime(campaign.recap_updated_at)}</span>`}
      <${Btn} kind=${recap ? 'ghost' : 'primary'} size="sm" icon="sparkle" disabled=${!canBuild}
        title=${canBuild ? '' : 'Summarize a session or add what happened before first'}
        onClick=${generateRecap}>${recap ? 'Regenerate' : 'Generate'}</${Btn}>
    </div>
    <${PrologueStrip} campaign=${campaign} />
    ${recap
      ? html`<div style=${{ position: 'relative' }}>
          <div style=${{
            padding: '6px 20px 16px',
            maxHeight: expanded ? 'none' : `${RECAP_COLLAPSED_MAX}px`,
            overflowY: expanded ? 'visible' : 'auto',
          }}><${Markdown} text=${recap} /></div>
          ${!expanded && html`<div style=${{
            position: 'absolute', left: 0, right: 0, bottom: 0, height: 56, pointerEvents: 'none',
            background: 'linear-gradient(to bottom, transparent, var(--surface))',
          }} />`}
          <div style=${{ display: 'flex', justifyContent: 'center', padding: '0 0 12px' }}>
            <${Btn} kind="ghost" size="sm" onClick=${() => setExpanded((v) => !v)}>
              ${expanded ? 'Collapse' : 'Expand'}
              <span style=${{ display: 'inline-flex', transform: expanded ? 'rotate(180deg)' : 'none', transition: 'transform .14s' }}><${Icon} name="chev-d" size=${12} /></span>
            </${Btn}>
          </div>
        </div>`
      : html`<${Empty} icon="book" title=${canBuild ? 'No recap yet' : 'Nothing to recap yet'}>
          ${canBuild
            ? 'Weave your notes and every session summary into one running narrative the table can catch up on in a minute.'
            : 'Summarize a session — or add what happened before — then generate a story-so-far recap here.'}
        </${Empty}>`}
  </div>`;
}

// First-run guide on a world with no sessions: start fresh, or catch up a
// campaign that was already running before Chronicle Keeper.
function GettingStarted({ campaign, vaultPages }) {
  const cid = campaign.campaign_id;
  const hasPrologue = !!(campaign.prologue || '').trim();
  const hasPages = (vaultPages || []).length > 0;
  const col = { flex: 1, minWidth: 260, padding: '16px 18px', display: 'flex', flexDirection: 'column', gap: 10 };
  const head = { fontFamily: 'var(--font-display)', fontSize: 15, fontWeight: 500, color: 'var(--ink)' };
  const sub = { fontSize: 12.5, color: 'var(--ink-muted)', lineHeight: 1.5 };
  const Step = ({ done, title, children, action }) => html`<div style=${{ display: 'flex', gap: 10, alignItems: 'flex-start' }}>
    <span style=${{ marginTop: 2, color: done ? 'var(--moss)' : 'var(--ink-faint)' }}><${Icon} name=${done ? 'check' : 'chev-r'} size=${13} /></span>
    <div style=${{ flex: 1, minWidth: 0 }}>
      <div style=${{ fontSize: 13, fontWeight: 500, color: 'var(--ink-soft)' }}>${title}</div>
      <div style=${{ ...sub, fontSize: 12 }}>${children}</div>
    </div>
    ${action}
  </div>`;
  return html`<div style=${{ background: 'var(--surface)', border: '1px solid var(--rule)', borderRadius: 8, overflow: 'hidden', marginBottom: 24 }}>
    <div style=${{ padding: '14px 18px 10px', borderBottom: '1px solid var(--rule-soft)' }}>
      <h3 style=${{ fontFamily: 'var(--font-display)', fontSize: 17, fontWeight: 500, color: 'var(--ink)' }}>How does this chronicle begin?</h3>
    </div>
    <div style=${{ display: 'flex', flexWrap: 'wrap' }}>
      <div style=${{ ...col, borderRight: '1px solid var(--rule-soft)' }}>
        <div style=${head}>Starting fresh</div>
        <div style=${sub}>After you play, add the session's recording (a Craig Bot zip or any audio file). Chronicle Keeper transcribes it on this device, summarizes it, and helps grow the Codex from it.</div>
        <div style=${{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
          <${Btn} kind="primary" size="sm" icon="mic" onClick=${() => navigate('newSession', { id: cid, intent: 'record' })}>Add a past session</${Btn}>
          <${Btn} kind="ghost" size="sm" icon="edit" onClick=${() => navigate('newSession', { id: cid, intent: 'prepare' })}>Prepare a session</${Btn}>
        </div>
      </div>
      <div style=${col}>
        <div style=${head}>Already playing?</div>
        <div style=${sub}>Bring in what you have — as a GM or as a player. Your notes can be in any shape.</div>
        <${Step} done=${hasPrologue} title="Write down what happened so far"
          action=${html`<${Btn} kind="secondary" size="sm" onClick=${() => editPrologue(campaign)}>${hasPrologue ? 'Edit' : 'Add'}</${Btn}>`}>
          Paste your notes as they are. They become the start of the story so far, and the Keeper reads them.
        </${Step}>
        <${Step} done=${hasPages} title="Turn your notes into Codex pages"
          action=${html`<${Btn} kind="secondary" size="sm" icon="sparkle" onClick=${() => openModal('codexImport')}>Import</${Btn}>`}>
          The AI picks out people, places, factions and items. You review everything before it is saved.
        </${Step}>
        <${Step} title="Got a world pack from your GM?"
          action=${html`<${Btn} kind="secondary" size="sm" icon="upload" onClick=${() => openModal('importPack')}>Import</${Btn}>`}>
          Bring in the pages they shared. You review every change first.
        </${Step}>
        <${Step} title="Add past sessions you have notes for"
          action=${html`<${Btn} kind="secondary" size="sm" onClick=${() => navigate('newSession', { id: cid, intent: 'record' })}>Add</${Btn}>`}>
          Optional. Save the session without a recording, then write its summary yourself.
        </${Step}>
        <div style=${{ ...sub, fontSize: 11.5, color: 'var(--ink-faint)' }}>
          Next session is #${campaign.next_session_number || 1}. Change it under ⋯ → Edit world.
        </div>
      </div>
    </div>
  </div>`;
}

function PartyMember({ player, cid }) {
  const ch = player.character_name || '—';
  return html`<div style=${{ display: 'flex', alignItems: 'center', gap: 12, padding: '12px 14px', background: 'var(--surface)', border: '1px solid var(--rule-soft)', borderRadius: 6 }}>
    <${Avatar} cid=${cid} image=${player.image} ch=${(ch[0] || '?').toUpperCase()} tone=${toneFor(player.player_name || ch)} size="lg" />
    <div style=${{ flex: 1, minWidth: 0 }}>
      <div style=${{ fontFamily: 'var(--font-display)', fontSize: 15, fontWeight: 500, color: 'var(--ink)', whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' }}>${ch}</div>
      <div style=${{ fontSize: 12, color: 'var(--ink-muted)', marginTop: 1 }}>${player.player_name || '—'}${player.pronouns ? ` · ${player.pronouns}` : ''}</div>
    </div>
  </div>`;
}

function Stat({ value, label, italic }) {
  return html`<div>
    <div style=${{ fontFamily: italic ? 'var(--font-display)' : 'var(--font-ui)', fontVariantNumeric: 'tabular-nums', fontStyle: italic ? 'italic' : 'normal', fontSize: 22, fontWeight: 500, color: 'var(--ink)' }}>${value}</div>
    <div style=${{ fontSize: 11, color: 'var(--ink-faint)', letterSpacing: '0.08em', textTransform: 'uppercase', fontWeight: 600, marginTop: -2 }}>${label}</div>
  </div>`;
}

// Codex teaser on the overview — vault pages (kind from `page.kind`, click → page editor).
function CodexTeaser({ campaign, vaultPages }) {
  const open = () => navigate('codex', { id: campaign.campaign_id });

  const items = (vaultPages || []).map((p) => ({
    id: p.path, kind: p.kind || 'lore', name: p.title,
    body: p.summary, sortKey: p.modified || 0,
    onClick: () => navigate('page', { page: p.path }),
  }));

  const total = items.length;
  const groups = KINDS
    .map((k) => ({ ...k, n: items.filter((i) => i.kind === k.value).length }))
    .filter((g) => g.n);
  const recent = [...items]
    .sort((a, b) => (b.sortKey || 0) - (a.sortKey || 0))
    .slice(0, 5);

  const subtitle = total ? `${total} ${total === 1 ? 'page' : 'pages'}` : 'wiki pages';
  const emptyMsg = 'Your Codex starts empty. Build pages for NPCs, places, factions — the AI helps keep them current.';

  return html`<div style=${{ background: 'var(--surface)', border: '1px solid var(--rule)', borderRadius: 8, overflow: 'hidden', display: 'flex', flexDirection: 'column' }}>
    <div style=${{ padding: '14px 18px 10px', display: 'flex', alignItems: 'baseline', gap: 10, borderBottom: '1px solid var(--rule-soft)' }}>
      <h3 style=${{ fontFamily: 'var(--font-display)', fontSize: 17, fontWeight: 500, color: 'var(--ink)' }}>Codex</h3>
      <span style=${{ fontSize: 12, color: 'var(--ink-muted)' }}>· ${subtitle}</span>
      <span style=${{ flex: 1 }} />
      <${Btn} kind="ghost" size="sm" icon="chev-r" onClick=${open}>${total ? 'Open' : 'Add pages'}</${Btn}>
    </div>
    ${total
      ? html`<div style=${{ padding: 14, display: 'flex', flexDirection: 'column', gap: 12, flex: 1 }}>
          <div style=${{ display: 'flex', flexWrap: 'wrap', gap: 6 }}>
            ${groups.map((g) => {
              const col = g.tone === 'ink-blue' ? 'var(--ink-blue)' : `var(--${g.tone})`;
              return html`<span key=${g.value} style=${{
                display: 'inline-flex', alignItems: 'center', gap: 5, padding: '3px 9px', borderRadius: 999,
                background: `var(--${g.tone}-50)`, color: col, border: '1px solid rgba(0,0,0,.06)',
                fontSize: 11.5, fontWeight: 500,
              }}>
                <${Icon} name=${iconForKind(g.value)} size=${11} /> ${g.plural}
                <span style=${{ fontVariantNumeric: 'tabular-nums', opacity: 0.7 }}>${g.n}</span>
              </span>`;
            })}
          </div>
          <div style=${{ display: 'flex', flexDirection: 'column', gap: 1 }}>
            ${recent.map((item) => html`<div key=${item.id} onClick=${item.onClick}
              style=${{ display: 'flex', alignItems: 'center', gap: 9, padding: '6px 8px', borderRadius: 4, cursor: 'pointer' }}
              onMouseEnter=${(ev) => { ev.currentTarget.style.background = 'var(--paper)'; }}
              onMouseLeave=${(ev) => { ev.currentTarget.style.background = 'transparent'; }}>
              <${Icon} name=${iconForKind(item.kind)} size=${13} className="ck-ink-muted" />
              <span style=${{ fontFamily: 'var(--font-display)', fontSize: 14, color: 'var(--ink)', whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' }}>${item.name}</span>
              ${item.body && html`<span style=${{ flex: 1, minWidth: 0, fontSize: 12, color: 'var(--ink-faint)', fontStyle: 'italic', whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' }}>${item.body}</span>`}
            </div>`)}
          </div>
        </div>`
      : html`<div style=${{ flex: 1, display: 'flex' }}>
          <${Empty} icon="book" title="Codex is empty">${emptyMsg}</${Empty}>
        </div>`}
  </div>`;
}

// "GM Aron (he/him), Bea" — pronouns only for the primary, the one we store them for.
function gmLine(c) {
  const gms = c.gms?.length ? c.gms : (c.gm ? [c.gm] : []);
  if (!gms.length) return null;
  const [first, ...rest] = gms;
  return `GM ${first}${c.gm_pronouns ? ` (${c.gm_pronouns})` : ''}${rest.length ? `, ${rest.join(', ')}` : ''}`;
}

export function CampaignScreen({ store }) {
  const c = store.campaign;
  // Stale-while-revalidate: the list in the store predates sessions created
  // elsewhere (e.g. a draft saved on the New-Session screen).
  useEffect(() => { refreshCampaignSessions(); }, [c?.campaign_id]);
  if (!c) return html`<div />`;
  const sessions = store.campaignSessions;
  // Co-GMs sit in the roster but are not the party.
  const players = (c.players || []).filter((p) => !p.is_gm);
  const latest = sessions[0];
  const vaultPages = store.vaultPages || [];

  return html`<${Shell}
    sidebar=${html`<${Sidebar} variant="campaign" active="overview" campaign=${c} />`}
    topbar=${html`<${Topbar} title=${c.name} sub="Overview"
      primary=${html`<${Btn} kind="primary" icon="mic" onClick=${() => navigate('newSession', { id: c.campaign_id, intent: 'record' })}>Add a past session</${Btn}>`}
      overflow=${[
          { label: 'Edit world', icon: 'edit', onClick: () => openModal('campaign', { edit: c }) },
          { label: 'Apply a genre pack…', icon: 'book', hidden: !c.vault_path, onClick: () => openModal('genrePack') },
          { label: 'Find and replace…', icon: 'search', hidden: !c.vault_path, onClick: () => openModal('replace') },
          { label: 'Reveal folder', icon: 'folder', hidden: !(window.__TAURI__ && c.vault_path), onClick: () => revealPath(c.vault_path) },
          { label: 'Export world…', icon: 'download', hidden: !c.vault_path, onClick: () => openModal('exportWorld') },
          { label: 'Export world pack…', icon: 'download', hidden: !c.vault_path, onClick: () => openModal('exportPack') },
          { label: 'Import world pack…', icon: 'upload', hidden: !c.vault_path, onClick: () => openModal('importPack') },
          { label: 'Back up now', icon: 'shield', hidden: !c.vault_path, onClick: backupWorld },
          { label: 'Delete world', icon: 'trash', danger: true, onClick: () => {
            const n = sessions.length;
            const tail = n ? ` and its ${n} session${n === 1 ? '' : 's'} (transcripts and summaries included)` : '';
            openModal('confirm', {
              title: 'Delete world',
              message: `Delete "${c.name}"${tail}? This cannot be undone.`,
              confirmLabel: 'Delete world',
              onConfirm: () => deleteCampaign(c.campaign_id),
            });
          } },
        ]} />`}
  >
    <div style=${{ background: 'var(--surface)', border: '1px solid var(--rule)', borderRadius: 8, padding: '24px 28px', display: 'flex', alignItems: 'flex-start', gap: 24, marginBottom: 24, position: 'relative', overflow: 'hidden' }}>
      <div style=${{ position: 'absolute', top: 0, right: 0, width: 220, height: '100%', background: 'radial-gradient(circle at 100% 0%, rgba(122,46,31,.07), transparent 60%)' }} />
      <${Avatar} cid=${c.campaign_id} image=${c.image} ch=${c.sigil} tone=${c.tone} size="xl" />
      <div style=${{ flex: 1 }}>
        <div style=${{ fontSize: 11, fontWeight: 600, letterSpacing: '0.1em', textTransform: 'uppercase', color: 'var(--burgundy)', marginBottom: 4 }}>
          Chronicle${c.system ? ` · ${c.system}` : ''}
        </div>
        <h1 style=${{ fontFamily: 'var(--font-display)', fontSize: 28, fontWeight: 500, letterSpacing: '-0.015em', color: 'var(--ink)', lineHeight: 1.1 }}>${c.name}</h1>
        <div style=${{ fontFamily: 'var(--font-display)', fontStyle: 'italic', fontSize: 14, color: 'var(--ink-muted)', marginTop: 6 }}>
          ${[c.setting, gmLine(c)].filter(Boolean).join(' · ') || 'No setting recorded yet'}
        </div>
        <div style=${{ display: 'flex', gap: 22, marginTop: 16 }}>
          <${Stat} value=${sessions.length} label="Sessions" />
          <${Stat} value=${players.length} label="Players" />
          <${Stat} value=${`#${c.next_session_number || 1}`} label="Next session" />
        </div>
      </div>
      ${latest && html`<div style=${{ width: 260, padding: 16, borderRadius: 6, background: 'var(--paper)', border: '1px solid var(--rule-soft)' }}>
        <div style=${{ fontSize: 11, fontWeight: 600, letterSpacing: '0.1em', textTransform: 'uppercase', color: 'var(--ink-faint)', marginBottom: 6 }}>Latest session</div>
        <div style=${{ fontFamily: 'var(--font-display)', fontStyle: 'italic', fontSize: 15, color: 'var(--ink)', lineHeight: 1.3 }}>
          ${latest.title || 'Untitled'}
        </div>
        <div style=${{ fontSize: 12, color: 'var(--ink-muted)', marginTop: 6, fontVariantNumeric: 'tabular-nums' }}>#${latest.session_number} · ${fmtDate(latest.date) || '—'}</div>
        <div style=${{ height: 1, background: 'var(--rule-soft)', margin: '10px 0' }} />
        <div style=${{ display: 'flex', gap: 4, flexWrap: 'wrap' }}>
          <${StagePill} stage="upload" complete=${!!latest.has_tracks} current=${!latest.has_tracks && !latest.has_transcription && !latest.has_summary} />
          <${StagePill} stage="transcribe" complete=${!!latest.has_transcription} current=${!!latest.has_tracks && !latest.has_transcription} />
          <${StagePill} stage="summarize" complete=${!!latest.has_summary} current=${!!latest.has_transcription && !latest.has_summary} />
        </div>
      </div>`}
    </div>

    ${sessions.length === 0 && html`<${GettingStarted} campaign=${c} vaultPages=${vaultPages} />`}

    <${StorySoFar} campaign=${c} sessions=${sessions} />

    ${c.vault_path && html`<${UnfinishedCard} campaign=${c} />`}

    <div style=${{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 16, marginBottom: 24 }}>
      <div style=${{ background: 'var(--surface)', border: '1px solid var(--rule)', borderRadius: 8, overflow: 'hidden' }}>
        <div style=${{ padding: '14px 18px 10px', display: 'flex', alignItems: 'baseline', gap: 10, borderBottom: '1px solid var(--rule-soft)' }}>
          <h3 style=${{ fontFamily: 'var(--font-display)', fontSize: 17, fontWeight: 500, color: 'var(--ink)' }}>The Party</h3>
          <span style=${{ fontSize: 12, color: 'var(--ink-muted)' }}>· ${players.length} ${players.length === 1 ? 'soul' : 'souls'}</span>
          <span style=${{ flex: 1 }} />
          <${Btn} kind="ghost" size="sm" icon="plus" onClick=${() => openModal('campaign', { edit: c })}>Add</${Btn}>
        </div>
        <div style=${{ padding: 14, display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 10 }}>
          ${players.length
            ? players.map((p, i) => html`<${PartyMember} key=${i} player=${p} cid=${c.campaign_id} />`)
            : html`<div style=${{ gridColumn: 'span 2' }}><${Empty} icon="users" title="No players yet">Add the company that will tell this story.</${Empty}></div>`}
        </div>
      </div>

      <${CodexTeaser} campaign=${c} vaultPages=${vaultPages} />
    </div>

  </${Shell}>`;
}
