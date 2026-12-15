//! Undo for AI writes: before each write-tier dispatch the files it will touch
//! are snapshotted to `.ck/checkpoints/<chat-id>/<seq>.json`. Every snapshot
//! of one action shares a group id, so a rename that rewrote ten backlinks
//! undoes as one step. Undo restores in reverse order through the normal
//! vault write path. Cap 50 snapshots per chat (oldest dropped); the whole
//! folder dies with the chat.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::vault;

const MAX_PER_CHAT: usize = 50;

#[derive(Serialize, Deserialize)]
struct Checkpoint {
    /// Vault-relative page path.
    path: String,
    /// File content before the write; `None` = file did not exist (a create).
    content: Option<String>,
    /// Set for an Atlas map file (`path` is then `Atlas/<id>.json` and
    /// `content` the map's JSON); restored through the Atlas writer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    map: Option<String>,
    /// One action's snapshots share a group and undo together. Older
    /// checkpoints have none and count as a group of their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group: Option<String>,
    /// `delete_page`: unix seconds just before the page went to the world
    /// trash; undo restores (or clears) that trash group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trashed_at: Option<u64>,
    /// Destination of a rename/move: the page's previous path, so undo can
    /// move its history and Atlas / session-prep pointers back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    moved_from: Option<String>,
}

impl Checkpoint {
    fn page(rel: &str, content: Option<String>, group: &str) -> Self {
        Checkpoint {
            path: rel.to_string(),
            content,
            map: None,
            group: Some(group.to_string()),
            trashed_at: None,
            moved_from: None,
        }
    }
}

/// A fresh id tying together the snapshots of one action.
pub fn new_group() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub fn dir_for(world_root: &Path, chat_id: &str) -> PathBuf {
    world_root.join(".ck").join("checkpoints").join(chat_id)
}

fn entries_sorted(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
        .collect();
    files.sort();
    files
}

fn read_page_content(vault_root: &Path, rel: &str) -> Option<String> {
    vault::read_page(vault_root, rel).ok().map(|p| p.content)
}

/// Snapshot `rel` before a write. Must run before the file is touched.
pub fn record(
    world_root: &Path,
    chat_id: &str,
    vault_root: &Path,
    rel: &str,
    group: &str,
) -> AppResult<()> {
    let content = read_page_content(vault_root, rel);
    push(world_root, chat_id, Checkpoint::page(rel, content, group))
}

/// Snapshot a page about to go to the world trash.
pub fn record_delete(
    world_root: &Path,
    chat_id: &str,
    vault_root: &Path,
    rel: &str,
    group: &str,
) -> AppResult<()> {
    let mut cp = Checkpoint::page(rel, read_page_content(vault_root, rel), group);
    cp.trashed_at = Some(now_secs());
    push(world_root, chat_id, cp)
}

/// Snapshot the destination of a rename/move (it does not exist yet, so undo
/// deletes it) and remember where it came from.
pub fn record_move_target(
    world_root: &Path,
    chat_id: &str,
    vault_root: &Path,
    from: &str,
    to: &str,
    group: &str,
) -> AppResult<()> {
    let mut cp = Checkpoint::page(to, read_page_content(vault_root, to), group);
    cp.moved_from = Some(from.to_string());
    push(world_root, chat_id, cp)
}

/// Snapshot an Atlas map file before the Keeper edits it.
pub fn record_map(world_root: &Path, chat_id: &str, map_id: &str, group: &str) -> AppResult<()> {
    let content = crate::atlas::read_map_text(world_root, map_id)
        .ok_or_else(|| AppError::NotFound(format!("Map not found: {map_id}")))?;
    push(
        world_root,
        chat_id,
        Checkpoint {
            path: format!("{}/{map_id}.json", crate::atlas::ATLAS_DIR),
            content: Some(content),
            map: Some(map_id.to_string()),
            group: Some(group.to_string()),
            trashed_at: None,
            moved_from: None,
        },
    )
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn push(world_root: &Path, chat_id: &str, cp: Checkpoint) -> AppResult<()> {
    let dir = dir_for(world_root, chat_id);
    std::fs::create_dir_all(&dir)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("create checkpoints dir: {e}")))?;
    let existing = entries_sorted(&dir);
    for old in existing
        .iter()
        .take((existing.len() + 1).saturating_sub(MAX_PER_CHAT))
    {
        let _ = std::fs::remove_file(old);
    }
    let seq = existing
        .last()
        .and_then(|p| p.file_stem()?.to_str()?.parse::<u64>().ok())
        .map_or(1, |n| n + 1);
    let json = serde_json::to_string(&cp)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("serialize checkpoint: {e}")))?;
    std::fs::write(dir.join(format!("{seq:05}.json")), json)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("write checkpoint: {e}")))
}

/// Group key of one checkpoint file; unreadable or group-less entries are a
/// group of their own (keyed by file name).
fn group_of(file: &Path) -> String {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|raw| serde_json::from_str::<Checkpoint>(&raw).ok())
        .and_then(|cp| cp.group)
        .unwrap_or_else(|| format!("file:{}", file.display()))
}

/// Number of undoable actions (groups) in this chat.
pub fn count(world_root: &Path, chat_id: &str) -> usize {
    let mut groups: Vec<String> = entries_sorted(&dir_for(world_root, chat_id))
        .iter()
        .map(|f| group_of(f))
        .collect();
    groups.dedup();
    groups.len()
}

/// What an undo did. A checkpoint that fails to restore is still dropped —
/// otherwise it would block every older undo forever — and reported here.
#[derive(Debug, Default)]
pub struct UndoReport {
    /// Vault-relative paths touched (for reindexing).
    pub restored: Vec<String>,
    pub failed: Vec<String>,
}

/// Restore checkpoints in reverse order. `all` = every one, otherwise the
/// newest action (every snapshot of its group).
pub fn undo_report(world_root: &Path, chat_id: &str, vault_root: &Path, all: bool) -> UndoReport {
    let dir = dir_for(world_root, chat_id);
    let mut files = entries_sorted(&dir);
    files.reverse();
    if !all {
        if let Some(first) = files.first() {
            let g = group_of(first);
            let n = files.iter().take_while(|f| group_of(f) == g).count();
            files.truncate(n);
        }
    }
    let mut report = UndoReport::default();
    for file in files {
        let result = std::fs::read_to_string(&file)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("read checkpoint: {e}")))
            .and_then(|raw| {
                serde_json::from_str::<Checkpoint>(&raw)
                    .map_err(|e| AppError::Internal(anyhow::anyhow!("parse checkpoint: {e}")))
            })
            .and_then(|cp| {
                restore_one(world_root, vault_root, &cp)?;
                Ok(cp)
            });
        let _ = std::fs::remove_file(&file);
        match result {
            Ok(cp) => {
                if let Some(from) = &cp.moved_from {
                    report.restored.push(from.clone());
                }
                report.restored.push(cp.path);
            }
            Err(e) => report.failed.push(e.to_string()),
        }
    }
    report
}

fn restore_one(world_root: &Path, vault_root: &Path, cp: &Checkpoint) -> AppResult<()> {
    match (&cp.map, &cp.content) {
        (Some(map_id), Some(content)) => {
            crate::atlas::restore_map_text(world_root, map_id, content)?;
        }
        (Some(_), None) => {}
        (None, Some(content)) => {
            let from_trash = cp
                .trashed_at
                .and_then(|t| trash_group_for(world_root, &cp.path, t));
            match from_trash {
                // Put the trashed file itself back, so no copy lingers there.
                Some(id) if !vault_root.join(&cp.path).exists() => {
                    crate::trash::restore(world_root, vault_root, &id)?;
                }
                Some(id) => {
                    vault::write_page(vault_root, &cp.path, content)?;
                    crate::trash::empty(world_root, Some(&id));
                }
                None => {
                    vault::write_page(vault_root, &cp.path, content)?;
                }
            }
        }
        (None, None) => {
            match vault::delete_page(vault_root, &cp.path) {
                Ok(()) | Err(AppError::NotFound(_)) => {}
                Err(e) => return Err(e),
            }
            if let Some(from) = &cp.moved_from {
                crate::history::move_history(world_root, &cp.path, from);
                crate::session_prep::rewrite_page_references(world_root, &cp.path, from);
                crate::atlas::rewrite_page_references(world_root, &cp.path, from);
            }
        }
    }
    Ok(())
}

/// The world-trash group that holds exactly the page `rel`, trashed at or
/// after `since`.
fn trash_group_for(world_root: &Path, rel: &str, since: u64) -> Option<String> {
    crate::trash::list(world_root)
        .into_iter()
        .find(|g| g.deleted_at >= since && g.items.len() == 1 && g.items[0].rel == rel)
        .map(|g| g.id)
}

/// [`undo_report`], failing if any checkpoint could not be restored.
pub fn undo(
    world_root: &Path,
    chat_id: &str,
    vault_root: &Path,
    all: bool,
) -> AppResult<Vec<String>> {
    let report = undo_report(world_root, chat_id, vault_root, all);
    match report.failed.first() {
        Some(e) => Err(AppError::Internal(anyhow::anyhow!("{e}"))),
        None => Ok(report.restored),
    }
}

pub fn delete_for_chat(world_root: &Path, chat_id: &str) {
    let _ = std::fs::remove_dir_all(dir_for(world_root, chat_id));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ck-cp-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join("Codex")).unwrap();
        dir
    }

    #[test]
    fn undo_restores_edit_and_removes_create() {
        let root = tmp("undo");
        let vault = root.join("Codex");
        std::fs::write(vault.join("A.md"), "old body\n").unwrap();

        record(&root, "chat1", &vault, "A.md", "g1").unwrap();
        std::fs::write(vault.join("A.md"), "new body\n").unwrap();
        record(&root, "chat1", &vault, "B.md", "g2").unwrap(); // create: no prior file
        std::fs::write(vault.join("B.md"), "fresh\n").unwrap();
        assert_eq!(count(&root, "chat1"), 2);

        let restored = undo(&root, "chat1", &vault, false).unwrap();
        assert_eq!(restored, ["B.md"]);
        assert!(!vault.join("B.md").exists());

        let restored = undo(&root, "chat1", &vault, true).unwrap();
        assert_eq!(restored, ["A.md"]);
        assert_eq!(
            std::fs::read_to_string(vault.join("A.md")).unwrap(),
            "old body\n"
        );
        assert_eq!(count(&root, "chat1"), 0);

        delete_for_chat(&root, "chat1");
        assert!(!dir_for(&root, "chat1").exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn cap_drops_oldest() {
        let root = tmp("cap");
        let vault = root.join("Codex");
        for i in 0..(MAX_PER_CHAT + 5) {
            std::fs::write(vault.join("P.md"), format!("v{i}\n")).unwrap();
            record(&root, "c", &vault, "P.md", &new_group()).unwrap();
        }
        assert_eq!(count(&root, "c"), MAX_PER_CHAT);
        // Oldest snapshots (v0..v4) dropped; undoing everything lands on v5.
        undo(&root, "c", &vault, true).unwrap();
        assert_eq!(std::fs::read_to_string(vault.join("P.md")).unwrap(), "v5\n");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn group_undoes_as_one_action() {
        let root = tmp("group");
        let vault = root.join("Codex");
        std::fs::write(vault.join("A.md"), "a0\n").unwrap();
        std::fs::write(vault.join("B.md"), "b0\n").unwrap();
        record(&root, "c", &vault, "A.md", "g1").unwrap();
        std::fs::write(vault.join("A.md"), "a1\n").unwrap();
        record(&root, "c", &vault, "A.md", "g2").unwrap();
        record(&root, "c", &vault, "B.md", "g2").unwrap();
        std::fs::write(vault.join("A.md"), "a2\n").unwrap();
        std::fs::write(vault.join("B.md"), "b2\n").unwrap();
        assert_eq!(count(&root, "c"), 2);

        let mut restored = undo(&root, "c", &vault, false).unwrap();
        restored.sort();
        assert_eq!(restored, ["A.md", "B.md"]);
        assert_eq!(std::fs::read_to_string(vault.join("A.md")).unwrap(), "a1\n");
        assert_eq!(std::fs::read_to_string(vault.join("B.md")).unwrap(), "b0\n");
        assert_eq!(count(&root, "c"), 1);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn failing_checkpoint_is_dropped_not_wedged() {
        let root = tmp("wedge");
        let vault = root.join("Codex");
        std::fs::write(vault.join("A.md"), "old\n").unwrap();
        record(&root, "c", &vault, "A.md", "g1").unwrap();
        std::fs::write(vault.join("A.md"), "new\n").unwrap();
        // A checkpoint whose restore fails (a traversal path the vault rejects).
        let dir = dir_for(&root, "c");
        std::fs::write(
            dir.join("00002.json"),
            r#"{"path":"../escape.md","content":"x","group":"bad"}"#,
        )
        .unwrap();
        assert_eq!(count(&root, "c"), 2);

        let report = undo_report(&root, "c", &vault, false);
        assert_eq!(report.failed.len(), 1);
        assert_eq!(count(&root, "c"), 1, "the bad entry is gone");
        // The older undo is reachable again.
        undo(&root, "c", &vault, false).unwrap();
        assert_eq!(
            std::fs::read_to_string(vault.join("A.md")).unwrap(),
            "old\n"
        );
        std::fs::remove_dir_all(&root).ok();
    }
}
