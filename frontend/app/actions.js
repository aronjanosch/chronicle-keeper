// All data operations. Thin wrappers over the HTTP client that update the store.
// Ported 1:1 from the legacy app.js so the backend contract is unchanged.
import { store, setState, setOp, bump, navigate, openModal, apiFetch, apiJson, apiText, apiStream, apiUrl, slugify, toneFor, initials, loadWorldTabs, remapTabs, pruneTabs } from './core.js';
import { togglePinned, movePinned, remapPaths } from './worldPrefs.js';
import { remapFolderIcons } from './folderIcons.js';

// ── Campaigns ─────────────────────────────────────────────────────
export async function loadCampaigns() {
  setState({ loading: true, error: null });
  try {
    const data = await apiFetch('/campaigns');
    const list = data.campaigns || [];
    const details = await Promise.all(list.map((c) => apiFetch(`/campaigns/${c.campaign_id}`).catch(() => null)));
    const campaigns = details.filter(Boolean).map(decorateCampaign);
    setState({ campaigns, loading: false });
  } catch (e) { setState({ error: e.message, loading: false }); }
}

function decorateCampaign(c) {
  return { ...c, sigil: initials(c.name).slice(0, 1), tone: c.tone || toneFor(c.campaign_id || c.name) };
}

export async function openCampaign(id) {
  setState({ loading: true, error: null });
  try {
    const campaign = decorateCampaign(await apiFetch(`/campaigns/${id}`));
    const [sessions, vaultTree] = await Promise.all([
      apiFetch(`/campaigns/${id}/sessions`).catch(() => []),
      campaign.vault_path
        ? apiFetch(`/campaigns/${id}/vault/tree`).catch(() => null)
        : Promise.resolve(null),
    ]);
    // Chats are per-world: drop a previous world's chat binding so the Keeper
    // never posts a stale chatId to this world's root (→ "Chat not found").
    const keeper = store.keeper && store.keeper.campaignId !== id
      ? { ...store.keeper, campaignId: id, chatId: null, events: [], attachments: [], live: null, error: null, undoable: 0, draft: '' }
      : store.keeper;
    setState({
      campaign,
      campaignSessions: sessions || [],
      vaultPages: vaultTree?.pages || [],
      vaultFolders: vaultTree?.folders || [],
      keeper,
      loading: false,
    });
    loadWorldTabs(id);
    if (vaultTree) pruneTabs(vaultTree.pages || []);
    if (campaign.vault_path) { loadVaultLinks(id); loadKindSchemas(id); loadAtlasMaps(id); loadTemplates(id); }
    navigate('campaign', { id });
  } catch (e) {
    // store.error is only rendered on an empty library — say it where the user is.
    setState({ error: e.message, loading: false });
    setOp(`Couldn't open this world: ${e.message}`, 'err');
  }
}

export async function refreshCampaignSessions() {
  const id = store.campaign?.campaign_id;
  if (!id) return;
  const sessions = await apiFetch(`/campaigns/${id}/sessions`).catch(() => []);
  setState({ campaignSessions: sessions || [] });
}

export function generateCampaignId(name) {
  const base = slugify(name) || 'campaign';
  const existing = new Set(store.campaigns.map((c) => c.campaign_id));
  if (!existing.has(base)) return base;
  let n = 2;
  while (existing.has(`${base}-${n}`)) n += 1;
  return `${base}-${n}`;
}

export async function createCampaign(form) {
  const id = generateCampaignId(form.name);
  const start = form.start === '' || form.start == null ? 0 : Number(form.start);
  await apiJson('/campaigns', 'POST', {
    campaign_id: id,
    name: form.name,
    start_session_number: start,
    vault_path: form.vault_path || null,
    scaffold: form.scaffold || false,
    adopt: form.adopt || false,
  });
  await apiJson(`/campaigns/${id}`, 'PUT', {
    name: form.name, system: form.system, setting: form.setting,
    default_language: form.default_language, gm: form.gm, gm_pronouns: form.gm_pronouns,
    players: form.players, extra_info: form.extra_info, tone: form.tone || '',
  });
  if (form.genre) await applyGenrePack(id, form.genre);
  await loadCampaigns();
  await openCampaign(id);
  return id;
}

// ── Genre packs (Phase 38): starting kinds, fields, templates, calendar ──
export async function loadGenrePacks() {
  const r = await apiFetch('/genre-packs').catch(() => null);
  return (r && r.packs) || [];
}

// mode 'preview' reports what would change without writing.
// World-wide find & replace. dry_run = true lists hits without touching files.
export async function replaceInWorld(opts, dryRun = true) {
  const id = store.campaign.campaign_id;
  const r = await apiJson(`/campaigns/${id}/vault/replace`, 'POST', { ...opts, dry_run: dryRun });
  if (!dryRun) { await loadVaultTree(id); bump('vault'); }
  return r;
}

export async function undoReplace(replaceId) {
  const id = store.campaign.campaign_id;
  const r = await apiJson(`/campaigns/${id}/vault/replace/undo`, 'POST', { id: replaceId });
  await loadVaultTree(id);
  bump('vault');
  return r;
}

export async function applyGenrePack(campaignId, packId, mode) {
  const r = await apiJson(`/campaigns/${campaignId}/genre-pack/apply`, 'POST', { id: packId, mode: mode || 'apply' });
  if (mode !== 'preview' && store.campaign?.campaign_id === campaignId) {
    loadKindSchemas(campaignId);
    loadTemplates(campaignId);
  }
  return r;
}

// Re-add the demo world (New-World screen). 409 when it already exists.
export async function addExampleWorld() {
  const campaign = await apiJson('/seed-example', 'POST', {});
  await loadCampaigns();
  await openCampaign(campaign.campaign_id);
  return campaign.campaign_id;
}

export async function updateCampaign(patch) {
  const id = store.campaign.campaign_id;
  const updated = decorateCampaign(await apiJson(`/campaigns/${id}`, 'PUT', patch));
  setState({ campaign: updated });
  await loadCampaigns();
}

// The hand-written "before Chronicle Keeper" prologue; empty text clears it.
export async function savePrologue(text) {
  const id = store.campaign?.campaign_id;
  if (!id) return;
  const r = await apiJson(`/campaigns/${id}/prologue`, 'PUT', { text });
  setState({ campaign: { ...store.campaign, prologue: r.prologue } });
}

// Build/rebuild the campaign "story so far" recap from the prologue and the
// session summaries (one LLM call, server-side). Updates the campaign in place.
export async function generateRecap() {
  const id = store.campaign?.campaign_id;
  if (!id) return;
  setOp('Weaving the story so far…');
  try {
    const r = await apiJson(`/campaigns/${id}/recap`, 'POST', {});
    setState({ campaign: { ...store.campaign, recap: r.recap, recap_updated_at: r.recap_updated_at } });
    setOp(`Recap woven from ${r.sessions_used} session${r.sessions_used === 1 ? '' : 's'}`, 'done');
  } catch (e) { setOp(e.message, 'err'); }
}

export async function deleteCampaign(id) {
  await apiFetch(`/campaigns/${id}`, { method: 'DELETE' });
  setState({ campaign: null, campaignSessions: [] });
  await loadCampaigns();
  navigate('library');
}

// ── Campaign tags ─────────────────────────────────────────────────
// Tags are session metadata; these manage the campaign-wide vocabulary
// (rename/merge/delete across all sessions) so it stays one consistent set.
export async function loadCampaignTags(campaignId) {
  const id = campaignId || store.campaign?.campaign_id;
  if (!id) return [];
  const r = await apiFetch(`/campaigns/${id}/tags`).catch((e) => {
    console.warn('loadCampaignTags failed:', e);
    return { tags: [] };
  });
  setState({ campaignTags: r.tags || [] });
  return r.tags || [];
}

export async function renameCampaignTag(from, to) {
  const id = store.campaign.campaign_id;
  await apiJson(`/campaigns/${id}/tags/rename`, 'POST', { from, to });
  await loadCampaignTags(id);
  await refreshCampaignSessions();
}

export async function deleteCampaignTag(tag) {
  const id = store.campaign.campaign_id;
  await apiJson(`/campaigns/${id}/tags/delete`, 'POST', { tag });
  await loadCampaignTags(id);
  await refreshCampaignSessions();
}

// Distill pasted notes into proposed entries (not saved yet — the user reviews).
export async function importCodex(text) {
  const id = store.campaign.campaign_id;
  const r = await apiJson(`/campaigns/${id}/codex/import`, 'POST', { text });
  return r.entries || [];
}

// Save the reviewed entries as vault pages; returns { created, skipped }.
export async function commitCodexImport(entries) {
  const id = store.campaign.campaign_id;
  const r = await apiJson(`/campaigns/${id}/codex/import/commit`, 'POST', { entries });
  await loadVaultTree(id);
  return r;
}

// Zip the whole world folder on the backend; returns { path }.
export async function exportWorld(includeAudio) {
  const id = store.campaign.campaign_id;
  return apiJson(`/campaigns/${id}/export-world`, 'POST', { include_audio: includeAudio });
}

// Reveal a path in Finder/Explorer (Tauri shell only; no-op in browser dev).
export function revealPath(path) {
  const opener = window.__TAURI__?.opener;
  if (opener?.revealItemInDir && path) opener.revealItemInDir(path);
}

// ── Vault pages ───────────────────────────────────────────────────
// Native folder picker in the Tauri shell; null when the user cancels. Without
// the native dialog (browser dev) the path is typed into an in-app prompt — the
// webview's window.prompt is unreliable, and a cancelled picker must not pop one.
export async function pickVaultFolder(title = 'Choose a folder') {
  const dialog = window.__TAURI__?.dialog;
  if (dialog?.open) {
    const picked = await dialog.open({ directory: true, multiple: false, title });
    return typeof picked === 'string' ? picked : null;
  }
  return new Promise((resolve) => {
    openModal('textPrompt', {
      title, label: 'Absolute folder path', confirmLabel: 'Use folder',
      onSubmit: (v) => resolve(v.trim()),
    });
  });
}

// Layout sniff for the New-World "open existing" preview. Null on any error
// (bad path, server down) — the preview just stays generic.
export async function sniffVault(path) {
  try {
    return await apiJson('/vault/sniff', 'POST', { path });
  } catch {
    return null;
  }
}

// Copy-in import: .md pages + media assets from a folder (e.g. an Obsidian
// vault) into this world's Codex. Returns { imported, renamed, assets }.
export async function importVaultFolder(path) {
  const id = store.campaign.campaign_id;
  const r = await apiJson(`/campaigns/${id}/vault/import`, 'POST', { path });
  await loadVaultTree(id);
  return r;
}

// AI enhancement: assign kind + generate summary frontmatter for pages that lack them.
// `folders` is an array of top-level folder names to process; empty → all folders.
// Returns { enhanced, skipped, failed }.
export async function enhanceVaultPages(folders) {
  const id = store.campaign.campaign_id;
  setOp('Enhancing pages with AI…');
  try {
    const r = await apiJson(`/campaigns/${id}/vault/enhance`, 'POST', { folders: folders || [] });
    await loadVaultTree(id);
    if (r.enhanced === 0 && r.failed === 0) {
      setOp('All pages already enhanced — nothing to do', 'done');
    } else {
      const msg = `Enhanced ${r.enhanced} page${r.enhanced === 1 ? '' : 's'}${r.failed ? ` · ${r.failed} failed` : ''}`;
      setOp(msg, r.failed ? 'err' : 'done');
    }
    return r;
  } catch (e) {
    setOp(e.message, 'err');
    throw e;
  }
}

export async function attachVault(path) {
  const id = store.campaign.campaign_id;
  const campaign = decorateCampaign(await apiJson(`/campaigns/${id}/vault`, 'PUT', { path: path || null }));
  setState({ campaign, vaultPages: [], currentPage: null });
  await loadCampaigns();
  if (campaign.vault_path) await loadVaultPages(id);
  return campaign;
}

export async function loadVaultPages(campaignId) {
  const id = campaignId || store.campaign?.campaign_id;
  if (!id) return [];
  const r = await apiFetch(`/campaigns/${id}/vault/pages`).catch((e) => {
    console.warn('loadVaultPages failed:', e);
    return { pages: [] };
  });
  setState({ vaultPages: r.pages || [] });
  return r.pages || [];
}

// Folders + pages in one shot — the Explorer's source of truth.
// Also refreshes the link graph (non-blocking) so backlinks + diagnostics track mutations.
export async function loadVaultTree(campaignId) {
  const id = campaignId || store.campaign?.campaign_id;
  if (!id) return { folders: [], pages: [] };
  let failed = false;
  const r = await apiFetch(`/campaigns/${id}/vault/tree`).catch((e) => {
    console.warn('loadVaultTree failed:', e);
    failed = true;
    return { folders: [], pages: [] };
  });
  setState({ vaultFolders: r.folders || [], vaultPages: r.pages || [], vaultAssets: r.assets || [] });
  if (!failed && id === store.campaign?.campaign_id) pruneTabs(r.pages || []);
  loadVaultLinks(id);
  return r;
}

// Keeper skills (app-global, same list for every world). Cached once — feeds the
// composer /command menu and the per-kind suggestion chips. Pull, never push.
export async function loadSkills(_campaignId, force = false) {
  if (store.keeperSkills && !force) return;
  const r = await apiFetch('/skills').catch(() => null);
  if (r) setState({ keeperSkills: r.skills || [], skillsPath: r.path || '' });
}

// Skills are app-global (one library for every world). Authored here (Keeper →
// Skills) or by the Keeper itself via save_skill; deleting an override of a
// built-in restores it.
export function getSkill(slug) {
  return apiFetch(`/skills/${encodeURIComponent(slug)}`);
}

export async function saveSkill(slug, fields) {
  const r = slug
    ? await apiJson(`/skills/${encodeURIComponent(slug)}`, 'PUT', fields)
    : await apiJson('/skills', 'POST', fields);
  await loadSkills(null, true);
  return r;
}

export async function duplicateSkill(slug) {
  const r = await apiJson(`/skills/${encodeURIComponent(slug)}/duplicate`, 'POST', {});
  await loadSkills(null, true);
  return r;
}

export async function restoreSkill(slug) {
  const r = await apiJson(`/skills/${encodeURIComponent(slug)}/restore`, 'POST', {});
  await loadSkills(null, true);
  return r;
}

export async function deleteSkill(slug) {
  const r = await apiFetch(`/skills/${encodeURIComponent(slug)}`, { method: 'DELETE' });
  await loadSkills(null, true);
  return r;
}

export async function setSkillEnabled(slug, enabled) {
  const r = await apiJson(`/skills/${encodeURIComponent(slug)}/enabled`, 'POST', { enabled });
  await loadSkills(null, true);
  return r;
}

// Per-kind infobox field schemas (.ck/config.toml overrides merged with built-ins).
export async function loadKindSchemas(campaignId) {
  const id = campaignId || store.campaign?.campaign_id;
  if (!id) return;
  const r = await apiFetch(`/campaigns/${id}/vault/kinds`).catch(() => null);
  if (r) setState({ kindSchemas: r.kinds || [] });
}

// Poll the vault change counter; call onChange when files changed outside CK
// (Obsidian, Finder, sync). Returns a stop function — use as a useEffect cleanup.
export function watchVault(campaignId, onChange) {
  let stopped = false;
  let last = null;
  const tick = async () => {
    if (stopped) return;
    try {
      const r = await apiFetch(`/campaigns/${campaignId}/vault/seq`);
      if (stopped) return;
      if (last !== null && r.seq !== last) onChange();
      last = r.seq;
    } catch (_) { /* core restarting — keep polling */ }
    if (!stopped) setTimeout(tick, 1500);
  };
  tick();
  return () => { stopped = true; };
}

// ── Vault index (links, search, tags) ─────────────────────────────
export async function loadVaultLinks(campaignId) {
  const id = campaignId || store.campaign?.campaign_id;
  if (!id) return null;
  const r = await apiFetch(`/campaigns/${id}/vault/index/links`).catch(() => null);
  if (r) setState({ vaultLinks: r });
  return r;
}

// Grouped vault diagnostics: broken links/media, orphans, conflicts, errors.
export async function loadVaultDiagnostics(campaignId) {
  const id = campaignId || store.campaign?.campaign_id;
  if (!id) return null;
  const r = await apiFetch(`/campaigns/${id}/vault/diagnostics`).catch(() => null);
  if (r) setState({ vaultDiag: r });
  return r;
}

export async function searchVault(q, facets) {
  const id = store.campaign?.campaign_id;
  const hasText = !!(q && q.trim());
  if (!id || (!hasText && !(facets && Object.keys(facets).length))) return [];
  const params = new URLSearchParams({ q: hasText ? q : '' });
  if (facets) {
    if (facets.kind) params.set('kind', facets.kind);
    if (facets.tag) params.set('tag', facets.tag);
    if (facets.folder) params.set('folder', facets.folder);
    if (facets.not_kind) params.set('not_kind', facets.not_kind);
    if (facets.not_tag) params.set('not_tag', facets.not_tag);
    if (facets.props && facets.props.length) params.set('props', JSON.stringify(facets.props));
    if (facets.edited_after) params.set('edited_after', String(facets.edited_after));
    if (facets.edited_before) params.set('edited_before', String(facets.edited_before));
  }
  const r = await apiFetch(`/campaigns/${id}/vault/search?${params}`).catch(() => null);
  return (r && r.results) || [];
}

// Frontmatter keys in use across the world, most common first: what search tokens can address.
export async function loadVaultProperties() {
  const id = store.campaign?.campaign_id;
  if (!id) return [];
  const r = await apiFetch(`/campaigns/${id}/vault/properties`).catch(() => null);
  return ((r && r.properties) || []).map((p) => p.key);
}

export async function searchSessions(q, scope) {
  const id = store.campaign?.campaign_id;
  if (!id || !q || !q.trim()) return [];
  const params = new URLSearchParams({ q, scope: scope || 'summaries' });
  const r = await apiFetch(`/campaigns/${id}/sessions/search?${params}`).catch(() => null);
  return (r && r.results) || [];
}

export async function loadVaultTags(campaignId) {
  const id = campaignId || store.campaign?.campaign_id;
  if (!id) return [];
  const r = await apiFetch(`/campaigns/${id}/vault/index/tags`).catch(() => null);
  if (r) setState({ vaultTags: r.tags || [] });
  return (r && r.tags) || [];
}

export async function createVaultFolder(path) {
  const id = store.campaign.campaign_id;
  await apiJson(`/campaigns/${id}/vault/folders`, 'POST', { path });
  await loadVaultTree(id);
}

export async function moveVaultEntry(from, to) {
  const id = store.campaign.campaign_id;
  await apiJson(`/campaigns/${id}/vault/move`, 'POST', { from, to });
  remapTabs(from, to);
  remapPins(from, to);
  await Promise.all([loadVaultTree(id), loadAtlasMaps(id)]);
}

export async function deleteVaultPage(path) {
  const id = store.campaign.campaign_id;
  await apiFetch(`/campaigns/${id}/vault/pages/${encodeURI(path)}`, { method: 'DELETE' });
  await loadVaultTree(id);
}

export async function deleteVaultAsset(path) {
  const id = store.campaign.campaign_id;
  await apiFetch(`/campaigns/${id}/vault/assets/${encodeURI(path)}`, { method: 'DELETE' });
  await loadVaultTree(id);
}

export async function deleteVaultFolder(path) {
  const id = store.campaign.campaign_id;
  await apiFetch(`/campaigns/${id}/vault/folders/${encodeURI(path)}`, { method: 'DELETE' });
  const icons = remapFolderIcons(folderIcons(), path, null);
  if (Object.keys(icons).length !== Object.keys(folderIcons()).length) patchPrefs({ folder_icons: icons });
  await loadVaultTree(id);
}

export async function readVaultPage(path) {
  const id = store.campaign.campaign_id;
  const page = await apiFetch(`/campaigns/${id}/vault/pages/${encodeURI(path)}`);
  setState({ currentPage: page });
  return page;
}

// `base`: the content this client last saw on disk. When given, the server
// refuses with 409 if the file changed since (another app, the Keeper).
export async function saveVaultPage(path, content, base) {
  const id = store.campaign.campaign_id;
  const body = base == null ? { content } : { content, base_content: base };
  const page = await apiJson(`/campaigns/${id}/vault/pages/${encodeURI(path)}`, 'PUT', body);
  if (page.path && page.path !== path) remapTabs(path, page.path);
  setState({
    currentPage: store.currentPage?.path === path ? page : store.currentPage,
    vaultPages: (store.vaultPages || []).map((p) => (p.path === path
      ? { ...p, path: page.path, title: page.title, kind: page.kind, summary: page.summary } : p)),
  });
  loadVaultLinks(id);
  return page;
}

// ── Trust & bulk (Phase 13): history, trash, bulk ops, backup ─────

// Version list for one page: [{ ts, origin }] oldest-first.
export async function loadPageHistory(path) {
  const id = store.campaign?.campaign_id;
  if (!id) return [];
  const r = await apiFetch(`/campaigns/${id}/vault/history/${encodeURI(path)}`).catch(() => null);
  return (r && r.versions) || [];
}

// One snapshot's content (null = the page did not exist before that save).
export function readPageVersion(path, ts) {
  const id = store.campaign.campaign_id;
  return apiFetch(`/campaigns/${id}/vault/history/${encodeURI(path)}?ts=${ts}`);
}

export async function restorePageVersion(path, ts) {
  const id = store.campaign.campaign_id;
  const r = await apiJson(`/campaigns/${id}/vault/history-restore`, 'POST', { page: path, ts });
  await loadVaultTree(id);
  return r; // { ok, deleted }
}

// World-wide recent versions; origin 'keeper' = "everything the Keeper changed".
export async function loadWorldHistory(origin, limit) {
  const id = store.campaign?.campaign_id;
  if (!id) return [];
  const params = new URLSearchParams();
  if (origin) params.set('origin', origin);
  if (limit) params.set('limit', String(limit));
  const r = await apiFetch(`/campaigns/${id}/vault/history?${params}`).catch(() => null);
  return (r && r.versions) || [];
}

// Multi-select operations. extra: { tag } | { folder }. Returns { done, errors }.
export async function bulkVault(action, pages, extra = {}) {
  const id = store.campaign.campaign_id;
  const r = await apiJson(`/campaigns/${id}/vault/bulk`, 'POST', { action, pages, ...extra });
  if (action === 'move') {
    const dest = (extra.folder || '').replace(/\/$/, '');
    const failed = new Set(((r && r.errors) || []).map((e) => e.page));
    for (const from of pages.filter((p) => !failed.has(p))) remapTabs(from, dest ? `${dest}/${from.split('/').pop()}` : from.split('/').pop());
    await loadAtlasMaps(id);
  }
  await loadVaultTree(id);
  return r;
}

export async function loadTrash() {
  const id = store.campaign?.campaign_id;
  if (!id) return [];
  const r = await apiFetch(`/campaigns/${id}/vault/trash`).catch(() => null);
  return (r && r.groups) || [];
}

export async function restoreTrash(groupId) {
  const id = store.campaign.campaign_id;
  const r = await apiJson(`/campaigns/${id}/vault/trash/restore`, 'POST', { id: groupId });
  await loadVaultTree(id);
  return r; // { restored: [paths] }
}

// Omit groupId to empty everything.
export function emptyTrash(groupId) {
  const id = store.campaign.campaign_id;
  return apiJson(`/campaigns/${id}/vault/trash/empty`, 'POST', { id: groupId || null });
}

// One-click world zip → Backups/ (server prunes to the last 10).
export async function backupWorld() {
  const id = store.campaign?.campaign_id;
  if (!id) return;
  setOp('Backing up the world…');
  try {
    const r = await apiJson(`/campaigns/${id}/backup`, 'POST', {});
    setOp(`World backed up to ${r.path}`, 'done');
    return r;
  } catch (e) { setOp(e.message, 'err'); }
}

// Typed relations (Phase 9A): frontmatter [[link]] values, predicate = key.
export async function loadRelations(campaignId) {
  const id = campaignId || store.campaign?.campaign_id;
  if (!id) return [];
  const r = await apiFetch(`/campaigns/${id}/vault/relations`).catch(() => ({ relations: [] }));
  setState({ vaultRelations: r.relations || [] });
  return r.relations || [];
}

// Slash-menu snippets (.ck/templates/snippets/).
export async function loadSnippets(campaignId) {
  const id = campaignId || store.campaign?.campaign_id;
  if (!id) return [];
  const r = await apiFetch(`/campaigns/${id}/vault/snippets`).catch(() => ({ snippets: [] }));
  setState({ snippets: r.snippets || [] });
  return r.snippets || [];
}

// User-editable page templates (_templates/<name>.md). Each: { name, kind, content }.
export async function loadTemplates(campaignId) {
  const id = campaignId || store.campaign?.campaign_id;
  if (!id) return [];
  const r = await apiFetch(`/campaigns/${id}/vault/templates`).catch(() => ({ templates: [] }));
  setState({ templates: r.templates || [] });
  return r.templates || [];
}

export async function saveTemplate(name, content) {
  const id = store.campaign.campaign_id;
  await apiJson(`/campaigns/${id}/vault/templates/${encodeURIComponent(name)}`, 'PUT', { content });
  await loadTemplates(id);
}

export async function deleteTemplate(name) {
  const id = store.campaign.campaign_id;
  await apiFetch(`/campaigns/${id}/vault/templates/${encodeURIComponent(name)}`, { method: 'DELETE' });
  await loadTemplates(id);
}

// Pasted/dropped editor media → <vault>/Assets/. Returns { path, name }.
export function uploadVaultAsset(name, blob, campaignId) {
  const id = campaignId || store.campaign.campaign_id;
  return apiFetch(`/campaigns/${id}/vault/assets?name=${encodeURIComponent(name)}`, { method: 'POST', body: blob });
}

// `pick` is either a kind (schema-derived body) or { template } to seed from a
// named template file — its frontmatter then dictates the page's kind.
export async function createVaultPage(title, pick, folder) {
  const id = store.campaign.campaign_id;
  const body = { title, folder: folder || null };
  if (pick && typeof pick === 'object' && pick.template) body.template = pick.template;
  else body.kind = pick;
  const page = await apiJson(`/campaigns/${id}/vault/pages`, 'POST', body);
  await loadVaultTree(id);
  return page;
}

// Phase 16: capture → kinded page. Sets kind, fills missing infobox fields,
// drops #inbox, appends the kind's template headings, optionally moves.
export async function promoteVaultPage(path, kind, folder) {
  const id = store.campaign.campaign_id;
  const page = await apiJson(`/campaigns/${id}/vault/promote`, 'POST', { page: path, kind, folder: folder ?? null });
  await loadVaultTree(id);
  return page;
}

// Copy of a page next to the original, first free "Title (copy [n])" name.
export async function duplicateVaultPage(path) {
  const id = store.campaign.campaign_id;
  const src = await apiFetch(`/campaigns/${id}/vault/pages/${encodeURI(path)}`);
  const dir = path.includes('/') ? path.slice(0, path.lastIndexOf('/')) : '';
  const base = path.slice(path.lastIndexOf('/') + 1).replace(/\.md$/, '');
  const taken = new Set((store.vaultPages || []).map((p) => p.path));
  let name = `${base} (copy)`;
  for (let n = 2; taken.has(dir ? `${dir}/${name}.md` : `${name}.md`); n++) name = `${base} (copy ${n})`;
  const dest = dir ? `${dir}/${name}.md` : `${name}.md`;
  const page = await apiJson(`/campaigns/${id}/vault/pages/${encodeURI(dest)}`, 'PUT', { content: src.content });
  await loadVaultTree(id);
  return page;
}

export function copyText(text, label = 'Copied') {
  return navigator.clipboard.writeText(text)
    .then(() => setOp(label, 'done'), (e) => setOp(`Copy failed: ${e.message}`, 'err'));
}

// ── Atlas maps (files-as-truth: <world>/Atlas/<id>.json) ──────────
export async function loadAtlasMaps(campaignId) {
  const id = campaignId || store.campaign?.campaign_id;
  if (!id) return [];
  const r = await apiFetch(`/campaigns/${id}/atlas/maps`).catch((e) => {
    console.warn('loadAtlasMaps failed:', e);
    return { maps: [] };
  });
  setState({ atlasMaps: r.maps || [] });
  return r.maps || [];
}

export async function createAtlasMap(name, imagePath, parent, page) {
  const id = store.campaign.campaign_id;
  const map = await apiJson(`/campaigns/${id}/atlas/maps`, 'POST',
    { name, image_path: imagePath, parent: parent || null, page: page || null });
  setState({ atlasMaps: [...(store.atlasMaps || []), map] });
  return map;
}

// Native image picker in the Tauri shell; null in browser-dev (path typed instead).
export async function pickMapImage() {
  const dialog = window.__TAURI__?.dialog;
  if (!dialog?.open) return null;
  const picked = await dialog.open({
    multiple: false, title: 'Choose map art',
    filters: [{ name: 'Images', extensions: ['png', 'jpg', 'jpeg', 'webp', 'gif'] }],
  });
  return typeof picked === 'string' ? picked : null;
}

export async function saveAtlasMap(map) {
  const id = store.campaign.campaign_id;
  const saved = await apiJson(`/campaigns/${id}/atlas/maps/${encodeURIComponent(map.id)}`, 'PUT', map);
  setState({ atlasMaps: (store.atlasMaps || []).map((m) => (m.id === saved.id ? { ...saved, art_seq: m.art_seq } : m)) });
  return saved;
}

export async function replaceAtlasMapArt(mapId, imagePath) {
  const id = store.campaign.campaign_id;
  const saved = await apiJson(`/campaigns/${id}/atlas/maps/${encodeURIComponent(mapId)}/image`, 'PUT', { image_path: imagePath });
  // art_seq (client-only): same-extension replace keeps doc.image identical,
  // so viewers need another signal to refetch the blob.
  setState({ atlasMaps: (store.atlasMaps || []).map((m) => (m.id === saved.id ? { ...saved, art_seq: Date.now() } : m)) });
  return saved;
}

export async function loadAtlasMapHistory(mapId) {
  const id = store.campaign.campaign_id;
  const r = await apiFetch(`/campaigns/${id}/atlas/maps/${encodeURIComponent(mapId)}/history`);
  return r.versions || [];
}

export async function restoreAtlasMapVersion(mapId, ts) {
  const id = store.campaign.campaign_id;
  const saved = await apiJson(`/campaigns/${id}/atlas/maps/${encodeURIComponent(mapId)}/history-restore`, 'POST', { ts });
  setState({ atlasMaps: (store.atlasMaps || []).map((m) => (m.id === saved.id ? { ...saved, art_seq: m.art_seq } : m)) });
  return saved;
}

// Delete heals references on other maps server-side — reload the whole list.
export async function deleteAtlasMap(mapId) {
  const id = store.campaign.campaign_id;
  await apiFetch(`/campaigns/${id}/atlas/maps/${encodeURIComponent(mapId)}`, { method: 'DELETE' });
  return loadAtlasMaps(id);
}

// ── Sessions ──────────────────────────────────────────────────────
// Resolves true once the session is loaded (and showing, unless
// `navigate: false`), false if loading failed (the error is already reported).
// `navigate: false` refreshes the store without leaving the current screen
// (a background job finishing must not pull the user away).
export async function loadSession(id, { navigate: go = true } = {}) {
  setState({ loading: true, error: null });
  try {
    const session = await apiFetch(`/session/${id}`);
    // ensure parent campaign is loaded for the sidebar
    const campId = session.campaign?.campaign_id;
    let campaign = store.campaign;
    if (campId && campaign?.campaign_id !== campId) {
      campaign = decorateCampaign(await apiFetch(`/campaigns/${campId}`));
    }
    // Don't swallow artifact-load failures: an empty list from a real error
    // would render a misleading red "not transcribed" badge. Surface it.
    let loadErr = null;
    const [transcripts, summaries] = await Promise.all([
      apiFetch(`/sessions/${id}/transcripts`).catch((e) => { loadErr = e; return []; }),
      apiFetch(`/sessions/${id}/summaries`).catch((e) => { loadErr = e; return []; }),
    ]);
    let summaryPreview = null;
    if ((summaries || []).length) {
      const latest = summaries[0];
      try { summaryPreview = { id: latest.id, text: await apiText(`/sessions/${id}/summaries/${latest.id}/content`) }; } catch (_) {}
    }
    setState({ session, campaign, transcripts: transcripts || [], summaries: summaries || [], summaryPreview, loading: false });
    if (loadErr) setOp(`Couldn't load this session's artifacts: ${loadErr.message}`, 'err');
    if (go) navigate('session', { id });
    return true;
  } catch (e) {
    setState({ error: e.message, loading: false });
    setOp(`Couldn't open this session: ${e.message}`, 'err');
    return false;
  }
}

// The review is a free-form Keeper chat, so "done" is the GM's call, not derived.
export async function setSessionReviewed(id, reviewed) {
  try {
    const r = await apiJson(`/sessions/${id}/reviewed`, 'POST', { reviewed });
    if (store.session?.session_id === id) setState({ session: { ...store.session, reviewed_at: r.reviewed_at } });
  } catch (e) { setOp(`Couldn't update the review mark: ${e.message}`, 'err'); }
}

export async function createSession() {
  const id = store.campaign.campaign_id;
  const created = await apiJson(`/campaigns/${id}/sessions`, 'POST', {});
  return created; // { session_id, session_number }
}

// Fetch a full session object without touching the store/route (used to
// prefill the upload screen when attaching a recording to an existing session).
export function fetchSession(id) {
  return apiFetch(`/session/${id}`);
}

export async function deleteSession(sessionId) {
  const campId = store.session?.campaign?.campaign_id || store.campaign?.campaign_id;
  await apiFetch(`/sessions/${sessionId}`, { method: 'DELETE' });
  setState({ session: null, transcripts: [], summaries: [], summaryPreview: null });
  if (campId) await openCampaign(campId);
  else { await loadCampaigns(); navigate('library'); }
}

export async function uploadZip(sessionId, file) {
  const fd = new FormData();
  fd.append('file', file);
  fd.append('session_id', sessionId);
  const data = await apiFetch('/upload', { method: 'POST', body: fd });
  return data.tracks || [];
}

export function saveSpeakers(sessionId, speakers) {
  return apiJson('/label-speakers', 'POST', { session_id: sessionId, speakers });
}

export function saveSessionMetadata(payload) {
  return apiJson('/session-metadata', 'POST', payload);
}

// Save a manually-edited summary body. The next re-summary still overwrites it.
export async function saveSummaryEdit(artifactId, content) {
  const sid = store.session?.session_id;
  if (!sid) return;
  await apiJson(`/sessions/${sid}/summaries/${artifactId}`, 'PUT', { content });
  await loadSession(sid);
}

// A summary written by hand — a past session kept as notes, no recording.
export async function createManualSummary(content) {
  const sid = store.session?.session_id;
  if (!sid) return;
  await apiJson(`/sessions/${sid}/summaries`, 'POST', { content });
  await loadSession(sid);
  await refreshCampaignSessions();
}

export async function deleteArtifact(kind, artifactId) {
  const sid = store.session?.session_id;
  if (!sid) return;
  await apiFetch(`/sessions/${sid}/${kind}/${artifactId}`, { method: 'DELETE' });
  await loadSession(sid);
}

export function artifactContent(kind, artifactId) {
  const sid = store.session?.session_id;
  return apiText(`/sessions/${sid}/${kind}/${artifactId}/content`);
}

// ── Transcription ─────────────────────────────────────────────────
const MB = 1024 * 1024;
function bar(frac, w = 14) { const f = Math.max(0, Math.min(w, Math.round(frac * w))); return '█'.repeat(f) + '░'.repeat(w - f); }
function pollModelStatus() {
  let stopped = false;
  const tick = async () => {
    if (stopped) return;
    try {
      const p = await apiFetch('/model-status');
      if (stopped) return;
      if (p.phase === 'downloading') {
        if (p.total > 0) {
          const pct = Math.round((p.downloaded / p.total) * 100);
          setOp(`Downloading model ${bar(p.downloaded / p.total)} ${pct}% (${(p.downloaded / MB).toFixed(0)}/${(p.total / MB).toFixed(0)} MB)`);
        } else setOp(`Downloading model… ${(p.downloaded / MB).toFixed(0)} MB`);
      } else if (p.phase === 'extracting') setOp('Extracting model…');
      else if (p.phase === 'error') {
        setOp(p.message || 'Model download failed.', 'err');
        stopped = true; return;
      }
      else if (p.phase === 'transcribing') {
        const tot = p.track_total || 0;
        if (tot > 0) {
          const done = p.track_done || 0;
          const cur = Math.min(done + 1, tot);
          const frac = done / tot;
          const who = p.message ? ` — ${p.message}` : '';
          setOp(`Transcribing track ${cur}/${tot}${who} ${bar(frac)} ${Math.round(frac * 100)}%`);
        } else setOp('Transcribing…');
      }
    } catch (_) {}
    if (!stopped) setTimeout(tick, 500);
  };
  tick();
  return () => { stopped = true; };
}

// "3 names corrected (Sylvan → Sylvaine, …)" — the raw text stays in transcript.raw.md.
function namesNote(corrections) {
  const n = (corrections || []).reduce((sum, c) => sum + c.count, 0);
  if (!n) return '';
  const shown = corrections.slice(0, 3).map((c) => `${c.from} → ${c.to}`).join(', ');
  return ` · ${n} name${n === 1 ? '' : 's'} corrected (${shown}${corrections.length > 3 ? ', …' : ''})`;
}

// Engine + model come from Settings; language from the campaign. No options here.
export async function runTranscribe() {
  const sid = store.session?.session_id;
  if (!sid) return;
  setOp('Transcribing…');
  const stop = pollModelStatus();
  try {
    const r = await apiJson('/transcribe', 'POST', { session_id: sid });
    await loadSession(sid);
    await refreshCampaignSessions();
    setOp(`Transcription complete${namesNote(r && r.corrections)}`, 'done');
  } catch (e) { setOp(e.message, 'err'); }
  finally { stop(); }
}

// Transcription engines: the on-device models plus any cloud provider with a key.
export async function loadAsrProviders(force) {
  if (store.providers && !force) return store.providers;
  let list = [];
  try { list = await apiFetch('/providers'); } catch (e) { console.warn('loadAsrProviders failed:', e); }
  setState({ providers: list });
  return list;
}

// Bring a transcript made elsewhere (WhisperX, a studio, a typist) into a session.
export async function importTranscript(content, filename) {
  const sid = store.session?.session_id;
  if (!sid) return;
  setOp('Importing transcript…');
  try {
    const r = await apiJson('/transcript-import', 'POST', { session_id: sid, content, filename: filename || null });
    await loadSession(sid);
    await refreshCampaignSessions();
    setOp(`Imported ${r.segments} lines${r.speakers ? ` from ${r.speakers} speakers` : ''}${namesNote(r.corrections)}`, 'done');
  } catch (e) { setOp(e.message, 'err'); }
}

// ── Summary prompt templates ──────────────────────────────────────
// The user-managed library of system prompts. Two builtins (EN/DE) are seeded
// server-side; the user can add, edit, delete (even the builtins) and restore.
export async function loadPromptTemplates(force) {
  if (store.promptTemplates && !force) return store.promptTemplates;
  let list = [];
  try { list = await apiFetch('/prompt-templates'); } catch (e) { console.warn('loadPromptTemplates failed:', e); }
  setState({ promptTemplates: list });
  return list;
}

export async function createPromptTemplate({ label, text }) {
  const created = await apiJson('/prompt-templates', 'POST', { label, text });
  await loadPromptTemplates(true);
  return created;
}

export async function updatePromptTemplate(id, patch) {
  const updated = await apiJson(`/prompt-templates/${id}`, 'PUT', patch);
  await loadPromptTemplates(true);
  return updated;
}

export async function deletePromptTemplate(id) {
  await apiFetch(`/prompt-templates/${id}`, { method: 'DELETE' });
  await loadPromptTemplates(true);
}

export async function restorePromptDefaults() {
  const list = await apiJson('/prompt-templates/restore-defaults', 'POST', {});
  setState({ promptTemplates: list });
  return list;
}

// Live summarize runs keyed by session id, so one session's stream never shows
// on (or blocks) another session's Summarize screen.
function setSummaryStream(sid, stream) {
  const next = { ...store.summaryStreams };
  if (stream) next[sid] = stream; else delete next[sid];
  setState({ summaryStreams: next });
}

export async function runSummarize({ transcriptId, provider, model, title, context, systemPrompt }) {
  const sid = store.session?.session_id;
  if (!sid) return;
  setOp(`Summarizing with ${provider}…`);
  setSummaryStream(sid, { stage: 'reading', text: '' });
  try {
    let acc = '';
    let failure = null;
    let finished = false;
    await apiStream('/summarize/stream', {
      session_id: sid, transcript_id: transcriptId || null, provider, model: model || null,
      base_url: null, title: title || null, context: context || null, system_prompt: systemPrompt || null,
    }, (ev) => {
      switch (ev.stage) {
        case 'reading':
          setSummaryStream(sid, { stage: 'reading', text: acc });
          break;
        case 'writing':
          acc += ev.token || '';
          setSummaryStream(sid, { stage: 'writing', text: acc });
          break;
        case 'metadata':
          setSummaryStream(sid, { stage: 'metadata', text: acc });
          break;
        case 'done':
          finished = true;
          setSummaryStream(sid, null);
          break;
        case 'error':
          failure = ev.message || 'Summarization failed.';
          break;
      }
    });
    if (failure) throw new Error(failure);
    // The stream closed without a verdict (server restart, dropped connection).
    if (!finished) throw new Error('Summarization stopped unexpectedly. Try again.');
    // Only follow the run to the session screen if the user is still on it;
    // otherwise refresh quietly and leave them where they are.
    const r = store.route;
    const watching = (r.name === 'summarize' || r.name === 'session') && r.params?.id === sid;
    if (watching) await loadSession(sid);
    else if (store.session?.session_id === sid) await loadSession(sid, { navigate: false });
    await refreshCampaignSessions();
    // Auto-extract may have created stub pages; refresh so a later codex visit
    // shows them without a manual reload.
    await loadVaultTree(store.campaign?.campaign_id);
    bump('vault'); // an open extracted page should refresh its body
    setOp('Summary complete', 'done');
  } catch (e) {
    setOp(e.message, 'err');
  } finally {
    setSummaryStream(sid, null);
  }
}

// ── Export ────────────────────────────────────────────────────────
export async function runExport(summaryId) {
  const sid = store.session?.session_id;
  if (!sid) return;
  try {
    const data = await apiJson('/export', 'POST', { session_id: sid, summary_id: summaryId, use_obsidian_format: true });
    setOp(data.path ? `Exported to ${data.path}` : `Exported ${data.filename}`, 'done');
  } catch (e) { setOp(e.message, 'err'); }
}

// ── Config + LLM providers ────────────────────────────────────────
export async function loadConfig() {
  const config = await apiFetch('/config');
  setState({ config });
  if (!store.llmProviders) {
    try { setState({ llmProviders: await apiFetch('/llm-providers') }); }
    catch (e) { console.warn('loadConfig: llm-providers fetch failed:', e); }
  }
  return config;
}

export async function saveConfig(payload, apiBaseValue) {
  if (apiBaseValue) { store.apiBase = apiBaseValue; localStorage.setItem('ck_api_base', apiBaseValue); }
  const updated = await apiJson('/config', 'PUT', payload);
  setState({ config: updated });
  refreshProviderStatus();
  return updated;
}

// Foundry bridge (Phase 23) — codex → Journals projection. Without a campaignId
// these read/write the app-wide default; with one, that world's own bridge
// (falling back to the default until it has one — `own` says which).
export async function loadFoundrySettings(campaignId) {
  return apiFetch(campaignId ? `/campaigns/${campaignId}/foundry/settings` : '/foundry/settings');
}
export async function saveFoundrySettings(payload, campaignId) {
  return apiJson(campaignId ? `/campaigns/${campaignId}/foundry/settings` : '/foundry/settings', 'PUT', payload);
}
export async function testFoundry(campaignId) {
  return apiJson(campaignId ? `/campaigns/${campaignId}/foundry/test` : '/foundry/test', 'POST', {});
}
export async function syncFoundry(campaignId) {
  return apiJson(`/campaigns/${campaignId}/foundry/sync`, 'POST', {});
}

export async function loadLlmProviders(force) {
  if (store.llmProviders && !force) return store.llmProviders;
  let list = [];
  try { list = await apiFetch('/llm-providers'); } catch (e) { console.warn('loadLlmProviders failed:', e); }
  setState({ llmProviders: list });
  return list;
}

export async function saveLlmProvider(id, body) {
  const result = await apiJson(`/llm-providers/${id}`, 'PUT', body);
  const llmProviders = (store.llmProviders || []).map((x) =>
    x.id === id ? { ...x, has_key: result.has_key, has_custom_base: result.has_custom_base, saved_model: result.saved_model } : x);
  setState({ llmProviders });
  refreshProviderStatus();
  return result;
}

// Tests what the dialog shows: typed-but-unsaved key/base/model override the saved ones.
export function testLlmProvider(id, { model, apiKey, apiBase } = {}) {
  return apiJson(`/llm-providers/${id}/test`, 'POST', { model: model || null, api_key: apiKey || null, api_base: apiBase || null });
}

export function pingLlmProvider(id) {
  return apiFetch(`/llm-providers/${id}/ping`);
}

// Live model list (Ollama only); empty array for other providers.
export async function fetchLlmModels(id) {
  return (await fetchLlmModelList(id)).models;
}

// Model list plus whether the provider answered at all, so "Ollama isn't
// running" can be told apart from "nothing pulled yet".
export async function fetchLlmModelList(id) {
  try {
    const r = await apiFetch(`/llm-providers/${id}/models`);
    return { models: r.models || [], reachable: r.reachable !== false, error: r.error || null };
  } catch (e) { return { models: [], reachable: false, error: e.message }; }
}

// Kick off an Ollama model pull; progress is polled via pollOllamaPull().
export function pullOllamaModel(id, model) {
  return apiJson(`/llm-providers/${id}/pull`, 'POST', { model });
}

// Same poll-and-render shape as pollModelStatus(), targeting the Ollama pull's
// own progress endpoint so it can't collide with a concurrent transcription download.
export function pollOllamaPull(id, { onDone, onError } = {}) {
  let stopped = false;
  const tick = async () => {
    if (stopped) return;
    try {
      const p = await apiFetch(`/llm-providers/${id}/pull-status`);
      if (stopped) return;
      if (p.phase === 'pulling') {
        if (p.total > 0) {
          const pct = Math.round((p.downloaded / p.total) * 100);
          setOp(`Pulling model ${bar(p.downloaded / p.total)} ${pct}% (${(p.downloaded / MB).toFixed(0)}/${(p.total / MB).toFixed(0)} MB)`);
        } else setOp(`Pulling model… ${(p.downloaded / MB).toFixed(0)} MB`);
      } else if (p.phase === 'ready') {
        setOp('Model pulled', 'done');
        stopped = true;
        onDone?.();
        return;
      } else if (p.phase === 'error') {
        setOp(p.message || 'Model pull failed.', 'err');
        stopped = true;
        onError?.(p.message);
        return;
      }
    } catch (_) {}
    if (!stopped) setTimeout(tick, 500);
  };
  tick();
  return () => { stopped = true; };
}

// ── Getting-started checklist (library screen) ────────────────────
// Which onboarding steps are done, computed from live state — never stored,
// so it can't drift. A cloud key satisfies the AI steps; local-only setups
// need Ollama reachable and a model pulled. Once dismissed (or every step
// done) the flag stops all future checks, mirroring ck_update_dismissed.
export const ONBOARDING_DONE_KEY = 'ck_onboarding_done';
export const EXAMPLE_CAMPAIGN_ID = 'example-ashfall'; // see ck-core seed.rs

export async function refreshOnboarding() {
  if (localStorage.getItem(ONBOARDING_DONE_KEY)) return;
  const provs = (await loadLlmProviders()) || [];
  const hasKey = provs.some((p) => p.needs_key && p.has_key);
  const ollamaModels = await fetchLlmModels('ollama');
  let ollamaUp = ollamaModels.length > 0;
  if (!ollamaUp && !hasKey) {
    try { ollamaUp = (await pingLlmProvider('ollama')).ok; } catch (_) {}
  }
  let keeper = false;
  for (const c of store.campaigns || []) {
    try {
      const r = await apiFetch(`/campaigns/${c.campaign_id}/agent/chats`);
      if ((r.chats || []).length) { keeper = true; break; }
    } catch (_) {}
  }
  setState({
    onboarding: {
      provider: hasKey || ollamaUp,
      model: hasKey || ollamaModels.length > 0,
      keeper,
      world: (store.campaigns || []).some((c) => c.campaign_id !== EXAMPLE_CAMPAIGN_ID),
    },
  });
}

export function dismissOnboarding() {
  localStorage.setItem(ONBOARDING_DONE_KEY, '1');
  setState({ onboarding: null });
}

// Status of the active summary provider for the sidebar badge. Only flags real
// problems: nothing selected, a keyed provider with no key, or Ollama down.
export async function refreshProviderStatus() {
  const cfg = store.config;
  if (!cfg) return;
  const id = (cfg.summary_provider || 'ollama').toLowerCase();
  const p = (store.llmProviders || []).find((x) => x.id === id);
  let status = { ok: true };
  if (!p) {
    status = { ok: false, reason: 'No LLM provider selected' };
  } else if (p.needs_key && !p.has_key) {
    status = { ok: false, reason: `${p.name}: no API key set` };
  } else if (id === 'ollama' || id === 'ollama-cloud') {
    try {
      const r = await pingLlmProvider(id);
      if (!r.ok) status = { ok: false, reason: `${p.name} not reachable` };
    } catch (_) { status = { ok: false, reason: `${p.name} not reachable` }; }
  }
  setState({ providerStatus: status });
}

// ── Update check ──────────────────────────────────────────────────
// Desktop-only: pings the public GitHub Releases API for a newer tag than the
// running bundle. No server involved, no signing/auto-install — just a link.
const UPDATE_REPO = 'aronjanosch/chronicle-keeper';
const UPDATE_CACHE_KEY = 'ck_update_check';
const UPDATE_DISMISS_KEY = 'ck_update_dismissed';
const UPDATE_CHECK_INTERVAL_MS = 24 * 60 * 60 * 1000;

function isNewerVersion(latest, current) {
  const parse = (v) => v.replace(/^v/, '').split('.').map((n) => parseInt(n, 10) || 0);
  const a = parse(latest);
  const b = parse(current);
  for (let i = 0; i < Math.max(a.length, b.length); i++) {
    const x = a[i] || 0, y = b[i] || 0;
    if (x !== y) return x > y;
  }
  return false;
}

export async function checkForUpdate() {
  if (window.__CK_DEV__) return; // dev build's version is a placeholder, not the tag it's ahead of
  const tauri = window.__TAURI__;
  if (!tauri?.app?.getVersion) return; // needs the real bundle version

  let cached = null;
  try { cached = JSON.parse(localStorage.getItem(UPDATE_CACHE_KEY)); } catch (_) { /* corrupt cache */ }

  let tag, url;
  if (cached && Date.now() - cached.at < UPDATE_CHECK_INTERVAL_MS) {
    ({ tag, url } = cached);
  } else {
    try {
      const res = await fetch(`https://api.github.com/repos/${UPDATE_REPO}/releases/latest`);
      if (!res.ok) return;
      const data = await res.json();
      tag = data.tag_name;
      url = data.html_url;
      localStorage.setItem(UPDATE_CACHE_KEY, JSON.stringify({ at: Date.now(), tag, url }));
    } catch (e) {
      console.warn('checkForUpdate failed:', e);
      return;
    }
  }

  if (!tag || localStorage.getItem(UPDATE_DISMISS_KEY) === tag) return;
  const current = await tauri.app.getVersion();
  if (isNewerVersion(tag, current)) {
    setState({ updateInfo: { tag, version: tag.replace(/^v/, ''), url } });
  }
}

export function dismissUpdate(tag) {
  try { localStorage.setItem(UPDATE_DISMISS_KEY, tag); } catch (_) { /* private mode */ }
  setState({ updateInfo: null });
}

// ── Per-world prefs: pinned pages + dismissed "Unfinished" rows (.ck/prefs.json) ──
export async function loadPrefs(campaignId, force = false) {
  const id = campaignId || store.campaign?.campaign_id;
  if (!id) return null;
  if (!force && store.worldPrefs?.campaignId === id) return store.worldPrefs;
  const r = await apiFetch(`/campaigns/${id}/prefs`).catch(() => null);
  if (!r) return null;
  const prefs = { ...r, campaignId: id, pinned: r.pinned || [], gaps_dismissed: r.gaps_dismissed || [] };
  setState({ worldPrefs: prefs });
  return prefs;
}

async function patchPrefs(patch) {
  const id = store.campaign?.campaign_id;
  const cur = store.worldPrefs;
  if (!id || !cur || cur.campaignId !== id) return;
  const next = { ...cur, ...patch };
  setState({ worldPrefs: next });
  const { campaignId, ...body } = next;
  try { await apiJson(`/campaigns/${id}/prefs`, 'PUT', body); }
  catch (e) { setOp(`Could not save: ${e.message}`, 'err'); }
}

export const pinnedPaths = () => store.worldPrefs?.pinned || [];

export async function togglePin(path) {
  await loadPrefs();
  return patchPrefs({ pinned: togglePinned(pinnedPaths(), path) });
}

export async function pinAt(path, index) {
  await loadPrefs();
  return patchPrefs({ pinned: movePinned(pinnedPaths(), path, index) });
}

function remapPins(from, to) {
  const cur = pinnedPaths();
  const next = remapPaths(cur, from, to);
  const icons = remapFolderIcons(folderIcons(), from, to);
  const patch = {};
  if (JSON.stringify(cur) !== JSON.stringify(next)) patch.pinned = next;
  if (JSON.stringify(icons) !== JSON.stringify(folderIcons())) patch.folder_icons = icons;
  if (Object.keys(patch).length) patchPrefs(patch);
}

export const folderIcons = () => store.worldPrefs?.folder_icons || {};

// `value` is { icon, tone }; null restores the automatic icon.
export async function setFolderIcon(path, value) {
  await loadPrefs();
  const next = { ...folderIcons() };
  if (value) next[path] = value; else delete next[path];
  return patchPrefs({ folder_icons: next });
}

export async function dismissGap(key) {
  await loadPrefs();
  const cur = store.worldPrefs?.gaps_dismissed || [];
  if (!cur.includes(key)) return patchPrefs({ gaps_dismissed: [...cur, key] });
}

export const restoreGaps = () => patchPrefs({ gaps_dismissed: [] });

// Overview "Unfinished" card rows (stubs, [?], cold threads, broken links).
export async function loadGaps(campaignId) {
  const id = campaignId || store.campaign?.campaign_id;
  if (!id) return [];
  const r = await apiFetch(`/campaigns/${id}/vault/gaps`).catch(() => null);
  const gaps = r?.gaps || [];
  setState({ vaultGaps: gaps, vaultGapsFor: id });
  return gaps;
}

// Export a page or folder into <world>/Exports/. scope: 'page' | 'folder'.
export function exportPages({ scope, path, format, leaveOutGm }) {
  const id = store.campaign.campaign_id;
  return apiJson(`/campaigns/${id}/vault/export`, 'POST', { scope, path, format, leave_out_gm: !!leaveOutGm });
}
