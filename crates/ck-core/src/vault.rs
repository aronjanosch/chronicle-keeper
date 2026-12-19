//! Vault pages: a folder of `.md` files, files-as-truth. Direct file I/O.

use std::path::{Component, Path, PathBuf};

use serde::Serialize;

use crate::error::{AppError, AppResult};

/// Page kinds the world schema knows about (frontmatter `kind:`).
pub const KINDS: &[&str] = &[
    "pc", "npc", "place", "faction", "item", "event", "lore", "thread",
];

#[derive(Debug, Serialize)]
pub struct PageInfo {
    pub path: String,
    pub title: String,
    pub kind: Option<String>,
    pub summary: String,
    pub modified: Option<u64>,
    /// Open-thread markers (`[?]`) in the body — a page existing says nothing
    /// about whether it's complete; this surfaces incompleteness in the digest.
    pub open_questions: usize,
    /// Body shorter than a real page (`STUB_WORD_THRESHOLD` words).
    pub is_stub: bool,
}

/// A body under this many words reads as a stub (headings only, no prose).
pub(crate) const STUB_WORD_THRESHOLD: usize = 25;

/// Cheap completeness signals from raw file content: open-thread (`[?]`) count
/// and stub flag. Frontmatter is excluded — only the body counts.
pub(crate) fn gap_signals(content: &str) -> (usize, bool) {
    let (_, body) = split_frontmatter(content);
    let open_questions = body.matches("[?]").count();
    (
        open_questions,
        body.split_whitespace().count() < STUB_WORD_THRESHOLD,
    )
}

#[derive(Debug, Serialize)]
pub struct Page {
    pub path: String,
    pub title: String,
    pub kind: Option<String>,
    pub summary: String,
    pub content: String,
}

// Never part of the page tree, regardless of layout: matters when
// `codex_root = "."` puts the vault at the world root (adopted foreign vault),
// where `Sessions/` holds `.md` session artifacts. Dot-dirs (`.ck`,
// `.obsidian`, `.trash`) are excluded separately.
pub(crate) fn is_reserved_dir(name: &str) -> bool {
    matches!(name, "Sessions" | "_templates" | "Exports" | "Backups")
}

fn require_dir(vault: &Path) -> AppResult<()> {
    if vault.is_dir() {
        Ok(())
    } else {
        Err(AppError::BadRequest(format!(
            "Vault folder does not exist: {}",
            vault.display()
        )))
    }
}

// Rejects `..`, absolute paths, and empty/dotfile components — result stays
// under `vault`. Used for folders and move targets (no extension requirement).
fn resolve_rel(vault: &Path, rel: &str) -> AppResult<PathBuf> {
    let candidate = Path::new(rel);
    let mut any = false;
    for comp in candidate.components() {
        match comp {
            Component::Normal(s) => {
                any = true;
                let s = s.to_string_lossy();
                if s.starts_with('.') || is_reserved_dir(&s) {
                    return Err(AppError::BadRequest("invalid path".into()));
                }
            }
            _ => return Err(AppError::BadRequest("invalid path".into())),
        }
    }
    if !any {
        return Err(AppError::BadRequest("empty path".into()));
    }
    Ok(vault.join(candidate))
}

// As `resolve_rel`, but also requires a `.md` extension (page files).
fn resolve(vault: &Path, rel: &str) -> AppResult<PathBuf> {
    if Path::new(rel).extension().and_then(|e| e.to_str()) != Some("md") {
        return Err(AppError::BadRequest("page path must end in .md".into()));
    }
    resolve_rel(vault, rel)
}

fn rel_of(vault: &Path, abs: &Path) -> String {
    abs.strip_prefix(vault)
        .unwrap_or(abs)
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

// Flat YAML: scalars, inline `[a, b]` lists, block `- item` lists. Nested
// mappings are skipped. Each key maps to its values (scalar = one value).
pub(crate) fn split_frontmatter(content: &str) -> (Vec<(String, Vec<String>)>, &str) {
    let rest = match content
        .strip_prefix("---\n")
        .or_else(|| content.strip_prefix("---\r\n"))
    {
        Some(r) => r,
        None => return (Vec::new(), content),
    };
    let Some(end) = rest.find("\n---") else {
        return (Vec::new(), content);
    };
    let fm = &rest[..end];
    let body = rest[end + 4..].trim_start_matches(['\r', '\n']);
    let mut map: Vec<(String, Vec<String>)> = Vec::new();
    for line in fm.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix('-').filter(|s| !s.is_empty()))
        {
            let v = item.trim().trim_matches(['"', '\'']);
            if !v.is_empty() {
                if let Some((_, vals)) = map.last_mut() {
                    vals.push(v.to_string());
                }
            }
            continue;
        }
        if line.starts_with([' ', '\t']) {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let v = v.trim();
            // An unquoted `[[Page]]` (or a comma run of them) is a wikilink,
            // not a YAML flow list.
            let links = wikilink_run(v);
            let flow = match links {
                Some(_) => None,
                None => v.strip_prefix('[').and_then(|s| s.strip_suffix(']')),
            };
            let vals = match flow {
                Some(inner) => inner
                    .split(',')
                    .map(|s| s.trim().trim_matches(['"', '\'']).to_string())
                    .filter(|s| !s.is_empty())
                    .collect(),
                None if links.is_some() => links.unwrap_or_default(),
                None => {
                    let v = v.trim_matches(['"', '\'']);
                    if v.is_empty() {
                        Vec::new()
                    } else {
                        vec![v.to_string()]
                    }
                }
            };
            map.push((k.trim().to_string(), vals));
        }
    }
    (map, body)
}

/// `[[A]]`, `![[map.png]]` or `[[A]], [[B|b]]` → each link as written.
fn wikilink_run(v: &str) -> Option<Vec<String>> {
    let mut links = Vec::new();
    let mut rest = v.trim();
    loop {
        let start = rest.strip_prefix('!').unwrap_or(rest);
        let inner = start.strip_prefix("[[")?;
        let close = inner.find("]]")?;
        if close == 0 || inner[..close].contains('[') {
            return None;
        }
        let len = rest.len() - inner.len() + close + 2;
        links.push(rest[..len].to_string());
        rest = rest[len..].trim_start();
        if rest.is_empty() {
            return Some(links);
        }
        rest = rest.strip_prefix(',')?.trim_start();
    }
}

pub(crate) fn fm_get<'a>(fm: &'a [(String, Vec<String>)], key: &str) -> Option<&'a str> {
    fm.iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| v.first())
        .map(String::as_str)
}

pub(crate) fn fm_list<'a>(fm: &'a [(String, Vec<String>)], key: &str) -> &'a [String] {
    fm.iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_slice())
        .unwrap_or(&[])
}

fn title_of(abs: &Path) -> String {
    abs.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled")
        .to_string()
}

fn page_from(vault: &Path, abs: &Path, content: String) -> Page {
    let (fm, _body) = split_frontmatter(&content);
    // No `summary:` frontmatter means no summary — never fabricate one from the
    // body. Plain notes (prep, scratch) legitimately have none.
    let summary = fm_get(&fm, "summary")
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_default();
    Page {
        path: rel_of(vault, abs),
        title: title_of(abs),
        kind: fm_get(&fm, "kind")
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        summary,
        content,
    }
}

fn collect_md(dir: &Path, out: &mut Vec<PathBuf>) {
    collect_files(dir, out, &|p| {
        p.extension().and_then(|e| e.to_str()) == Some("md")
    });
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>, want: &dyn Fn(&Path) -> bool) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            if !is_reserved_dir(&name) {
                collect_files(&path, out, want);
            }
        } else if want(&path) {
            out.push(path);
        }
    }
}

fn mtime_secs(abs: &Path) -> Option<u64> {
    abs.metadata()
        .and_then(|m| m.modified())
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

fn collect_dirs(base: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || is_reserved_dir(&name) {
            continue;
        }
        out.push(rel_of(base, &path));
        collect_dirs(base, &path, out);
    }
}

// Every folder under the vault (incl. empty ones), as slash-joined relative
// paths. Excludes `.ck` and other dotfiles. Sorted.
pub fn list_folders(vault: &Path) -> AppResult<Vec<String>> {
    require_dir(vault)?;
    let mut dirs = Vec::new();
    collect_dirs(vault, vault, &mut dirs);
    dirs.sort();
    Ok(dirs)
}

pub fn create_folder(vault: &Path, rel: &str) -> AppResult<()> {
    require_dir(vault)?;
    let abs = resolve_rel(vault, rel)?;
    if abs.is_file() {
        return Err(AppError::BadRequest("A file with that name exists".into()));
    }
    std::fs::create_dir_all(&abs)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("create folder: {e}")))
}

// Rename or move a page or folder. `from` must exist; `to` must not.
pub fn move_entry(vault: &Path, from: &str, to: &str) -> AppResult<()> {
    require_dir(vault)?;
    let src = resolve_rel(vault, from)?;
    let dst = resolve_rel(vault, to)?;
    if !src.exists() {
        return Err(AppError::NotFound(format!("Not found: {from}")));
    }
    if dst.exists() {
        // On a case-insensitive filesystem (macOS, Windows) `Ulric.md` →
        // `ulric.md` "exists" because it is the same file. Rename through a
        // temporary name so the new casing actually lands.
        let same_file = from != to
            && matches!(
                (src.canonicalize(), dst.canonicalize()),
                (Ok(a), Ok(b)) if a == b
            );
        if !same_file {
            return Err(AppError::BadRequest(format!("Already exists: {to}")));
        }
        let tmp = src.with_file_name(format!(".ck-rename-{}", uuid::Uuid::new_v4().simple()));
        std::fs::rename(&src, &tmp)
            .and_then(|_| std::fs::rename(&tmp, &dst))
            .map_err(|e| AppError::Internal(anyhow::anyhow!("rename: {e}")))?;
        return Ok(());
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("create dir: {e}")))?;
    }
    std::fs::rename(&src, &dst).map_err(|e| AppError::Internal(anyhow::anyhow!("move: {e}")))
}

pub fn delete_page(vault: &Path, rel: &str) -> AppResult<()> {
    let abs = resolve(vault, rel)?;
    if !abs.is_file() {
        return Err(AppError::NotFound(format!("Page not found: {rel}")));
    }
    crate::paths::move_to_trash(&abs)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("move page to trash: {e}")))
}

/// Relative paths of every `.md` page under `folder_rel` (incl. nested folders).
pub fn page_paths_in_folder(vault: &Path, folder_rel: &str) -> AppResult<Vec<String>> {
    let abs = resolve_rel(vault, folder_rel)?;
    if !abs.is_dir() {
        return Err(AppError::NotFound(format!(
            "Folder not found: {folder_rel}"
        )));
    }
    let mut files = Vec::new();
    collect_md(&abs, &mut files);
    Ok(files.iter().map(|p| rel_of(vault, p)).collect())
}

/// Move a folder and all contents to the OS trash.
pub fn delete_folder(vault: &Path, rel: &str) -> AppResult<()> {
    let abs = resolve_rel(vault, rel)?;
    if !abs.is_dir() {
        return Err(AppError::NotFound(format!("Folder not found: {rel}")));
    }
    crate::paths::move_to_trash(&abs)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("move folder to trash: {e}")))
}

/// World root for a vault (codex) dir: `.ck/` marks it — either the vault
/// itself (`codex_root = "."`) or its parent (canonical `Codex/` layout).
pub fn world_root_of(vault: &Path) -> Option<PathBuf> {
    if vault.join(".ck").is_dir() {
        return Some(vault.to_path_buf());
    }
    match vault.parent() {
        Some(p) if p.join(".ck").is_dir() => Some(p.to_path_buf()),
        _ => None,
    }
}

pub fn ensure_ck_dir(vault: &Path) -> AppResult<()> {
    require_dir(vault)?;
    let ck = vault.join(".ck");
    std::fs::create_dir_all(&ck)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("create .ck: {e}")))?;
    let gitignore = ck.join(".gitignore");
    if !gitignore.exists() {
        let _ = std::fs::write(&gitignore, "index.db\nindex.db-*\n");
    }
    write_default_templates(vault)?;
    write_default_snippets(vault)
}

pub fn list_pages(vault: &Path) -> AppResult<Vec<PageInfo>> {
    require_dir(vault)?;
    let mut files = Vec::new();
    collect_md(vault, &mut files);
    let mut pages: Vec<PageInfo> = files
        .iter()
        .filter_map(|abs| {
            let content = std::fs::read_to_string(abs).ok()?;
            let (open_questions, is_stub) = gap_signals(&content);
            let p = page_from(vault, abs, content);
            Some(PageInfo {
                path: p.path,
                title: p.title,
                kind: p.kind,
                summary: p.summary,
                modified: mtime_secs(abs),
                open_questions,
                is_stub,
            })
        })
        .collect();
    pages.sort_by_key(|p| p.title.to_lowercase());
    Ok(pages)
}

/// Page kinds that record intent rather than world fact (session prep). They
/// stay browsable and searchable, but nothing that treats pages as canon —
/// summarizer glossary, Update-the-Codex, review, the Keeper digest, Foundry
/// sync — may read them.
pub const NON_CANON_KINDS: &[&str] = &[crate::prep_page::KIND];

pub fn is_canon_kind(kind: Option<&str>) -> bool {
    !kind.is_some_and(|k| NON_CANON_KINDS.contains(&k))
}

/// [`list_pages`] without non-canon pages.
pub fn list_canon_pages(vault: &Path) -> AppResult<Vec<PageInfo>> {
    Ok(list_pages(vault)?
        .into_iter()
        .filter(|p| is_canon_kind(p.kind.as_deref()))
        .collect())
}

pub fn read_page(vault: &Path, rel: &str) -> AppResult<Page> {
    let abs = resolve(vault, rel)?;
    let content = std::fs::read_to_string(&abs)
        .map_err(|_| AppError::NotFound(format!("Page not found: {rel}")))?;
    Ok(page_from(vault, &abs, content))
}

pub fn write_page(vault: &Path, rel: &str, content: &str) -> AppResult<Page> {
    let abs = resolve(vault, rel)?;
    if let Some(parent) = abs.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("create dir: {e}")))?;
    }
    write_atomic(&abs, content.as_bytes())
        .map_err(|e| AppError::Internal(anyhow::anyhow!("write page: {e}")))?;
    Ok(page_from(vault, &abs, content.to_string()))
}

/// Conflict guard for page writes: `Err(Conflict)` when the file on disk no
/// longer holds `base` (the content the caller last saw). A missing file
/// counts as unchanged, so a deleted page can still be re-saved.
pub fn ensure_unchanged(vault: &Path, rel: &str, base: &str) -> AppResult<()> {
    let abs = resolve(vault, rel)?;
    match std::fs::read_to_string(&abs) {
        Ok(on_disk) if on_disk != base => {
            Err(AppError::Conflict(format!("Changed on disk: {rel}")))
        }
        _ => Ok(()),
    }
}

/// Write via a temp file in the same directory, then rename over the target,
/// so a crash or full disk never leaves a half-written page behind.
fn write_atomic(abs: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let dir = abs.parent().unwrap_or_else(|| Path::new("."));
    let name = abs.file_name().and_then(|n| n.to_str()).unwrap_or("page");
    // Dot-prefixed and not `.md`, so the indexer and page tree skip it.
    let tmp = dir.join(format!(".{name}.{}.ck-tmp", std::process::id()));
    let result = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, abs)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

pub fn create_page(vault: &Path, title: &str, kind: &str, folder: Option<&str>) -> AppResult<Page> {
    let content = page_file_content(title.trim(), kind, "", "");
    create_page_with(vault, title, folder, &content)
}

/// Create a page with explicit initial content (template-driven create).
pub fn create_page_with(
    vault: &Path,
    title: &str,
    folder: Option<&str>,
    content: &str,
) -> AppResult<Page> {
    require_dir(vault)?;
    let title = title.trim();
    if title.is_empty() {
        return Err(AppError::BadRequest("title is required".into()));
    }
    if title.contains(['/', '\\']) {
        return Err(AppError::BadRequest("title cannot contain slashes".into()));
    }
    let folder = folder.map(str::trim).filter(|s| !s.is_empty());
    let rel = match folder {
        Some(f) => format!("{f}/{title}.md"),
        None => format!("{title}.md"),
    };
    let abs = resolve(vault, &rel)?;
    if abs.exists() {
        return Err(AppError::BadRequest(format!(
            "A page named \"{title}\" already exists here"
        )));
    }
    write_page(vault, &rel, content)
}

// ── Page templates (_templates/<name>.md) ────────────────────────
// User-editable, user-creatable starter files surfaced in the Explorer's
// Templates section; `{{title}}` is replaced on create. `kind:` frontmatter
// picks the page kind. A missing template falls back to a schema-derived
// default. `_templates` is a reserved dir (out of the page tree/index/links).

pub fn templates_dir(world_root: &Path) -> PathBuf {
    world_root.join("_templates")
}

/// Standard body headings per kind (Phase 16); `lore` stays free-form.
pub const DEFAULT_HEADINGS: &[(&str, &[&str])] = &[
    ("pc", &["Background", "Goals", "Relationships", "Notes"]),
    (
        "npc",
        &["Appearance", "Motivation", "Relationships", "History"],
    ),
    ("place", &["At a glance", "Notable people", "Hooks"]),
    (
        "faction",
        &["Goals", "Members", "Allies & enemies", "History"],
    ),
    ("item", &["Description", "Properties", "History"]),
    ("event", &["What happened", "Consequences"]),
    ("thread", &["Current situation", "Developments"]),
    ("prep", &["Opening", "Scenes", "Reminders", "Notes"]),
];

pub fn default_headings(kind: &str) -> &'static [&'static str] {
    DEFAULT_HEADINGS
        .iter()
        .find(|(k, _)| *k == kind)
        .map(|(_, h)| *h)
        .unwrap_or(&[])
}

// Frontmatter + H1 only — the pre-Phase-16 default, kept so untouched seeded
// templates can be recognized and upgraded.
pub(crate) fn template_base(kind: &str, fields: &[crate::world_config::KindField]) -> String {
    let mut out = format!("---\nkind: {kind}\nsummary:\n");
    for f in fields {
        match f.ftype.as_str() {
            "list" => out.push_str(&format!("{}: []\n", f.name)),
            "checkbox" => out.push_str(&format!("{}: false\n", f.name)),
            _ => out.push_str(&format!("{}:\n", f.name)),
        }
    }
    out.push_str("---\n\n# {{title}}\n\n");
    out
}

/// Built-in starter content for a kind: frontmatter with the kind's infobox
/// fields left blank (list → `[]`, checkbox → `false`), a `{{title}}` H1, and
/// the kind's standard headings.
pub fn template_content(kind: &str, fields: &[crate::world_config::KindField]) -> String {
    let mut out = template_base(kind, fields);
    for h in default_headings(kind) {
        out.push_str(&format!("## {h}\n\n"));
    }
    out
}

/// Write the default per-kind starter files. User edits and deletions are
/// never overwritten — only a file still byte-equal to the pre-Phase-16
/// default is upgraded to the current one.
pub fn write_default_templates(world_root: &Path) -> AppResult<()> {
    let dir = templates_dir(world_root);
    let fresh = !dir.exists();
    if fresh {
        std::fs::create_dir_all(&dir)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("create _templates: {e}")))?;
        migrate_legacy_templates(world_root, &dir);
    }
    for (kind, fields) in crate::world_config::WorldConfig::default().kind_schemas() {
        let path = dir.join(format!("{kind}.md"));
        let untouched_seed = std::fs::read_to_string(&path)
            .map(|c| c == template_base(&kind, &fields))
            .unwrap_or(false);
        if (fresh && !path.exists()) || untouched_seed {
            let _ = std::fs::write(path, template_content(&kind, &fields));
        }
    }
    Ok(())
}

// One-time move of pre-`_templates` files from the old `.ck/templates/<kind>.md`
// home. Only `*.md` files move; the `snippets` subdir stays where it is.
fn migrate_legacy_templates(world_root: &Path, dest: &Path) {
    let legacy = world_root.join(".ck").join("templates");
    let Ok(entries) = std::fs::read_dir(&legacy) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        if let Some(name) = path.file_name() {
            let _ = std::fs::rename(&path, dest.join(name));
        }
    }
}

/// List every template file as `(name, content)`, sorted by name. Skips
/// dotfiles and the `snippets` subdir.
pub fn list_templates(world_root: &Path) -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir(templates_dir(world_root)) else {
        return Vec::new();
    };
    let mut out: Vec<(String, String)> = entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some("md") {
                return None;
            }
            let name = path.file_stem()?.to_str()?.to_string();
            if name.starts_with('.') {
                return None;
            }
            Some((name, std::fs::read_to_string(&path).ok()?))
        })
        .collect();
    out.sort_by_key(|(name, _)| name.to_lowercase());
    out
}

fn template_path(world_root: &Path, name: &str) -> AppResult<PathBuf> {
    let name = name.trim();
    if name.is_empty() || name.contains(['/', '\\', '.']) {
        return Err(AppError::BadRequest("invalid template name".into()));
    }
    Ok(templates_dir(world_root).join(format!("{name}.md")))
}

pub fn write_template(world_root: &Path, name: &str, content: &str) -> AppResult<()> {
    let path = template_path(world_root, name)?;
    let dir = templates_dir(world_root);
    if !dir.exists() {
        std::fs::create_dir_all(&dir)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("create _templates: {e}")))?;
    }
    std::fs::write(&path, content)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("write template: {e}")))
}

pub fn delete_template(world_root: &Path, name: &str) -> AppResult<()> {
    let path = template_path(world_root, name)?;
    if path.exists() {
        std::fs::remove_file(&path)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("delete template: {e}")))?;
    }
    Ok(())
}

// ── Snippets (.ck/templates/snippets/<name>.md) — caret inserts, Phase 8C ──

pub fn snippets_dir(world_root: &Path) -> PathBuf {
    world_root.join(".ck").join("templates").join("snippets")
}

const DEFAULT_SNIPPETS: &[(&str, &str)] = &[
    (
        "Statblock",
        "> [!note] Statblock\n> **AC** — · **HP** — · **Speed** —\n>\n> | STR | DEX | CON | INT | WIS | CHA |\n> | --- | --- | --- | --- | --- | --- |\n> | — | — | — | — | — | — |\n>\n> **Traits** —\n> **Actions** —\n",
    ),
    (
        "Location skeleton",
        "## At a glance\n\n\n## Notable people\n\n- [[ ]]\n\n## Hooks\n\n- \n\n> [!secret] GM only\n> \n",
    ),
    (
        "Plot hook",
        "> [!note] Hook\n> **Who** — \n> **Wants** — \n> **Obstacle** — \n> **Twist** — \n",
    ),
];

/// Seed starter snippets once; an existing folder is the user's (edits and
/// deletions sacred), exactly like the kind templates.
pub fn write_default_snippets(world_root: &Path) -> AppResult<()> {
    let dir = snippets_dir(world_root);
    if dir.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(&dir)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("create snippets dir: {e}")))?;
    for (name, content) in DEFAULT_SNIPPETS {
        let _ = std::fs::write(dir.join(format!("{name}.md")), content);
    }
    Ok(())
}

/// (name, content) for every snippet file, sorted by name.
pub fn list_snippets(world_root: &Path) -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir(snippets_dir(world_root)) else {
        return Vec::new();
    };
    let mut out: Vec<(String, String)> = entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some("md") {
                return None;
            }
            let name = path.file_stem()?.to_str()?.to_string();
            if name.starts_with('.') {
                return None;
            }
            let content = std::fs::read_to_string(&path).ok()?;
            Some((name, content))
        })
        .collect();
    out.sort_by_key(|(name, _)| name.to_lowercase());
    out
}

pub fn read_template(world_root: &Path, kind: &str) -> Option<String> {
    let kind = kind.trim();
    if kind.is_empty() || kind.contains(['/', '\\', '.']) {
        return None;
    }
    std::fs::read_to_string(templates_dir(world_root).join(format!("{kind}.md"))).ok()
}

/// Starter content for a new page: the kind's template file if present,
/// otherwise the schema-derived default. `{{title}}` is substituted.
pub fn new_page_content(
    world_root: &Path,
    kind: &str,
    title: &str,
    fields: &[crate::world_config::KindField],
) -> String {
    let tpl = read_template(world_root, kind).unwrap_or_else(|| template_content(kind, fields));
    tpl.replace("{{title}}", title.trim())
}

/// Starter content + frontmatter kind for a named template. `{{title}}` is
/// substituted; the kind is read from the template's own `kind:` frontmatter
/// (empty when absent — the caller decides the fallback). Returns None when no
/// template of that name exists.
pub fn new_page_from_template(
    world_root: &Path,
    name: &str,
    title: &str,
) -> Option<(String, String)> {
    let path = template_path(world_root, name).ok()?;
    let raw = std::fs::read_to_string(&path).ok()?;
    let (fm, _) = split_frontmatter(&raw);
    let kind = fm
        .iter()
        .find(|(k, _)| k == "kind")
        .and_then(|(_, v)| v.first())
        .cloned()
        .unwrap_or_default();
    Some((raw.replace("{{title}}", title.trim()), kind))
}

/// `## ` headings of the kind's template (world override or built-in default).
pub fn template_headings(world_root: &Path, kind: &str) -> Vec<String> {
    match read_template(world_root, kind) {
        Some(tpl) => tpl
            .lines()
            .filter_map(|l| l.strip_prefix("## "))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        None => default_headings(kind)
            .iter()
            .map(|s| s.to_string())
            .collect(),
    }
}

// Raw frontmatter block (without fences) + body, or None when absent.
fn split_raw_frontmatter(content: &str) -> Option<(&str, &str)> {
    let rest = content
        .strip_prefix("---\n")
        .or_else(|| content.strip_prefix("---\r\n"))?;
    let end = rest.find("\n---")?;
    Some((
        &rest[..end],
        rest[end + 4..].trim_start_matches(['\r', '\n']),
    ))
}

/// Promote a page to `kind` (Phase 16, quick-capture → real page): set
/// `kind:`, add the schema fields it lacks, drop the `inbox` tag, and append
/// the kind's template headings the body doesn't already have. Existing
/// frontmatter values and body text are kept verbatim.
pub fn promote_content(
    content: &str,
    kind: &str,
    fields: &[crate::world_config::KindField],
    headings: &[String],
) -> String {
    let (fm_raw, body) = split_raw_frontmatter(content).unwrap_or(("", content));

    let mut fm: Vec<String> = Vec::new();
    let mut in_tags_block = false;
    for line in fm_raw.lines() {
        let trimmed = line.trim();
        if in_tags_block {
            if let Some(item) = trimmed.strip_prefix("- ") {
                if item.trim().trim_matches(['"', '\'']) != "inbox" {
                    fm.push(line.to_string());
                }
                continue;
            }
            in_tags_block = false;
        }
        let top_level = !line.starts_with([' ', '\t']);
        if top_level && trimmed.strip_prefix("kind:").is_some() {
            fm.push(format!("kind: {kind}"));
            continue;
        }
        if let Some(v) = trimmed.strip_prefix("tags:").filter(|_| top_level) {
            match v.trim().strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                Some(inner) => {
                    let kept: Vec<&str> = inner
                        .split(',')
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty() && s.trim_matches(['"', '\'']) != "inbox")
                        .collect();
                    if !kept.is_empty() {
                        fm.push(format!("tags: [{}]", kept.join(", ")));
                    }
                }
                None if v.trim().is_empty() => {
                    in_tags_block = true;
                    fm.push(line.to_string());
                }
                None => fm.push(line.to_string()),
            }
            continue;
        }
        fm.push(line.to_string());
    }
    // a block list whose items were all removed leaves a dangling `tags:`
    if fm.last().map(|l| l.trim() == "tags:").unwrap_or(false) {
        fm.pop();
    }

    let has_key = |fm: &[String], key: &str| {
        fm.iter().any(|l| {
            !l.starts_with([' ', '\t'])
                && l.split_once(':')
                    .map(|(k, _)| k.trim() == key)
                    .unwrap_or(false)
        })
    };
    if !has_key(&fm, "kind") {
        fm.insert(0, format!("kind: {kind}"));
    }
    if !has_key(&fm, "summary") {
        fm.push("summary:".to_string());
    }
    for f in fields {
        if !has_key(&fm, &f.name) {
            match f.ftype.as_str() {
                "list" => fm.push(format!("{}: []", f.name)),
                "checkbox" => fm.push(format!("{}: false", f.name)),
                _ => fm.push(format!("{}:", f.name)),
            }
        }
    }

    let existing: std::collections::HashSet<String> = body
        .lines()
        .filter_map(|l| l.strip_prefix("## "))
        .map(|s| s.trim().to_lowercase())
        .collect();
    let mut out = format!("---\n{}\n---\n\n{}", fm.join("\n"), body.trim_end());
    out.push('\n');
    for h in headings {
        if !existing.contains(&h.to_lowercase()) {
            out.push_str(&format!("\n## {h}\n"));
        }
    }
    out
}

/// `.ck/config.toml` — its presence marks a folder as a world (discovery
/// scans for it). Never overwrites an existing one.
pub fn write_world_config(
    world_root: &Path,
    id: &str,
    name: &str,
    codex_root: &str,
) -> AppResult<()> {
    if crate::world_config::config_path(world_root).exists() {
        return Ok(());
    }
    let cfg = crate::world_config::WorldConfig {
        id: id.to_string(),
        name: name.to_string(),
        codex_root: codex_root.to_string(),
        ..Default::default()
    };
    crate::world_config::write(world_root, &cfg)
}

pub fn default_vault_path(output_root: &Path, campaign_name: &str) -> PathBuf {
    output_root
        .join(crate::normalize::sanitize_folder_name(campaign_name))
        .join("Codex")
}

/// Create the canonical 1.0 world layout: `Codex/`, `Sessions/`, `.ck/` under
/// `world_root`. Idempotent — safe to call on an existing folder. If `scaffold`
/// is true, also creates `Codex/NPCs`, `Places`, `Factions`, `Items`, `Lore`.
pub fn provision_vault_layout(world_root: &Path, scaffold: bool) -> AppResult<()> {
    let codex = world_root.join("Codex");
    let sessions = world_root.join("Sessions");
    std::fs::create_dir_all(&codex)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("create Codex/: {e}")))?;
    std::fs::create_dir_all(&sessions)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("create Sessions/: {e}")))?;
    ensure_ck_dir(world_root)?;
    if scaffold {
        for sub in ["NPCs", "Places", "Factions", "Items", "Lore"] {
            let _ = std::fs::create_dir_all(codex.join(sub));
        }
    }
    Ok(())
}

/// Adopt-in-place (Phase 3): make a user's folder a world while writing only
/// additive artifacts — `.ck/` and an empty `Sessions/`. Never moves, renames,
/// or rewrites a user file. Returns the `codex_root` for the config: `"."`
/// when pages already live anywhere in the folder (foreign vault), `"Codex"`
/// for canonical-layout or empty folders (which get the fresh layout).
pub fn adopt_vault_layout(world_root: &Path) -> AppResult<String> {
    if !world_root.join("Codex").is_dir() && has_pages(world_root) {
        std::fs::create_dir_all(world_root.join("Sessions"))
            .map_err(|e| AppError::Internal(anyhow::anyhow!("create Sessions/: {e}")))?;
        ensure_ck_dir(world_root)?;
        return Ok(".".into());
    }
    provision_vault_layout(world_root, false)?;
    Ok("Codex".into())
}

pub fn has_pages(vault: &Path) -> bool {
    count_pages(vault) > 0
}

pub fn count_pages(vault: &Path) -> usize {
    let mut files = Vec::new();
    collect_md(vault, &mut files);
    files.len()
}

pub fn page_exists(vault: &Path, title: &str) -> bool {
    find_page(vault, title).is_some()
}

/// Vault-relative path of the page called `name`, wherever it lives. An exact
/// path wins; otherwise the filename matches in any folder. `name` may arrive
/// folder-prefixed or with `.md` — LLMs routinely hand back a page's path where
/// a title belongs, and a title must never mint a second copy of a page.
pub fn find_page(vault: &Path, name: &str) -> Option<String> {
    let (_, stem) = split_page_title(name);
    let want = crate::store::index::normalize_name(&stem);
    if want.is_empty() {
        return None;
    }
    let mut files = Vec::new();
    collect_md(vault, &mut files);
    let matches: Vec<&PathBuf> = files
        .iter()
        .filter(|p| {
            p.file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| crate::store::index::normalize_name(s) == want)
        })
        .collect();
    if matches.len() > 1 {
        // Same filename in several folders: the caller's folder prefix decides.
        let asked =
            crate::store::index::normalize_name(&split_page_title(name).0.unwrap_or_default());
        if let Some(hit) = matches.iter().find(|p| {
            let rel = rel_of(vault, p);
            let folder = rel.rsplit_once('/').map(|(f, _)| f).unwrap_or_default();
            !asked.is_empty() && crate::store::index::normalize_name(folder) == asked
        }) {
            return Some(rel_of(vault, hit));
        }
    }
    matches.first().map(|p| rel_of(vault, p))
}

/// Split a page reference into (folder, name): `"NPCs/Ulric.md"` → `("NPCs", "Ulric")`.
pub(crate) fn split_page_title(raw: &str) -> (Option<String>, String) {
    let cleaned = raw.trim().trim_matches('/');
    let cleaned = cleaned.strip_suffix(".md").unwrap_or(cleaned).trim();
    match cleaned.rsplit_once('/') {
        Some((folder, name)) => {
            let folder = folder.trim();
            let folder = (!folder.is_empty()).then(|| folder.to_string());
            (folder, name.trim().to_string())
        }
        None => (None, cleaned.to_string()),
    }
}

/// Where a new page of `kind` belongs. Folder naming is per-vault ("NPCs",
/// "01-Orte", "Cast"), so prefer the folder that kind's pages already use, then
/// a folder whose *name* reads as that kind, then the vault root (`None`).
pub fn folder_for_kind(vault: &Path, kind: &str) -> Option<String> {
    folder_for_kind_in(&list_pages(vault).unwrap_or_default(), vault, kind)
}

/// `folder_for_kind` against an already-listed vault (listing reads every page).
pub fn folder_for_kind_in(pages: &[PageInfo], vault: &Path, kind: &str) -> Option<String> {
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for p in pages {
        if p.kind.as_deref() != Some(kind) {
            continue;
        }
        if let Some((folder, _)) = p.path.rsplit_once('/') {
            *counts.entry(folder.to_string()).or_default() += 1;
        }
    }
    let mut ranked: Vec<(String, usize)> = counts.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    if let Some((folder, _)) = ranked.first() {
        return Some(folder.clone());
    }
    let mut folders = list_folders(vault).unwrap_or_default();
    folders.sort_by_key(|f| (f.matches('/').count(), f.clone()));
    folders.into_iter().find(|f| {
        let leaf = f.rsplit('/').next().unwrap_or(f);
        crate::folder_kinds::kind_for_folder(leaf) == Some(kind)
    })
}

// Filesystem-safe filename; spaces kept (Obsidian-style), separators stripped.
pub(crate) fn safe_page_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim();
    if cleaned.is_empty() {
        "Untitled".into()
    } else {
        cleaned.to_string()
    }
}

// ── Line-preserving frontmatter edits ────────────────────────────────
// Only the touched key's line(s) change; comments, nested maps, quoting,
// numbers, booleans, wikilinks and untouched lists stay byte-identical. The
// flat `split_frontmatter` model is for reading — it cannot round-trip these.

// Byte range of the frontmatter's inner text; `content[end..]` starts at the
// closing fence's newline.
fn fm_span(content: &str) -> Option<(usize, usize)> {
    let start = if content.starts_with("---\n") {
        4
    } else if content.starts_with("---\r\n") {
        5
    } else {
        return None;
    };
    let end = start + content[start..].find("\n---")?;
    Some((start, end))
}

// Index of the top-level `key:` line.
fn fm_key_line(lines: &[String], key: &str) -> Option<usize> {
    lines.iter().position(|l| {
        !l.starts_with([' ', '\t']) && l.split_once(':').is_some_and(|(k, _)| k.trim() == key)
    })
}

fn fm_line_value(line: &str) -> &str {
    line.split_once(':').map_or("", |(_, v)| v.trim())
}

fn unquote(s: &str) -> &str {
    s.trim().trim_matches(['"', '\''])
}

// A list item that is safe inside `[a, b]` and as a `- item`.
fn list_item(v: &str) -> String {
    if yaml_scalar(v) != v || v.contains([',', '[', ']', '{', '}']) {
        yaml_quoted(v)
    } else {
        v.to_string()
    }
}

// Rebuild the file with the frontmatter block swapped for `lines`.
fn with_fm_lines(content: &str, span: (usize, usize), lines: &[String]) -> String {
    let (start, end) = span;
    let crlf = content.starts_with("---\r\n");
    let trail = if content[start..end].ends_with('\r') {
        "\r"
    } else {
        ""
    };
    format!(
        "{}{}{trail}{}",
        &content[..start],
        lines.join(if crlf { "\r\n" } else { "\n" }),
        &content[end..]
    )
}

fn fm_lines(content: &str, span: (usize, usize)) -> Vec<String> {
    content[span.0..span.1]
        .lines()
        .map(str::to_string)
        .collect()
}

/// Set (or add) `kind` and `summary` frontmatter fields without touching other lines.
/// Existing non-empty values take priority — only blank/absent fields are filled.
pub(crate) fn set_frontmatter_fields(content: &str, kind: &str, summary: &str) -> String {
    let sq = yaml_quoted(summary);
    let summary_line = if sq.is_empty() {
        "summary:".to_string()
    } else {
        format!("summary: {sq}")
    };
    let Some(span) = fm_span(content) else {
        let mut out = format!("---\nkind: {kind}\n{summary_line}\n---\n\n{content}");
        if !content.is_empty() && !content.ends_with('\n') {
            out.push('\n');
        }
        return out;
    };
    let mut lines = fm_lines(content, span);
    match fm_key_line(&lines, "kind") {
        Some(i) if unquote(fm_line_value(&lines[i])).is_empty() => {
            lines[i] = format!("kind: {kind}");
        }
        Some(_) => {}
        None => lines.insert(0, format!("kind: {kind}")),
    }
    match fm_key_line(&lines, "summary") {
        Some(i) if unquote(fm_line_value(&lines[i])).is_empty() => lines[i] = summary_line,
        Some(_) => {}
        None => {
            let at = fm_key_line(&lines, "kind").map_or(0, |i| i + 1);
            lines.insert(at, summary_line);
        }
    }
    with_fm_lines(content, span, &lines)
}

/// Append a value to a frontmatter list field, creating the field if absent.
/// No-op when the value is already present (case-insensitive) or the field is
/// something other than a list/scalar (e.g. a nested map).
pub(crate) fn fm_append_list_value(content: &str, field: &str, value: &str) -> String {
    let value = value.trim();
    let item = list_item(value);
    let Some(span) = fm_span(content) else {
        return format!("---\n{field}: [{item}]\n---\n\n{content}");
    };
    let mut lines = fm_lines(content, span);
    let same = |s: &str| unquote(s).eq_ignore_ascii_case(value);
    let Some(i) = fm_key_line(&lines, field) else {
        lines.push(format!("{field}: [{item}]"));
        return with_fm_lines(content, span, &lines);
    };
    let rest = fm_line_value(&lines[i]).to_string();
    if let Some(inner) = rest.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
        if inner.split(',').any(same) {
            return content.to_string();
        }
        let close = lines[i].rfind(']').unwrap_or(lines[i].len());
        let head = lines[i][..close].trim_end().to_string();
        let sep = if inner.trim().is_empty() { "" } else { ", " };
        lines[i] = format!("{head}{sep}{item}]");
    } else if rest.is_empty() {
        let mut last = i;
        let mut indent = "  ".to_string();
        for (j, l) in lines.iter().enumerate().skip(i + 1) {
            let t = l.trim_start();
            if let Some(v) = t
                .strip_prefix('-')
                .filter(|v| v.is_empty() || v.starts_with(' '))
            {
                if same(v) {
                    return content.to_string();
                }
                last = j;
                indent = l[..l.len() - t.len()].to_string();
            } else if l.starts_with([' ', '\t']) && !t.is_empty() {
                return content.to_string(); // nested mapping under the key
            } else {
                break;
            }
        }
        if last == i {
            lines[i] = format!("{field}: [{item}]");
        } else {
            lines.insert(last + 1, format!("{indent}- {item}"));
        }
    } else if rest.starts_with(['|', '>']) || same(&rest) {
        return content.to_string();
    } else {
        lines[i] = format!("{field}: [{rest}, {item}]");
    }
    with_fm_lines(content, span, &lines)
}

/// Append `text` at the end of the `anchor` heading's section (before the next
/// heading of the same or higher level). A missing anchor is created at the end
/// of the file.
pub(crate) fn append_under_heading(content: &str, anchor: &str, text: &str) -> String {
    let anchor = anchor.trim();
    let text = text.trim();
    let level = anchor.chars().take_while(|c| *c == '#').count().max(1);
    let lines: Vec<&str> = content.lines().collect();
    let Some(start) = lines.iter().position(|l| l.trim() == anchor) else {
        let mut out = content.trim_end().to_string();
        out.push_str(&format!("\n\n{anchor}\n\n{text}\n"));
        return out;
    };
    // End of section = next heading at the same or a higher level.
    let end = lines[start + 1..]
        .iter()
        .position(|l| {
            let h = l.trim_start();
            let n = h.chars().take_while(|c| *c == '#').count();
            n >= 1 && n <= level && h[n..].starts_with(' ')
        })
        .map(|i| start + 1 + i)
        .unwrap_or(lines.len());
    let mut out: Vec<String> = lines[..end].iter().map(|s| s.to_string()).collect();
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    out.push(String::new());
    out.push(text.to_string());
    if end < lines.len() {
        out.push(String::new());
        out.extend(lines[end..].iter().map(|s| s.to_string()));
    }
    let mut joined = out.join("\n");
    if !joined.ends_with('\n') {
        joined.push('\n');
    }
    joined
}

/// Returns true when the page content lacks an explicit `kind` or `summary` frontmatter field.
pub(crate) fn needs_frontmatter_enhance(content: &str) -> bool {
    let (fm, _) = split_frontmatter(content);
    fm_get(&fm, "kind").filter(|s| !s.is_empty()).is_none()
        || fm_get(&fm, "summary").filter(|s| !s.is_empty()).is_none()
}

/// Always double-quote a scalar (empty stays empty). Used for `summary:` so the
/// emitted frontmatter is unambiguous for Obsidian's YAML parser.
fn yaml_quoted(s: &str) -> String {
    let s = s.trim();
    if s.is_empty() {
        return String::new();
    }
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn yaml_scalar(s: &str) -> String {
    let s = s.trim();
    if s.is_empty() {
        return String::new();
    }
    let needs_quote = s.contains([':', '#', '"', '\''])
        || s.starts_with(['-', ' ', '[', '{', '*', '&', '!', '|', '>', '@', '`'])
        || s.ends_with(' ');
    if needs_quote {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        s.to_string()
    }
}

pub(crate) fn page_file_content(name: &str, kind: &str, summary: &str, body: &str) -> String {
    let mut out = format!("---\nkind: {kind}\n");
    let s = yaml_quoted(summary);
    if s.is_empty() {
        out.push_str("summary:\n");
    } else {
        out.push_str(&format!("summary: {s}\n"));
    }
    out.push_str(&format!("---\n\n# {name}\n\n"));
    let body = body.trim();
    if !body.is_empty() {
        out.push_str(body);
        out.push('\n');
    }
    out
}

fn unique_md_path(dir: &Path, stem: &str) -> PathBuf {
    unique_path(dir, stem, "md")
}

fn unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let mut candidate = dir.join(format!("{stem}.{ext}"));
    let mut n = 2;
    while candidate.exists() {
        candidate = dir.join(format!("{stem}-{n}.{ext}"));
        n += 1;
    }
    candidate
}

// Embeddable media an Obsidian vault commonly carries alongside its notes —
// imported with the pages so `![[image.png]]` embeds keep resolving.
const ASSET_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "avif", "heic", "pdf", "mp3", "wav", "m4a",
    "ogg", "flac", "mp4", "webm", "mov",
];

pub(crate) fn is_asset(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| ASSET_EXTS.contains(&e.to_lowercase().as_str()))
        .unwrap_or(false)
}

#[derive(Debug, Serialize)]
pub struct AssetEntry {
    pub path: String,
    pub size: u64,
    pub modified: Option<u64>,
}

/// Every media file in the vault (vault-relative, sorted) so the Explorer can
/// show images and other embeddable files next to the pages.
pub fn list_assets(vault: &Path) -> AppResult<Vec<AssetEntry>> {
    require_dir(vault)?;
    let mut files = Vec::new();
    collect_files(vault, &mut files, &is_asset);
    let mut out: Vec<AssetEntry> = files
        .iter()
        .map(|abs| AssetEntry {
            path: rel_of(vault, abs),
            size: abs.metadata().map(|m| m.len()).unwrap_or(0),
            modified: mtime_secs(abs),
        })
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

pub fn count_assets(dir: &Path) -> usize {
    let mut files = Vec::new();
    collect_files(dir, &mut files, &is_asset);
    files.len()
}

#[derive(Debug, Serialize)]
pub struct ImportReport {
    pub imported: usize,
    pub renamed: usize,
    pub assets: usize,
}

/// Copy-in import (Phase 3): copy every `.md` page — plus the media assets the
/// pages may embed — from `src` into the vault, preserving folder structure.
/// The source folder is never touched; name collisions get a numeric suffix
/// (never overwrite). Reserved and dot dirs (`.obsidian/`, `Sessions/`, …) are
/// skipped on the source side too.
pub fn import_folder(vault: &Path, src: &Path) -> AppResult<ImportReport> {
    require_dir(vault)?;
    if !src.is_dir() {
        return Err(AppError::BadRequest("Folder does not exist".into()));
    }
    let vc = vault.canonicalize().unwrap_or_else(|_| vault.to_path_buf());
    let sc = src.canonicalize().unwrap_or_else(|_| src.to_path_buf());
    if sc.starts_with(&vc) || vc.starts_with(&sc) {
        return Err(AppError::BadRequest(
            "That folder overlaps this world's Codex — pick a folder outside it".into(),
        ));
    }
    let mut files = Vec::new();
    collect_md(&sc, &mut files);
    if files.is_empty() {
        return Err(AppError::BadRequest(
            "No markdown pages found in that folder".into(),
        ));
    }
    collect_files(&sc, &mut files, &is_asset);
    let mut report = ImportReport {
        imported: 0,
        renamed: 0,
        assets: 0,
    };
    for abs in &files {
        let rel = abs.strip_prefix(&sc).unwrap_or(abs);
        let mut dest = vault.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| AppError::Internal(anyhow::anyhow!("create dir: {e}")))?;
        }
        let ext = dest
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("md")
            .to_lowercase();
        if dest.exists() {
            let stem = dest
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Untitled")
                .to_string();
            dest = unique_path(dest.parent().unwrap_or(vault), &stem, &ext);
            report.renamed += 1;
        }
        std::fs::copy(abs, &dest)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("copy {}: {e}", rel.display())))?;
        if ext == "md" {
            report.imported += 1;
        } else {
            report.assets += 1;
        }
    }
    Ok(report)
}

// One-time migration: write a codex entry as a page (body one-liner → summary,
// detail → page body). Best-effort; collisions get a numeric suffix.
pub fn write_migrated_entry(
    vault: &Path,
    name: &str,
    kind: &str,
    summary: &str,
    body: &str,
) -> std::io::Result<()> {
    let (_, name) = split_page_title(name);
    let dir = match folder_for_kind(vault, kind) {
        Some(f) => vault.join(f.trim_matches('/')),
        None => vault.to_path_buf(),
    };
    std::fs::create_dir_all(&dir)?;
    let path = unique_md_path(&dir, &safe_page_filename(&name));
    std::fs::write(path, page_file_content(&name, kind, summary, body))
}

// ── Assets (pasted/dropped editor media) ──────────────────────────

/// Save pasted/dropped bytes under `Assets/`, de-duplicating the filename.
/// Returns the saved file's vault-relative path.
pub fn save_asset(vault: &Path, name: &str, bytes: &[u8]) -> AppResult<String> {
    require_dir(vault)?;
    let raw = Path::new(name.trim());
    let ext = raw
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_lowercase)
        .filter(|e| !e.is_empty() && e.chars().all(|c| c.is_ascii_alphanumeric()))
        .ok_or_else(|| AppError::BadRequest("asset name needs a file extension".into()))?;
    let stem = raw
        .file_stem()
        .and_then(|s| s.to_str())
        .map(safe_page_filename)
        .unwrap_or_else(|| "Pasted".into());
    let dir = vault.join("Assets");
    std::fs::create_dir_all(&dir)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("create Assets dir: {e}")))?;
    let mut filename = format!("{stem}.{ext}");
    let mut n = 1;
    while dir.join(&filename).exists() {
        n += 1;
        filename = format!("{stem} {n}.{ext}");
    }
    std::fs::write(dir.join(&filename), bytes)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("write asset: {e}")))?;
    Ok(format!("Assets/{filename}"))
}

/// Resolve a `![[target]]` embed like Obsidian (and the diagnostics scan):
/// exact vault-relative path first, else filename match anywhere in the vault.
pub fn find_asset(vault: &Path, target: &str) -> AppResult<PathBuf> {
    use unicode_normalization::UnicodeNormalization;
    let norm = |s: &str| -> String { s.to_lowercase().nfc().collect() };
    if let Ok(abs) = resolve_rel(vault, target) {
        if abs.is_file() {
            return Ok(abs);
        }
    }
    let want = norm(target.rsplit('/').next().unwrap_or(target));
    fn walk(dir: &Path, want: &str, norm: &dyn Fn(&str) -> String) -> Option<PathBuf> {
        for entry in std::fs::read_dir(dir).ok()?.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') {
                continue;
            }
            if path.is_dir() {
                if !is_reserved_dir(&name) {
                    if let Some(hit) = walk(&path, want, norm) {
                        return Some(hit);
                    }
                }
            } else if norm(&name) == want {
                return Some(path);
            }
        }
        None
    }
    walk(vault, &want, &norm)
        .ok_or_else(|| AppError::NotFound(format!("Asset not found: {target}")))
}

// Stub page for an auto-extracted name. No-op if a page of that title exists.
pub fn create_stub(vault: &Path, name: &str, kind: &str) -> bool {
    let name = name.trim();
    if name.is_empty() || !KINDS.contains(&kind) || page_exists(vault, name) {
        return false;
    }
    let path = unique_md_path(vault, &safe_page_filename(name));
    std::fs::write(path, page_file_content(name, kind, "", "")).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_rejects_traversal() {
        let v = Path::new("/tmp/vault");
        assert!(resolve(v, "../escape.md").is_err());
        assert!(resolve(v, "/etc/passwd.md").is_err());
        assert!(resolve(v, "a/../../b.md").is_err());
        assert!(resolve(v, "notes.txt").is_err());
        assert_eq!(
            resolve(v, "Characters/Aragorn.md").unwrap(),
            v.join("Characters/Aragorn.md")
        );
    }

    #[test]
    fn write_page_is_atomic_and_guarded() {
        let dir = std::env::temp_dir().join(format!("ck-vault-write-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        write_page(&dir, "Lore/Moon.md", "v1").unwrap();
        write_page(&dir, "Lore/Moon.md", "v2").unwrap();
        assert_eq!(read_page(&dir, "Lore/Moon.md").unwrap().content, "v2");
        // No temp files left behind next to the page.
        let names: Vec<_> = std::fs::read_dir(dir.join("Lore"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, vec!["Moon.md".to_string()]);

        assert!(ensure_unchanged(&dir, "Lore/Moon.md", "v2").is_ok());
        assert!(matches!(
            ensure_unchanged(&dir, "Lore/Moon.md", "v1"),
            Err(AppError::Conflict(_))
        ));
        // A page that no longer exists can be saved again.
        assert!(ensure_unchanged(&dir, "Lore/Gone.md", "anything").is_ok());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn snippets_seed_once_and_list() {
        let dir = std::env::temp_dir().join(format!("ck-vault-snip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        write_default_snippets(&dir).unwrap();
        let names: Vec<String> = list_snippets(&dir).into_iter().map(|(n, _)| n).collect();
        assert!(names.contains(&"Statblock".to_string()));
        // user edits are sacred: a second seed run must not restore deletions
        std::fs::remove_file(snippets_dir(&dir).join("Statblock.md")).unwrap();
        write_default_snippets(&dir).unwrap();
        assert!(!list_snippets(&dir).iter().any(|(n, _)| n == "Statblock"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn asset_save_and_find() {
        let dir = std::env::temp_dir().join(format!("ck-vault-assets-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let rel = save_asset(&dir, "shot.PNG", b"abc").unwrap();
        assert_eq!(rel, "Assets/shot.png");
        let rel2 = save_asset(&dir, "shot.png", b"def").unwrap();
        assert_eq!(rel2, "Assets/shot 2.png");
        assert!(save_asset(&dir, "noext", b"x").is_err());
        assert!(find_asset(&dir, "Assets/shot.png").is_ok());
        assert!(find_asset(&dir, "Shot 2.png").is_ok()); // bare name, case-insensitive
        assert!(find_asset(&dir, "missing.png").is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn list_assets_finds_media_in_any_folder_but_skips_reserved_and_pages() {
        let dir = std::env::temp_dir().join(format!("ck-vault-list-assets-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join("Assets/NPC")).unwrap();
        std::fs::create_dir_all(dir.join("Sessions")).unwrap();
        std::fs::write(dir.join("Assets/NPC/Renusz.WEBP"), b"img").unwrap();
        std::fs::write(dir.join("map.png"), b"png!").unwrap();
        std::fs::write(dir.join("Assets/NPC/Renusz.md"), b"# page").unwrap();
        std::fs::write(dir.join("Sessions/audio.mp3"), b"x").unwrap();
        std::fs::write(dir.join(".hidden.png"), b"x").unwrap();
        let assets = list_assets(&dir).unwrap();
        let paths: Vec<&str> = assets.iter().map(|a| a.path.as_str()).collect();
        assert_eq!(paths, vec!["Assets/NPC/Renusz.WEBP", "map.png"]);
        assert_eq!(assets[1].size, 4);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn frontmatter_split_and_summary() {
        let raw = "---\nkind: npc\nsummary: A ranger.\naliases:\n  - Strider\n  - \"Elessar\"\ntags: [character/ranger, fellowship]\n---\n\n# Aragorn\n\nBody text.";
        let (fm, body) = split_frontmatter(raw);
        assert_eq!(fm_get(&fm, "kind"), Some("npc"));
        assert_eq!(fm_get(&fm, "summary"), Some("A ranger."));
        assert_eq!(fm_list(&fm, "aliases"), ["Strider", "Elessar"]);
        assert_eq!(fm_list(&fm, "tags"), ["character/ranger", "fellowship"]);
        assert!(fm_get(&fm, "missing").is_none());
        assert!(fm_list(&fm, "missing").is_empty());
        assert!(body.starts_with("# Aragorn"));
    }

    #[test]
    fn frontmatter_keeps_unicode_keys_and_unquoted_wikilinks() {
        let raw = "---\ntípus: város\nvezető: [[Ödön]]\nszövetségesek: [[Ilona]], [[Béla|a kovács]]\nrokon: [[Smith, John]]\ntérkép: ![[Főváros.png]]\nlista: [[[Ödön]], \"[[Ilona]]\"]\n---\nBody";
        let (fm, _) = split_frontmatter(raw);
        assert_eq!(fm_get(&fm, "típus"), Some("város"));
        assert_eq!(fm_list(&fm, "vezető"), ["[[Ödön]]"]);
        assert_eq!(
            fm_list(&fm, "szövetségesek"),
            ["[[Ilona]]", "[[Béla|a kovács]]"]
        );
        assert_eq!(fm_list(&fm, "rokon"), ["[[Smith, John]]"]);
        assert_eq!(fm_get(&fm, "térkép"), Some("![[Főváros.png]]"));
        assert_eq!(fm_list(&fm, "lista"), ["[[Ödön]]", "[[Ilona]]"]);
    }

    #[test]
    fn summary_empty_when_frontmatter_absent() {
        let dir = std::env::temp_dir().join(format!("ck-vault-sum-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let abs = dir.join("Note.md");
        std::fs::write(
            &abs,
            "---\nkind: lore\n---\n\n# Title\n\nFirst real paragraph here.",
        )
        .unwrap();
        let p = page_from(&dir, &abs, std::fs::read_to_string(&abs).unwrap());
        assert_eq!(p.summary, "");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn find_page_ignores_folder_prefix_and_disambiguates() {
        let dir = std::env::temp_dir().join(format!("ck-vault-find-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join("NPCs")).unwrap();
        std::fs::create_dir_all(dir.join("Places")).unwrap();
        std::fs::write(dir.join("NPCs/Ulric.md"), "---\nkind: npc\n---\n").unwrap();
        std::fs::write(dir.join("Places/Harbor.md"), "---\nkind: place\n---\n").unwrap();
        std::fs::write(dir.join("NPCs/Harbor.md"), "---\nkind: npc\n---\n").unwrap();

        assert_eq!(find_page(&dir, "Ulric").as_deref(), Some("NPCs/Ulric.md"));
        assert_eq!(
            find_page(&dir, "NPCs/Ulric").as_deref(),
            Some("NPCs/Ulric.md")
        );
        assert_eq!(
            find_page(&dir, "  npcs/ulric.md ").as_deref(),
            Some("NPCs/Ulric.md")
        );
        assert_eq!(
            find_page(&dir, "Places/Harbor").as_deref(),
            Some("Places/Harbor.md")
        );
        assert!(find_page(&dir, "Nobody").is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn folder_for_kind_prefers_where_the_kind_lives() {
        let dir = std::env::temp_dir().join(format!("ck-vault-fk-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join("Cast")).unwrap();
        std::fs::create_dir_all(dir.join("01-Orte")).unwrap();
        std::fs::write(dir.join("Cast/Ulric.md"), "---\nkind: npc\n---\n").unwrap();
        std::fs::write(dir.join("Cast/Mira.md"), "---\nkind: npc\n---\n").unwrap();
        std::fs::write(dir.join("Stray.md"), "---\nkind: npc\n---\n").unwrap();

        assert_eq!(folder_for_kind(&dir, "npc").as_deref(), Some("Cast"));
        // No page of that kind yet: fall back to a folder that reads as it.
        assert_eq!(folder_for_kind(&dir, "place").as_deref(), Some("01-Orte"));
        assert_eq!(folder_for_kind(&dir, "item"), None);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn agents_md_is_an_editable_page() {
        // AGENTS.md is the user's standing-instructions file: the Keeper reads it,
        // but it must also be listed as an ordinary page so the user can edit it.
        let dir = std::env::temp_dir().join(format!("ck-vault-agents-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("AGENTS.md"), "Instructions.").unwrap();
        std::fs::write(dir.join("Rivendell.md"), "---\nkind: place\n---\n\nBody\n").unwrap();
        let paths: Vec<String> = list_pages(&dir)
            .unwrap()
            .into_iter()
            .map(|p| p.path)
            .collect();
        assert!(paths.contains(&"AGENTS.md".to_string()));
        assert!(paths.contains(&"Rivendell.md".to_string()));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn page_roundtrip() {
        let dir = std::env::temp_dir().join(format!("ck-vault-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let created = create_page(&dir, "Rivendell", "place", None).unwrap();
        assert_eq!(created.path, "Rivendell.md");
        assert_eq!(created.kind.as_deref(), Some("place"));
        assert!(create_page(&dir, "Rivendell", "place", None).is_err());
        write_page(
            &dir,
            "Rivendell.md",
            "---\nkind: place\nsummary: Elf haven.\n---\n\nBody",
        )
        .unwrap();
        let read = read_page(&dir, "Rivendell.md").unwrap();
        assert_eq!(read.summary, "Elf haven.");
        assert_eq!(list_pages(&dir).unwrap().len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn case_only_rename_changes_the_casing() {
        let v = tmp_vault("case-rename");
        std::fs::write(v.join("Ulric.md"), "x").unwrap();
        move_entry(&v, "Ulric.md", "ulric.md").unwrap();
        let names: Vec<String> = std::fs::read_dir(&v)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["ulric.md".to_string()]);
        // A genuinely different existing file is still refused.
        std::fs::write(v.join("Other.md"), "y").unwrap();
        assert!(move_entry(&v, "ulric.md", "Other.md").is_err());
        std::fs::remove_dir_all(&v).ok();
    }

    fn tmp_vault(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ck-vault-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn folders_create_list_and_nested_page() {
        let dir = tmp_vault("folders");
        create_folder(&dir, "NPCs/Neverwinter").unwrap();
        let folders = list_folders(&dir).unwrap();
        assert!(folders.contains(&"NPCs".to_string()));
        assert!(folders.contains(&"NPCs/Neverwinter".to_string()));

        let page = create_page(&dir, "Lord Ulric", "npc", Some("NPCs/Neverwinter")).unwrap();
        assert_eq!(page.path, "NPCs/Neverwinter/Lord Ulric.md");
        assert_eq!(list_pages(&dir).unwrap().len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn move_file_and_folder() {
        let dir = tmp_vault("move");
        create_page(&dir, "Aragorn", "npc", None).unwrap();
        // rename a page
        move_entry(&dir, "Aragorn.md", "Strider.md").unwrap();
        assert!(read_page(&dir, "Aragorn.md").is_err());
        assert!(read_page(&dir, "Strider.md").is_ok());
        // moving onto an existing path fails
        create_page(&dir, "Gandalf", "npc", None).unwrap();
        assert!(move_entry(&dir, "Strider.md", "Gandalf.md").is_err());
        // move a folder with children
        create_folder(&dir, "Old").unwrap();
        create_page(&dir, "Note", "lore", Some("Old")).unwrap();
        move_entry(&dir, "Old", "New").unwrap();
        assert!(read_page(&dir, "New/Note.md").is_ok());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn import_copies_structure_and_renames_collisions() {
        let vault = tmp_vault("import-dst");
        let src = tmp_vault("import-src");
        std::fs::create_dir_all(src.join("People")).unwrap();
        std::fs::create_dir_all(src.join(".obsidian")).unwrap();
        std::fs::create_dir_all(src.join("Sessions")).unwrap();
        std::fs::write(src.join("People/Aragorn.md"), "# Aragorn\n").unwrap();
        std::fs::write(src.join("Rivendell.md"), "# Rivendell\n").unwrap();
        std::fs::write(src.join(".obsidian/app.json"), "{}").unwrap();
        std::fs::write(src.join("Sessions/notes.md"), "skip\n").unwrap();
        std::fs::write(src.join("People/aragorn.PNG"), b"img").unwrap();
        std::fs::write(src.join("map.pdf"), b"pdf").unwrap();
        std::fs::write(src.join("notes.txt"), "not an asset\n").unwrap();
        create_page(&vault, "Rivendell", "place", None).unwrap();

        let r = import_folder(&vault, &src).unwrap();
        assert_eq!((r.imported, r.renamed, r.assets), (2, 1, 2));
        assert!(vault.join("People/Aragorn.md").is_file());
        assert!(vault.join("Rivendell-2.md").is_file()); // collision suffixed
        assert!(!vault.join("Sessions/notes.md").exists()); // reserved skipped
        assert!(vault.join("People/aragorn.PNG").is_file()); // media imported
        assert!(vault.join("map.pdf").is_file());
        assert!(!vault.join("notes.txt").exists()); // unknown extension skipped
                                                    // source untouched
        assert!(src.join("People/Aragorn.md").is_file());

        // overlap + empty-source guards
        assert!(import_folder(&vault, &vault).is_err());
        let empty = tmp_vault("import-empty");
        assert!(import_folder(&vault, &empty).is_err());
        for d in [&vault, &src, &empty] {
            std::fs::remove_dir_all(d).ok();
        }
    }

    #[test]
    fn adopt_foreign_vault_is_additive() {
        let dir = tmp_vault("adopt");
        std::fs::create_dir_all(dir.join("People")).unwrap();
        std::fs::write(dir.join("People/Aragorn.md"), "# Aragorn\n").unwrap();
        assert_eq!(adopt_vault_layout(&dir).unwrap(), ".");
        assert!(!dir.join("Codex").exists());
        assert!(dir.join("Sessions").is_dir());
        assert!(dir.join(".ck").is_dir());
        // reserved dirs stay out of the page tree
        std::fs::write(dir.join("Sessions/transcript.md"), "x\n").unwrap();
        let pages = list_pages(&dir).unwrap();
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].path, "People/Aragorn.md");
        assert!(create_page(&dir, "Note", "lore", Some("Sessions")).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn adopt_empty_or_canonical_gets_fresh_layout() {
        let dir = tmp_vault("adopt-empty");
        assert_eq!(adopt_vault_layout(&dir).unwrap(), "Codex");
        assert!(dir.join("Codex").is_dir());
        // canonical layout (Codex/ present) stays canonical even with pages
        std::fs::write(dir.join("Codex/Note.md"), "x\n").unwrap();
        assert_eq!(adopt_vault_layout(&dir).unwrap(), "Codex");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn templates_default_and_create_from_template() {
        let dir = tmp_vault("templates");
        write_default_templates(&dir).unwrap();
        let npc = std::fs::read_to_string(templates_dir(&dir).join("npc.md")).unwrap();
        assert!(npc.contains("kind: npc"));
        assert!(npc.contains("affiliation: []"));
        assert!(npc.contains("# {{title}}"));
        assert!(npc.contains("## Appearance"));
        assert!(npc.contains("## History"));
        let item = std::fs::read_to_string(templates_dir(&dir).join("item.md")).unwrap();
        assert!(item.contains("magical: false"));
        let lore = std::fs::read_to_string(templates_dir(&dir).join("lore.md")).unwrap();
        assert!(!lore.contains("## "));

        // user edit survives a re-provision
        std::fs::write(
            templates_dir(&dir).join("npc.md"),
            "---\nkind: npc\nsummary:\nvoice:\n---\n\n# {{title}}\n",
        )
        .unwrap();
        write_default_templates(&dir).unwrap();
        let kept = std::fs::read_to_string(templates_dir(&dir).join("npc.md")).unwrap();
        assert!(kept.contains("voice:"));

        // create uses the template, substituting the title
        let fields = crate::world_config::WorldConfig::default()
            .kind_schemas()
            .into_iter()
            .find(|(k, _)| k == "npc")
            .map(|(_, f)| f)
            .unwrap();
        let content = new_page_content(&dir, "npc", "Lord Ulric", &fields);
        assert!(content.contains("voice:"));
        assert!(content.contains("# Lord Ulric"));
        let page = create_page_with(&dir, "Lord Ulric", None, &content).unwrap();
        assert_eq!(page.kind.as_deref(), Some("npc"));

        // missing template → schema-derived default
        std::fs::remove_file(templates_dir(&dir).join("place.md")).unwrap();
        let pf = crate::world_config::WorldConfig::default()
            .kind_schemas()
            .into_iter()
            .find(|(k, _)| k == "place")
            .map(|(_, f)| f)
            .unwrap();
        let content = new_page_content(&dir, "place", "Rivendell", &pf);
        assert!(content.contains("region:"));
        assert!(content.contains("# Rivendell"));
        assert!(content.contains("## At a glance"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn templates_list_write_delete_and_from_template() {
        let dir = tmp_vault("templates-crud");
        write_default_templates(&dir).unwrap();

        // a user-created custom template targeting an existing kind
        write_template(
            &dir,
            "villain",
            "---\nkind: npc\nsummary:\n---\n\n# {{title}}\n\n## Scheme\n",
        )
        .unwrap();
        let names: Vec<String> = list_templates(&dir).into_iter().map(|(n, _)| n).collect();
        assert!(names.contains(&"villain".to_string()));
        assert!(names.contains(&"npc".to_string()));

        let (body, kind) = new_page_from_template(&dir, "villain", "Sauron").unwrap();
        assert_eq!(kind, "npc");
        assert!(body.contains("# Sauron"));
        assert!(body.contains("## Scheme"));
        assert!(!body.contains("{{title}}"));

        delete_template(&dir, "villain").unwrap();
        assert!(new_page_from_template(&dir, "villain", "x").is_none());

        // name guards
        assert!(write_template(&dir, "../evil", "x").is_err());
        assert!(template_path(&dir, "a/b").is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn legacy_templates_migrate_to_new_dir() {
        let dir = tmp_vault("templates-migrate");
        let legacy = dir.join(".ck").join("templates");
        std::fs::create_dir_all(legacy.join("snippets")).unwrap();
        std::fs::write(
            legacy.join("npc.md"),
            "---\nkind: npc\nvoice:\n---\n\n# {{title}}\n",
        )
        .unwrap();
        std::fs::write(legacy.join("snippets").join("Statblock.md"), "snip\n").unwrap();

        write_default_templates(&dir).unwrap();
        // the .md moved into _templates, the user edit preserved
        let npc = std::fs::read_to_string(templates_dir(&dir).join("npc.md")).unwrap();
        assert!(npc.contains("voice:"));
        assert!(!legacy.join("npc.md").exists());
        // snippets subdir untouched in its old home
        assert!(legacy.join("snippets").join("Statblock.md").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn promote_sets_kind_fills_fields_drops_inbox_appends_headings() {
        let fields = crate::world_config::WorldConfig::default()
            .kind_schemas()
            .into_iter()
            .find(|(k, _)| k == "npc")
            .map(|(_, f)| f)
            .unwrap();
        let headings: Vec<String> = default_headings("npc")
            .iter()
            .map(|s| s.to_string())
            .collect();

        let capture = "---\nkind: lore\nsummary: a stranger\ntags: [inbox, town]\nrace: human\n---\n\n# Stranger\n\nMet at the gate.\n\n## History\n\nUnknown.\n";
        let out = promote_content(capture, "npc", &fields, &headings);
        assert!(out.contains("kind: npc"));
        assert!(out.contains("tags: [town]"));
        assert!(out.contains("summary: a stranger"));
        assert!(out.contains("race: human")); // existing value kept, not blanked
        assert!(out.contains("affiliation: []"));
        assert!(out.contains("status:"));
        assert!(out.contains("Met at the gate."));
        assert!(out.contains("## Appearance"));
        assert_eq!(out.matches("## History").count(), 1); // already present → not duplicated

        // block-list tags, inbox only → tags key dropped entirely
        let block = "---\nkind: lore\ntags:\n  - inbox\n---\n\nBody.\n";
        let out = promote_content(block, "npc", &fields, &[]);
        assert!(!out.contains("tags"));
        assert!(out.contains("kind: npc"));

        // no frontmatter at all → one is created
        let bare = "# Loose note\n\nJust text.\n";
        let out = promote_content(bare, "place", &[], &[]);
        assert!(out.starts_with("---\nkind: place\nsummary:\n---\n"));
        assert!(out.contains("Just text."));
    }

    #[test]
    fn untouched_legacy_template_upgrades_edited_kept() {
        let dir = tmp_vault("tpl-upgrade");
        std::fs::create_dir_all(templates_dir(&dir)).unwrap();
        let fields = crate::world_config::WorldConfig::default()
            .kind_schemas()
            .into_iter()
            .find(|(k, _)| k == "npc")
            .map(|(_, f)| f)
            .unwrap();
        // pre-Phase-16 seed (no headings) → upgraded
        std::fs::write(
            templates_dir(&dir).join("npc.md"),
            template_base("npc", &fields),
        )
        .unwrap();
        // user-edited file → untouched; deleted file → not recreated
        std::fs::write(
            templates_dir(&dir).join("item.md"),
            "---\nkind: item\n---\n\n# {{title}}\nMine\n",
        )
        .unwrap();
        write_default_templates(&dir).unwrap();
        let npc = std::fs::read_to_string(templates_dir(&dir).join("npc.md")).unwrap();
        assert!(npc.contains("## Appearance"));
        let item = std::fs::read_to_string(templates_dir(&dir).join("item.md")).unwrap();
        assert!(item.contains("Mine"));
        assert!(!templates_dir(&dir).join("place.md").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn delete_and_traversal_guards() {
        let dir = tmp_vault("delete");
        create_page(&dir, "Doomed", "lore", None).unwrap();
        delete_page(&dir, "Doomed.md").unwrap();
        assert!(read_page(&dir, "Doomed.md").is_err());
        assert!(delete_page(&dir, "Doomed.md").is_err());
        create_folder(&dir, "Archive").unwrap();
        create_page(&dir, "Kept", "lore", Some("Archive")).unwrap();
        create_page(&dir, "Gone", "lore", Some("Archive")).unwrap();
        assert_eq!(page_paths_in_folder(&dir, "Archive").unwrap().len(), 2);
        delete_folder(&dir, "Archive").unwrap();
        assert!(!dir.join("Archive").exists());
        assert!(read_page(&dir, "Kept.md").is_err());
        // folder + move resolvers reject traversal / dotfiles
        assert!(create_folder(&dir, "../escape").is_err());
        assert!(create_folder(&dir, ".ck").is_err());
        assert!(move_entry(&dir, "a.md", "../b.md").is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
    const RICH: &str = "---\nkind: npc\n# GM note: keep\nsummary: \"A ranger.\"\ncode: \"007\"\nborn: 1374\nalive: true\nflag: \"true\"\naliases: [Strider]\nenemies: []\nfaction: \"[[Silver Court]]\"\nallies:\n  - \"[[Ada]]\"\n  - \"[[Bram]]\"\nstats:\n  str: 10\n  dex: 12\ntags: [a, b]\n---\n\n# Body\n\nText.\n";

    #[test]
    fn appending_a_tag_edits_only_the_tags_line() {
        let out = fm_append_list_value(RICH, "tags", "c");
        assert_eq!(out, RICH.replace("tags: [a, b]", "tags: [a, b, c]"));
    }

    #[test]
    fn appending_to_block_scalar_absent_and_empty_tag_lists() {
        let block = "---\nkind: npc\ntags:\n  - a\n  - \"b\"\nrace: elf\n---\n\nBody\n";
        assert_eq!(
            fm_append_list_value(block, "tags", "c"),
            "---\nkind: npc\ntags:\n  - a\n  - \"b\"\n  - c\nrace: elf\n---\n\nBody\n"
        );
        let scalar = "---\nkind: npc\ntags: solo\n---\n\nBody\n";
        assert_eq!(
            fm_append_list_value(scalar, "tags", "c"),
            "---\nkind: npc\ntags: [solo, c]\n---\n\nBody\n"
        );
        let absent = "---\nkind: npc\nborn: 1374\n---\n\nBody\n";
        assert_eq!(
            fm_append_list_value(absent, "tags", "c"),
            "---\nkind: npc\nborn: 1374\ntags: [c]\n---\n\nBody\n"
        );
        let empty = "---\nkind: npc\ntags: []\n---\n\nBody\n";
        assert_eq!(
            fm_append_list_value(empty, "tags", "c"),
            "---\nkind: npc\ntags: [c]\n---\n\nBody\n"
        );
        let none = "Just prose.\n";
        assert_eq!(
            fm_append_list_value(none, "tags", "c"),
            "---\ntags: [c]\n---\n\nJust prose.\n"
        );
    }

    #[test]
    fn appending_an_existing_tag_or_to_a_nested_field_is_a_no_op() {
        assert_eq!(fm_append_list_value(RICH, "tags", "A"), RICH);
        assert_eq!(fm_append_list_value(RICH, "allies", "[[Ada]]"), RICH);
        assert_eq!(fm_append_list_value(RICH, "stats", "x"), RICH);
        let crlf = "---\r\nkind: npc\r\ntags: [a]\r\n---\r\n\r\nBody\r\n";
        assert_eq!(
            fm_append_list_value(crlf, "tags", "b"),
            "---\r\nkind: npc\r\ntags: [a, b]\r\n---\r\n\r\nBody\r\n"
        );
    }

    #[test]
    fn a_tag_needing_quotes_is_quoted() {
        let doc = "---\nkind: npc\ntags: [a]\n---\n\nBody\n";
        assert!(fm_append_list_value(doc, "tags", "x, y").contains("tags: [a, \"x, y\"]"));
    }

    #[test]
    fn enhancing_foreign_frontmatter_keeps_every_other_line() {
        let foreign = "---\ncssclasses: wide\n# mine\ntags: [a]\nstats:\n  x: 1\naliases: [Solo]\nborn: \"1374\"\nsummary:\n---\nBody line\n";
        let out = set_frontmatter_fields(foreign, "npc", "A scholar.");
        assert_eq!(
            out,
            "---\nkind: npc\ncssclasses: wide\n# mine\ntags: [a]\nstats:\n  x: 1\naliases: [Solo]\nborn: \"1374\"\nsummary: \"A scholar.\"\n---\nBody line\n"
        );
        // existing values win; unrelated lines stay byte-identical
        assert_eq!(set_frontmatter_fields(RICH, "lore", "other"), RICH);
        // no frontmatter at all: the classic shape
        assert_eq!(
            set_frontmatter_fields("Prose", "lore", "Sum"),
            "---\nkind: lore\nsummary: \"Sum\"\n---\n\nProse\n"
        );
    }
}
