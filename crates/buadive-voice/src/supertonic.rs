//! Supertonic neural TTS (Supertone/supertonic, ONNX Runtime, CPU-only).
//!
//! Four ONNX graphs run per sentence: duration_predictor → text_encoder →
//! vector_estimator denoise loop → vocoder (44.1 kHz mono f32). Text is
//! unicode-indexed via `unicode_indexer.json` — no phonemizer, so the MIT
//! codebase stays clean of GPL espeak-ng. Model pack is SHA-256-pinned and
//! installed via `install::download_tts` into `tts-pack/`.

use crate::silero::ensure_ort_env;
use crate::tts::{PcmPlayer, TtsEngine};
use anyhow::{anyhow, bail, Context, Result};
use ort::session::Session;
use ort::value::Tensor;
use parking_lot::Mutex;
use rand::Rng;
use serde::Deserialize;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::Arc;
use unicode_normalization::UnicodeNormalization;

const LANG: &str = "en";
/// Diffusion denoise steps — 8 matches the reference CLI default.
const TOTAL_STEP: usize = 8;
const SPEED: f32 = 1.0;
const SILENCE_BETWEEN_CHUNKS_SECS: f32 = 0.25;
const MAX_QUEUE_SECS: f32 = 0.6;

fn onnx_files_present(dir: &Path) -> bool {
    [
        "duration_predictor.onnx",
        "text_encoder.onnx",
        "vector_estimator.onnx",
        "vocoder.onnx",
        "tts.json",
        "unicode_indexer.json",
        "M1.json",
    ]
    .iter()
    .all(|f| dir.join(f).is_file())
}

/// Whether the pinned pack is fully present on disk.
pub fn installed() -> bool {
    buadive_providers::tts_pack_dir().is_some_and(|d| onnx_files_present(&d))
}

/// Load the neural engine when the pinned pack is installed. `None` → caller
/// falls back to the platform engine.
pub fn load() -> Option<Arc<dyn TtsEngine>> {
    let dir = buadive_providers::tts_pack_dir()?;
    if !onnx_files_present(&dir) {
        return None;
    }
    match SupertonicEngine::load(&dir) {
        Ok(e) => {
            tracing::info!("Supertonic neural TTS ready ({})", dir.display());
            Some(Arc::new(e))
        }
        Err(e) => {
            tracing::warn!("Supertonic TTS pack present but failed to load: {e:#}");
            None
        }
    }
}

// ---------------------------------------------------------------------------
// Config / style / indexer
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct Config {
    ae: AeConfig,
    ttl: TtlConfig,
}

#[derive(Debug, Deserialize)]
struct AeConfig {
    sample_rate: i32,
    base_chunk_size: i32,
}

#[derive(Debug, Deserialize)]
struct TtlConfig {
    chunk_compress_factor: i32,
    latent_dim: i32,
}

#[derive(Debug, Deserialize)]
struct VoiceStyleData {
    style_ttl: StyleComponent,
    style_dp: StyleComponent,
}

#[derive(Debug, Deserialize)]
struct StyleComponent {
    data: Vec<Vec<Vec<f32>>>,
    dims: Vec<usize>,
}

struct Style {
    ttl: Vec<f32>,
    ttl_shape: [usize; 3],
    dp: Vec<f32>,
    dp_shape: [usize; 3],
}

fn flatten_style(data: &VoiceStyleData) -> Result<Style> {
    let flatten = |c: &StyleComponent| -> Result<(Vec<f32>, [usize; 3])> {
        let dims = &c.dims;
        if dims.len() != 3 {
            bail!("voice style dims must be rank-3, got {dims:?}");
        }
        let (b, d1, d2) = (dims[0], dims[1], dims[2]);
        if b != 1 {
            bail!("expected a single-voice style (batch 1), got batch {b}");
        }
        let mut flat = Vec::with_capacity(d1 * d2);
        for batch in &c.data {
            for row in batch {
                flat.extend_from_slice(row);
            }
        }
        if flat.len() != d1 * d2 {
            bail!("voice style data length {} != {}x{}", flat.len(), d1, d2);
        }
        Ok((flat, [b, d1, d2]))
    };
    let (ttl, ttl_shape) = flatten(&data.style_ttl)?;
    let (dp, dp_shape) = flatten(&data.style_dp)?;
    Ok(Style { ttl, ttl_shape, dp, dp_shape })
}

// ---------------------------------------------------------------------------
// Text preprocessing (unicode-indexed; no phonemizer)
// ---------------------------------------------------------------------------

fn preprocess_text(text: &str) -> String {
    let mut text: String = text.nfkd().collect();

    // Strip emoji/symbol blocks the indexer doesn't cover.
    text = text
        .chars()
        .filter(|c| {
            let u = *c as u32;
            !(0x1F000..=0x1FAFF).contains(&u)
                && !(0x2600..=0x27BF).contains(&u)
                && !(0xFE00..=0xFE0F).contains(&u)
                && !(0x200D..=0x200F).contains(&u)
        })
        .collect();

    let replacements: &[(&str, &str)] = &[
        ("–", "-"),
        ("‑", "-"),
        ("—", "-"),
        ("_", " "),
        ("\u{201C}", "\""),
        ("\u{201D}", "\""),
        ("\u{2018}", "'"),
        ("\u{2019}", "'"),
        ("´", "'"),
        ("`", "'"),
        ("[", " "),
        ("]", " "),
        ("|", " "),
        ("/", " "),
        ("#", " "),
        ("→", " "),
        ("←", " "),
    ];
    for (from, to) in replacements {
        text = text.replace(from, to);
    }
    for symbol in ["♥", "☆", "♡", "©", "\\", "*", "`", "~"] {
        text = text.replace(symbol, "");
    }
    for (from, to) in [
        ("@", " at "),
        ("e.g.,", "for example, "),
        ("i.e.,", "that is, "),
    ] {
        text = text.replace(from, to);
    }

    // Collapse whitespace and fix " ,"-style spacing without regex.
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space {
            let needs_space = !matches!(c, ',' | '.' | '!' | '?' | ';' | ':' | '\'')
                && !out.ends_with(|p: char| matches!(p, ' ' | '(' | '[' | '"'));
            if needs_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
        }
        out.push(c);
    }
    while out.contains("\"\"") {
        out = out.replace("\"\"", "\"");
    }
    while out.contains("''") {
        out = out.replace("''", "'");
    }
    let out = out.trim().to_string();
    if !out.is_empty()
        && !out.ends_with(|c: char| {
            matches!(
                c,
                '.' | '!' | '?' | ';' | ':' | ',' | '\'' | '"' | ')' | ']' | '}' | '…'
            )
        })
    {
        format!("{out}.")
    } else {
        out
    }
}

/// Text → wrapped `<en>…</en>` string → unicode code points → token ids.
fn encode_text(indexer: &[i64], text: &str) -> Result<Vec<i64>> {
    let body = preprocess_text(text);
    let wrapped = format!("<{LANG}>{body}</{LANG}>");
    let ids: Vec<i64> = wrapped
        .chars()
        .map(|c| {
            let v = c as usize;
            if v < indexer.len() {
                indexer[v]
            } else {
                -1
            }
        })
        .collect();
    if ids.is_empty() {
        bail!("empty text after preprocessing");
    }
    Ok(ids)
}

// ---------------------------------------------------------------------------
// Chunking (300-char sentence-aware, mirrors reference implementation)
// ---------------------------------------------------------------------------

const MAX_CHUNK_CHARS: usize = 300;
const ABBREVIATIONS: &[&str] = &[
    "Dr.", "Mr.", "Mrs.", "Ms.", "Prof.", "Sr.", "Jr.", "St.", "Ave.", "Rd.", "Blvd.", "Dept.",
    "Inc.", "Ltd.", "Co.", "Corp.", "etc.", "vs.", "i.e.", "e.g.", "Ph.D.",
];

fn chunk_text(text: &str) -> Vec<String> {
    let text = text.trim();
    if text.is_empty() {
        return Vec::new();
    }
    let mut chunks = Vec::new();
    for para in text.split("\n\n") {
        let para = para.trim();
        if para.is_empty() {
            continue;
        }
        if para.chars().count() <= MAX_CHUNK_CHARS {
            chunks.push(para.to_string());
            continue;
        }
        let mut current = String::new();
        for sentence in split_sentences(para) {
            let sentence = sentence.trim();
            if sentence.is_empty() {
                continue;
            }
            if current.chars().count() + sentence.chars().count() + 1 > MAX_CHUNK_CHARS
                && !current.is_empty()
            {
                chunks.push(std::mem::take(&mut current));
            }
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(sentence);
            // Pathological single sentence: hard-wrap on char boundary.
            while current.chars().count() > MAX_CHUNK_CHARS {
                let cut = current
                    .char_indices()
                    .nth(MAX_CHUNK_CHARS)
                    .map(|(i, _)| i)
                    .unwrap_or(current.len());
                let head: String = current.drain(..cut).collect();
                chunks.push(head.trim().to_string());
            }
        }
        if !current.trim().is_empty() {
            chunks.push(current.trim().to_string());
        }
    }
    chunks
}

fn split_sentences(text: &str) -> Vec<String> {
    // Split after . ! ? followed by whitespace, skipping known abbreviations.
    let mut out = Vec::new();
    let mut start = 0usize;
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if matches!(b, b'.' | b'!' | b'?') {
            let next_ws = i + 1 >= bytes.len() || bytes[i + 1].is_ascii_whitespace();
            if next_ws {
                let candidate = text[start..=i].trim_end();
                let is_abbrev = ABBREVIATIONS
                    .iter()
                    .any(|a| candidate.ends_with(a.trim_end_matches('.')) || candidate.ends_with(a));
                if !is_abbrev {
                    out.push(text[start..=i].to_string());
                    start = i + 1;
                }
            }
        }
        i += 1;
    }
    if start < text.len() {
        out.push(text[start..].to_string());
    }
    if out.is_empty() {
        vec![text.to_string()]
    } else {
        out
    }
}

// ---------------------------------------------------------------------------
// Engine
// ---------------------------------------------------------------------------

pub struct SupertonicEngine {
    inner: Mutex<Inner>,
    sample_rate: u32,
}

struct Inner {
    indexer: Vec<i64>,
    style: Style,
    cfg: Config,
    dp: Session,
    text_enc: Session,
    vector_est: Session,
    vocoder: Session,
}

impl SupertonicEngine {
    fn load(dir: &Path) -> Result<Self> {
        let env = ensure_ort_env(dir)?;
        let builder = |p: &Path| -> Result<Session> {
            Session::builder(&env)
                .map_err(|e| anyhow!("Session::builder: {e}"))?
                .with_intra_threads(4)
                .map_err(|e| anyhow!("with_intra_threads: {e}"))?
                .commit_from_file(p)
                .with_context(|| format!("load {}", p.display()))
        };
        let cfg: Config = serde_json::from_reader(BufReader::new(
            File::open(dir.join("tts.json")).context("open tts.json")?,
        ))
        .context("parse tts.json")?;
        let indexer: Vec<i64> = serde_json::from_reader(BufReader::new(
            File::open(dir.join("unicode_indexer.json")).context("open unicode_indexer.json")?,
        ))
        .context("parse unicode_indexer.json")?;
        let style_data: VoiceStyleData = serde_json::from_reader(BufReader::new(
            File::open(dir.join("M1.json")).context("open M1.json")?,
        ))
        .context("parse M1.json")?;
        let style = flatten_style(&style_data)?;
        let sample_rate = cfg.ae.sample_rate.max(1) as u32;

        Ok(Self {
            inner: Mutex::new(Inner {
                indexer,
                style,
                cfg,
                dp: builder(&dir.join("duration_predictor.onnx"))?,
                text_enc: builder(&dir.join("text_encoder.onnx"))?,
                vector_est: builder(&dir.join("vector_estimator.onnx"))?,
                vocoder: builder(&dir.join("vocoder.onnx"))?,
            }),
            sample_rate,
        })
    }
}

impl Inner {
    fn ids_tensor(&self, ids: &[i64]) -> Result<Tensor<i64>> {
        Tensor::from_array(([1usize, ids.len()], ids.to_vec()))
            .map_err(|e| anyhow!("text_ids tensor: {e}"))
    }

    fn mask_tensor(&self, len: usize) -> Result<Tensor<f32>> {
        Tensor::from_array(([1usize, 1usize, len], vec![1.0f32; len]))
            .map_err(|e| anyhow!("text_mask tensor: {e}"))
    }

    fn style_dp_tensor(&self) -> Result<Tensor<f32>> {
        Tensor::from_array((self.style.dp_shape, self.style.dp.clone()))
            .map_err(|e| anyhow!("style_dp tensor: {e}"))
    }

    fn style_ttl_tensor(&self) -> Result<Tensor<f32>> {
        Tensor::from_array((self.style.ttl_shape, self.style.ttl.clone()))
            .map_err(|e| anyhow!("style_ttl tensor: {e}"))
    }

    /// Synthesize one text chunk → 44.1 kHz mono f32.
    fn synth_chunk(&mut self, text: &str, cancelled: &dyn Fn() -> bool) -> Result<Vec<f32>> {
        let ids = encode_text(&self.indexer, text)?;
        let len = ids.len();
        let sample_rate = self.cfg.ae.sample_rate;

        // 1. Duration predictor. `SessionOutputs` holds the session's &mut
        // borrow until dropped, so each stage is scoped and copies data out.
        let duration = {
            let t_ids = self.ids_tensor(&ids)?;
            let t_mask = self.mask_tensor(len)?;
            let t_sdp = self.style_dp_tensor()?;
            let outputs = self.dp.run(ort::inputs![
                "text_ids" => t_ids,
                "style_dp" => t_sdp,
                "text_mask" => t_mask,
            ])?;
            let (_, dur_data) = outputs["duration"].try_extract_tensor::<f32>()?;
            dur_data.first().copied().unwrap_or(0.0) / SPEED
        };
        if duration <= 0.0 || cancelled() {
            return Ok(Vec::new());
        }

        // 2. Text encoder.
        let (emb_shape, text_emb) = {
            let t_ids = self.ids_tensor(&ids)?;
            let t_mask = self.mask_tensor(len)?;
            let t_sttl = self.style_ttl_tensor()?;
            let outputs = self.text_enc.run(ort::inputs![
                "text_ids" => t_ids,
                "style_ttl" => t_sttl,
                "text_mask" => t_mask,
            ])?;
            let (shape, data) = outputs["text_emb"].try_extract_tensor::<f32>()?;
            let dims: Vec<usize> = shape.iter().map(|d| *d as usize).collect();
            let emb_shape: [usize; 3] = [
                dims.first().copied().unwrap_or(1),
                dims.get(1).copied().unwrap_or(1),
                dims.get(2).copied().unwrap_or(1),
            ];
            (emb_shape, data.to_vec())
        };

        // 3. Noisy latent + denoise loop.
        let (xt, latent_mask, xt_shape) = sample_noisy_latent(
            duration,
            sample_rate,
            self.cfg.ae.base_chunk_size,
            self.cfg.ttl.chunk_compress_factor,
            self.cfg.ttl.latent_dim,
        );
        let total_step_arr = vec![TOTAL_STEP as f32];
        let mut xt = xt;
        for step in 0..TOTAL_STEP {
            if cancelled() {
                return Ok(Vec::new());
            }
            let t_xt = Tensor::from_array((xt_shape, xt.clone()))?;
            let t_emb = Tensor::from_array((emb_shape, text_emb.clone()))?;
            let t_sttl = self.style_ttl_tensor()?;
            let t_lm = latent_mask_tensor(&latent_mask)?;
            let t_mask = self.mask_tensor(len)?;
            let t_cur = Tensor::from_array(([1usize], vec![step as f32]))?;
            let t_tot = Tensor::from_array(([1usize], total_step_arr.clone()))?;
            xt = {
                let outputs = self.vector_est.run(ort::inputs![
                    "noisy_latent" => t_xt,
                    "text_emb" => t_emb,
                    "style_ttl" => t_sttl,
                    "latent_mask" => t_lm,
                    "text_mask" => t_mask,
                    "current_step" => t_cur,
                    "total_step" => t_tot,
                ])?;
                let (_, den_data) = outputs["denoised_latent"].try_extract_tensor::<f32>()?;
                den_data.to_vec()
            };
        }

        // 4. Vocoder.
        let t_lat = Tensor::from_array((xt_shape, xt))?;
        let mut wav: Vec<f32> = {
            let outputs = self.vocoder.run(ort::inputs!["latent" => t_lat])?;
            let (_, wav_data) = outputs["wav_tts"].try_extract_tensor::<f32>()?;
            wav_data.to_vec()
        };
        let keep = (sample_rate as f32 * duration) as usize;
        wav.truncate(keep.min(wav.len()));
        Ok(wav)
    }
}

/// Normal(0,1) samples via Box-Muller on a thread-local RNG.
fn randn(rng: &mut impl Rng) -> f32 {
    let u1: f32 = rng.random::<f32>().max(1e-7);
    let u2: f32 = rng.random();
    (-2.0 * u1.ln()).sqrt() * (2.0 * std::f32::consts::PI * u2).cos()
}

/// Sample noisy latent [1, latent_dim*compress, latent_len] + mask [1,1,len].
fn sample_noisy_latent(
    duration: f32,
    sample_rate: i32,
    base_chunk_size: i32,
    chunk_compress: i32,
    latent_dim: i32,
) -> (Vec<f32>, Vec<f32>, [usize; 3]) {
    let wav_len = (duration * sample_rate as f32) as usize;
    let chunk_size = (base_chunk_size * chunk_compress) as usize;
    let latent_len = (wav_len + chunk_size - 1) / chunk_size;
    let dim = (latent_dim * chunk_compress) as usize;

    let mut rng = rand::rng();
    let mut xt = vec![0.0f32; dim * latent_len];
    for v in xt.iter_mut() {
        *v = randn(&mut rng);
    }
    // bsz=1: latent_len derives from this duration, so the mask is all-ones.
    let mask = vec![1.0f32; latent_len];
    (xt, mask, [1, dim, latent_len])
}

fn latent_mask_tensor(mask: &[f32]) -> Result<Tensor<f32>> {
    Tensor::from_array(([1usize, 1usize, mask.len()], mask.to_vec()))
        .map_err(|e| anyhow!("latent_mask tensor: {e}"))
}

impl TtsEngine for SupertonicEngine {
    fn name(&self) -> &'static str {
        "supertonic"
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn speak_sentence(
        &self,
        text: &str,
        player: &PcmPlayer,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        let chunks = chunk_text(text);
        if chunks.is_empty() {
            return Ok(());
        }
        let mut inner = self.inner.lock();
        for (i, chunk) in chunks.iter().enumerate() {
            if i > 0 {
                // Short silence between chunks so sentences don't run together.
                let n = (SILENCE_BETWEEN_CHUNKS_SECS * self.sample_rate as f32) as usize;
                player.push(&vec![0.0f32; n], self.sample_rate);
            }
            // Pace like the Speaker does — keep <MAX_QUEUE_SECS buffered.
            while player.queued_secs() > MAX_QUEUE_SECS {
                if cancelled() {
                    return Ok(());
                }
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
            if cancelled() {
                return Ok(());
            }
            let wav = inner.synth_chunk(chunk, cancelled)?;
            if !wav.is_empty() {
                player.push(&wav, self.sample_rate);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preprocess_wraps_and_cleans() {
        let out = preprocess_text("Hello,  world! **bold**");
        assert!(out.contains("Hello"));
        assert!(!out.contains("**"));
        assert!(out.ends_with('.') || out.ends_with('!'));
    }

    #[test]
    fn chunk_text_respects_limit() {
        let long = "word ".repeat(200);
        let chunks = chunk_text(&long);
        assert!(chunks.len() > 1);
        assert!(chunks.iter().all(|c| c.chars().count() <= MAX_CHUNK_CHARS + 20));
    }

    #[test]
    fn split_sentences_skips_abbreviations() {
        let s = split_sentences("Dr. Smith left. He was late!");
        assert_eq!(s.len(), 2);
        assert!(s[0].contains("Dr. Smith"));
    }

    #[test]
    fn encode_text_produces_ids() {
        let indexer: Vec<i64> = (0..65536).collect();
        let ids = encode_text(&indexer, "Hi there.").unwrap();
        assert!(ids.len() > 5);
    }

    /// End-to-end synthesis against the real pack — ignored by default.
    /// Run: `cargo test -p buadive-voice supertonic_e2e -- --ignored --nocapture`
    /// Writes `target/supertonic_test.wav` for listening + prints latency.
    #[test]
    #[ignore = "requires the downloaded tts-pack"]
    fn supertonic_e2e() {
        let engine = SupertonicEngine::load(
            &buadive_providers::tts_pack_dir().expect("tts_pack_dir"),
        )
        .expect("load SupertonicEngine");
        let cancelled = || false;
        let t0 = std::time::Instant::now();
        let wav = {
            let mut inner = engine.inner.lock();
            inner
                .synth_chunk("The answer is thirty.", &cancelled)
                .expect("synth_chunk")
        };
        let synth_ms = t0.elapsed().as_millis();
        assert!(!wav.is_empty(), "empty wav");
        let secs = wav.len() as f32 / engine.sample_rate as f32;
        eprintln!(
            "supertonic: {:.2}s audio in {synth_ms}ms ({:.2}x realtime)",
            secs,
            secs / (synth_ms as f32 / 1000.0).max(0.001)
        );
        // Write 16-bit mono WAV for manual listening.
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/supertonic_test.wav");
        let mut f = std::fs::File::create(&path).unwrap();
        use std::io::Write;
        let data_len = (wav.len() * 2) as u32;
        f.write_all(b"RIFF").unwrap();
        f.write_all(&(36 + data_len).to_le_bytes()).unwrap();
        f.write_all(b"WAVEfmt ").unwrap();
        f.write_all(&16u32.to_le_bytes()).unwrap();
        f.write_all(&1u16.to_le_bytes()).unwrap(); // PCM
        f.write_all(&1u16.to_le_bytes()).unwrap(); // mono
        f.write_all(&engine.sample_rate.to_le_bytes()).unwrap();
        f.write_all(&(engine.sample_rate * 2).to_le_bytes()).unwrap();
        f.write_all(&2u16.to_le_bytes()).unwrap();
        f.write_all(&16u16.to_le_bytes()).unwrap();
        f.write_all(b"data").unwrap();
        f.write_all(&data_len.to_le_bytes()).unwrap();
        for s in &wav {
            let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
            f.write_all(&v.to_le_bytes()).unwrap();
        }
        eprintln!("wrote {}", path.display());
    }
}
