//! Recorded screens for measuring route planning and grounding offline.
//!
//! A fixture is one task in one app: the control trees of the screens the
//! person passes through and every acceptable route. Fixtures live in
//! `src-tauri/tests/fixtures/walk/<id>/fixture.json`. The recorder
//! (`walk_record_live` in `platform::win::uia`) writes screens; routes are
//! written by hand.

use super::matching::Candidate;
use crate::platform::Rect;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fixture {
    /// Format version, 1.
    pub version: u32,
    pub id: String,
    pub goal: String,
    pub app: FixtureApp,
    pub monitors: Vec<FixtureMonitor>,
    pub screens: Vec<Screen>,
    /// Every acceptable way to do the task. Empty means the app can't do it.
    pub routes: Vec<Vec<Hop>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FixtureApp {
    pub exe: String,
    pub name: String,
    pub version: String,
    pub store: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FixtureMonitor {
    pub bounds: Rect,
    pub work: Rect,
    pub scale: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Screen {
    pub title: String,
    pub window: Rect,
    pub frames: Vec<Rect>,
    /// Whether text is selected; `None` when it can't be told.
    pub selection: Option<bool>,
    pub nodes: Vec<Candidate>,
    /// File name of the masked picture, if recorded.
    pub image: Option<String>,
}

/// One expected step: on `screen`, the node with this name (and id, if not
/// empty). "@text" as the name means "select text in the document".
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hop {
    pub screen: usize,
    pub name: String,
    #[serde(default)]
    pub id: String,
}

/// The name that stands for "select text in the document" in a [`Hop`].
pub const TEXT_HOP: &str = "@text";

pub fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("walk")
}

impl Fixture {
    pub fn path(id: &str) -> PathBuf {
        fixtures_dir().join(id).join("fixture.json")
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
        serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))
    }

    /// Every fixture under `tests/fixtures/walk`, in id order.
    pub fn load_all() -> Result<Vec<Self>, String> {
        let mut found = Vec::new();
        let Ok(entries) = std::fs::read_dir(fixtures_dir()) else {
            return Ok(found);
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path().join("fixture.json"))
            .filter(|path| path.is_file())
            .collect();
        paths.sort();
        for path in paths {
            found.push(Self::load(&path)?);
        }
        Ok(found)
    }

    pub fn save(&self) -> Result<PathBuf, String> {
        let path = Self::path(&self.id);
        std::fs::create_dir_all(path.parent().expect("fixture paths have a parent"))
            .map_err(|error| error.to_string())?;
        let mut text = serde_json::to_string_pretty(self).map_err(|error| error.to_string())?;
        text.push('\n');
        std::fs::write(&path, text).map_err(|error| error.to_string())?;
        Ok(path)
    }

    /// Puts `screen` at `index` (a new one may only go right after the last),
    /// leaving every other screen and all routes alone.
    pub fn put_screen(&mut self, index: usize, screen: Screen) -> Result<(), String> {
        match index.cmp(&self.screens.len()) {
            std::cmp::Ordering::Less => self.screens[index] = screen,
            std::cmp::Ordering::Equal => self.screens.push(screen),
            std::cmp::Ordering::Greater => {
                return Err(format!("screen {index} would leave a gap after {} screens", self.screens.len()));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(title: &str) -> Screen {
        Screen { title: title.into(), ..Screen::default() }
    }

    fn fixture() -> Fixture {
        Fixture {
            version: 1,
            id: "demo".into(),
            goal: "demo".into(),
            app: FixtureApp::default(),
            monitors: vec![],
            screens: vec![screen("a"), screen("b")],
            routes: vec![vec![Hop { screen: 0, name: "X".into(), id: String::new() }]],
        }
    }

    #[test]
    fn recording_replaces_one_screen_and_keeps_the_routes() {
        let mut fixture = fixture();
        fixture.put_screen(1, screen("b2")).unwrap();
        fixture.put_screen(2, screen("c")).unwrap();
        assert_eq!(fixture.screens.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["a", "b2", "c"]);
        assert_eq!(fixture.routes.len(), 1);
        assert!(fixture.put_screen(5, screen("far")).is_err());
    }

    #[test]
    fn a_fixture_round_trips_through_json() {
        let original = fixture();
        let json = serde_json::to_string(&original).unwrap();
        assert_eq!(serde_json::from_str::<Fixture>(&json).unwrap(), original);
    }
}
