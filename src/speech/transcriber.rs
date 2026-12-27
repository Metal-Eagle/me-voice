//! Speech engines behind one wrapper: loads the model on first use and unloads it again
//! when idle. Whisper (whisper.cpp), Parakeet and FUTO ASR4ALL (both ONNX) are supported.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{anyhow, Result};
use transcribe_rs::onnx::parakeet::{ParakeetModel, ParakeetParams};
use transcribe_rs::onnx::Quantization;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState};

use crate::speech::asr4all::Asr4All;
use crate::speech::models::Engine;

pub const SAMPLE_RATE: usize = 16_000;

/// whisper.cpp encodes 30 s of audio into 1500 frames, i.e. 50 frames per second.
const FRAMES_PER_SECOND: f32 = 50.0;
const FULL_AUDIO_CTX: i32 = 1500;
/// Extra frames on top of the clip length (~0.24 s, plus 8-frame AVX2 lane rounding),
/// so words at the very end aren't cut off without overshooting into large quadratic
/// self-attention padding.
const AUDIO_CTX_MARGIN: i32 = 12;
/// Larger safety margin (~2.5 s) and minimum window (~7.7 s) for standard (non-ACFT) Whisper models
/// so they skip encoding 20+ seconds of trailing silence without hurting accuracy.
const NON_ACFT_AUDIO_CTX_MARGIN: i32 = 128;
const NON_ACFT_AUDIO_CTX_MIN: i32 = 384;

/// Main model plus (optionally) a small, fast one for the live preview.
const MAX_LOADED: usize = 2;

/// A loaded speech model of one of the engines.
enum Loaded {
    /// The state (work buffers) is created at load time and reused, so even the first run skips allocating it.
    Whisper(WhisperContext, WhisperState),
    Parakeet(Box<ParakeetModel>),
    Asr4All(Box<Asr4All>),
}

pub struct Transcriber {
    loaded: Vec<(PathBuf, Loaded)>,
    pub last_used: Instant,
}

pub struct Request<'a> {
    pub engine: Engine,
    pub model_path: &'a Path,
    pub language: &'a str,
    /// ACFT models can safely use a shortened audio window.
    pub acft: bool,
    /// Hint words for names and jargon (personal dictionary).
    pub prompt: &'a str,
    /// Live preview while still recording: one segment, fewer CPU threads.
    pub light: bool,
    /// Set to true to stop this transcription early (live preview when you stop talking).
    pub abort: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// CPU threads for Whisper and ASR4ALL; 0 = pick automatically. ASR4ALL uses the number
    /// from when it was loaded.
    pub threads: u32,
}

impl Transcriber {
    pub fn new() -> Self {
        whisper_rs::install_logging_hooks();
        Self { loaded: Vec::new(), last_used: Instant::now() }
    }

    pub fn is_loaded(&self) -> bool {
        !self.loaded.is_empty()
    }

    pub fn unload(&mut self) {
        self.loaded.clear();
    }

    /// Takes the loaded models out, to be freed on another thread.
    pub fn take_models(&mut self) -> impl Send + 'static {
        std::mem::take(&mut self.loaded)
    }

    /// Loads a model ahead of time (when you start talking), so the first
    /// transcription doesn't have to wait for it.
    pub fn preload(&mut self, model_path: &Path, engine: Engine, threads: u32) -> Result<()> {
        self.load(model_path, engine, threads)?;
        self.last_used = Instant::now();
        Ok(())
    }

    fn load(&mut self, model_path: &Path, engine: Engine, threads: u32) -> Result<&mut Loaded> {
        if let Some(i) = self.loaded.iter().position(|(p, _)| p == model_path) {
            return Ok(&mut self.loaded[i].1);
        }
        let started = Instant::now();
        if self.loaded.len() >= MAX_LOADED {
            self.loaded.remove(0);
        }
        let loaded = match engine {
            Engine::Whisper => {
                let ctx = load_whisper(model_path)?;
                let state = ctx.create_state().map_err(|e| anyhow!("creating state: {e}"))?;
                Loaded::Whisper(ctx, state)
            }
            Engine::Parakeet => {
                let model = ParakeetModel::load(model_path, &Quantization::Int8)
                    .map_err(|e| anyhow!("loading model {}: {e}", model_path.display()))?;
                Loaded::Parakeet(Box::new(model))
            }
            Engine::Asr4All => {
                let model = Asr4All::load(model_path, asr4all_threads(threads))
                    .map_err(|e| anyhow!("loading model {}: {e:#}", model_path.display()))?;
                Loaded::Asr4All(Box::new(model))
            }
        };
        crate::app::log::write(&format!(
            "loaded {} in {:.2} s",
            model_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            started.elapsed().as_secs_f32()
        ));
        self.loaded.push((model_path.to_path_buf(), loaded));
        Ok(&mut self.loaded.last_mut().unwrap().1)
    }

    /// Transcribes 16 kHz mono samples.
    pub fn transcribe(&mut self, samples: &[f32], req: &Request) -> Result<String> {
        self.last_used = Instant::now();
        // A live preview that was overtaken (you stopped talking) skips its turn,
        // so the final transcription never waits behind it.
        if req.abort.as_ref().is_some_and(|a| a.load(std::sync::atomic::Ordering::Relaxed)) {
            return Ok(String::new());
        }
        let loaded = self.load(req.model_path, req.engine, req.threads)?;
        let text = match loaded {
            Loaded::Whisper(_ctx, state) => whisper_text(state, samples, req)?,
            Loaded::Parakeet(model) => parakeet_text(model, samples)?,
            Loaded::Asr4All(model) => {
                let stop = || req.abort.as_ref().is_some_and(|a| a.load(std::sync::atomic::Ordering::Relaxed));
                model.transcribe(samples, stop).map_err(|e| anyhow!("transcribing: {e:#}"))?
            }
        };
        self.last_used = Instant::now();
        Ok(text.trim().to_string())
    }
}

fn load_whisper(model_path: &Path) -> Result<WhisperContext> {
    let mut ctx_params = WhisperContextParameters::default();
    // Use GPU automatically when built with a GPU backend (Metal on macOS, Vulkan on Windows);
    // ME_VOICE_GPU=0 forces CPU (testing).
    let gpu = gpu_device();
    let use_gpu = env_flag("ME_VOICE_GPU", gpu.is_some());
    ctx_params.use_gpu(use_gpu);
    ctx_params.gpu_device(gpu.as_ref().map_or(0, |(index, _)| *index));
    crate::app::log::write(&match (&gpu, use_gpu) {
        (Some((_, name)), true) => format!("speech engine on the GPU ({name})"),
        _ => "speech engine on the CPU".to_string(),
    });
    // Flash attention: slower on the CPU (1.53 s vs 1.27 s for 20 s of speech), faster on the
    // GPU (large-v3-turbo, 25 s of speech: 0.30 s vs 0.44 s), so only on with the GPU.
    // ME_VOICE_FLASH=0/1 overrides it (testing).
    ctx_params.flash_attn(flash_attention());
    WhisperContext::new_with_params(model_path, ctx_params).map_err(|e| anyhow!("loading model {}: {e}", model_path.display()))
}

fn flash_attention() -> bool {
    env_flag("ME_VOICE_FLASH", env_flag("ME_VOICE_GPU", gpu_device().is_some()))
}

/// With flash attention whisper.cpp reads the encoded audio in blocks of 256 frames, without
/// masking what lies past the end of the clip: a short clip then also "hears" the end of the
/// clip before it. Whole blocks leave nothing past the end.
fn whole_blocks(audio_ctx: i32, flash: bool) -> i32 {
    if flash { ((audio_ctx + 255) / 256 * 256).min(FULL_AUDIO_CTX) } else { audio_ctx }
}

fn whisper_text(state: &mut WhisperState, samples: &[f32], req: &Request) -> Result<String> {
    // Whisper needs at least one second of audio; pad short clips with silence, zero-copy otherwise.
    let audio: Cow<'_, [f32]> = if samples.len() < SAMPLE_RATE {
        let mut padded = Vec::with_capacity(SAMPLE_RATE + SAMPLE_RATE / 10);
        padded.extend_from_slice(samples);
        padded.resize(SAMPLE_RATE + SAMPLE_RATE / 10, 0.0);
        Cow::Owned(padded)
    } else {
        Cow::Borrowed(samples)
    };

    let seconds = audio.len() as f32 / SAMPLE_RATE as f32;
    let threads = if req.light {
        (thread_count(req.threads) / 2).clamp(1, 4)
    } else {
        thread_count(req.threads)
    };

    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_n_threads(threads);
    params.set_n_max_text_ctx(if req.prompt.is_empty() { 0 } else { 64 });
    // The preview only needs the running text, not segment boundaries.
    params.set_single_segment(req.light);
    params.set_language(if req.language == "auto" { None } else { Some(req.language) });
    params.set_no_context(true);
    params.set_no_timestamps(true);
    params.set_suppress_blank(true);
    params.set_suppress_nst(true);
    // Cap tokens proportionally to clip length so noisy/silent audio can never trigger a
    // runaway 224-token hallucination loop (which costs seconds on slow CPUs).
    params.set_max_tokens(((seconds * 12.0).ceil() as i32).clamp(32, 224));
    // No temperature fallback: by default Whisper decodes the same audio up to five more
    // times when it's unsure. That costs seconds and causes repeated/stumbling words.
    // ME_VOICE_FALLBACK=1 turns it back on (testing).
    if !env_flag("ME_VOICE_FALLBACK", false) {
        params.set_temperature_inc(0.0);
    }
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    if !req.prompt.is_empty() {
        params.set_initial_prompt(req.prompt);
    }
    // Raw abort callback: unlike whisper-rs 0.16's buggy `set_abort_callback_safe`, this
    // passes a direct pointer to our AtomicBool (kept alive in `req.abort` for the duration
    // of `state.full`), letting a stale live preview stop immediately when you finish talking.
    if let Some(abort) = &req.abort {
        unsafe extern "C" fn abort_cb(user_data: *mut std::ffi::c_void) -> bool {
            if user_data.is_null() {
                return false;
            }
            unsafe { (*(user_data as *const std::sync::atomic::AtomicBool)).load(std::sync::atomic::Ordering::Relaxed) }
        }
        unsafe {
            params.set_abort_callback(Some(abort_cb));
            params.set_abort_callback_user_data(std::sync::Arc::as_ptr(abort) as *mut std::ffi::c_void);
        }
    }
    let audio_ctx = if let Some(override_ctx) = std::env::var("ME_VOICE_AUDIO_CTX").ok().and_then(|v| v.parse::<i32>().ok()) {
        override_ctx.clamp(0, FULL_AUDIO_CTX)
    } else if req.acft {
        whole_blocks(audio_ctx_for(audio.len()), flash_attention())
    } else {
        whole_blocks(audio_ctx_for_standard(audio.len()), flash_attention())
    };
    if audio_ctx > 0 && audio_ctx < FULL_AUDIO_CTX {
        params.set_audio_ctx(audio_ctx);
    }

    match state.full(params, &audio) {
        Ok(_) => {}
        // Aborted intentionally when the user stopped talking or a chunk took over.
        Err(_) if req.abort.as_ref().is_some_and(|a| a.load(std::sync::atomic::Ordering::Relaxed)) => {
            return Ok(String::new());
        }
        Err(e) => return Err(anyhow!("transcribing: {e}")),
    }

    let mut text = String::new();
    for segment in state.as_iter() {
        text.push_str(&segment.to_str_lossy().map_err(|e| anyhow!("{e}"))?);
    }
    Ok(text)
}

/// Parakeet detects the language itself, so no language is passed.
fn parakeet_text(model: &mut ParakeetModel, samples: &[f32]) -> Result<String> {
    let params = ParakeetParams { language: None, timestamp_granularity: None };
    let result = model.transcribe_with(samples, &params).map_err(|e| anyhow!("transcribing: {e}"))?;
    Ok(result.text)
}

/// Number of encoder frames for an ACFT clip of `n_samples`, rounded up to an 8-frame
/// AVX2-friendly multiple and capped at the full 30 s window.
pub fn audio_ctx_for(n_samples: usize) -> i32 {
    let seconds = n_samples as f32 / SAMPLE_RATE as f32;
    let raw = (seconds * FRAMES_PER_SECOND).ceil() as i32 + AUDIO_CTX_MARGIN;
    (((raw + 7) / 8) * 8).min(FULL_AUDIO_CTX)
}

/// Safe shortened encoder window for standard (non-ACFT) Whisper models such as large-v3-turbo:
/// keeps a generous margin and minimum floor so short clips don't encode 20+ s of silence.
pub fn audio_ctx_for_standard(n_samples: usize) -> i32 {
    let seconds = n_samples as f32 / SAMPLE_RATE as f32;
    let raw = ((seconds * FRAMES_PER_SECOND).ceil() as i32 + NON_ACFT_AUDIO_CTX_MARGIN).max(NON_ACFT_AUDIO_CTX_MIN);
    // Round up to a multiple of 64 for SIMD-friendly attention dimensions.
    (((raw + 63) / 64) * 64).min(FULL_AUDIO_CTX)
}

/// The GPU Whisper should use, counted the way whisper.cpp counts them (built-in and separate
/// GPUs together), and its name; `None` means the CPU. Only a separate (discrete) GPU is
/// used, or Apple's GPU through Metal, which counts as one: through Vulkan a built-in GPU was
/// far slower than the CPU (Intel Arc 140T: 37 s instead of 3 s for 25 s of speech).
/// `ME_VOICE_GPU_DEVICE` picks one by number (testing).
fn gpu_device() -> Option<(i32, String)> {
    // ggml's device registry, linked in through whisper.cpp; whisper-rs doesn't expose it.
    unsafe extern "C" {
        fn ggml_backend_dev_count() -> usize;
        fn ggml_backend_dev_get(index: usize) -> *mut std::ffi::c_void;
        fn ggml_backend_dev_type(device: *mut std::ffi::c_void) -> std::ffi::c_int;
        fn ggml_backend_dev_description(device: *mut std::ffi::c_void) -> *const std::ffi::c_char;
    }
    const GPU: std::ffi::c_int = 1;
    const IGPU: std::ffi::c_int = 2;
    let wanted = std::env::var("ME_VOICE_GPU_DEVICE").ok().and_then(|v| v.parse::<i32>().ok());
    let mut index = 0;
    unsafe {
        for i in 0..ggml_backend_dev_count() {
            let device = ggml_backend_dev_get(i);
            let kind = ggml_backend_dev_type(device);
            if kind != GPU && kind != IGPU {
                continue;
            }
            if wanted.map_or(kind == GPU, |n| n == index) {
                let description = ggml_backend_dev_description(device);
                let name = if description.is_null() {
                    String::new()
                } else {
                    std::ffi::CStr::from_ptr(description).to_string_lossy().into_owned()
                };
                return Some((index, name));
            }
            index += 1;
        }
    }
    None
}

/// Windows GPU builds delay-load vulkan-1.dll (see scripts/build.ps1), so me-voice still
/// starts on a PC without a Vulkan driver. But whisper.cpp asks Vulkan for its GPUs the first
/// time it runs, and a missing DLL would then crash the app. These loader hooks answer
/// instead with a stand-in Vulkan that reports version 1.0: whisper.cpp needs 1.2, so it
/// skips the GPU and uses the CPU. `ME_VOICE_NO_VULKAN=1` takes this path on purpose (testing).
#[cfg(all(windows, feature = "vulkan"))]
#[allow(non_upper_case_globals)]
mod no_vulkan {
    use std::ffi::{c_char, c_void, CStr};
    use std::ptr::null;

    /// `DelayLoadInfo` from delayimp.h.
    #[repr(C)]
    struct DelayLoadInfo {
        cb: u32,
        pidd: *const c_void,
        ppfn: *mut *const c_void,
        sz_dll: *const c_char,
        import_by_name: i32,
        proc_name: *const c_char,
        hmod_cur: *mut c_void,
        pfn_cur: *const c_void,
        last_error: u32,
    }

    type Hook = unsafe extern "system" fn(u32, *const DelayLoadInfo) -> *const c_void;

    const DLI_NOTE_PRE_LOAD_LIBRARY: u32 = 1;
    const DLI_FAIL_LOAD_LIB: u32 = 3;
    const DLI_FAIL_GET_PROC: u32 = 4;

    #[unsafe(no_mangle)]
    #[used]
    static __pfnDliFailureHook2: Hook = failure;
    #[unsafe(no_mangle)]
    #[used]
    static __pfnDliNotifyHook2: Hook = notify;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *const c_void;
    }

    unsafe fn is_vulkan(info: *const DelayLoadInfo) -> bool {
        unsafe {
            !info.is_null()
                && !(*info).sz_dll.is_null()
                && CStr::from_ptr((*info).sz_dll).to_bytes().eq_ignore_ascii_case(b"vulkan-1.dll")
        }
    }

    /// Testing: pretend vulkan-1.dll is missing by handing the loader our own exe instead,
    /// which doesn't export any Vulkan function.
    unsafe extern "system" fn notify(note: u32, info: *const DelayLoadInfo) -> *const c_void {
        if note == DLI_NOTE_PRE_LOAD_LIBRARY && unsafe { is_vulkan(info) } && std::env::var_os("ME_VOICE_NO_VULKAN").is_some() {
            return unsafe { GetModuleHandleW(null()) };
        }
        null()
    }

    /// vulkan-1.dll didn't load: use our exe as its stand-in, then hand out the stand-in
    /// `vkGetInstanceProcAddr` when the loader can't find it there.
    unsafe extern "system" fn failure(note: u32, info: *const DelayLoadInfo) -> *const c_void {
        unsafe {
            if !is_vulkan(info) {
                return null();
            }
            match note {
                DLI_FAIL_LOAD_LIB => GetModuleHandleW(null()),
                DLI_FAIL_GET_PROC
                    if (*info).import_by_name != 0
                        && !(*info).proc_name.is_null()
                        && CStr::from_ptr((*info).proc_name).to_bytes() == b"vkGetInstanceProcAddr" =>
                {
                    get_instance_proc_addr as *const c_void
                }
                _ => null(),
            }
        }
    }

    /// Knows only `vkEnumerateInstanceVersion`, which is all whisper.cpp asks before giving up.
    unsafe extern "system" fn get_instance_proc_addr(_instance: *const c_void, name: *const c_char) -> *const c_void {
        if !name.is_null() && unsafe { CStr::from_ptr(name) }.to_bytes() == b"vkEnumerateInstanceVersion" {
            enumerate_instance_version as *const c_void
        } else {
            null()
        }
    }

    unsafe extern "system" fn enumerate_instance_version(version: *mut u32) -> i32 {
        if !version.is_null() {
            unsafe { *version = 1 << 22 }; // VK_API_VERSION_1_0
        }
        0 // VK_SUCCESS
    }
}

/// Reads an on/off switch from the environment (for speed testing); `default` otherwise.
fn env_flag(name: &str, default: bool) -> bool {
    match std::env::var(name).as_deref() {
        Ok("0") => false,
        Ok("1") => true,
        _ => default,
    }
}

/// Whisper splits work evenly over its threads and waits for the slowest one, so on
/// CPUs with hyperthreading or slow efficiency cores more threads can be much slower.
/// `setting` (0 = auto) comes from the settings; `ME_VOICE_THREADS` overrides both (testing).
pub fn thread_count(setting: u32) -> i32 {
    if let Some(n) = std::env::var("ME_VOICE_THREADS").ok().and_then(|v| v.parse::<i32>().ok()) {
        return n.max(1);
    }
    if setting > 0 {
        return setting as i32;
    }
    let logical = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    auto_threads_for(logical, physical_cores()) as i32
}

/// ASR4ALL is small: more than four threads hardly helped, so automatic stops there.
fn asr4all_threads(setting: u32) -> usize {
    let threads = thread_count(setting) as usize;
    if setting == 0 { threads.min(4) } else { threads }
}

/// Picks thread count from physical cores when known (avoiding hyperthreads and slow LP-E
/// cores on high-core hybrid CPUs), or falls back to half the logical cores.
fn auto_threads_for(logical: usize, physical: Option<usize>) -> usize {
    match physical {
        // High-core non-HT hybrid CPUs (e.g. 16 physical cores = P + E + LP-E) peak around 10 threads.
        Some(p) if p > 8 => (p * 5 / 8).clamp(8, 10),
        Some(p) if p > 0 => p.min(8),
        _ => auto_threads(logical),
    }
}

/// About the number of physical cores: half the logical ones (hyperthreading), at least
/// two where there are two, at most eight.
fn auto_threads(logical: usize) -> usize {
    (logical / 2).max(logical.min(2)).min(8)
}

#[cfg(target_os = "windows")]
fn physical_cores() -> Option<usize> {
    use std::sync::OnceLock;
    use windows_sys::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, RelationProcessorCore, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };
    static CORES: OnceLock<Option<usize>> = OnceLock::new();
    *CORES.get_or_init(|| unsafe {
        let mut len = 0u32;
        GetLogicalProcessorInformationEx(RelationProcessorCore, std::ptr::null_mut(), &mut len);
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        if GetLogicalProcessorInformationEx(RelationProcessorCore, buf.as_mut_ptr().cast(), &mut len) == 0 {
            return None;
        }
        let mut classes = Vec::new();
        let mut offset = 0usize;
        while offset < len as usize {
            let info = &*(buf.as_ptr().add(offset) as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX);
            if info.Size == 0 {
                break;
            }
            classes.push(info.Anonymous.Processor.EfficiencyClass);
            offset += info.Size as usize;
        }
        if classes.is_empty() {
            return None;
        }
        // On 3-tier hybrid CPUs (P + E + LP-E cores, e.g. Intel Core Ultra), exclude the
        // slowest LP-E tier so ggml's barrier never stalls waiting for a tiny LP-E core.
        let min_class = *classes.iter().min().unwrap();
        let max_class = *classes.iter().max().unwrap();
        if max_class >= min_class + 2 {
            let fast = classes.iter().filter(|&&c| c > min_class).count();
            if fast > 0 {
                return Some(fast);
            }
        }
        Some(classes.len())
    })
}

#[cfg(not(target_os = "windows"))]
fn physical_cores() -> Option<usize> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_threads_follow_physical_cores() {
        assert_eq!(auto_threads(1), 1);
        assert_eq!(auto_threads(2), 2);
        assert_eq!(auto_threads(4), 2);
        assert_eq!(auto_threads(8), 4);
        assert_eq!(auto_threads(12), 6);
        assert_eq!(auto_threads(32), 8);
        assert_eq!(auto_threads_for(16, Some(8)), 8);
        assert_eq!(auto_threads_for(16, Some(16)), 10);
    }

    #[test]
    fn acft_audio_ctx_is_simd_aligned() {
        assert_eq!(audio_ctx_for(SAMPLE_RATE * 1), 64);
        assert_eq!(audio_ctx_for(SAMPLE_RATE * 6), 312);
        assert_eq!(audio_ctx_for(SAMPLE_RATE * 30), FULL_AUDIO_CTX);
    }

    #[test]
    fn standard_audio_ctx_is_bounded_and_aligned() {
        assert_eq!(audio_ctx_for_standard(SAMPLE_RATE * 2), 384);
        assert_eq!(audio_ctx_for_standard(SAMPLE_RATE * 6), 448);
        assert_eq!(audio_ctx_for_standard(SAMPLE_RATE * 30), FULL_AUDIO_CTX);
    }

    #[test]
    fn flash_attention_gets_whole_blocks() {
        assert_eq!(whole_blocks(audio_ctx_for(SAMPLE_RATE), true), 256);
        assert_eq!(whole_blocks(256, true), 256);
        assert_eq!(whole_blocks(312, true), 512);
        assert_eq!(whole_blocks(1400, true), FULL_AUDIO_CTX);
        assert_eq!(whole_blocks(64, false), 64);
    }
}
