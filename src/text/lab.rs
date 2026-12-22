//! Text side of the Lab experiments: code words, spoken formats and voice notes.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::settings::LabSettings;

#[derive(Clone, Copy)]
enum Case {
    Camel,
    Pascal,
    Snake,
    Kebab,
}

/// Lowercase letters and digits only, for comparing words however they were written.
fn bare(word: &str) -> String {
    word.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase()
}

const CASES: [(&str, Case); 5] = [
    ("camelcase", Case::Camel),
    ("pascalcase", Case::Pascal),
    ("snakecase", Case::Snake),
    ("kebabcase", Case::Kebab),
    // How the small model hears it.
    ("kabobcase", Case::Kebab),
];

/// Words that end a name: speech models often leave out the comma before them.
const NAME_ENDS: [&str; 9] = ["and", "then", "but", "because", "please", "en", "dan", "maar", "want"];

/// The case named at the start of `words` ("camel case", "camelcase" or "camel-case") and how
/// many words that took.
fn case_at(words: &[&str]) -> Option<(Case, usize)> {
    let named = |s: &str| CASES.iter().find(|(name, _)| *name == s).map(|(_, case)| *case);
    let first = words.first()?;
    if let Some(case) = named(&bare(first)) {
        return Some((case, 1));
    }
    let second = words.get(1)?;
    named(&format!("{}{}", bare(first), bare(second))).map(|case| (case, 2))
}

/// Speech models sometimes write the whole name as one word: "CamelCaseUserName".
fn glued(word: &str) -> Option<(Case, Vec<String>)> {
    let all = bare(word);
    let (name, case) = CASES.iter().find(|(name, _)| all.len() > name.len() && all.starts_with(name))?;
    let mut parts: Vec<String> = Vec::new();
    let mut seen = 0;
    let mut previous = ' ';
    for c in word.chars() {
        if c.is_alphanumeric() {
            seen += 1;
            if seen > name.len() {
                if parts.is_empty() || !previous.is_alphanumeric() || (c.is_uppercase() && previous.is_lowercase()) {
                    parts.push(String::new());
                }
                parts.last_mut().unwrap().extend(c.to_lowercase());
            }
        }
        previous = c;
    }
    Some((*case, parts))
}

fn join_case(case: Case, words: &[String]) -> String {
    let capital = |w: &String| {
        let mut c = w.chars();
        c.next().map(|f| f.to_uppercase().chain(c).collect::<String>()).unwrap_or_default()
    };
    match case {
        Case::Snake => words.join("_"),
        Case::Kebab => words.join("-"),
        Case::Pascal => words.iter().map(capital).collect(),
        Case::Camel => words.iter().enumerate().map(|(i, w)| if i == 0 { w.clone() } else { capital(w) }).collect(),
    }
}

/// "camel case user name" -> "userName"; also snake, kebab and Pascal case. A name runs until
/// a punctuation mark, a line break, "end case", a word such as "and", or the next case.
pub fn code_words(text: &str) -> String {
    let mut any = false;
    let lines: Vec<String> = text
        .split('\n')
        .map(|line| {
            let words: Vec<&str> = line.split(' ').filter(|w| !w.is_empty()).collect();
            let mut out: Vec<String> = Vec::new();
            let mut i = 0;
            while i < words.len() {
                if let Some((case, name)) = glued(words[i]) {
                    any = true;
                    out.push(format!("{}{}", join_case(case, &name), trailing(words[i])));
                    i += 1;
                    continue;
                }
                let Some((case, used)) = case_at(&words[i..]) else {
                    out.push(words[i].to_string());
                    i += 1;
                    continue;
                };
                let mut next = i + used;
                let mut name: Vec<String> = Vec::new();
                let mut after = String::new();
                while next < words.len() && case_at(&words[next..]).is_none() && glued(words[next]).is_none() {
                    let said = bare(words[next]);
                    // "end case" is often heard as "and case".
                    if (said == "end" || said == "and") && words.get(next + 1).is_some_and(|w| bare(w) == "case") {
                        after = trailing(words[next + 1]);
                        next += 2;
                        break;
                    }
                    if !name.is_empty() && NAME_ENDS.contains(&said.as_str()) {
                        break;
                    }
                    let word = words[next];
                    // "sign-in" and "user's" count as separate words or letters of the name.
                    name.extend(word.split('-').map(bare).filter(|w| !w.is_empty()));
                    next += 1;
                    after = trailing(word);
                    if !after.is_empty() {
                        break;
                    }
                }
                if name.is_empty() {
                    // Only talking about the case itself: "we use camel case."
                    out.extend(words[i..i + used].iter().map(|w| w.to_string()));
                    i += used;
                    continue;
                }
                any = true;
                out.push(format!("{}{after}", join_case(case, &name)));
                i = next;
            }
            out.join(" ")
        })
        .collect();
    if !any {
        return text.to_string();
    }
    let out = lines.join("\n");
    // Only a name was said: the full stop is the speech model's, not part of it.
    match out.strip_suffix('.') {
        Some(name) if !name.contains(char::is_whitespace) => name.to_string(),
        _ => out,
    }
}

/// The punctuation at the end of a word.
fn trailing(word: &str) -> String {
    word[word.trim_end_matches(|c: char| !c.is_alphanumeric()).len()..].to_string()
}

/// Spoken formats: phrase, whether it needs a pause before it, and the instruction for the AI.
const EMAIL: &str = "Rewrite this as an email with a greeting and a closing, in the same language. Do not invent names or facts.";
const LIST: &str = "Rewrite this as a bulleted list with one point per line, each starting with \"- \", in the same language.";
const ENGLISH: &str = "Translate this into English.";
const DUTCH: &str = "Translate this into Dutch.";
const FORMATS: &[(&str, &str)] = &[
    ("as an email", EMAIL),
    ("as an e mail", EMAIL),
    ("als email", EMAIL),
    ("als e mail", EMAIL),
    ("als een email", EMAIL),
    ("als een e mail", EMAIL),
    ("as a list", LIST),
    ("als lijst", LIST),
    ("als een lijst", LIST),
    ("in english", ENGLISH),
    ("in het engels", ENGLISH),
    ("in dutch", DUTCH),
    ("in het nederlands", DUTCH),
];

/// If the dictation ends with a format ("..., as an email"), the text before it and what the
/// AI should do. It only counts after a pause (punctuation) or after the word "format", so
/// "send it to me as an email" stays an ordinary sentence.
pub fn spoken_format(text: &str) -> Option<(String, &'static str)> {
    let text = text.trim_end();
    // Start of each word, with "e-mail" counted as two, so it matches however it was written.
    let mut words: Vec<(usize, String)> = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices().chain([(text.len(), ' ')]) {
        match (c.is_alphanumeric(), start) {
            (true, None) => start = Some(i),
            (false, Some(from)) => {
                words.push((from, text[from..i].to_lowercase()));
                start = None;
            }
            _ => {}
        }
    }
    for (phrase, instruction) in FORMATS {
        let n = phrase.split(' ').count();
        if words.len() <= n {
            continue;
        }
        let at = words.len() - n;
        if !words[at..].iter().map(|(_, w)| w.as_str()).eq(phrase.split(' ')) {
            continue;
        }
        let asked = words[at - 1].1 == "format";
        let cut = if asked { words[at - 1].0 } else { words[at].0 };
        let before = text[..cut].trim_end();
        if !asked && !before.ends_with(['.', ',', ';', ':', '!', '?', '…', '-']) {
            continue;
        }
        let rest = before.trim_end_matches([',', ';', ':', '-', ' ']);
        if rest.is_empty() {
            return None;
        }
        return Some((rest.to_string(), *instruction));
    }
    None
}

/// Where voice notes go: the file from the settings, or "me-voice notes.md" in Documents.
pub fn notes_path(lab: &LabSettings) -> PathBuf {
    let chosen = lab.notes_file.trim();
    if !chosen.is_empty() {
        return PathBuf::from(chosen);
    }
    directories::UserDirs::new()
        .and_then(|d| d.document_dir().map(Path::to_path_buf))
        .unwrap_or_else(crate::settings::data_dir)
        .join("me-voice notes.md")
}

/// One Markdown list item; further lines are indented so they stay part of it.
fn note_line(text: &str, time: &str) -> String {
    format!("- **{time}** {}\n", text.trim().replace('\n', "\n  "))
}

/// Adds a note to the end of the file; what is already there is never touched.
pub fn append_note(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    // A file edited by hand may not end with a line break.
    let needs_break = fs::read(path).is_ok_and(|b| b.last().is_some_and(|&c| c != b'\n'));
    let mut file = OpenOptions::new().create(true).append(true).open(path).with_context(|| format!("opening {}", path.display()))?;
    let line = note_line(text, &chrono::Local::now().format("%Y-%m-%d %H:%M").to_string());
    file.write_all(format!("{}{line}", if needs_break { "\n" } else { "" }).as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_in_every_case() {
        assert_eq!(code_words("Camel case user name."), "userName");
        assert_eq!(code_words("Pascal case user name"), "UserName");
        assert_eq!(code_words("snake-case user name"), "user_name");
        assert_eq!(code_words("Kebabcase sign-in page"), "sign-in-page");
    }

    #[test]
    fn a_name_ends_at_punctuation_end_case_or_the_next_case() {
        assert_eq!(code_words("Rename camel case user name, please."), "Rename userName, please.");
        assert_eq!(code_words("Rename camel case user name end case to snake case user id."), "Rename userName to user_id.");
        assert_eq!(code_words("camel case user name snake case user id"), "userName user_id");
        assert_eq!(code_words("camel case user name\nNext line"), "userName\nNext line");
    }

    #[test]
    fn names_as_the_speech_models_write_them() {
        assert_eq!(code_words("Please rename CamelCaseUserName and then run the tests."), "Please rename userName and then run the tests.");
        assert_eq!(code_words("Snake_Case_User_Id, please"), "user_id, please");
        assert_eq!(code_words("Rename Snake Case User ID and Case to Pascal Case User Account."), "Rename user_id to UserAccount.");
        assert_eq!(code_words("It is called kabob case Main Menu Item and it is blue."), "It is called main-menu-item and it is blue.");
    }

    #[test]
    fn ordinary_text_is_left_alone() {
        for text in ["We use camel case.", "In that case, stop.", "Two  spaces stay.", ""] {
            assert_eq!(code_words(text), text);
        }
    }

    #[test]
    fn a_format_needs_a_pause_or_the_word_format() {
        assert_eq!(spoken_format("The build is green. As an email."), Some(("The build is green.".into(), EMAIL)));
        assert_eq!(spoken_format("Milk, eggs and bread, as a list"), Some(("Milk, eggs and bread".into(), LIST)));
        assert_eq!(spoken_format("The build is green format as an e-mail."), Some(("The build is green".into(), EMAIL)));
        assert_eq!(spoken_format("De build is groen, in het Engels."), Some(("De build is groen".into(), ENGLISH)));
        assert_eq!(spoken_format("Please send it to me as an email."), None);
        assert_eq!(spoken_format("The manual is in English."), None);
        assert_eq!(spoken_format("As a list."), None);
        assert_eq!(spoken_format("Format as a list."), None);
    }

    #[test]
    fn notes_are_added_below_what_is_there() {
        let dir = std::env::temp_dir().join(format!("me-voice-notes-test-{}", std::process::id()));
        let path = dir.join("notes.md");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, "# Mine").unwrap();
        append_note(&path, "first\nsecond").unwrap();
        append_note(&path, "third").unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let _ = fs::remove_dir_all(&dir);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "# Mine");
        assert!(lines[1].starts_with("- **") && lines[1].ends_with("** first"));
        assert_eq!(lines[2], "  second");
        assert!(lines[3].ends_with("** third"));
    }
}
