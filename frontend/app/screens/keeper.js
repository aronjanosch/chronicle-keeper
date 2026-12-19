// The Keeper screen — the home for every chat. Two-pane: chat list (left) +
// the full conversation (right), reusing the docked panel's Conversation over
// the same store.keeper state (ask-the-keeper-ux-spec.md).
import { html, useState, useEffect } from '../../vendor/htm-preact-standalone.mjs';
import { navigate, apiFetch, apiJson, bump, fmtDate, setState } from '../core.js';
import { Shell, Sidebar, Topbar } from '../shell.js';
import { Icon, Spinner, Btn, SearchField } from '../ui.js';
import {
  keeperState, patchKeeper, openChat, newChat, Conversation, sendMessage, abortRun, runSkillChat,
  checkKeeperLlm, defaultPick, configuredProviders,
} from '../keeperPanel.js';
import { SkillsView } from '../keeperSkills.js';
import { MemoryView, fetchBriefStatus } from '../keeperMemory.js';

const SUGGESTIONS = [
  'Summarize what happened in the last session',
  'Which NPCs have we met but never written up?',
  'Find pages that mention the docks',
  'Draft a page for a place we visited',
];

export function KeeperScreen({ store }) {
  const c = store.campaign;
  const cid = c?.campaign_id;
  const [chats, setChats] = useState(null);
  const [q, setQ] = useState('');
  const [view, setView] = useState(() => store.keeperTab || 'chat'); // 'chat' | 'skills' | 'memory'
  const [skillSel, setSkillSel] = useState(null); // null = list, '__new', or a slug
  const [brief, setBrief] = useState(null);
  const k = keeperState();
  // Each chat has its own run slot, so more than one can be live at once —
  // may include chats other than the one displayed if the user switched away.
  const runningIds = new Set(
    Object.values(store.keeperRuns || {}).filter((r) => r.campaignId === cid).map((r) => r.chatId)
  );

  useEffect(() => { if (store.keeperTab) setState({ keeperTab: null }); }, []);

  useEffect(() => { if (cid) fetchBriefStatus(cid).then(setBrief); }, [cid, view, store.dirty_keeper]);
  // Warn before the first message, not only after it fails.
  const pickProvider = store.keeper?.provider || defaultPick().provider;
  useEffect(() => { checkKeeperLlm(pickProvider); }, [pickProvider]);
  const llmMissing = ((store.llmProviders || []).length > 0 && !configuredProviders().length) || (pickProvider === 'ollama' && store.keeperLlmDown);

  async function reload(select) {
    if (!cid) return;
    try {
      const { chats: list } = await apiFetch(`/campaigns/${cid}/agent/chats`);
      setChats(list);
      if (select === 'first' && list[0] && !keeperState().chatId) openChat(list[0].id);
    } catch (_) { setChats([]); }
  }

  useEffect(() => { reload('first'); }, [cid, store.dirty_keeper]);

  if (!c) return html`<div />`;

  const onNew = async () => { setView('chat'); await newChat(); };
  const pickChat = (id) => { setView('chat'); openChat(id); };
  const onDelete = async (id, e) => {
    e.stopPropagation();
    if (runningIds.has(id)) return; // don't delete a chat the Keeper is actively writing to
    try {
      await apiJson(`/campaigns/${cid}/agent/chats/${id}`, 'DELETE', {});
      if (keeperState().chatId === id) {
        const next = (chats || []).find((x) => x.id !== id);
        if (next) { openChat(next.id); }
        else { patchKeeper({ chatId: null, events: [], live: null }); newChat(); }
      }
      bump('keeper');
    } catch (_) {}
  };

  const filtered = (chats || []).filter((ch) => !q.trim() || (ch.title || '').toLowerCase().includes(q.toLowerCase()));

  const navItem = (id, icon, text, extra) => {
    const on = view === id;
    return html`<div key=${id} onClick=${() => { setView(id); if (id === 'skills') setSkillSel(null); }} class="ck-chat-row" role="button" style=${{
      display: 'flex', alignItems: 'center', gap: 9, padding: '7px 9px', borderRadius: 6, cursor: 'pointer', fontSize: 13, fontWeight: 500,
      background: on ? 'var(--surface)' : 'transparent', border: `1px solid ${on ? 'var(--rule-soft)' : 'transparent'}`,
      color: on ? 'var(--burgundy)' : 'var(--ink-soft)',
    }}>
      <${Icon} name=${icon} size=${14} /> <span style=${{ flex: 1 }}>${text}</span> ${extra}
    </div>`;
  };
  const skillCount = (store.keeperSkills || []).length;

  const list = html`<div style=${{ width: 280, flex: '0 0 280px', borderRight: '1px solid var(--rule)', display: 'flex', flexDirection: 'column', minHeight: 0, background: 'var(--paper-deep)' }}>
    <div style=${{ padding: '14px 14px 8px', fontFamily: 'var(--font-display)', fontSize: 15 }}>The Keeper</div>
    <div style=${{ padding: '0 8px 8px', display: 'flex', flexDirection: 'column', gap: 2 }}>
      ${navItem('chat', 'feather', 'Chats')}
      ${navItem('skills', 'book', 'Skills', skillCount ? html`<span style=${{ fontSize: 12, color: 'var(--ink-muted)' }}>${skillCount}</span>` : null)}
      ${navItem('memory', 'doc', 'Memory & Brief', brief && (!brief.exists || brief.stale)
        ? html`<span title=${brief.exists ? 'Brief is out of date' : 'No brief yet'} style=${{ width: 7, height: 7, borderRadius: 999, background: 'var(--burgundy)' }} />` : null)}
    </div>
    ${view === 'chat' && html`<div style=${{ padding: '10px 12px 8px', borderTop: '1px solid var(--rule-soft)', display: 'flex', flexDirection: 'column', gap: 8 }}>
      <${Btn} kind="primary" icon="plus" onClick=${onNew} style=${{ width: '100%', justifyContent: 'center', height: 32, boxSizing: 'border-box' }}>New chat</${Btn}>
      <${SearchField} value=${q} onInput=${setQ} placeholder="Search chats…" />
    </div>
    <div style=${{ flex: 1, overflow: 'auto', padding: 6 }}>
      ${chats === null && html`<div style=${{ padding: 16, textAlign: 'center' }}><${Spinner} size=${14} /></div>`}
      ${chats !== null && !filtered.length && html`<div style=${{ padding: 16, fontSize: 12.5, color: 'var(--ink-faint)', textAlign: 'center' }}>${q.trim() ? 'No chats match.' : 'No chats yet.'}</div>`}
      ${filtered.map((ch) => {
        const active = ch.id === k.chatId;
        const running = runningIds.has(ch.id);
        return html`<div key=${ch.id} onClick=${() => pickChat(ch.id)} class="ck-chat-row" style=${{
          padding: '9px 10px', borderRadius: 6, cursor: 'pointer', marginBottom: 2,
          background: active ? 'var(--burgundy-50)' : 'transparent',
          border: `1px solid ${active ? 'var(--rule-soft)' : 'transparent'}`,
          display: 'flex', alignItems: 'center', gap: 8,
        }}>
          <div style=${{ flex: 1, minWidth: 0 }}>
            <div style=${{ fontSize: 13, fontWeight: active ? 600 : 500, color: 'var(--ink)', whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' }}>${ch.title}</div>
            <div style=${{ fontSize: 11, color: running ? 'var(--burgundy)' : 'var(--ink-faint)', marginTop: 1 }}>${running ? 'The Keeper is replying…' : `${ch.message_count} msg · ${fmtDate(ch.updated_at) || 'new'}`}</div>
          </div>
          ${running
            ? html`<span onClick=${(e) => { e.stopPropagation(); abortRun(ch.id); }} title="Stop the Keeper" style=${{ color: 'var(--burgundy)', display: 'flex', padding: 2 }}><${Spinner} size=${12} /></span>`
            : html`<span onClick=${(e) => onDelete(ch.id, e)} title="Delete chat" style=${{ color: 'var(--ink-faint)', display: 'flex', padding: 2 }}><${Icon} name="trash" size=${12} /></span>`}
        </div>`;
      })}
    </div>`}
  </div>`;

  const skillsPane = html`<${SkillsView} sel=${skillSel} setSel=${setSkillSel}
    onWrite=${() => { setView('chat'); runSkillChat('Authoring a skill', 'Help me write a new Keeper skill: ask what it should cover, then draft it.'); }}
    onImprove=${(s) => { setView('chat'); runSkillChat('Authoring a skill', `Improve my "${s.name}" skill (slug: ${s.slug}): load it, suggest concrete improvements, and save them with save_skill once I approve.`); }}
    onTry=${async (s) => { setView('chat'); await newChat(); patchKeeper({ draft: `Use the "${s.name}" skill. ` }); }} />`;

  const emptyState = html`<div style=${{ color: 'var(--ink-faint)', fontSize: 13, padding: '36px 16px', textAlign: 'center', lineHeight: 1.7, maxWidth: 460, margin: '0 auto' }}>
    <div style=${{ fontFamily: 'var(--font-display)', fontSize: 18, color: 'var(--ink)', marginBottom: 6 }}>Ask the Keeper</div>
    The resident AI of this world — it knows your Codex and sessions, and can draft or reorganise pages with your approval.
    ${llmMissing && !store.keeper?.chatId && html`<div style=${{ marginTop: 12, padding: '8px 12px', border: '1px solid var(--rule)', borderRadius: 6, background: 'var(--paper-deep)', color: 'var(--ink-soft)', fontSize: 12.5, lineHeight: 1.5 }}>
      It needs a language model first, and none is reachable yet.
      <button class="btn" style=${{ marginLeft: 8 }} onClick=${() => navigate('settings')}>Open Settings</button>
    </div>`}
    <div style=${{ display: 'flex', flexDirection: 'column', gap: 6, marginTop: 16 }}>
      ${brief && !brief.exists && html`<button class="btn btn-primary" style=${{ justifyContent: 'flex-start' }} onClick=${() => setView('memory')}>
        <${Icon} name="book" size=${13} /> Let the Keeper read up on this world
      </button>`}
      ${SUGGESTIONS.map((s) => html`<button key=${s} class="btn" style=${{ justifyContent: 'flex-start' }} onClick=${() => sendSuggestion(s)}>${s}</button>`)}
    </div>
  </div>`;

  const memoryPane = html`<div style=${{ flex: 1, display: 'flex', flexDirection: 'column', minWidth: 0, minHeight: 0 }}>
    <div style=${{ display: 'flex', alignItems: 'center', gap: 10, padding: '10px 16px', borderBottom: '1px solid var(--rule)' }}>
      <${Icon} name="book" size=${15} />
      <div style=${{ fontFamily: 'var(--font-display)', fontSize: 15, fontWeight: 600, flex: 1 }}>Memory & World Brief</div>
    </div>
    <${MemoryView} cid=${cid} />
  </div>`;

  const convo = k.chatId
    ? html`<div style=${{ flex: 1, display: 'flex', flexDirection: 'column', minWidth: 0, minHeight: 0 }}>
        <div style=${{ display: 'flex', alignItems: 'center', gap: 10, padding: '10px 16px', borderBottom: '1px solid var(--rule)' }}>
          <${Icon} name="feather" size=${15} />
          <div style=${{ fontFamily: 'var(--font-display)', fontSize: 15, fontWeight: 600, flex: 1, whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' }}>
            ${(chats || []).find((x) => x.id === k.chatId)?.title || 'Chat'}
          </div>
        </div>
        <${Conversation} k=${k} empty=${emptyState} />
      </div>`
    : html`<div style=${{ flex: 1, display: 'flex', alignItems: 'center', justifyContent: 'center' }}>${emptyState}</div>`;

  return html`<${Shell}
    sidebar=${html`<${Sidebar} variant="campaign" active="keeper" campaign=${c} />`}
    topbar=${html`<${Topbar} title="The Keeper" sub=${c.name} />`}
    bodyStyle=${{ padding: 0 }}
  >
    <div style=${{ display: 'flex', height: '100%', minHeight: 0 }}>
      ${list}
      ${view === 'memory' ? memoryPane : view === 'skills' ? skillsPane : convo}
    </div>
  </${Shell}>`;
}

async function sendSuggestion(text) {
  if (!keeperState().chatId) await newChat();
  sendMessage(text);
}
