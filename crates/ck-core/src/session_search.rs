//! Substring search over session summaries and raw transcripts (Phase 7d).
//! These records live as files under `Sessions/<NNN>/`, not in the page FTS
//! index, so this is a plain two-pass scan (whole phrase, then any token) —
//! the same shape the Keeper's `search_summaries`/`search_transcripts` agent
//! tools use, lifted to a structured result the search screen can render.

use std::path::Path;

use crate::agent::context::session_entries;
use crate::session_files;

const MAX_HITS: usize = 50;
const SNIPPET_WINDOW: usize = 240;

#[derive(Debug, serde::Serialize)]
pub struct SessionHit {
    pub session: i64,
    pub title: String,
    /// 1-based transcript turn for transcript hits; `None` for summaries.
    pub turn: Option<usize>,
    /// HTML-escaped excerpt with the match wrapped in `<b>…</b>`.
    pub snippet: String,
}

fn tokens(query: &str) -> Vec<String> {
    query.split_whitespace().map(str::to_lowercase).collect()
}

/// Sessions newest-first, the order both screens want.
fn sessions_desc(world_root: &Path) -> Vec<(i64, String)> {
    let mut s: Vec<(i64, String)> = session_entries(world_root)
        .into_iter()
        .map(|(n, t, _)| (n, t))
        .collect();
    s.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
    s
}

fn session_dir(world_root: &Path, number: i64) -> Option<std::path::PathBuf> {
    let rd = std::fs::read_dir(world_root.join("Sessions")).ok()?;
    for e in rd.flatten() {
        let dir = e.path();
        if let Ok(Some(st)) = session_files::read_session_toml(&dir) {
            if st.number == Some(number) {
                return Some(dir);
            }
        }
    }
    None
}

pub fn search_summaries(world_root: &Path, query: &str) -> Vec<SessionHit> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let toks = tokens(&query);
    let sessions = sessions_desc(world_root);
    let mut out = Vec::new();
    for pass in 0..2 {
        for (n, title) in &sessions {
            let Some(dir) = session_dir(world_root, *n) else {
                continue;
            };
            let Ok(text) = std::fs::read_to_string(session_files::summary_md_path(&dir)) else {
                continue;
            };
            let folded = Folded::new(&text);
            let hit = if pass == 0 {
                folded.find(&query)
            } else {
                toks.iter().find_map(|t| folded.find(t))
            };
            if let Some(at) = hit {
                out.push(SessionHit {
                    session: *n,
                    title: title.clone(),
                    turn: None,
                    snippet: snippet_html(&text, at),
                });
                if out.len() >= MAX_HITS {
                    return out;
                }
            }
        }
        if !out.is_empty() || toks.len() < 2 {
            break;
        }
    }
    out
}

pub fn search_transcripts(world_root: &Path, query: &str) -> Vec<SessionHit> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let toks = tokens(&query);
    let sessions = sessions_desc(world_root);
    let mut out = Vec::new();
    for pass in 0..2 {
        for (n, title) in &sessions {
            let Some(dir) = session_dir(world_root, *n) else {
                continue;
            };
            let Ok(raw) = std::fs::read_to_string(session_files::transcript_md_path(&dir)) else {
                continue;
            };
            for (i, t) in transcript_turns(&raw).iter().enumerate() {
                let folded = Folded::new(t);
                let hit = if pass == 0 {
                    folded.find(&query)
                } else {
                    toks.iter().find_map(|tok| folded.find(tok))
                };
                if let Some(at) = hit {
                    out.push(SessionHit {
                        session: *n,
                        title: title.clone(),
                        turn: Some(i + 1),
                        snippet: snippet_html(t, at),
                    });
                    if out.len() >= MAX_HITS {
                        return out;
                    }
                }
            }
        }
        if !out.is_empty() || toks.len() < 2 {
            break;
        }
    }
    out
}

/// Lowercased copy of a text that maps match offsets back to the original.
/// `to_lowercase` can change byte lengths (`İ` → `i̇`, Kelvin sign → `k`), so an
/// offset into the lowered string is not a valid offset into the original.
struct Folded {
    lower: String,
    /// Original byte offset of the char each lowered byte came from.
    origin: Vec<usize>,
}

impl Folded {
    fn new(text: &str) -> Self {
        let mut lower = String::with_capacity(text.len());
        let mut origin = Vec::with_capacity(text.len());
        for (i, c) in text.char_indices() {
            for lc in c.to_lowercase() {
                lower.push(lc);
                origin.resize(lower.len(), i);
            }
        }
        Folded { lower, origin }
    }

    /// Byte offset (a char boundary) in the original text of the first match.
    fn find(&self, needle_lower: &str) -> Option<usize> {
        self.lower.find(needle_lower).map(|at| self.origin[at])
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Excerpt centered on a byte offset, HTML-escaped, leading/trailing ellipses,
/// matched word bolded by re-finding it inside the (smaller) window.
fn snippet_html(text: &str, at: usize) -> String {
    let at = at.min(text.len());
    let half = SNIPPET_WINDOW / 2;
    let mut start = at.saturating_sub(half);
    let mut end = (at + half).min(text.len());
    while start > 0 && !text.is_char_boundary(start) {
        start -= 1;
    }
    while end < text.len() && !text.is_char_boundary(end) {
        end += 1;
    }
    let slice = text[start..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut html = escape(&slice);
    // Bold the word the match landed on (best-effort; cosmetic only).
    if let Some(word) = text[at..].split_whitespace().next() {
        let esc = escape(word);
        if !esc.is_empty() {
            html = html.replacen(&esc, &format!("<b>{esc}</b>"), 1);
        }
    }
    let lead = if start > 0 { "…" } else { "" };
    let trail = if end < text.len() { "…" } else { "" };
    format!("{lead}{html}{trail}")
}

/// Number the transcript into 1-based "turns": one per text line, with the
/// current `[Speaker]` block label folded in.
pub(crate) fn transcript_turns(transcript: &str) -> Vec<String> {
    let mut turns = Vec::new();
    let mut speaker = String::new();
    for line in transcript.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') && line.len() > 2 {
            speaker = line[1..line.len() - 1].to_string();
            continue;
        }
        if speaker.is_empty() {
            turns.push(line.to_string());
        } else {
            turns.push(format!("{speaker}: {line}"));
        }
    }
    turns
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_world(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ck-ssearch-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        dir
    }

    fn write_session(world: &Path, n: i64, title: &str, summary: &str, transcript: &str) {
        let dir = world.join(format!("Sessions/{n:03}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("session.toml"),
            format!("number = {n}\ntitle = \"{title}\"\n"),
        )
        .unwrap();
        std::fs::write(session_files::summary_md_path(&dir), summary).unwrap();
        std::fs::write(session_files::transcript_md_path(&dir), transcript).unwrap();
    }

    #[test]
    fn transcript_turns_fold_speakers() {
        let t = "[Aria]\nHello there.\nWe move on.\n\n[GM]\nThe door opens.";
        let turns = transcript_turns(t);
        assert_eq!(turns.len(), 3);
        assert_eq!(turns[0], "Aria: Hello there.");
        assert_eq!(turns[2], "GM: The door opens.");
    }

    #[test]
    fn finds_summary_and_transcript() {
        let world = tmp_world("basic");
        write_session(
            &world,
            1,
            "Arrival",
            "The party reached Thornhold at dusk.",
            "[Mara]\nWe should ask the baron.\n",
        );
        write_session(
            &world,
            2,
            "Cellars",
            "They explored the cellars.",
            "[GM]\nThe baron glares at you.\n",
        );

        let s = search_summaries(&world, "Thornhold");
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].session, 1);
        assert!(s[0].snippet.contains("<b>Thornhold</b>"));

        let t = search_transcripts(&world, "baron");
        assert_eq!(t.len(), 2);
        // newest-first
        assert_eq!(t[0].session, 2);
        assert!(t[0].turn.is_some());

        assert!(search_summaries(&world, "dragon").is_empty());
        std::fs::remove_dir_all(&world).ok();
    }

    #[test]
    fn length_changing_lowercase_does_not_panic() {
        let world = tmp_world("unicode");
        // `İ` lowercases to `i̇` (3 bytes vs 2): offsets into the lowered text
        // land one byte late in the original, inside `Ä`.
        let text = "İ Ärger mit dem Baron.";
        write_session(&world, 1, "Unicode", text, &format!("[GM]\n{text}\n"));

        let s = search_summaries(&world, "ärger");
        assert_eq!(s.len(), 1);
        assert!(s[0].snippet.contains("<b>Ärger</b>"), "{}", s[0].snippet);

        let t = search_transcripts(&world, "baron");
        assert_eq!(t.len(), 1);
        assert!(t[0].snippet.contains("<b>Baron.</b>"), "{}", t[0].snippet);
        std::fs::remove_dir_all(&world).ok();
    }
}
