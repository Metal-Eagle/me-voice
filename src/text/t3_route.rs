//! What the start of a dictation to T3 Code means: where it goes ("To Webshop: ..."), how a new
//! chat starts ("new chat in a worktree with opus ..."), and which option answers a question.
//! Text in, decision out: nothing here talks to T3 Code.

use crate::app::apps::{T3Model, T3Project, T3Thread};
use crate::settings::T3Settings;

/// Everything a dictation can be sent to by name.
#[derive(Debug, Clone, Default)]
pub struct Places {
    /// Most recently opened first.
    pub threads: Vec<T3Thread>,
    pub projects: Vec<T3Project>,
    /// Most recently used first.
    pub models: Vec<T3Model>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum To {
    /// Nothing said about it: the thread picked on the card.
    Picked,
    Thread(T3Thread),
    /// A new thread, in this project or in that of the picked thread.
    New(Option<T3Project>),
    /// Every thread that is working.
    All,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub to: To,
    /// The message, without the words that said where it goes.
    pub text: String,
    pub worktree: bool,
    pub model: Option<T3Model>,
    pub steer: bool,
}

/// Punctuation that ends "to Webshop" or "hold on". Without it the words are part of the message.
const BREAKS: [char; 9] = [':', ',', '.', ';', '!', '?', '\n', '–', '—'];
const STEER: [&str; 5] = ["holdon", "steer", "wachteven", "wacht", "bijsturen"];
const ALL: [&str; 7] = ["toall", "toallthreads", "toeverything", "naarallemaal", "naaralles", "naaralle", "naarallethreads"];
const NEW_CHAT: [&str; 2] = ["new chat", "nieuwe chat"];
const WORKTREE: [&str; 6] = ["in a new worktree", "in a worktree", "in a work tree", "in een nieuwe worktree", "in een worktree", "in worktree"];

/// Lower case letters and digits only, so "Acme Portal" finds "Acme.Portal" and "me voice" "me-voice".
fn key(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn skip_breaks(text: &str) -> &str {
    text.trim_start_matches(|c: char| c.is_whitespace() || BREAKS.contains(&c))
}

/// The places where the text can be cut in "first words" and "the rest", nearest first. A few are
/// tried, because a name can hold a dot itself.
fn cuts(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.char_indices()
        .take(80)
        .filter(|(_, c)| BREAKS.contains(c))
        .take(4)
        .map(|(i, _)| (&text[..i], skip_breaks(&text[i..])))
        .filter(|(_, rest)| !rest.is_empty())
}

/// `text` without `words` at the start (any case), when they end at the end of a word.
fn strip_words<'a>(text: &'a str, words: &str) -> Option<&'a str> {
    let head = text.get(..words.len())?;
    let rest = &text[words.len()..];
    (head.eq_ignore_ascii_case(words) && rest.chars().next().is_none_or(|c| !c.is_alphanumeric())).then_some(rest)
}

pub fn parse(text: &str, on: &T3Settings, places: &Places) -> Route {
    let mut route = Route { to: To::Picked, text: text.trim().to_string(), worktree: false, model: None, steer: false };
    if on.steer {
        let rest = cuts(&route.text).next().filter(|(head, _)| STEER.contains(&key(head).as_str())).map(|(_, rest)| rest.to_string());
        if let Some(rest) = rest {
            route.steer = true;
            route.text = rest;
        }
    }
    if let Some(rest) = NEW_CHAT.iter().find_map(|words| strip_words(&route.text, words)) {
        let (rest, project) = if on.chat_options { chat_options(rest, places, &mut route.worktree, &mut route.model) } else { (rest, None) };
        route.to = To::New(project);
        route.text = skip_breaks(rest).to_string();
        return route;
    }
    if on.send_to_all {
        if let Some((_, rest)) = cuts(&route.text).next().filter(|(head, _)| ALL.contains(&key(head).as_str())) {
            return Route { to: To::All, text: rest.to_string(), ..route };
        }
    }
    if on.say_where {
        let named = ["to", "naar"].iter().find_map(|word| {
            let rest = strip_words(&route.text, word)?;
            cuts(rest).find_map(|(name, message)| Some((find(name, places)?, message.to_string())))
        });
        if let Some((to, message)) = named {
            return Route { to, text: message, ..route };
        }
    }
    route
}

/// "in a worktree", "with opus" and "in Webshop" right after "new chat", in any order.
fn chat_options<'a>(mut rest: &'a str, places: &Places, worktree: &mut bool, model: &mut Option<T3Model>) -> (&'a str, Option<T3Project>) {
    let mut project = None;
    loop {
        let next = rest.trim_start_matches([' ', ',']);
        if let Some(after) = WORKTREE.iter().find_map(|w| strip_words(next, w)).filter(|_| !*worktree) {
            *worktree = true;
            rest = after;
        } else if let Some((found, after)) = model_named(next, places).filter(|_| model.is_none()) {
            *model = Some(found);
            rest = after;
        } else if let Some((found, after)) = project_named(next, places).filter(|_| project.is_none()) {
            project = Some(found);
            rest = after;
        } else {
            return (rest, project);
        }
    }
}

/// "with opus": the most recently used model with that word in its name.
fn model_named<'a>(text: &'a str, places: &Places) -> Option<(T3Model, &'a str)> {
    let rest = ["with", "met"].iter().find_map(|w| strip_words(text, w))?.trim_start();
    let end = rest.find(|c: char| !c.is_alphanumeric()).unwrap_or(rest.len());
    let word = key(&rest[..end]);
    let known = |m: &&T3Model| m.model.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|part| part == word);
    // A bare number is part of a version, not a name.
    let model = places.models.iter().find(known).filter(|_| word.chars().any(char::is_alphabetic))?;
    Some((model.clone(), &rest[end..]))
}

/// "in Webshop", when a break, another option or nothing follows: "in test files" is a message.
fn project_named<'a>(text: &'a str, places: &Places) -> Option<(T3Project, &'a str)> {
    let rest = strip_words(text, "in")?.trim_start();
    let ends = rest.char_indices().filter(|(_, c)| !c.is_alphanumeric()).map(|(i, _)| i).chain([rest.len()]);
    ends.take(6).filter_map(|end| {
        let name = key(&rest[..end]);
        let after = &rest[end..];
        let next = after.trim_start();
        let option = ["in", "with", "met"].iter().any(|w| strip_words(next, w).is_some());
        if !(next.is_empty() || next.starts_with(BREAKS) || option) {
            return None;
        }
        let project = places.projects.iter().find(|p| !name.is_empty() && p.machine.is_none() && key(&p.title) == name)?;
        Some((project.clone(), after))
    }).last()
}

/// The project or thread with this name. A project means its thread you opened last. On another
/// machine the machine's name goes first: "home notes".
fn find(name: &str, places: &Places) -> Option<To> {
    let name_key = key(name);
    if name_key.is_empty() {
        return None;
    }
    let machine = |m: &Option<crate::app::apps::Machine>| m.as_ref().map(|m| key(&m.name)).unwrap_or_default();
    if let Some(t) = places.threads.iter().find(|t| !t.project_title.is_empty() && machine(&t.machine) + &key(&t.project_title) == name_key) {
        return Some(To::Thread(t.clone()));
    }
    if let Some(p) = places.projects.iter().find(|p| p.machine.is_none() && key(&p.title) == name_key) {
        return Some(To::New(Some(p.clone())));
    }
    // Part of a thread's title, when it is more than one word and fits only one thread.
    if name.split_whitespace().count() < 2 {
        return None;
    }
    let mut hits = places.threads.iter().filter(|t| (machine(&t.machine) + &key(&t.title)).contains(&name_key));
    let hit = hits.next()?;
    hits.next().is_none().then(|| To::Thread(hit.clone()))
}

/// Whether the whole dictation asks for the briefing.
pub fn is_briefing(text: &str) -> bool {
    matches!(key(text).as_str(), "briefing" | "givemeabriefing" | "whatdidimiss" | "catchmeup" | "wathebikgemist" | "praatmebij")
}

/// Spoken numbers, with what speech recognition makes of them when one is said on its own.
const NUMBERS: [&[&str]; 9] = [
    &["1", "one", "won", "first", "een", "eerste"],
    &["2", "two", "to", "too", "second", "twee", "tweede"],
    &["3", "three", "third", "drie", "derde"],
    &["4", "four", "for", "fourth", "vier", "vierde"],
    &["5", "five", "fifth", "vijf", "vijfde"],
    &["6", "six", "sixth", "zes", "zesde"],
    &["7", "seven", "seventh", "zeven", "zevende"],
    &["8", "eight", "eighth", "acht", "achtste"],
    &["9", "nine", "ninth", "negen", "negende"],
];

fn number(word: &str) -> Option<usize> {
    // "één", and "Eén" at the start of a sentence.
    let word = word.replace('é', "e");
    NUMBERS.iter().position(|names| names.contains(&word.as_str()))
}

/// Which of the options were meant: "two", "option two", "the second one", or (part of) a label.
/// With `several`, "one and three" gives both. Empty when it is none of them.
pub fn choose(spoken: &str, labels: &[String], several: bool) -> Vec<usize> {
    let said = key(spoken);
    if said.is_empty() {
        return Vec::new();
    }
    if let Some(i) = labels.iter().position(|l| key(l) == said) {
        return vec![i];
    }
    let lower = spoken.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    const FILLER: [&str; 13] = ["option", "options", "number", "numbers", "the", "and", "optie", "opties", "nummer", "de", "en", "please", "answer"];
    let mut told: Vec<&str> = words.iter().copied().filter(|w| !FILLER.contains(w)).collect();
    // "the second one": the "one" isn't a number there.
    if told.len() == 2 && told[1] == "one" {
        told.pop();
    }
    let numbers: Option<Vec<usize>> = told.iter().map(|w| number(w)).collect();
    if let Some(mut found) = numbers.filter(|n| !n.is_empty() && (several || n.len() == 1) && n.iter().all(|i| *i < labels.len())) {
        found.sort_unstable();
        found.dedup();
        return found;
    }
    // A label said inside a sentence, or the first words of one, when only one fits.
    let fits = |l: &String| {
        let l = key(l);
        (l.chars().count() >= 3 && words.iter().any(|w| *w == l)) || (l.chars().count() > 3 && said.contains(&l)) || (said.chars().count() >= 3 && l.starts_with(&said))
    };
    let found: Vec<usize> = (0..labels.len()).filter(|i| fits(&labels[*i])).collect();
    if found.len() == 1 || several { found } else { Vec::new() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::apps::Machine;

    fn thread(id: &str, project: &str, title: &str) -> T3Thread {
        T3Thread { id: id.into(), project: format!("p-{project}"), project_title: project.into(), title: title.into(), machine: None }
    }

    fn places() -> Places {
        let home = Some(Machine { id: "env".into(), name: "Home".into() });
        Places {
            threads: vec![
                thread("g1", "Webshop", "Fix the rounding"),
                thread("g2", "Webshop", "Older work"),
                thread("c1", "Acme.Portal", "Lab function plan"),
                T3Thread { machine: home, ..thread("h1", "notes", "Sync lists") },
            ],
            projects: ["Webshop", "Acme.Portal", "me-voice", "test"].map(|t| T3Project { id: format!("p-{t}"), title: t.into(), machine: None }).to_vec(),
            models: ["claude-opus-5-6", "claude-haiku-5-5", "claude-opus-5-5"].map(|m| T3Model { instance: "claudeAgent".into(), model: m.into() }).to_vec(),
        }
    }

    fn route(text: &str) -> Route {
        parse(text, &T3Settings::default(), &places())
    }

    fn thread_id(r: &Route) -> &str {
        match &r.to {
            To::Thread(t) => &t.id,
            other => panic!("not a thread: {other:?}"),
        }
    }

    #[test]
    fn a_project_name_goes_to_its_last_thread() {
        let r = route("To Webshop: fix the rounding test.");
        assert_eq!((thread_id(&r), r.text.as_str()), ("g1", "fix the rounding test."));
        let r = route("Naar Acme Portal, kijk naar de tests");
        assert_eq!((thread_id(&r), r.text.as_str()), ("c1", "kijk naar de tests"));
        // The dot is part of the name.
        assert_eq!(thread_id(&route("To Acme.Portal: go")), "c1");
        // No thread yet: a new one.
        assert!(matches!(route("To me voice: hello").to, To::New(Some(p)) if p.title == "me-voice"));
    }

    #[test]
    fn ordinary_sentences_are_not_routed() {
        for text in ["To Webshop we add a field", "To be honest, this fails", "to test: ", "Today, fix it", "Look at Webshop: it fails", "To the lab, now"] {
            assert_eq!(route(text), Route { to: To::Picked, text: text.trim().into(), worktree: false, model: None, steer: false }, "{text}");
        }
    }

    #[test]
    fn a_thread_title_needs_two_words_and_one_match() {
        assert_eq!(thread_id(&route("To lab function: go on")), "c1");
        assert_eq!(route("To older: go on").to, To::Picked);
    }

    #[test]
    fn other_machines_need_their_name() {
        assert_eq!(thread_id(&route("To Home notes: sync")), "h1");
        assert_eq!(route("To notes: sync").to, To::Picked);
    }

    #[test]
    fn to_all_and_steer() {
        let r = route("To all: pull main first");
        assert_eq!((r.to, r.text.as_str()), (To::All, "pull main first"));
        assert_eq!(route("To all the people here, hello").to, To::Picked);
        let r = route("Hold on, use the other file");
        assert!(r.steer && r.to == To::Picked && r.text == "use the other file");
        let r = route("Hold on. To Webshop: stop there");
        assert!(r.steer && thread_id(&r) == "g1" && r.text == "stop there");
        assert!(!route("Hold on to that thought").steer);
    }

    #[test]
    fn new_chat_takes_options_in_any_order() {
        let r = route("New chat in a worktree with Opus in Webshop: fix it");
        assert!(r.worktree && r.text == "fix it");
        assert_eq!(r.model.unwrap().model, "claude-opus-5-6");
        assert!(matches!(r.to, To::New(Some(p)) if p.title == "Webshop"));
        let r = route("Nieuwe chat met haiku, in een worktree. Maak een plan");
        assert!(r.worktree && r.text == "Maak een plan" && r.model.is_some());
        let r = route("New chat, fix the build.");
        assert_eq!((r.to, r.text.as_str(), r.worktree), (To::New(None), "fix the build.", false));
    }

    #[test]
    fn new_chat_words_that_are_the_message_stay() {
        assert_eq!(route("New chat with unit tests for the parser").text, "with unit tests for the parser");
        assert_eq!(route("New chat in test files there is a bug").text, "in test files there is a bug");
        assert_eq!(route("New chat with 5 tests").text, "with 5 tests");
        assert_eq!(route("New chats are fine").to, To::Picked);
    }

    #[test]
    fn every_switch_works() {
        let off = T3Settings { say_where: false, chat_options: false, steer: false, send_to_all: false, ..Default::default() };
        for text in ["To Webshop: fix", "To all: fix", "Hold on, fix"] {
            let r = parse(text, &off, &places());
            assert!(r.to == To::Picked && !r.steer && r.text == text);
        }
        let r = parse("New chat in a worktree: fix", &off, &places());
        assert!(r.to == To::New(None) && !r.worktree && r.text == "in a worktree: fix");
    }

    #[test]
    fn odd_text_does_not_panic() {
        for text in ["", " ", "tó: é", "naar: x", "to :", "new chat", "é", "to ünï, ç", "new chat in", "new chat with"] {
            route(text);
        }
        assert_eq!(route("new chat").text, "");
    }

    #[test]
    fn options_by_number_or_label() {
        let labels: Vec<String> = ["Small fix (Recommended)", "Rewrite", "Do nothing"].map(String::from).to_vec();
        let one = |s: &str| choose(s, &labels, false);
        for (said, want) in [("Two.", 1), ("Option two", 1), ("the second one", 1), ("Nummer drie", 2), ("Eén", 0), ("1", 0), ("rewrite", 1), ("The rewrite please", 1), ("small fix", 0), ("to", 1)] {
            assert_eq!(one(said), vec![want], "{said}");
        }
        for said in ["four", "one and two", "I want something else", "", "nine lives"] {
            assert!(one(said).is_empty(), "{said}");
        }
        assert_eq!(choose("one and three", &labels, true), vec![0, 2]);
    }

    #[test]
    fn yes_and_no_are_answers_when_they_are_options() {
        let labels: Vec<String> = ["Yes", "No"].map(String::from).to_vec();
        assert_eq!(choose("Yes.", &labels, false), vec![0]);
        assert_eq!(choose("no", &labels, false), vec![1]);
        assert!(choose("I don't know", &labels, false).is_empty());
    }

    #[test]
    fn briefing_only_as_the_whole_dictation() {
        assert!(is_briefing("What did I miss?") && is_briefing("Briefing.") && is_briefing("Wat heb ik gemist?"));
        assert!(!is_briefing("Write a briefing for the team"));
    }
}
