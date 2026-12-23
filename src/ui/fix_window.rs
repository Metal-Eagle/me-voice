//! "Fix last dictation" window: edit the last text and paste it again. A misheard name that
//! was corrected is remembered by itself (with an Undo); other changes are offered. Runs as
//! its own short-lived process (`me-voice fix-last <file>`), like the settings window.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use eframe::egui;

use crate::text::cleanup::{self, Dictionary};
use crate::settings::{data_dir, is_dev, Settings};
use crate::ui::theme;

/// How long the "Remembered" note with its Undo button stays.
const NOTE_TIME: Duration = Duration::from_secs(7);

/// A stretch of words that changed: `old` in the original, `new` in the edited text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub old: String,
    pub new: String,
    /// `new` starts a sentence or line, so its capital says nothing about it being a name.
    pub starts_sentence: bool,
}

/// Word-level diff (longest common subsequence), with neighbouring changes grouped.
pub fn word_diff(old: &str, new: &str) -> Vec<Change> {
    let a: Vec<&str> = old.split_whitespace().collect();
    let b: Vec<&str> = new.split_whitespace().collect();
    let (n, m) = (a.len(), b.len());
    let starts = sentence_starts(new);
    // `end`: where the changed words stop in `b`.
    let flush = |changes: &mut Vec<Change>, removed: &mut Vec<&str>, added: &mut Vec<&str>, end: usize| {
        if !removed.is_empty() || !added.is_empty() {
            let starts_sentence = starts.get(end - added.len()).copied().unwrap_or(false);
            changes.push(Change { old: removed.join(" "), new: added.join(" "), starts_sentence });
            removed.clear();
            added.clear();
        }
    };
    // lcs[i][j]: common words in a[i..] and b[j..].
    let mut lcs = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if a[i] == b[j] { lcs[i + 1][j + 1] + 1 } else { lcs[i + 1][j].max(lcs[i][j + 1]) };
        }
    }
    let mut changes = Vec::new();
    let (mut removed, mut added) = (Vec::new(), Vec::new());
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && a[i] == b[j] {
            flush(&mut changes, &mut removed, &mut added, j);
            i += 1;
            j += 1;
        } else if j < m && (i == n || lcs[i][j + 1] >= lcs[i + 1][j]) {
            added.push(b[j]);
            j += 1;
        } else {
            removed.push(a[i]);
            i += 1;
        }
    }
    flush(&mut changes, &mut removed, &mut added, j);
    changes
}

/// For each word of `text`: does it start a sentence or a line?
fn sentence_starts(text: &str) -> Vec<bool> {
    let mut starts = Vec::new();
    for line in text.lines() {
        let mut start = true;
        for word in line.split_whitespace() {
            starts.push(start);
            // A bullet ("-") doesn't use up the start of the line.
            start = word.ends_with(['.', '!', '?', ':']) || (start && !word.contains(char::is_alphanumeric));
        }
    }
    starts
}

/// A word as the dictionary stores it: without surrounding punctuation.
fn clean_word(word: &str) -> String {
    word.trim_matches(|c: char| !c.is_alphanumeric()).to_string()
}

/// The dictionary replacement for a change: what was heard (lower case) and what it should be.
fn replacement(change: &Change) -> Option<(String, String)> {
    let (from, to) = (clean_word(&change.old).to_lowercase(), clean_word(&change.new));
    (!from.is_empty() && !to.is_empty()).then_some((from, to))
}

/// The replacement when the change is surely a misheard name, so it is remembered without
/// asking. A replacement applies to every later dictation, so a rewrite ("quick" -> "fast"),
/// another number or another form of the word ("Grade" -> "Grades") doesn't count.
fn misheard_name(change: &Change) -> Option<(String, String)> {
    let (from, to) = replacement(change)?;
    let letters = |s: &str| s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<Vec<char>>();
    let digits = |s: &str| s.chars().filter(char::is_ascii_digit).collect::<String>();
    let words = |s: &str| s.split_whitespace().count();
    let more_sentences = |s: &str| s.split_whitespace().rev().skip(1).any(|w| w.ends_with(['.', ',', ';', ':', '!', '?']));
    let (a, b) = (letters(&from), letters(&to));
    if words(&from) > 3 || words(&to) > 2 || b.len() < 3 || digits(&from) != digits(&to) || more_sentences(&from) || more_sentences(&to) {
        return None;
    }

    // A capital or a dot inside a word (WebShell, OP.Cijfers), or a capital mid-sentence.
    let inner = to.split_whitespace().any(|w| w.chars().skip(1).any(|c| c.is_uppercase() || c == '.'));
    let capital = to.starts_with(char::is_uppercase) && !change.starts_sentence;
    if !inner && !capital {
        return None;
    }
    let sounds_alike = if a == b {
        // Only spaces or dots differ ("web shell"). Only capitals: that word may be an ordinary one too.
        from != to.to_lowercase()
    } else {
        !a.starts_with(&b) && !b.starts_with(&a) && edits(&a, &b) * 10 <= a.len().max(b.len()) * 4
    };
    sounds_alike.then_some((from, to))
}

/// Letters to add, remove or change to get from `a` to `b` (Levenshtein distance).
fn edits(a: &[char], b: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let next = if x == y { diagonal } else { 1 + diagonal.min(row[j]).min(row[j + 1]) };
            diagonal = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

/// Is `from` a single word that is in at least two of these texts? Then it is probably a word
/// you really use ("Anna" next to "Hannah"), and replacing it everywhere would do harm.
fn often_said(from: &str, texts: &[String]) -> bool {
    !from.contains(char::is_whitespace)
        && texts.iter().filter(|t| t.split_whitespace().any(|w| clean_word(w).to_lowercase() == from)).nth(1).is_some()
}

/// A remembered replacement, with what Undo needs to put back.
struct Learned {
    from: String,
    to: String,
    previous: Option<String>,
}

fn learn(dictionary: &mut Dictionary, fixes: Vec<(String, String)>) -> Vec<Learned> {
    fixes
        .into_iter()
        .map(|(from, to)| {
            let previous = dictionary.replacements.insert(from.clone(), to.clone());
            Learned { from, to, previous }
        })
        .collect()
}

/// Undoes `learn`, except for a replacement that was changed again since.
fn forget(dictionary: &mut Dictionary, learned: &[Learned]) {
    for l in learned.iter().rev() {
        if dictionary.replacements.get(&l.from) != Some(&l.to) {
            continue;
        }
        match &l.previous {
            Some(previous) => dictionary.replacements.insert(l.from.clone(), previous.clone()),
            None => dictionary.replacements.remove(&l.from),
        };
    }
}

/// Changes the dictionary as it is on disk now: Settings may have saved it meanwhile.
/// `None` when it couldn't be saved.
fn teach<T>(change: impl FnOnce(&mut Dictionary) -> T) -> Option<T> {
    let mut dictionary = cleanup::load_dictionary();
    let result = change(&mut dictionary);
    match cleanup::save_dictionary(&dictionary) {
        Ok(()) => Some(result),
        Err(e) => {
            crate::app::log::write(&format!("dictionary: {e}"));
            None
        }
    }
}

/// Opens the fix window for `text` as a separate process. The text goes through a file in
/// the data folder, which the window deletes as soon as it has read it.
pub fn spawn(text: &str) {
    let dir = data_dir();
    let path = dir.join("fix-last.txt");
    if std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, text)).is_err() {
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("fix-last").arg(&path);
        if is_dev() {
            cmd.arg("--dev");
        }
        let _ = cmd.spawn();
    }
}

/// Runs the window for the text in `path`, then pastes the fixed text if asked to.
pub fn run(path: &str) -> Result<()> {
    let text = std::fs::read_to_string(path).map_err(|e| anyhow!("fix-last: {e}"))?;
    let _ = std::fs::remove_file(path);

    let outcome = Arc::new(Mutex::new(None));
    let others = crate::text::history::load().into_iter().map(|e| e.text).filter(|t| *t != text).collect();
    let app = FixApp {
        original: text.clone(),
        others,
        known: cleanup::load_dictionary(),
        place: None,
        text,
        diff: None,
        added: HashSet::new(),
        skipped: HashSet::new(),
        outcome: outcome.clone(),
    };
    let viewport = egui::ViewportBuilder::default()
        .with_title(if is_dev() { "Fix last dictation (dev)" } else { "Fix last dictation" })
        .with_inner_size([520.0, 420.0])
        .with_min_inner_size([420.0, 340.0]);
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native(
        "me-voice fix",
        options,
        Box::new(|cc| {
            theme::apply(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow!("fix window: {e}"))?;

    // Only after the window has closed, and after a moment, so focus is back in the app
    // that was in front.
    let fixed = outcome.lock().unwrap().take();
    let Some(Fixed { text, fixes, place }) = fixed else { return Ok(()) };
    let learned = if fixes.is_empty() { Vec::new() } else { teach(|d| learn(d, fixes)).unwrap_or_default() };
    let pasted = if std::env::var("ME_VOICE_NO_INSERT").as_deref() == Ok("1") {
        Ok(())
    } else {
        std::thread::sleep(Duration::from_millis(300));
        crate::text::insert::insert(&text, Settings::load().insert_mode, false)
    };
    // After pasting, so the note can't get in the way of it.
    if !learned.is_empty() {
        show_note(learned, place)?;
    }
    pasted
}

/// What "Paste fixed text" leaves behind for after the window has closed.
struct Fixed {
    text: String,
    /// Replacements to remember.
    fixes: Vec<(String, String)>,
    /// Where the window was.
    place: Option<egui::Rect>,
}

/// A small note that says what was remembered, with Undo. It doesn't take the focus.
fn show_note(learned: Vec<Learned>, place: Option<egui::Rect>) -> Result<()> {
    let size = egui::vec2(380.0, 68.0 + 22.0 * learned.len().min(NOTE_ROWS + 1) as f32);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Remembered")
        .with_inner_size(size)
        .with_decorations(false)
        .with_resizable(false)
        .with_always_on_top()
        .with_taskbar(false)
        .with_active(false);
    if let Some(place) = place {
        viewport = viewport.with_position(place.center() - size / 2.0);
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native(
        "me-voice remembered",
        options,
        Box::new(|cc| {
            theme::apply(&cc.egui_ctx);
            Ok(Box::new(Note { learned, closes: Instant::now() + NOTE_TIME, undone: false }))
        }),
    )
    .map_err(|e| anyhow!("remembered note: {e}"))
}

/// Most replacements the note lists by name.
const NOTE_ROWS: usize = 3;

struct Note {
    learned: Vec<Learned>,
    closes: Instant,
    undone: bool,
}

impl eframe::App for Note {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Stays while the pointer is on it.
        if !self.undone && ui.input(|i| i.pointer.has_pointer()) {
            self.closes = self.closes.max(Instant::now() + Duration::from_secs(2));
        }
        let left = self.closes.saturating_duration_since(Instant::now());
        if left.is_zero() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        ui.ctx().request_repaint_after(left);

        egui::Frame::new().inner_margin(12).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(theme::title(if self.undone { "Forgotten" } else { "Remembered for next time" }, 14.5));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !self.undone && ui.button("Undo").clicked() && teach(|d| forget(d, &self.learned)).is_some() {
                        self.undone = true;
                        self.closes = Instant::now() + Duration::from_millis(1500);
                    }
                });
            });
            for l in self.learned.iter().take(NOTE_ROWS) {
                ui.add(egui::Label::new(format!("{} → {}", l.from, l.to)).truncate());
            }
            if self.learned.len() > NOTE_ROWS {
                ui.weak(format!("and {} more", self.learned.len() - NOTE_ROWS));
            }
        });
    }
}

struct FixApp {
    original: String,
    text: String,
    /// The other dictations in the history, to see which words are really used.
    others: Vec<String>,
    /// The dictionary when the window opened.
    known: Dictionary,
    /// Where the window is on the screen.
    place: Option<egui::Rect>,
    /// The edited text and how it differs from the original, worked out again only after an
    /// edit. With each change: the replacement, when it is remembered without asking.
    diff: Option<(String, Vec<(Change, Option<(String, String)>)>)>,
    /// Changes already added to the dictionary (keyed by `change_key`).
    added: HashSet<String>,
    /// Changes the user chose to skip.
    skipped: HashSet<String>,
    /// Set by "Paste fixed text"; read once the window has closed.
    outcome: Arc<Mutex<Option<Fixed>>>,
}

fn change_key(change: &Change) -> String {
    format!("{}>{}", change.old, change.new)
}

impl FixApp {
    /// The replacement to remember without asking, if this change is one.
    fn sure_fix(&self, change: &Change) -> Option<(String, String)> {
        let (from, to) = misheard_name(change)?;
        // The other way around is in the dictionary already: the two would undo each other.
        let reversed = self.known.replacements.get(&to.to_lowercase()).is_some_and(|t| t.to_lowercase() == from);
        (!reversed && !often_said(&from, &self.others)).then_some((from, to))
    }

    fn change_row(&mut self, ui: &mut egui::Ui, change: &Change, sure: bool) {
        let key = change_key(change);
        if self.skipped.contains(&key) || change.new.trim().is_empty() {
            return;
        }
        let label = if change.old.is_empty() { format!("+ {}", change.new) } else { format!("{} → {}", change.old, change.new) };
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(label).family(theme::semibold()));
            if self.added.contains(&key) {
                ui.weak("Added");
                return;
            }
            if sure {
                ui.weak("Will be remembered");
                if ui.small_button("Don't remember").clicked() {
                    self.skipped.insert(key.clone());
                }
                return;
            }
            if !change.old.trim().is_empty() && ui.small_button("Add replacement").clicked() {
                if let Some((from, to)) = replacement(change) {
                    teach(|d| {
                        d.replacements.insert(from, to);
                    });
                    self.added.insert(key.clone());
                }
            }
            if ui.small_button("Add word").clicked() {
                let word = clean_word(&change.new);
                if !word.is_empty() {
                    teach(|d| {
                        if !d.words.contains(&word) {
                            d.words.push(word);
                        }
                    });
                    self.added.insert(key.clone());
                }
            }
            if ui.small_button("Skip").clicked() {
                self.skipped.insert(key.clone());
            }
        });
    }

    /// The replacements to remember when the text is pasted.
    fn fixes(&self) -> Vec<(String, String)> {
        let changes = self.diff.iter().flat_map(|(_, changes)| changes);
        let fixes = changes
            .filter(|(c, _)| !self.skipped.contains(&change_key(c)) && !self.added.contains(&change_key(c)))
            .filter_map(|(_, fix)| fix.clone());
        // The same name can be misheard twice in one text.
        fixes.collect::<std::collections::BTreeSet<_>>().into_iter().collect()
    }
}

impl eframe::App for FixApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        crate::ui::text_menu::show_pending(ui.ctx(), frame);
        ui.add_space(4.0);
        ui.heading("Fix the text");
        ui.weak("Edit it and paste again. A corrected name is remembered by itself.");
        ui.add_space(6.0);
        crate::ui::text_menu::add(ui, egui::TextEdit::multiline(&mut self.text).desired_width(f32::INFINITY).desired_rows(7));

        theme::section_label(ui, "REMEMBER FOR NEXT TIME");
        let changes = match self.diff.take() {
            Some((text, changes)) if text == self.text => changes,
            _ => word_diff(&self.original, &self.text)
                .into_iter()
                .map(|c| {
                    let fix = self.sure_fix(&c);
                    (c, fix)
                })
                .collect(),
        };
        if changes.iter().all(|(c, _)| c.new.trim().is_empty()) {
            ui.weak("No changes yet. Edit a word above and it shows up here.");
        }
        egui::ScrollArea::vertical().max_height(120.0).auto_shrink([false, true]).show(ui, |ui| {
            for (change, fix) in &changes {
                self.change_row(ui, change, fix.is_some());
            }
        });
        self.diff = Some((self.text.clone(), changes));
        self.place = ui.input(|i| i.viewport().outer_rect).or(self.place);

        ui.add_space(8.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(theme::primary_button("Paste fixed text")).clicked() {
                *self.outcome.lock().unwrap() = Some(Fixed { text: self.text.clone(), fixes: self.fixes(), place: self.place });
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
            if ui.button("Copy").clicked() {
                ui.ctx().copy_text(self.text.clone());
            }
            if ui.button("Cancel").clicked() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(old: &str, new: &str) -> Change {
        Change { old: old.to_string(), new: new.to_string(), starts_sentence: false }
    }

    #[test]
    fn no_change_gives_no_diff() {
        assert!(word_diff("hello there", "hello there").is_empty());
    }

    #[test]
    fn one_replaced_word() {
        assert_eq!(word_diff("I like tee a lot", "I like tea a lot"), vec![change("tee", "tea")]);
    }

    #[test]
    fn inserted_word() {
        assert_eq!(word_diff("hello world", "hello big world"), vec![change("", "big")]);
    }

    #[test]
    fn two_replacements() {
        assert_eq!(word_diff("a b c d e", "a X c Y e"), vec![change("b", "X"), change("d", "Y")]);
    }

    /// What is remembered without asking when `old` is corrected to `new`.
    fn remembered(old: &str, new: &str) -> Vec<(String, String)> {
        word_diff(old, new).iter().filter_map(misheard_name).collect()
    }

    fn pair(from: &str, to: &str) -> Vec<(String, String)> {
        vec![(from.to_string(), to.to_string())]
    }

    #[test]
    fn a_misheard_name_is_remembered() {
        assert_eq!(remembered("we run cuber netties here", "we run Kubernetes here"), pair("cuber netties", "Kubernetes"));
        assert_eq!(remembered("open the web shell, please", "open the WebShell, please"), pair("web shell", "WebShell"));
        assert_eq!(remembered("fix OP cijfers today", "fix OP.Cijfers today"), pair("op cijfers", "OP.Cijfers"));
        assert_eq!(remembered("ask Jerome about it", "ask Jeroen about it"), pair("jerome", "Jeroen"));
        // At the start of a sentence only a name with a capital or dot inside is sure.
        assert_eq!(remembered("Web shell is down", "WebShell is down"), pair("web shell", "WebShell"));
    }

    #[test]
    fn other_changes_are_not_remembered_by_themselves() {
        for (old, new) in [
            ("I like tee a lot", "I like tea a lot"),
            ("that is quick work", "that is fast work"),
            ("Tee is nice", "Tea is nice"),
            ("Done. Tee is nice", "Done. Tea is nice"),
            ("- tee is nice", "- Tea is nice"),
            ("open the grades page", "open the Grades page"),
            ("the Grade page", "the Grades page"),
            ("use GPT4 now", "use GPT5 now"),
            ("in 2025 we", "in 2026 we"),
            ("send it to Bob", "send it to Margaret"),
            ("hello world", "hello Big world"),
            ("hello big world", "hello world"),
        ] {
            assert_eq!(remembered(old, new), vec![], "{old} -> {new}");
        }
    }

    #[test]
    fn a_rewritten_sentence_teaches_nothing() {
        assert_eq!(remembered("can you maybe look at the test when you have time", "Please fix the failing Grades test in Magister today"), vec![]);
        assert_eq!(remembered("it is broken. we should look", "The build fails. Look at Azure first"), vec![]);
    }

    #[test]
    fn a_word_you_really_use_is_not_replaced() {
        let texts = |t: &[&str]| t.iter().map(|t| t.to_string()).collect::<Vec<_>>();
        assert!(often_said("anna", &texts(&["Ask Anna.", "hello", "Anna, are you there?"])));
        assert!(!often_said("anna", &texts(&["Ask Anna.", "Annabel is here"])));
        assert!(!often_said("web shell", &texts(&["the web shell", "a web shell", "web shell"])));
    }

    #[test]
    fn the_next_dictation_is_right_and_undo_takes_it_back() {
        let say = |d: &Dictionary| cleanup::clean("we run Cuber Netties here", &Settings::default(), d, &Default::default(), &Default::default());
        let mut dictionary = Dictionary::default();
        dictionary.replacements.insert("web shell".into(), "Webshell".into());
        let before = dictionary.replacements.clone();

        let mut fixes = pair("cuber netties", "Kubernetes");
        fixes.extend(pair("web shell", "WebShell"));
        let learned = learn(&mut dictionary, fixes);
        assert_eq!(say(&dictionary), "We run Kubernetes here");
        assert_eq!(dictionary.replacements["web shell"], "WebShell");

        forget(&mut dictionary, &learned);
        assert_eq!(dictionary.replacements, before);
        assert_eq!(say(&dictionary), "We run Cuber Netties here");
    }

    #[test]
    fn undo_leaves_a_newer_replacement_alone() {
        let mut dictionary = Dictionary::default();
        let learned = learn(&mut dictionary, pair("jerome", "Jeroen"));
        dictionary.replacements.insert("jerome".into(), "Jerome".into());
        forget(&mut dictionary, &learned);
        assert_eq!(dictionary.replacements["jerome"], "Jerome");
    }
}
