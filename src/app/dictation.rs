//! One dictation from recording to text, on the worker thread: transcribe with the
//! screen context, split off a voice command and let the AI polish the result.

use super::*;

/// A finished dictation from the worker thread.
pub(super) struct Dictation {
    pub(super) text: String,
    /// Voice command said at the end, already cut from `text`.
    pub(super) command: Option<cleanup::VoiceCommand>,
}

pub fn transcribe(
    settings: &Settings,
    transcriber: &Mutex<Transcriber>,
    samples: &[f32],
    light: bool,
    abort: Option<Arc<std::sync::atomic::AtomicBool>>,
) -> Result<String> {
    transcribe_with(settings, transcriber, samples, light, abort, "")
}

/// The model for a run: the small preview model for live text (when it's downloaded and
/// knows the language), or the smallest downloaded compatible model, falling back to main.
pub(super) fn pick_model(settings: &Settings, light: bool) -> Result<models::Model> {
    let main = models::find(&settings.model_id).ok_or_else(|| anyhow!("unknown model {}", settings.model_id))?;
    if !light {
        return Ok(main);
    }
    // Only when it knows the chosen language: an English-only preview would show
    // English nonsense while you speak Dutch.
    let speaks = |m: &models::Model| speaks(m, &settings.language);
    if let Some(chosen) = models::find(&settings.preview_model_id).filter(|m| m.is_downloaded() && speaks(m)) {
        return Ok(chosen);
    }
    // If the configured preview model isn't downloaded, automatically pick the smallest
    // downloaded compatible model so live preview stays fast instead of running a huge main model.
    let main_size = main.size_mb.unwrap_or(u64::MAX);
    let fastest = models::list()
        .into_iter()
        .filter(|m| m.id != main.id && m.is_downloaded() && speaks(m))
        .filter(|m| m.size_mb.unwrap_or(u64::MAX) < main_size)
        .min_by_key(|m| m.size_mb.unwrap_or(u64::MAX));
    Ok(fastest.unwrap_or(main))
}

fn speaks(model: &models::Model, language: &str) -> bool {
    model.languages.iter().any(|l| l == language)
}

/// The model for the Lab's "try again": the chosen one, or else the largest downloaded model
/// that knows the language and is larger than the one that was used.
pub(super) fn better_model(used: &Settings, chosen: &str) -> Option<models::Model> {
    better_of(models::list().into_iter().filter(|m| m.is_downloaded()).collect(), used, chosen)
}

fn better_of(downloaded: Vec<models::Model>, used: &Settings, chosen: &str) -> Option<models::Model> {
    let size = |m: &models::Model| m.size_mb.unwrap_or(0);
    let used_size = models::find(&used.model_id).map_or(0, |m| size(&m));
    let usable: Vec<models::Model> = downloaded.into_iter().filter(|m| m.id != used.model_id && speaks(m, &used.language)).collect();
    if let Some(m) = usable.iter().find(|m| m.id == chosen) {
        return Some(m.clone());
    }
    usable.into_iter().filter(|m| size(m) > used_size).max_by_key(size)
}

/// Like `transcribe`, with `hints` (names from the screen) put before the dictionary
/// words in the model's prompt.
pub(super) fn transcribe_with(
    settings: &Settings,
    transcriber: &Mutex<Transcriber>,
    samples: &[f32],
    light: bool,
    abort: Option<Arc<std::sync::atomic::AtomicBool>>,
    hints: &str,
) -> Result<String> {
    let raw = raw_text(settings, transcriber, samples, light, abort, hints)?;
    Ok(clean_text(&raw, settings))
}

/// Applies the cleanup (fillers, formatting, snippets, commands) to raw model output.
pub(super) fn clean_text(raw: &str, settings: &Settings) -> String {
    // Small files, read fresh each time so edits apply without a restart.
    cleanup::clean(raw, settings, &cleanup::load_dictionary(), &cleanup::load_snippets(), &cleanup::load_commands())
}

/// The model's text before cleanup. `hints` go before the dictionary words in the prompt.
pub(super) fn raw_text(
    settings: &Settings,
    transcriber: &Mutex<Transcriber>,
    samples: &[f32],
    light: bool,
    abort: Option<Arc<std::sync::atomic::AtomicBool>>,
    hints: &str,
) -> Result<String> {
    let model = pick_model(settings, light)?;
    let natural = settings.lab.weak_mic.then(|| crate::speech::weak_mic::without_silence(samples));
    let samples = natural.as_deref().unwrap_or(samples);
    if samples.is_empty() {
        return Ok(String::new());
    }
    let boosted = settings.lab.quiet_voice.then(|| audio::boost_quiet(samples));
    let samples = boosted.as_deref().unwrap_or(samples);
    let words = cleanup::load_dictionary().prompt();
    let prompt = join_prompt(&[hints, &words]);
    // English-only models always transcribe as English, whatever the language setting says.
    let language = if model.languages.iter().all(|l| l.as_str() == "en") { "en" } else { settings.language.as_str() };
    let waiting = Instant::now();
    let mut t = transcriber.lock().unwrap();
    let waited = waiting.elapsed();
    if !light && waited > Duration::from_millis(50) {
        log::write(&format!("waited {:.2} s for the speech engine", waited.as_secs_f32()));
    }
    t.transcribe(
        samples,
        &Request {
            engine: model.engine,
            model_path: &model.path(),
            language,
            acft: model.acft,
            prompt: &prompt,
            light,
            abort,
            threads: settings.threads,
        },
    )
}

/// Joins the non-empty prompt parts with ", ".
pub(super) fn join_prompt(parts: &[&str]) -> String {
    parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(", ")
}

/// The last `n` characters of `text`.
pub(super) fn tail_chars(text: &str, n: usize) -> String {
    let count = text.chars().count();
    text.chars().skip(count.saturating_sub(n)).collect()
}

/// The prompt for the next piece: names from the screen and the end of the text before it.
pub(super) fn piece_prompt(hints: &str, before: &[String]) -> String {
    let before: Vec<&str> = before.iter().map(String::as_str).filter(|t| !t.is_empty()).collect();
    join_prompt(&[hints, &tail_chars(&before.join(" "), CHUNK_PROMPT_CHARS)])
}

/// The audio since the last piece, transcribed during a short pause because you may be about to
/// stop. Only used when nothing was said after it: then the trimmed audio is exactly the same,
/// and so is the text. Dropping it stops the work (Whisper) or lets it finish unused (Parakeet).
pub(super) struct Early {
    audio: Arc<Vec<f32>>,
    prompt: String,
    /// 16 kHz sample where the speech ended.
    pub(super) speech_end: usize,
    abort: Arc<std::sync::atomic::AtomicBool>,
    job: Option<std::thread::JoinHandle<Result<String>>>,
}

impl Early {
    pub(super) fn start(settings: Settings, transcriber: Arc<Mutex<Transcriber>>, audio: Vec<f32>, prompt: String, speech_end: usize) -> Self {
        let audio = Arc::new(audio);
        let abort = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let job = {
            let (audio, prompt, abort) = (audio.clone(), prompt.clone(), abort.clone());
            std::thread::spawn(move || raw_text(&settings, &transcriber, &audio, false, Some(abort), &prompt))
        };
        Self { audio, prompt, speech_end, abort, job: Some(job) }
    }

    pub(super) fn is_running(&self) -> bool {
        self.job.as_ref().is_some_and(|j| !j.is_finished())
    }

    /// The text when it was made from exactly this audio and prompt (waits for it if needed).
    fn text_for(mut self, audio: &[f32], prompt: &str) -> Option<String> {
        if self.audio.as_slice() != audio || self.prompt != prompt {
            return None;
        }
        self.job.take()?.join().ok()?.ok()
    }
}

impl Drop for Early {
    fn drop(&mut self) {
        self.abort.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// `raw_text` with the main model, or the text that was already made early from the same audio.
pub(super) fn piece_text(settings: &Settings, transcriber: &Mutex<Transcriber>, audio: &[f32], prompt: &str, early: Option<Early>) -> Result<String> {
    match early.and_then(|e| e.text_for(audio, prompt)) {
        Some(text) => Ok(text),
        None => raw_text(settings, transcriber, audio, false, None, prompt),
    }
}

/// Most characters of screen context: in Whisper's prompt (it only reads about 224 tokens),
/// and in the AI prompt.
pub(super) const HINT_CHARS: usize = 200;
pub(super) const AI_CONTEXT_CHARS: usize = 3000;
/// Shortest dictation worth sending to the AI.
pub(super) const MIN_POLISH_WORDS: u32 = 4;

/// Starts reading the screen context on its own thread, when the settings ask for it.
pub(super) fn start_context(settings: &Settings) -> Option<std::sync::mpsc::Receiver<Context>> {
    if settings.context == ContextLevel::Off && !settings.context_clipboard {
        return None;
    }
    let (level, clipboard) = (settings.context, settings.context_clipboard);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(crate::text::context::capture(level, clipboard));
    });
    Some(rx)
}

/// The final pass of a dictation, on the worker thread: transcribe with the screen
/// context, split off a voice command and let the AI polish the text. In Command Mode
/// the spoken instruction is applied to the selected text instead.
pub(super) fn finish(
    settings: &Settings,
    transcriber: &Mutex<Transcriber>,
    pieces: &[String],
    tail: &[f32],
    early: Option<Early>,
    command_mode: bool,
    context: Option<std::sync::mpsc::Receiver<Context>>,
    warm: crate::text::polish::Warm,
    proxy: &EventLoopProxy<UserEvent>,
) -> Result<Dictation> {
    // Copied now, after the shortcut is let go, so the Ctrl+C isn't mixed with held keys.
    let selection = if command_mode { insert::copy_selection()? } else { String::new() };
    let waiting = Instant::now();
    let context = context.and_then(|rx| rx.recv_timeout(Duration::from_millis(500)).ok()).unwrap_or_default();
    if waiting.elapsed() > Duration::from_millis(50) {
        log::write(&format!("waited {:.2} s for the screen context", waiting.elapsed().as_secs_f32()));
    }
    // The pieces done while talking, then the rest (with the text before it as a prompt).
    let mut raw: Vec<String> = pieces.iter().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
    if !tail.is_empty() {
        let prompt = piece_prompt(&context.keywords(HINT_CHARS), &raw);
        let started = Instant::now();
        let last = match piece_text(settings, transcriber, tail, &prompt, early) {
            Ok(text) => text,
            // Never lose what was already transcribed while talking.
            Err(e) if !raw.is_empty() => {
                log::write(&format!("the last piece failed, using the text before it: {e}"));
                String::new()
            }
            Err(e) => return Err(e),
        };
        log::write(&format!(
            "transcribed the last {:.1} s in {:.2} s",
            tail.len() as f32 / SAMPLE_RATE as f32,
            started.elapsed().as_secs_f32()
        ));
        raw.push(last.trim().to_string());
    }
    let text = clean_text(&raw.join(" "), settings);
    let to_claude = settings.ai_provider == AiProvider::ClaudeCli;
    let ai_context = if to_claude && !settings.context_to_claude { String::new() } else { context.for_ai(AI_CONTEXT_CHARS) };

    if command_mode {
        if text.trim().is_empty() {
            return Ok(Dictation { text, command: None });
        }
        let _ = proxy.send_event(UserEvent::Polishing);
        let answer = crate::text::polish::command(settings, &selection, &text, &ai_context, warm)?;
        return Ok(Dictation { text: answer, command: None });
    }

    let (command, mut text) = match cleanup::voice_command(&text, settings) {
        Some((command, rest)) => (Some(command), rest),
        None => (None, text),
    };
    let format = (settings.lab.say_format && settings.ai_provider != AiProvider::Off)
        .then(|| crate::text::lab::spoken_format(&text))
        .flatten();
    if let Some((rest, _)) = &format {
        text = rest.clone();
    }
    if settings.lab.code_words {
        text = crate::text::lab::code_words(&text);
    }
    if let Some((_, instruction)) = format {
        let _ = proxy.send_event(UserEvent::Polishing);
        // The warmed-up AI was started for polishing, so this one starts fresh.
        drop(warm);
        match crate::text::polish::command(settings, &text, instruction, &ai_context, crate::text::polish::Warm::none()) {
            Ok(formatted) => text = formatted,
            Err(e) => {
                log::write(&format!("say the format: {e}"));
                notify("Couldn't format the text", "The AI didn't answer in time or gave an error, so your own words were used.");
            }
        }
    } else if wants_polish(settings, &text, command) {
        let _ = proxy.send_event(UserEvent::Polishing);
        let started = Instant::now();
        match crate::text::polish::polish(settings, &text, &settings.ai_style, &ai_context, warm) {
            Ok(polished) => {
                log::write(&format!("polished in {:.2} s", started.elapsed().as_secs_f32()));
                text = polished;
            }
            // Never lose a dictation: paste it as it is.
            Err(e) => log::write(&format!("polish: {e}")),
        }
    }
    Ok(Dictation { text, command })
}

/// Whether this dictation goes to the AI: long enough, not "scratch that" and not a snippet.
pub(super) fn wants_polish(settings: &Settings, text: &str, command: Option<cleanup::VoiceCommand>) -> bool {
    settings.ai_provider != AiProvider::Off
        && settings.ai_polish
        // Low-power mode: a local AI model is the slowest step on a weak computer.
        && !settings.low_power
        && command != Some(cleanup::VoiceCommand::Scratch)
        && crate::text::history::count_words(text) >= MIN_POLISH_WORDS
        && !cleanup::load_snippets().values().any(|v| v == text)
}

/// Drops one full stop at the end ("done." becomes "done"); an ellipsis ("...") stays.
pub(super) fn drop_final_period(text: &str) -> String {
    match text.trim_end().strip_suffix('.') {
        Some(rest) if !rest.ends_with('.') => rest.to_string(),
        _ => text.to_string(),
    }
}

/// Unloads the models on their own thread: the lock is held for as long as a transcription
/// or a model load runs, and the event loop must never wait for that.
pub(super) fn unload_models(transcriber: &Arc<Mutex<Transcriber>>) {
    let transcriber = transcriber.clone();
    std::thread::spawn(move || transcriber.lock().unwrap().unload());
}

/// When the loaded models have been idle for `keep`. `None` when nothing is loaded. A busy
/// speech engine isn't waited for: it is looked at again a second later.
pub(super) fn idle_deadline(transcriber: &Mutex<Transcriber>, keep: Duration) -> Option<Instant> {
    match transcriber.try_lock() {
        Ok(t) => t.is_loaded().then(|| t.last_used + keep),
        Err(_) => Some(Instant::now() + Duration::from_secs(1)),
    }
}

/// The recent T3 Code threads and projects. Dictating inside T3 Code (`in_t3`): the thread
/// shown there is picked already (added to the list when it isn't one of the recent ones).
/// From another program nothing is picked until a number key, nor when T3's window won't say
/// which thread it shows.
/// With `selection` also the text selected in the window in front.
pub(super) fn look_up_t3(in_t3: bool, selection: bool) -> T3Lookup {
    // On its own thread: a program that is slow to answer may not hold up the threads.
    let selected = selection.then(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(crate::text::context::selected_text()));
        rx
    });
    // Asked first: it reads the window in front, which may change.
    let id = in_t3.then(apps::shown_thread).flatten();
    let (mut threads, projects) = apps::recent();
    let shown = id.as_ref().and_then(|id| {
        threads.iter().position(|t| t.id == *id).or_else(|| {
            threads.insert(0, apps::thread(id)?);
            threads.truncate(apps::RECENT_THREADS);
            Some(0)
        })
    });
    match &id {
        Some(id) => log::write(&format!("T3 shows thread {id}: {}", if shown.is_some() { "picked" } else { "unknown" })),
        None if in_t3 => log::write("T3 thread shown: unknown"),
        None => {}
    }
    let places = apps::places();
    let selection = selected.and_then(|rx| rx.recv_timeout(Duration::from_secs(1)).ok()).unwrap_or_default();
    T3Lookup { threads, projects, shown, places, selection }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn try_again_picks_a_larger_model_for_the_language() {
        let model = |id: &str, size: u64, lang: &str| models::Model {
            size_mb: Some(size),
            id: id.into(),
            languages: vec![lang.into()],
            ..models::list()[0].clone()
        };
        let all = || vec![model("tiny", 1, "nl"), model("big", 50_000, "nl"), model("bigger", 60_000, "nl"), model("english", 90_000, "en")];
        let used = Settings { language: "nl".into(), ..Default::default() };
        let id = |m: Option<models::Model>| m.map(|m| m.id);
        assert_eq!(id(better_of(all(), &used, "")), Some("bigger".into()));
        assert_eq!(id(better_of(all(), &used, "big")), Some("big".into()));
        assert_eq!(id(better_of(all(), &used, "english")), Some("bigger".into()));
        assert_eq!(id(better_of(vec![model("tiny", 1, "nl")], &used, "")), None);
    }

    #[test]
    fn early_text_is_only_used_for_the_same_audio_and_prompt() {
        let early = || Early {
            audio: Arc::new(vec![0.1, 0.2]),
            prompt: "Anna".into(),
            speech_end: 2,
            abort: Default::default(),
            job: Some(std::thread::spawn(|| Ok("hello".into()))),
        };
        assert_eq!(early().text_for(&[0.1, 0.2], "Anna").as_deref(), Some("hello"));
        assert_eq!(early().text_for(&[0.1, 0.2, 0.3], "Anna"), None);
        assert_eq!(early().text_for(&[0.1, 0.2], ""), None);
        // Not needed any more: told to stop.
        let unused = early();
        let abort = unused.abort.clone();
        drop(unused);
        assert!(abort.load(std::sync::atomic::Ordering::Relaxed));
    }

    #[test]
    fn piece_prompt_skips_empty_pieces() {
        assert_eq!(piece_prompt("Anna", &["One.".into(), String::new(), "Two.".into()]), "Anna, One. Two.");
        assert_eq!(piece_prompt("", &[]), "");
    }

    #[test]
    fn event_loop_does_not_wait_for_a_busy_speech_engine() {
        let transcriber = Arc::new(Mutex::new(Transcriber::new()));
        assert_eq!(idle_deadline(&transcriber, Duration::from_secs(300)), None);
        // Held by this thread: waiting for it here would never return.
        let busy = transcriber.lock().unwrap();
        assert!(idle_deadline(&transcriber, Duration::from_secs(300)).is_some_and(|d| d > Instant::now()));
        unload_models(&transcriber);
        drop(busy);
    }
}
