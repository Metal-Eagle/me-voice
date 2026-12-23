//! Lab page: experiments to try and give feedback about.

use super::*;
use crate::speech::transcriber::SAMPLE_RATE;
use crate::speech::weak_mic;

/// One experiment.
struct Experiment {
    title: &'static str,
    description: &'static str,
}

const CODE_WORDS: Experiment = Experiment {
    title: "Code words",
    description: "Say \"camel case user name\" and get userName. Also snake, kebab and Pascal case. Say \"end case\" to end a name.",
};
const QUIET_VOICE: Experiment = Experiment {
    title: "Quiet voice",
    description: "Boosts soft speech, so you can talk quietly in an office.",
};
const WEAK_MIC: Experiment = Experiment {
    title: "Weak microphone",
    description: "For a laptop with a noisy or soft microphone. Hears when you pause, also through fan noise and hiss, so trimming, live text and stopping after silence work again.",
};
const VOICE_NOTES: Experiment = Experiment {
    title: "Voice notes",
    description: "A shortcut adds what you say to a Markdown file, with the time, instead of pasting it.",
};
const READ_ALOUD: Experiment = Experiment {
    title: "Read selection aloud",
    description: "A shortcut reads the selected text with the Kokoro voice (English only). Press it again to stop.",
};
const TRY_AGAIN: Experiment = Experiment {
    title: "Try again, better",
    description: "A shortcut redoes your last dictation with a larger model and replaces the text. Press it before you type anything else. The audio stays in memory only.",
};
const SAY_FORMAT: Experiment = Experiment {
    title: "Say the format",
    description: "Pause, then end with \"as an email\", \"as a list\" or \"in English\", and the AI rewrites your text.",
};
const AI: Experiment = Experiment {
    title: "AI",
    description: "Cleans up your dictations and carries out spoken commands on selected text, with a local server or Claude. Adds an AI page to the menu with all its options.",
};
const T3_CODE: Experiment = Experiment {
    title: "T3 Code",
    description: "Dictate to your agents in T3 Code, hear what they are doing and answer them. Adds a T3 Code page to the menu with all its options.",
};
const PAUSE_MUSIC: Experiment = Experiment {
    title: "Pause music",
    description: "Pauses music and videos in other apps while you dictate, then plays them again.",
};

impl SettingsApp {
    pub(super) fn lab_page(&mut self, ui: &mut egui::Ui) {
        page_header(ui, "Lab", "Experiments to try out. They may change or disappear; the ones people like get a place of their own.");

        experiment(ui, &T3_CODE, |ui| {
            let reason = if cfg!(windows) { "T3 Code isn't installed on this PC." } else { "Only on Windows for now." };
            let mut on = self.edit.lab.t3.is_on();
            // Can always be switched off again.
            ui.add_enabled_ui(self.t3_installed || on, |ui| {
                if toggle(ui, &mut on).changed() {
                    self.edit.lab.t3.on = Some(on);
                }
            })
            .response
            .on_disabled_hover_text(reason);
        });

        experiment(ui, &AI, |ui| {
            let mut on = self.edit.lab.ai_on();
            if toggle(ui, &mut on).changed() {
                self.edit.lab.ai = Some(on);
            }
        });

        experiment(ui, &CODE_WORDS, |ui| {
            toggle(ui, &mut self.edit.lab.code_words);
        });
        experiment(ui, &QUIET_VOICE, |ui| {
            toggle(ui, &mut self.edit.lab.quiet_voice);
        });

        experiment(ui, &WEAK_MIC, |ui| {
            toggle(ui, &mut self.edit.lab.weak_mic);
        });
        if self.edit.lab.weak_mic {
            group(ui, |ui| self.mic_test_row(ui));
        }

        experiment(ui, &VOICE_NOTES, |ui| {
            toggle(ui, &mut self.edit.lab.voice_notes);
        });
        if self.edit.lab.voice_notes {
            group(ui, |ui| {
                self.lab_shortcut(ui, LabAction::VoiceNote);
                let default = crate::text::lab::notes_path(&Default::default());
                setting_row(ui, "Notes file", "Leave empty for \"me-voice notes.md\" in Documents.", |ui| {
                    let path = crate::text::lab::notes_path(&self.edit.lab);
                    if ui.add_enabled(path.is_file(), egui::Button::new("Open")).on_disabled_hover_text("There are no notes yet").clicked() {
                        open_path(&path);
                    }
                    let hint = default.display().to_string();
                    crate::ui::text_menu::add(ui, egui::TextEdit::singleline(&mut self.edit.lab.notes_file).hint_text(hint).desired_width(240.0));
                });
            });
        }

        experiment(ui, &READ_ALOUD, |ui| {
            toggle(ui, &mut self.edit.lab.read_aloud);
        });
        if self.edit.lab.read_aloud {
            group(ui, |ui| {
                self.lab_shortcut(ui, LabAction::ReadAloud);
                if !self.kokoro_installed {
                    hint(ui, "Download the Kokoro voice on the Voice page first.");
                }
            });
        }

        experiment(ui, &TRY_AGAIN, |ui| {
            toggle(ui, &mut self.edit.lab.try_again);
        });
        if self.edit.lab.try_again {
            group(ui, |ui| {
                self.lab_shortcut(ui, LabAction::TryAgain);
                setting_row(ui, "Try again model", "Automatic takes the largest one you have downloaded that knows the language.", |ui| {
                    let chosen = &mut self.edit.lab.try_again_model;
                    let name = self.models.iter().find(|m| m.id == *chosen).map_or("Automatic", |m| m.name.as_str());
                    egui::ComboBox::from_id_salt("try-again-model").selected_text(name).show_ui(ui, |ui| {
                        ui.selectable_value(chosen, String::new(), "Automatic");
                        for m in self.models.iter().filter(|m| self.downloaded.contains(&m.id)) {
                            ui.selectable_value(chosen, m.id.clone(), &m.name);
                        }
                    });
                });
            });
        }

        experiment(ui, &SAY_FORMAT, |ui| {
            toggle(ui, &mut self.edit.lab.say_format);
        });
        if self.edit.lab.say_format && (self.edit.ai_provider == AiProvider::Off || !self.edit.lab.ai_on()) {
            group(ui, |ui| hint(ui, "Switch on AI above and choose a provider on its page first; without one nothing is rewritten."));
        }

        experiment(ui, &PAUSE_MUSIC, |ui| {
            ui.add_enabled_ui(crate::speech::music::SUPPORTED, |ui| {
                toggle(ui, &mut self.edit.lab.pause_music);
            })
            .response
            .on_disabled_hover_text("Only on Windows for now.");
        });
    }

    /// Records a few seconds and says what is wrong with the microphone, if anything.
    fn mic_test_row(&mut self, ui: &mut egui::Ui) {
        let test = self.mic_test.clone();
        let busy = matches!(*test.lock().unwrap(), MicTest::Listening);
        setting_row(ui, "Test my microphone", "Talk normally for five seconds, with a short pause. The recording is not saved.", |ui| {
            let label = if busy { "Listening…" } else { "Start" };
            if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
                *test.lock().unwrap() = MicTest::Listening;
                let (test, microphone, ctx) = (test.clone(), self.edit.microphone.clone(), ui.ctx().clone());
                std::thread::spawn(move || {
                    *test.lock().unwrap() = match record(microphone.as_deref()) {
                        Ok(sound) => MicTest::Done(weak_mic::check(&sound), Arc::new(sound)),
                        Err(e) => MicTest::Failed(format!("Couldn't open the microphone: {e}")),
                    };
                    ctx.request_repaint();
                });
            }
            if let MicTest::Done(_, sound) = &*test.lock().unwrap() {
                if ui.button("Play it back").clicked() {
                    let sound = sound.clone();
                    std::thread::spawn(move || crate::speech::sound::play_samples_blocking(&sound, SAMPLE_RATE as u32));
                }
            }
        });
        match &*test.lock().unwrap() {
            MicTest::Done(check, _) => hint(ui, &check.advice()),
            MicTest::Failed(error) => hint(ui, error),
            MicTest::NotRun | MicTest::Listening => {}
        }
    }

    fn lab_shortcut(&mut self, ui: &mut egui::Ui, action: LabAction) {
        let title = match action {
            LabAction::VoiceNote => "Voice notes shortcut",
            LabAction::ReadAloud => "Read aloud shortcut",
            LabAction::TryAgain => "Try again shortcut",
        };
        setting_row(ui, title, "Click, then press the keys you want.", |ui| self.key_button(ui, Capture::Lab(action)));
        if self.lab_conflict(action) {
            ui.colored_label(ERROR, "Already used by another me-voice shortcut.");
        }
    }

    /// Whether this Lab shortcut is the same key as another shortcut of me-voice.
    fn lab_conflict(&self, action: LabAction) -> bool {
        let id = |hotkey: &str| hotkey.parse::<global_hotkey::hotkey::HotKey>().ok().map(|hk| hk.id());
        let Some(mine) = id(self.edit.lab.hotkey(action)) else { return false };
        let lab = self.edit.lab.shortcuts();
        std::iter::once(self.edit.hotkey.as_str())
            .chain(self.edit.extra_shortcuts.iter().map(|e| e.hotkey.as_str()))
            .chain(lab.iter().filter(|(_, a)| *a != action).map(|(hotkey, _)| hotkey.as_str()))
            .any(|other| id(other) == Some(mine))
    }
}

/// The microphone test on the Lab page.
#[derive(Default)]
pub(super) enum MicTest {
    #[default]
    NotRun,
    Listening,
    Failed(String),
    /// The result and the recording (16 kHz).
    Done(weak_mic::Check, Arc<Vec<f32>>),
}

/// Five seconds of the microphone as it is, without cleaning.
fn record(microphone: Option<&str>) -> Result<Vec<f32>> {
    let rec = crate::speech::audio::start(microphone, false)?;
    std::thread::sleep(std::time::Duration::from_secs(5));
    Ok(rec.stop())
}

/// A card with the experiment, its switch and the feedback button.
fn experiment(ui: &mut egui::Ui, e: &Experiment, switch: impl FnOnce(&mut egui::Ui)) {
    group(ui, |ui| {
        setting_row(ui, e.title, e.description, switch);
        if ui.button("Give feedback").on_hover_text("Opens a GitHub issue in your browser. You post it yourself.").clicked() {
            let (title, body) = feedback(e.title);
            open_url(&crate::app::update::new_issue_page(&title, &body));
        }
        ui.add_space(8.0);
    });
}

pub(super) fn hint(ui: &mut egui::Ui, text: &str) {
    ui.add_space(6.0);
    ui.add(egui::Label::new(egui::RichText::new(text).size(13.0).color(ORANGE)).wrap());
    ui.add_space(6.0);
}

/// Title and text of the issue. Only the experiment, the version and the system.
fn feedback(title: &str) -> (String, String) {
    let body = format!(
        "**Experiment:** {title}\n**me-voice:** {} ({})\n\n**What works well?**\n\n\n**What should change?**\n\n",
        crate::app::update::CURRENT,
        std::env::consts::OS,
    );
    (format!("Lab: {title}"), body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feedback_names_the_experiment() {
        let (title, body) = feedback("Code words");
        assert_eq!(title, "Lab: Code words");
        assert!(body.contains("**Experiment:** Code words\n**me-voice:** "));
    }
}
