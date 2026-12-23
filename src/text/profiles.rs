//! Per-app profiles: settings that change depending on the app in front.

use crate::settings::{AiProvider, ContextLevel, Profile, ProfileOverrides, Settings};

/// The settings to use for one dictation: the user's settings with the matching profile's
/// changes applied. `forced` (a profile name, from an extra shortcut) wins over `app`.
pub fn effective(settings: &Settings, app: Option<&str>, forced: Option<&str>) -> Settings {
    let mut out = settings.clone();
    if let Some(profile) = matching(settings, app, forced) {
        apply(&mut out, &profile.overrides);
    }
    if !out.lab.ai_on() {
        // Off in the Lab: nothing goes to an AI and nothing is read from the screen, whatever
        // the AI page was set to.
        out.ai_provider = AiProvider::Off;
        out.context = ContextLevel::Off;
        out.context_clipboard = false;
    }
    if out.lab.weak_mic {
        out.silence_level = crate::speech::weak_mic::SILENCE_LEVEL;
    }
    out
}

/// The profile for this dictation: the forced one if it exists, else the first profile
/// that lists `app` (both compared without case).
pub fn matching<'a>(settings: &'a Settings, app: Option<&str>, forced: Option<&str>) -> Option<&'a Profile> {
    let forced = forced.and_then(|name| settings.profiles.iter().find(|p| p.name.eq_ignore_ascii_case(name)));
    forced.or_else(|| {
        let app = app?;
        settings.profiles.iter().find(|p| p.apps.iter().any(|a| app_matches(a, app)))
    })
}

fn app_matches(configured: &str, actual: &str) -> bool {
    if configured.eq_ignore_ascii_case(actual) {
        return true;
    }
    #[cfg(target_os = "macos")]
    { configured.strip_suffix(".exe").is_some_and(|name| name.eq_ignore_ascii_case(actual)) }
    #[cfg(not(target_os = "macos"))]
    { false }
}

/// Copies every override that is set onto `settings`.
fn apply(settings: &mut Settings, o: &ProfileOverrides) {
    if let Some(v) = &o.language {
        settings.language = v.clone();
    }
    if let Some(v) = &o.model_id {
        settings.model_id = v.clone();
    }
    if let Some(v) = o.insert_mode {
        settings.insert_mode = v;
    }
    if let Some(v) = o.press_enter_after_paste {
        settings.press_enter_after_paste = v;
    }
    if let Some(v) = o.drop_final_period {
        settings.drop_final_period = v;
    }
    if let Some(v) = o.remove_fillers {
        settings.remove_fillers = v;
    }
    if let Some(v) = o.spoken_formatting {
        settings.spoken_formatting = v;
    }
    if let Some(v) = o.ai_polish {
        settings.ai_polish = v;
    }
    if let Some(v) = &o.ai_style {
        settings.ai_style = v.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::InsertMode;

    #[test]
    fn ai_does_nothing_while_it_is_off_in_the_lab() {
        let mut s = Settings { ai_provider: AiProvider::ClaudeCli, context: ContextLevel::Text, context_clipboard: true, ..Default::default() };
        let e = effective(&s, None, None);
        assert_eq!((e.ai_provider, e.context, e.context_clipboard), (AiProvider::Off, ContextLevel::Off, false));
        s.lab.ai = Some(true);
        assert_eq!(effective(&s, None, None), s);
    }

    fn settings() -> Settings {
        let chat = Profile {
            name: "Chat".into(),
            apps: vec!["ms-teams.exe".into(), "slack.exe".into()],
            overrides: ProfileOverrides {
                press_enter_after_paste: Some(true),
                insert_mode: Some(InsertMode::Type),
                ..Default::default()
            },
        };
        let dutch = Profile {
            name: "Nederlands".into(),
            apps: vec![],
            overrides: ProfileOverrides { language: Some("nl".into()), ..Default::default() },
        };
        Settings { profiles: vec![chat, dutch], ..Default::default() }
    }

    #[test]
    fn no_match_keeps_defaults() {
        let s = settings();
        assert_eq!(effective(&s, Some("notepad.exe"), None), s);
        assert_eq!(effective(&s, None, None), s);
        assert!(matching(&s, Some("notepad.exe"), None).is_none());
    }

    #[test]
    fn app_match_applies_overrides_only() {
        let s = settings();
        let e = effective(&s, Some("slack.exe"), None);
        assert!(e.press_enter_after_paste);
        assert_eq!(e.insert_mode, InsertMode::Type);
        assert_eq!(e.language, s.language);
    }

    #[test]
    fn forced_profile_wins_over_app() {
        let s = settings();
        let e = effective(&s, Some("ms-teams.exe"), Some("Nederlands"));
        assert_eq!(e.language, "nl");
        assert!(!e.press_enter_after_paste);
    }

    #[test]
    fn t3_code_type_profile_matches_ignoring_case() {
        let t3 = Profile {
            name: "T3 Code".into(),
            apps: vec!["t3 code (beta).exe".into()],
            overrides: ProfileOverrides { insert_mode: Some(InsertMode::Type), ..Default::default() },
        };
        let s = Settings { profiles: vec![t3], ..Default::default() };
        assert_eq!(matching(&s, Some("T3 Code (Beta).exe"), None).map(|p| p.name.as_str()), Some("T3 Code"));
        assert_eq!(effective(&s, Some("T3 CODE (BETA).EXE"), None).insert_mode, InsertMode::Type);
    }

    #[test]
    fn matching_ignores_case() {
        let s = settings();
        assert_eq!(matching(&s, Some("MS-Teams.EXE"), None).map(|p| p.name.as_str()), Some("Chat"));
        assert_eq!(matching(&s, None, Some("nederlands")).map(|p| p.name.as_str()), Some("Nederlands"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_profiles_keep_working_with_previously_added_exe_suffixes() {
        assert!(app_matches("safari.exe", "Safari"));
        assert!(app_matches("google chrome", "Google Chrome"));
        assert!(!app_matches("safari.exe", "Google Chrome"));
    }
}
