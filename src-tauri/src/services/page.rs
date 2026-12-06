//! What Clickiee knows about the page an assignment came from: a short name,
//! free-text notes, and the address, all scrubbed. Remembered per site.

use super::{
    calendar::Draft,
    deadline::Deadline,
    privacy,
    settings::{Settings, SiteProfile},
};
use crate::platform::Context;
use serde::Serialize;

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct PageInfo {
    /// Scrubbed host and path ("" outside a browser, or when the address was masked).
    pub site: String,
    pub name: String,
    pub about: String,
    /// A saved profile matched this page.
    pub remembered: bool,
}

const SUFFIXES: [&str; 6] = ["Google Chrome", "Microsoft Edge", "Mozilla Firefox", "Brave", "Opera", "Vivaldi"];

/// The saved profile whose site is this page's, or the longest one that is a
/// path prefix of it. Prefixes match whole path segments only.
pub fn profile_for<'a>(settings: &'a Settings, site: &str) -> Option<&'a SiteProfile> {
    if site.is_empty() { return None; }
    settings.sites.iter()
        .filter(|profile| !profile.site.is_empty()
            && (site == profile.site
                || site.strip_prefix(profile.site.as_str()).is_some_and(|rest| rest.starts_with('/'))))
        .max_by_key(|profile| profile.site.len())
}

fn clip(text: &str, max: usize) -> String {
    privacy::scrub(text.trim()).0.chars().take(max).collect::<String>().trim().to_owned()
}

fn capitalized(slug: &str) -> String {
    slug.split(['-', '_']).filter(|word| !word.is_empty()).map(|word| {
        let mut chars = word.chars();
        chars.next().map(|first| first.to_uppercase().chain(chars).collect::<String>()).unwrap_or_default()
    }).collect::<Vec<_>>().join(" ")
}

fn course_slug(site: &str) -> Option<&str> {
    let mut parts = site.split('/');
    (parts.next()? == "coursera.org" && parts.next()? == "learn")
        .then(|| parts.next()).flatten().filter(|slug| !slug.is_empty())
}

fn name_from_title(title: &str, site: &str) -> String {
    let mut title = title.trim();
    for browser in SUFFIXES {
        let tail = [" - ", " – ", " — "].iter().find_map(|sep| title.strip_suffix(&format!("{sep}{browser}")));
        if let Some(rest) = tail { title = rest; break; }
    }
    let last = title.split(" | ").flat_map(|part| part.split(" - ")).flat_map(|part| part.split(" – ")).last().unwrap_or("").trim();
    let host = privacy::host(site).to_ascii_lowercase();
    let label = host.split('.').next().unwrap_or("");
    let lowered = last.to_ascii_lowercase();
    if lowered.is_empty() || lowered == host || (!label.is_empty() && lowered == label) {
        String::new()
    } else {
        last.to_owned()
    }
}

/// The name and notes to offer for this page, using a saved profile when there is one.
pub fn suggest(settings: &Settings, context: &Context) -> PageInfo {
    let site = if context.site.contains(privacy::MASK) { String::new() } else { context.site.clone() };
    if let Some(profile) = profile_for(settings, &site) {
        return PageInfo { site, name: clip(&profile.name, 60), about: clip(&profile.about, 500), remembered: true };
    }
    let name = match course_slug(&site) {
        Some(slug) => capitalized(slug),
        None => name_from_title(&context.title, &site),
    };
    PageInfo { name: clip(&name, 60), site, about: String::new(), remembered: false }
}

/// The event for this deadline with the page's name, details and link added.
pub fn decorate(deadline: &Deadline, page: &PageInfo) -> Draft {
    let mut draft = deadline.draft.clone();
    let name = page.name.trim();
    if !name.is_empty() && !deadline.name.to_lowercase().contains(&name.to_lowercase()) {
        draft.title = format!("{name}: {} due", deadline.name);
    }
    let mut lines = Vec::new();
    let details = deadline.details.join(" · ");
    let first = [deadline.kind.as_str(), details.as_str()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
    if !first.is_empty() { lines.push(first); }
    if !page.about.trim().is_empty() { lines.push(page.about.trim().to_owned()); }
    if !page.site.is_empty() && !page.site.contains(privacy::MASK) { lines.push(format!("https://{}", page.site)); }
    draft.notes = lines.join("\n");
    draft
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono_tz::Tz;

    fn settings(sites: &[&str]) -> Settings {
        Settings {
            sites: sites.iter().map(|site| SiteProfile { site: (*site).into(), name: format!("Name of {site}"), ..Default::default() }).collect(),
            ..Settings::default()
        }
    }

    fn deadline() -> Deadline {
        let text = "Graded Assignment\nTopic 1 checklist\nStart assignment\nDue Dec 14, 10:00 PM +08\nUnlimited attempts";
        crate::services::deadline::from_page(text, "Asia/Singapore".parse::<Tz>().unwrap(), "2026-12-06T00:00:00Z".parse().unwrap()).unwrap()
    }

    fn context(site: &str, title: &str) -> Context {
        Context { site: site.into(), title: title.into(), ..Context::default() }
    }

    #[test]
    fn prefixes_match_whole_segments_and_the_longest_wins() {
        let config = settings(&["coursera.org/learn/ds", "coursera.org", "coursera.org/learn/ds/lecture"]);
        assert!(profile_for(&config, "coursera.org/learn/dsa").is_some_and(|p| p.site == "coursera.org"));
        assert!(profile_for(&config, "coursera.org/learn/ds/home").is_some_and(|p| p.site == "coursera.org/learn/ds"));
        assert!(profile_for(&config, "coursera.org/learn/ds/lecture/1").is_some_and(|p| p.site == "coursera.org/learn/ds/lecture"));
        assert!(profile_for(&settings(&["coursera.org/learn/ds"]), "coursera.org/learn/dsa").is_none());
        assert!(profile_for(&config, "").is_none());
    }

    #[test]
    fn coursera_slug_becomes_a_course_name() {
        let page = suggest(&Settings::default(), &context("coursera.org/learn/data-structures/home/week/1", "Anything"));
        assert_eq!((page.name.as_str(), page.remembered), ("Data Structures", false));
    }

    #[test]
    fn browser_suffix_and_site_label_are_removed_from_titles() {
        let config = Settings::default();
        assert_eq!(suggest(&config, &context("example.com/x", "Week 2 | Intro to Rust - Google Chrome")).name, "Intro to Rust");
        assert_eq!(suggest(&config, &context("coursera.org/home", "Topic 1 | Coursera - Microsoft Edge")).name, "");
        assert_eq!(suggest(&config, &context("", "")).name, "");
    }

    #[test]
    fn a_saved_profile_is_used_first() {
        let page = suggest(&settings(&["coursera.org"]), &context("coursera.org/learn/x", ""));
        assert_eq!((page.name.as_str(), page.remembered), ("Name of coursera.org", true));
    }

    #[test]
    fn no_link_when_the_site_is_empty_or_masked() {
        let found = deadline();
        let none = decorate(&found, &PageInfo { site: String::new(), name: String::new(), about: String::new(), remembered: false });
        assert!(!none.notes.contains("https://"));
        let masked = suggest(&Settings::default(), &context(&format!("x.test/{}", privacy::MASK), ""));
        assert_eq!(masked.site, "");
        assert!(!decorate(&found, &masked).notes.contains("https://"));
    }

    #[test]
    fn title_and_notes_carry_the_page() {
        let found = deadline();
        let page = PageInfo { site: "coursera.org/learn/ds".into(), name: "Data Structures".into(), about: "Weekly checklist".into(), remembered: false };
        let draft = decorate(&found, &page);
        assert_eq!(draft.title, "Data Structures: Topic 1 checklist due");
        assert_eq!(draft.notes, "Graded Assignment · Unlimited attempts\nWeekly checklist\nhttps://coursera.org/learn/ds");
        assert_eq!(draft.assignment_reminder, Some(true));
    }

    #[test]
    fn the_name_is_not_repeated_in_the_title() {
        let page = PageInfo { site: String::new(), name: "topic 1".into(), about: String::new(), remembered: false };
        assert_eq!(decorate(&deadline(), &page).title, "Topic 1 checklist due");
    }
}
