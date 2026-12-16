//! User settings (JSON in the app config directory, cached in memory) and the
//! Scheduley credential (kept in the OS secret store, never in the JSON).

use super::privacy;
use crate::platform::{Native, SecretStore};
use chrono::NaiveTime;
use serde::{Deserialize, Deserializer, Serialize};
use std::{fs, path::PathBuf, sync::Mutex};
use tauri::{AppHandle, Manager};

#[derive(Clone, Serialize, Deserialize)]
pub struct Skill {
    pub executable: String,
    pub keyword: String,
    pub instructions: String,
    #[serde(default)]
    pub calendar_id: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Server {
    pub name: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub gui: bool,
}

/// What Clickiee remembers about a site, so assignment events carry its name and notes.
#[derive(Clone, Serialize, Deserialize, Default, PartialEq, Debug)]
#[serde(default)]
pub struct SiteProfile {
    /// Host and optional path prefix, normalized by `privacy::site`.
    pub site: String,
    /// Short label for event titles.
    pub name: String,
    /// Free text for the model and the event notes.
    pub about: String,
    /// Preferred calendar; may be empty.
    pub calendar_id: String,
}

/// Where practice sessions before a deadline may be proposed.
#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
#[serde(default)]
pub struct Practice {
    pub enabled: bool,
    #[serde(deserialize_with = "sessions_in")]
    pub sessions: u8,
    #[serde(deserialize_with = "minutes_in")]
    pub minutes: u16,
    pub day_start: String,
    pub day_end: String,
    #[serde(deserialize_with = "hours_in")]
    pub buffer_hours: u16,
}

/// Reads any JSON number and clamps it into `min..=max`, so a hand-edited file
/// or an out-of-range number field cannot make the whole settings object fail.
fn clamped<'de, D: Deserializer<'de>>(d: D, min: i64, max: i64) -> Result<i64, D::Error> {
    let value = f64::deserialize(d)?;
    Ok(if value.is_finite() { (value.round() as i64).clamp(min, max) } else { min })
}
fn sessions_in<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> { clamped(d, 0, 6).map(|v| v as u8) }
fn minutes_in<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> { clamped(d, 15, 240).map(|v| v as u16) }
fn hours_in<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> { clamped(d, 0, 72).map(|v| v as u16) }

impl Default for Practice {
    fn default() -> Self {
        Self {
            enabled: true,
            sessions: 2,
            minutes: 60,
            day_start: "09:00".into(),
            day_end: "22:00".into(),
            buffer_hours: 12,
        }
    }
}

pub const MAX_SITES: usize = 100;
const MAX_REMINDER_MINUTES: u32 = 14 * 24 * 60;

fn clip(text: &str, max: usize) -> String {
    text.trim().chars().take(max).collect::<String>().trim().to_owned()
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub scheduley_url: String,
    pub text_model: String,
    pub vision_model: String,
    pub time_zone: String,
    pub selection_hotkey: String,
    pub snip_hotkey: String,
    pub blocklist: Vec<String>,
    pub skills: Vec<Skill>,
    pub servers: Vec<Server>,
    /// Show suggestions after resting the pointer on text (cursor mode only).
    pub peek_enabled: bool,
    /// In cursor mode, highlighting text shows suggestions about it right away.
    pub highlight_peek: bool,
    /// How long the pointer must rest before suggestions appear.
    pub peek_delay_ms: u64,
    /// Double-click empty space to start selecting an area (cursor mode only).
    pub snap_on_double_click: bool,
    /// Minutes Ollama keeps the model loaded after an answer; 0 unloads at once.
    pub keep_model_minutes: u64,
    /// Show the floating cursor-mode button.
    pub show_toggle: bool,
    /// Alt+Shift+C opens the current suggestion (or focuses the card). When
    /// off, the key is released for other apps. Saved by its switch.
    pub open_hotkey: bool,
    /// Where the floating button was last dragged to (physical pixels).
    pub toggle_position: Option<[i32; 2]>,
    /// Install signed updates when Clickiee is idle.
    pub auto_update: bool,
    /// Folder holding signed updates. Empty uses the build's GitHub or folder default.
    pub update_dir: String,
    /// Sites the user asked Clickiee to remember.
    pub sites: Vec<SiteProfile>,
    /// Minutes before an assignment deadline for Windows reminders.
    pub deadline_reminders: Vec<u32>,
    pub practice: Practice,
    /// Press [`Settings::voice_hotkey`] to ask out loud. Needs the Whisper model.
    pub voice_enabled: bool,
    pub voice_hotkey: String,
    /// One of [`VOICE_MODELS`].
    pub voice_model: String,
    /// Read answers to voice questions aloud.
    pub speak_answers: bool,
    /// A Windows voice id; `None` uses the default voice.
    pub voice_name: Option<String>,
    /// More AI chat apps (`name.exe`) or sites (`host` or `host/path`) where
    /// text you are typing offers "Improve this prompt" first.
    pub ai_chats: Vec<String>,
    /// Apps or sites you draft prompts in: text there that reads like a
    /// request to an AI offers "Improve this prompt" first.
    pub prompt_drafts: Vec<String>,
    /// In cursor mode, pausing while typing in an AI chat box offers to
    /// improve the prompt.
    pub prompt_nudge: bool,
}

/// Whisper models Clickiee knows how to download and verify.
pub const VOICE_MODELS: [&str; 2] = ["base.en", "tiny.en"];
const MAX_VOICE_NAME: usize = 300;

impl Default for Settings {
    fn default() -> Self {
        Self {
            scheduley_url: String::new(),
            text_model: "qwen3:8b".into(),
            vision_model: "qwen2.5vl:7b".into(),
            time_zone: iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".into()),
            selection_hotkey: "Alt+Shift+Space".into(),
            snip_hotkey: "Alt+Shift+S".into(),
            blocklist: vec![],
            skills: vec![],
            servers: vec![],
            peek_enabled: true,
            highlight_peek: true,
            peek_delay_ms: 600,
            snap_on_double_click: true,
            keep_model_minutes: 15,
            show_toggle: true,
            open_hotkey: true,
            toggle_position: None,
            auto_update: true,
            update_dir: String::new(),
            sites: Vec::new(),
            deadline_reminders: vec![1440, 60],
            practice: Practice::default(),
            voice_enabled: false,
            voice_hotkey: "Alt+Shift+V".into(),
            voice_model: VOICE_MODELS[0].into(),
            speak_answers: true,
            voice_name: None,
            ai_chats: Vec::new(),
            prompt_drafts: PROMPT_DRAFTS.iter().map(|&entry| entry.to_owned()).collect(),
            prompt_nudge: true,
        }
    }
}

/// Where prompts are drafted by default: Notepad, Obsidian, Notion (the app
/// and the site) and Notes.
const PROMPT_DRAFTS: [&str; 5] = ["notepad.exe", "obsidian.exe", "notion.exe", "notion.so", "notes.exe"];
/// Most entries in each list of prompt places.
pub const MAX_PROMPT_PLACES: usize = 50;

/// One entry of a list of prompt places: a program's file name (`name.exe`,
/// lowercase, without a folder) or a site as `privacy::site` writes it.
/// `None` for anything else.
fn prompt_place(entry: &str) -> Option<String> {
    let entry = entry.trim().to_lowercase();
    if entry.ends_with(".exe") {
        let name = entry.rsplit(['\\', '/']).next().unwrap_or_default().trim();
        let valid = name.len() > 4 && name.len() <= 100
            && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' '));
        return valid.then(|| name.to_owned());
    }
    let site = privacy::site(&entry);
    (!site.is_empty() && site.len() <= 100 && !site.contains(privacy::MASK)).then_some(site)
}

impl Practice {
    fn sanitized(&self) -> Self {
        let defaults = Self::default();
        let time = |text: &str| NaiveTime::parse_from_str(text.trim(), "%H:%M").ok();
        let (day_start, day_end) = match (time(&self.day_start), time(&self.day_end)) {
            (Some(start), Some(end)) if end > start => (start, end),
            _ => (time(&defaults.day_start).unwrap(), time(&defaults.day_end).unwrap()),
        };
        Self {
            enabled: self.enabled,
            sessions: self.sessions.min(6),
            minutes: (self.minutes.clamp(15, 240) / 15) * 15,
            day_start: day_start.format("%H:%M").to_string(),
            day_end: day_end.format("%H:%M").to_string(),
            buffer_hours: self.buffer_hours.min(72),
        }
    }
}

impl Settings {
    /// Brings the deadline, site and practice settings into their valid ranges,
    /// so a hand-edited file or an old form cannot store nonsense.
    pub fn sanitize_deadlines(&mut self) {
        self.deadline_reminders.retain(|minutes| (1..=MAX_REMINDER_MINUTES).contains(minutes));
        self.deadline_reminders.sort_unstable_by(|a, b| b.cmp(a));
        self.deadline_reminders.dedup();
        self.deadline_reminders.truncate(4);
        let mut sites: Vec<SiteProfile> = Vec::new();
        for profile in std::mem::take(&mut self.sites) {
            let site = privacy::site(&profile.site);
            if site.is_empty() || site.contains(privacy::MASK) { continue; }
            let profile = SiteProfile {
                name: clip(&privacy::scrub(&profile.name).0, 60),
                about: clip(&privacy::scrub(&profile.about).0, 500),
                calendar_id: profile.calendar_id.trim().to_owned(),
                site,
            };
            // The last entry for a site wins.
            sites.retain(|prior| prior.site != profile.site);
            sites.push(profile);
        }
        // Keep the newest entries.
        let excess = sites.len().saturating_sub(MAX_SITES);
        sites.drain(..excess);
        self.sites = sites;
        self.practice = self.practice.sanitized();
    }

    /// Adds or replaces what is remembered for a site, keeping its preferred calendar.
    pub fn remember_site(&mut self, site: &str, name: &str, about: &str) -> Result<(), String> {
        let known = self.sites.iter().any(|profile| profile.site == site);
        if !known && self.sites.len() >= MAX_SITES {
            return Err(format!("Clickiee remembers up to {MAX_SITES} sites. Remove one in Settings \u{2192} Remembered sites."));
        }
        let calendar_id = self.sites.iter().find(|profile| profile.site == site)
            .map(|profile| profile.calendar_id.clone()).unwrap_or_default();
        self.sites.retain(|profile| profile.site != site);
        self.sites.push(SiteProfile {
            site: site.to_owned(), name: name.to_owned(), about: about.to_owned(), calendar_id,
        });
        self.sanitize_deadlines();
        if self.sites.iter().any(|profile| profile.site == site) { Ok(()) }
        else { Err("This page\u{2019}s address can\u{2019}t be remembered.".into()) }
    }

    /// Brings the voice settings into their valid ranges: an unknown model
    /// falls back to the default, and a blank hotkey or voice is reset.
    pub fn sanitize_voice(&mut self) {
        let defaults = Self::default();
        if !VOICE_MODELS.contains(&self.voice_model.trim()) {
            self.voice_model = defaults.voice_model;
        }
        self.voice_model = self.voice_model.trim().to_owned();
        self.voice_hotkey = self.voice_hotkey.trim().to_owned();
        if self.voice_hotkey.is_empty() {
            self.voice_hotkey = defaults.voice_hotkey;
        }
        self.voice_name = self
            .voice_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty() && name.len() <= MAX_VOICE_NAME)
            .map(str::to_owned);
    }

    /// Brings the lists of prompt places into one form: program file names
    /// and sites, lowercase, without repeats, at most [`MAX_PROMPT_PLACES`].
    pub fn sanitize_prompts(&mut self) {
        for list in [&mut self.ai_chats, &mut self.prompt_drafts] {
            let mut kept: Vec<String> = Vec::new();
            for place in std::mem::take(list).iter().filter_map(|entry| prompt_place(entry)) {
                if !kept.contains(&place) && kept.len() < MAX_PROMPT_PLACES {
                    kept.push(place);
                }
            }
            *list = kept;
        }
    }

    /// Clamped hover delay, so a hand-edited file cannot make peeks instant or unreachable.
    pub fn peek_delay(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.peek_delay_ms.clamp(250, 3000))
    }
}

static CACHE: Mutex<Option<Settings>> = Mutex::new(None);

fn path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_config_dir()
        .map_err(|_| "Settings directory is unavailable.")?
        .join("settings.json"))
}

/// The current settings. The file is read once and then served from memory;
/// `save` keeps the cache in step.
pub fn load(app: &AppHandle) -> Result<Settings, String> {
    if let Some(settings) = CACHE.lock().unwrap().clone() {
        return Ok(settings);
    }
    let settings = read_file(path(app)?)?;
    *CACHE.lock().unwrap() = Some(settings.clone());
    Ok(settings)
}

pub fn read_file(path: PathBuf) -> Result<Settings, String> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|_| "Clickiee settings are invalid.".to_owned()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(_) => Err("Clickiee settings could not be read.".into()),
    }
}

pub fn save(app: &AppHandle, settings: &Settings) -> Result<(), String> {
    let path = path(app)?;
    fs::create_dir_all(path.parent().unwrap())
        .map_err(|_| "Could not create the settings directory.")?;
    let bytes = serde_json::to_vec_pretty(settings).map_err(|_| "Could not encode settings.")?;
    let staging = path.with_extension("tmp");
    fs::write(&staging, bytes)
        .and_then(|_| fs::rename(&staging, &path))
        .map_err(|_| "Could not save settings.".to_owned())?;
    *CACHE.lock().unwrap() = Some(settings.clone());
    Ok(())
}

fn credential_key(url: &str) -> String {
    format!("Clickiee/Scheduley/{url}")
}

pub fn credential(url: &str) -> Result<String, String> {
    Native::read(&credential_key(url))
}

pub fn store_credential(url: &str, token: &str) -> Result<(), String> {
    Native::write(&credential_key(url), token)
}

pub fn forget_credential(url: &str) -> Result<(), String> {
    Native::delete(&credential_key(url))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(site: &str, name: &str) -> SiteProfile {
        SiteProfile { site: site.into(), name: name.into(), ..Default::default() }
    }

    #[test]
    fn old_files_get_deadline_defaults() {
        let config: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(config.deadline_reminders, [1440, 60]);
        assert!(config.sites.is_empty());
        assert_eq!(config.practice, Practice::default());
    }

    #[test]
    fn old_files_get_voice_defaults() {
        let config: Settings = serde_json::from_str(r#"{"show_toggle": false}"#).unwrap();
        assert!(!config.voice_enabled);
        assert_eq!(config.voice_hotkey, "Alt+Shift+V");
        assert_eq!(config.voice_model, "base.en");
        assert!(config.speak_answers);
        assert_eq!(config.voice_name, None);
    }

    #[test]
    fn old_files_get_prompt_defaults() {
        let config: Settings = serde_json::from_str(r#"{"show_toggle": false}"#).unwrap();
        assert!(config.ai_chats.is_empty());
        assert_eq!(config.prompt_drafts, ["notepad.exe", "obsidian.exe", "notion.exe", "notion.so", "notes.exe"]);
        assert!(config.prompt_nudge);
    }

    #[test]
    fn prompt_places_are_normalized_deduplicated_and_bounded() {
        let mut config = Settings::default();
        config.ai_chats = vec![
            " https://www.Chat.Example.test/c/1?token=secret ".into(),
            "C:\\Program Files\\Assistant\\Assistant.EXE".into(),
            "assistant.exe".into(),
            "".into(),
            "bad<name>.exe".into(),
            "chat.example.test/c/1".into(),
        ];
        config.prompt_drafts = (0..80).map(|i| format!("app{i}.exe")).collect();
        config.sanitize_prompts();
        assert_eq!(config.ai_chats, ["chat.example.test/c/1", "assistant.exe"]);
        assert_eq!(config.prompt_drafts.len(), MAX_PROMPT_PLACES);
        assert_eq!(config.prompt_drafts[0], "app0.exe");
    }

    #[test]
    fn voice_settings_fall_back_when_invalid() {
        let mut config = Settings::default();
        config.voice_model = "large-v3".into();
        config.voice_hotkey = "  ".into();
        config.voice_name = Some("   ".into());
        config.sanitize_voice();
        assert_eq!((config.voice_model.as_str(), config.voice_hotkey.as_str()), ("base.en", "Alt+Shift+V"));
        assert_eq!(config.voice_name, None);
        config.voice_model = " tiny.en ".into();
        config.voice_name = Some(" voice-id ".into());
        config.sanitize_voice();
        assert_eq!(config.voice_model, "tiny.en");
        assert_eq!(config.voice_name.as_deref(), Some("voice-id"));
    }

    #[test]
    fn reminders_are_bounded_sorted_and_unique() {
        let mut config = Settings::default();
        config.deadline_reminders = vec![60, 0, 1440, 60, 30_000, 180, 10_080, 5];
        config.sanitize_deadlines();
        assert_eq!(config.deadline_reminders, [10_080, 1440, 180, 60]);
    }

    #[test]
    fn sites_are_normalized_and_the_last_entry_wins() {
        let mut config = Settings::default();
        config.sites = vec![
            site("https://www.Coursera.org/learn/ds?token=1", "Old"),
            site("coursera.org/learn/ds/", "New"),
            site("", "Nothing"),
            site("https://x.test/reset/sch_1234567890123456789012345678901234567890123", "Masked"),
        ];
        config.sanitize_deadlines();
        assert_eq!(config.sites.len(), 1);
        assert_eq!((config.sites[0].site.as_str(), config.sites[0].name.as_str()), ("coursera.org/learn/ds", "New"));
    }

    #[test]
    fn site_text_is_clipped() {
        let mut config = Settings::default();
        config.sites = vec![SiteProfile { site: "a.test".into(), name: "n".repeat(90), about: "a".repeat(900), ..Default::default() }];
        config.sanitize_deadlines();
        assert_eq!((config.sites[0].name.len(), config.sites[0].about.len()), (60, 500));
    }

    #[test]
    fn practice_falls_back_when_times_are_invalid() {
        let mut config = Settings::default();
        config.practice = Practice { sessions: 9, minutes: 20, day_start: "22:00".into(), day_end: "09:00".into(), buffer_hours: 100, enabled: false };
        config.sanitize_deadlines();
        assert_eq!(config.practice, Practice { enabled: false, sessions: 6, minutes: 15, buffer_hours: 72, ..Practice::default() });
    }

    #[test]
    fn out_of_range_practice_numbers_are_clamped() {
        let config: Settings = serde_json::from_str(r#"{"practice":{"sessions":300,"minutes":-5,"buffer_hours":1000000}}"#).unwrap();
        assert_eq!((config.practice.sessions, config.practice.minutes, config.practice.buffer_hours), (6, 15, 72));
        let config: Settings = serde_json::from_str(r#"{"practice":{"sessions":2.4,"minutes":61}}"#).unwrap();
        assert_eq!((config.practice.sessions, config.practice.minutes), (2, 61));
    }

    fn full() -> Settings {
        let mut config = Settings::default();
        config.sites = (0..MAX_SITES).map(|i| site(&format!("s{i}.test"), "n")).collect();
        config
    }

    #[test]
    fn a_full_list_refuses_a_new_site_but_updates_an_existing_one() {
        let mut config = full();
        assert!(config.remember_site("new.test", "New", "").is_err());
        assert_eq!(config.sites.len(), MAX_SITES);
        assert!(config.sites.iter().all(|profile| profile.site != "new.test"));
        config.remember_site("s5.test", "Renamed", "").unwrap();
        assert_eq!(config.sites.len(), MAX_SITES);
        assert!(config.sites.iter().any(|profile| profile.site == "s5.test" && profile.name == "Renamed"));
    }

    #[test]
    fn sanitize_keeps_the_newest_hundred_sites() {
        let mut config = Settings::default();
        config.sites = (0..150).map(|i| site(&format!("s{i}.test"), "n")).collect();
        config.sanitize_deadlines();
        assert_eq!(config.sites.len(), MAX_SITES);
        assert_eq!(config.sites[0].site, "s50.test");
        assert_eq!(config.sites[MAX_SITES - 1].site, "s149.test");
    }

    #[test]
    fn remembering_a_site_keeps_its_calendar() {
        let mut config = Settings::default();
        config.sites = vec![SiteProfile { site: "a.test".into(), calendar_id: "cal".into(), ..Default::default() }];
        config.remember_site("a.test", "Course", "About it").unwrap();
        assert_eq!(config.sites, [SiteProfile { site: "a.test".into(), name: "Course".into(), about: "About it".into(), calendar_id: "cal".into() }]);
    }
}
