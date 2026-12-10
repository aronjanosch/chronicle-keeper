use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use anyhow::{Context, Result};
use futures_util::StreamExt;

use crate::asr_models::AsrModel;
use crate::paths::Paths;
use crate::state::ModelProgress;

const VAD_MODEL_NAME: &str = "silero_vad.onnx";
/// Present in a model dir while onnxruntime loads it. onnxruntime throws C++
/// exceptions on a corrupt model, which abort the whole process (Rust cannot
/// catch them), so a leftover marker is the only trace of a crashed load.
const LOADING_MARKER: &str = ".loading";
const VAD_MODEL_URL: &str =
    "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad.onnx";

pub fn model_dir(paths: &Paths, model: &AsrModel) -> PathBuf {
    paths.models_dir().join(model.dir)
}

pub fn is_present(dir: &Path, model: &AsrModel) -> bool {
    model.required_files().iter().all(|f| dir.join(f).exists())
}

/// Ensure `model` is available, downloading + extracting it once if missing.
/// Returns the model directory. Reports download/extract progress into
/// `progress` so the frontend can render a bar via `GET /model-status`.
pub async fn ensure(
    paths: &Paths,
    model: &AsrModel,
    progress: &Arc<Mutex<ModelProgress>>,
) -> Result<PathBuf> {
    let dir = model_dir(paths, model);
    if load_crashed(&dir) {
        tracing::warn!(
            "{} crashed the previous run while loading; discarding it and downloading again",
            dir.display()
        );
        std::fs::remove_dir_all(&dir)
            .with_context(|| format!("remove broken model {}", dir.display()))?;
    }
    if is_present(&dir, model) {
        ModelProgress::set(progress, "ready", 0, 0);
        return Ok(dir);
    }
    let models_root = paths.models_dir();
    std::fs::create_dir_all(&models_root).context("create models dir")?;

    tracing::info!(
        "downloading {} model (~{}MB, one time)…",
        model.name,
        model.download_mb
    );
    let archive = models_root.join(format!("{}.tar.bz2.part", model.id));
    download(&model.url(), &archive, progress)
        .await
        .context("download model")?;

    tracing::info!("extracting model archive…");
    ModelProgress::set(progress, "extracting", 0, 0);
    let installed = install_archive(&archive, &models_root, model);
    let _ = std::fs::remove_file(&archive);
    installed?;
    tracing::info!("model ready at {}", dir.display());
    ModelProgress::set(progress, "ready", 0, 0);
    Ok(dir)
}

/// Ensure the Silero VAD model (~2MB) is available, downloading it once if
/// missing. Best-effort: returns `None` (logged) on any failure so transcription
/// degrades to fixed-window chunking rather than aborting.
pub async fn ensure_vad(paths: &Paths) -> Option<PathBuf> {
    let dest = paths.models_dir().join(VAD_MODEL_NAME);
    if dest.exists() {
        return Some(dest);
    }
    if let Err(e) = std::fs::create_dir_all(paths.models_dir()) {
        tracing::warn!("VAD: create models dir failed: {e}");
        return None;
    }
    tracing::info!("downloading Silero VAD model (~2MB, one time)…");
    match download_simple(VAD_MODEL_URL, &dest).await {
        Ok(()) => Some(dest),
        Err(e) => {
            tracing::warn!("VAD model download failed ({e}); using fixed-window chunking");
            let _ = std::fs::remove_file(&dest);
            None
        }
    }
}

/// Writes via a temp file + rename so an interrupted write never leaves a
/// truncated model at `dest`.
async fn download_simple(url: &str, dest: &Path) -> Result<()> {
    let bytes = reqwest::get(url).await?.error_for_status()?.bytes().await?;
    let tmp = dest.with_extension("part");
    std::fs::write(&tmp, &bytes)?;
    std::fs::rename(&tmp, dest)?;
    Ok(())
}

async fn download(url: &str, dest: &Path, progress: &Arc<Mutex<ModelProgress>>) -> Result<()> {
    let resp = reqwest::get(url).await?.error_for_status()?;
    let total = resp.content_length().unwrap_or(0);
    let mut stream = resp.bytes_stream();
    let mut file = std::fs::File::create(dest)?;
    use std::io::Write;
    let mut downloaded: u64 = 0;
    ModelProgress::set(progress, "downloading", 0, total);
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        file.write_all(&chunk)?;
        downloaded += chunk.len() as u64;
        ModelProgress::set(progress, "downloading", downloaded, total);
    }
    file.flush()?;
    if total > 0 && downloaded != total {
        anyhow::bail!("download incomplete: got {downloaded} of {total} bytes");
    }
    Ok(())
}

/// Extract `archive` into a staging dir next to the final one and move the
/// model into place only once all its files are there. An interrupted
/// extraction used to leave truncated files behind that still passed
/// [`is_present`] and crashed onnxruntime on every later load.
fn install_archive(archive: &Path, models_root: &Path, model: &AsrModel) -> Result<()> {
    let staging = models_root.join(format!(".staging-{}", model.id));
    if staging.exists() {
        std::fs::remove_dir_all(&staging).context("clear staging dir")?;
    }
    let result = (|| {
        extract_tar_bz2(archive, &staging).context("extract model")?;
        let extracted = staging.join(model.dir);
        if !is_present(&extracted, model) {
            anyhow::bail!(
                "model archive extracted but expected files missing in {}",
                model.dir
            );
        }
        let dir = models_root.join(model.dir);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).context("remove incomplete model dir")?;
        }
        std::fs::rename(&extracted, &dir).context("move model into place")
    })();
    let _ = std::fs::remove_dir_all(&staging);
    result
}

/// Model dirs this process is loading right now, so a concurrent run does not
/// mistake a live marker for one left by a crash.
static ACTIVE_LOADS: LazyLock<Mutex<HashMap<PathBuf, usize>>> = LazyLock::new(Default::default);

/// Marks `dir` as loading until [`LoadGuard::finish`]. The marker is removed
/// only there, never on drop alone: a C++ exception unwinds through Rust frames
/// (running destructors) before the runtime aborts, so a drop without `finish`
/// means the load blew up and the marker must survive for [`ensure`] to see.
pub struct LoadGuard {
    dir: PathBuf,
    finished: bool,
}

impl LoadGuard {
    pub fn new(dir: &Path) -> Self {
        *ACTIVE_LOADS
            .lock()
            .unwrap()
            .entry(dir.to_path_buf())
            .or_default() += 1;
        if let Err(e) = std::fs::write(dir.join(LOADING_MARKER), b"") {
            tracing::warn!("could not write load marker in {}: {e}", dir.display());
        }
        Self {
            dir: dir.to_path_buf(),
            finished: false,
        }
    }

    /// The load returned control to Rust, successfully or with a clean error.
    pub fn finish(mut self) {
        self.finished = true;
    }
}

impl Drop for LoadGuard {
    fn drop(&mut self) {
        let mut active = ACTIVE_LOADS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(count) = active.get_mut(&self.dir) else {
            return;
        };
        *count -= 1;
        if *count == 0 {
            active.remove(&self.dir);
            if self.finished {
                let _ = std::fs::remove_file(self.dir.join(LOADING_MARKER));
            }
        }
    }
}

/// True when `dir` carries a load marker that no load in this process owns,
/// i.e. an earlier run died while onnxruntime was reading this model.
fn load_crashed(dir: &Path) -> bool {
    dir.join(LOADING_MARKER).exists() && !ACTIVE_LOADS.lock().unwrap().contains_key(dir)
}

fn extract_tar_bz2(archive: &Path, dest: &Path) -> Result<()> {
    let file = std::fs::File::open(archive)?;
    let decompressed = bzip2::read::BzDecoder::new(file);
    let mut tar = tar::Archive::new(decompressed);
    tar.unpack(dest)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr_models::MODELS;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ck-model-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn archive_with(root: &Path, model: &AsrModel, files: &[&str]) -> PathBuf {
        let path = root.join("model.tar.bz2");
        let enc = bzip2::write::BzEncoder::new(
            std::fs::File::create(&path).unwrap(),
            bzip2::Compression::fast(),
        );
        let mut tar = tar::Builder::new(enc);
        for f in files {
            let data = b"weights";
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, format!("{}/{f}", model.dir), &data[..])
                .unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();
        path
    }

    #[test]
    fn install_archive_moves_complete_model_into_place() {
        let root = temp("install-ok");
        let model = &MODELS[0];
        let archive = archive_with(&root, model, &model.required_files());

        install_archive(&archive, &root, model).unwrap();

        assert!(is_present(&root.join(model.dir), model));
        assert!(!root.join(format!(".staging-{}", model.id)).exists());
    }

    #[test]
    fn install_archive_leaves_no_model_dir_when_files_are_missing() {
        let root = temp("install-partial");
        let model = &MODELS[0];
        let archive = archive_with(&root, model, &model.required_files()[..1]);

        assert!(install_archive(&archive, &root, model).is_err());

        assert!(!root.join(model.dir).exists());
        assert!(!root.join(format!(".staging-{}", model.id)).exists());
    }

    #[test]
    fn load_marker_is_removed_after_a_load_finishes() {
        let dir = temp("marker-clean");
        LoadGuard::new(&dir).finish();
        assert!(!dir.join(LOADING_MARKER).exists());
        assert!(!load_crashed(&dir));
    }

    #[test]
    fn unfinished_load_leaves_a_marker_that_counts_as_crash() {
        let dir = temp("marker-crash");
        let guard = LoadGuard::new(&dir);
        assert!(!load_crashed(&dir), "a load still running is not a crash");

        // Unwinding from a foreign exception drops the guard without finish().
        drop(guard);
        assert!(load_crashed(&dir));
    }
}
