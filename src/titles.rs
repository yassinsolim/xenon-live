//! The titles a server knows by name: one `<title_id>.json` each in
//! `XENON_LIVE_TITLES_DIR`. A title without one works too, on its clients' word
//! and within tighter bounds. `examples/titles/` describes the format.

use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
    sync::Arc,
};

use rusqlite::{Result as DbResult, params};
use serde::{Deserialize, de::IgnoredAny};

use crate::{
    db::Db,
    leaderboards::Mode,
    models::{TitleId, check_name, check_text},
};

const ACHIEVEMENTS_MAX: usize = 512;
const BOARDS_MAX: usize = 256;
/// The most one achievement may give, and all of a title's together.
const GAMERSCORE_MAX: u16 = 1000;
const TITLE_GAMERSCORE_MAX: u32 = 5000;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Title {
    /// For editors that check a file as it is written.
    #[serde(rename = "$schema", default)]
    _schema: Option<IgnoredAny>,
    pub title_id: TitleId,
    pub title_name: String,
    #[serde(default)]
    pub achievements: Vec<Achievement>,
    /// When there are any, the title has no others.
    #[serde(default)]
    pub leaderboards: Vec<Board>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Achievement {
    pub id: u16,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub gamerscore: u16,
    #[serde(default)]
    pub secret: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Board {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub mode: Mode,
}

impl Title {
    pub fn achievement(&self, id: u16) -> Option<&Achievement> {
        self.achievements.iter().find(|achievement| achievement.id == id)
    }

    pub fn board(&self, id: &str) -> Option<&Board> {
        self.leaderboards.iter().find(|board| board.id == id)
    }

    fn check(&self) -> Result<(), String> {
        let named = |what: &str, name: &str, max| match check_text(what, name, max) {
            Ok(()) if name.trim().is_empty() => Err(format!("{what} is empty")),
            Ok(()) => Ok(()),
            Err(error) => Err(error.message),
        };
        if self.title_id.0 == 0 {
            return Err("title_id is 00000000".into());
        }
        named("title_name", &self.title_name, 64)?;
        if self.achievements.len() > ACHIEVEMENTS_MAX || self.leaderboards.len() > BOARDS_MAX {
            return Err(format!("more than {ACHIEVEMENTS_MAX} achievements or {BOARDS_MAX} leaderboards"));
        }
        let mut ids = HashSet::new();
        for achievement in &self.achievements {
            let id = achievement.id;
            if !ids.insert(id) {
                return Err(format!("achievement {id} is there twice"));
            }
            if achievement.gamerscore > GAMERSCORE_MAX {
                return Err(format!("achievement {id} gives more than {GAMERSCORE_MAX} G"));
            }
            named(&format!("the name of achievement {id}"), &achievement.name, 64)?;
            check_text(&format!("the description of achievement {id}"), &achievement.description, 256)
                .map_err(|error| error.message)?;
        }
        if self.achievements.iter().map(|a| u32::from(a.gamerscore)).sum::<u32>() > TITLE_GAMERSCORE_MAX {
            return Err(format!("its achievements give more than {TITLE_GAMERSCORE_MAX} G together"));
        }
        let mut ids = HashSet::new();
        for board in &self.leaderboards {
            check_name("a leaderboard's id", &board.id).map_err(|error| error.message)?;
            named(&format!("the name of leaderboard {}", board.id), &board.name, 64)?;
            if !ids.insert(&board.id) {
                return Err(format!("leaderboard {} is there twice", board.id));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default)]
pub struct Titles(Arc<BTreeMap<TitleId, Title>>);

impl Titles {
    /// Reads every `.json` in `folder` but `*.schema.json`. A file that is not
    /// right stops the server: starting without it would take the title's
    /// clients at their word.
    pub fn load(folder: &Path) -> Result<Self, String> {
        let failed = |path: &Path, error: &dyn std::fmt::Display| format!("{}: {error}", path.display());
        let mut titles = BTreeMap::new();
        for entry in std::fs::read_dir(folder).map_err(|error| failed(folder, &error))? {
            let path = entry.map_err(|error| failed(folder, &error))?.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
            let Some(stem) = name.strip_suffix(".json").filter(|stem| !stem.ends_with(".schema")) else { continue };
            let text = std::fs::read_to_string(&path).map_err(|error| failed(&path, &error))?;
            let title: Title = serde_json::from_str(&text).map_err(|error| failed(&path, &error))?;
            if stem != title.title_id.to_string() {
                return Err(failed(&path, &format!("its title_id is {}: name it after that", title.title_id)));
            }
            title.check().map_err(|error| failed(&path, &error))?;
            titles.insert(title.title_id, title);
        }
        Ok(Self(Arc::new(titles)))
    }

    /// Of titles that are in no folder: those of the showcase.
    pub(crate) fn of(titles: Vec<Title>) -> Result<Self, String> {
        titles.iter().try_for_each(Title::check)?;
        Ok(Self(Arc::new(titles.into_iter().map(|title| (title.title_id, title)).collect())))
    }

    pub fn get(&self, id: TitleId) -> Option<&Title> {
        self.0.get(&id)
    }

    pub fn name(&self, id: TitleId) -> Option<String> {
        self.get(id).map(|title| title.title_name.clone())
    }

    pub fn all(&self) -> impl Iterator<Item = &Title> {
        self.0.values()
    }
}

impl Db {
    /// Brings what is stored of the known titles in line with their manifests,
    /// which may be newer: what clients declared before is worth what the
    /// manifest says, and nothing when it is not in there.
    pub fn settle(&mut self, titles: &Titles) -> DbResult<()> {
        let tx = self.conn.transaction()?;
        for title in titles.all() {
            let earned: Vec<u16> = tx
                .prepare_cached("SELECT id FROM achievement_stats WHERE title_id = ?1")?
                .query_map([title.title_id.0], |row| row.get(0))?
                .collect::<DbResult<_>>()?;
            for id in earned {
                let worth = title.achievement(id).map_or(0, |achievement| achievement.gamerscore);
                tx.execute(
                    "UPDATE achievements SET gamerscore = ?3, declared = 0
                     WHERE title_id = ?1 AND id = ?2 AND (gamerscore <> ?3 OR declared = 1)",
                    params![title.title_id.0, id, worth],
                )?;
            }
            for board in &title.leaderboards {
                let turned = "UPDATE scores SET place = -place WHERE board =
                     (SELECT board FROM boards WHERE title_id = ?1 AND name = ?2 AND (mode = ?4) <> (?3 = ?4))";
                tx.execute(turned, params![title.title_id.0, board.id, board.mode as u8, Mode::BestLow as u8])?;
                tx.execute(
                    "UPDATE boards SET mode = ?3 WHERE title_id = ?1 AND name = ?2 AND mode <> ?3",
                    params![title.title_id.0, board.id, board.mode as u8],
                )?;
            }
        }
        tx.commit()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn title(rest: &str) -> Result<(), String> {
        let text = format!(r#"{{"title_id":"58455042","title_name":"Example"{rest}}}"#);
        serde_json::from_str::<Title>(&text).map_err(|error| error.to_string())?.check()
    }

    #[test]
    fn a_manifest_that_is_not_sane_is_refused() {
        assert_eq!(title(""), Ok(()));
        let one = |id: u32, gamerscore: u32| format!(r#"{{"id":{id},"name":"A","gamerscore":{gamerscore}}}"#);
        assert_eq!(title(&format!(r#","achievements":[{},{}]"#, one(1, 1000), one(65535, 0))), Ok(()));
        for bad in [
            format!(r#","achievements":[{},{}]"#, one(1, 5), one(1, 5)),
            format!(r#","achievements":[{}]"#, one(1, 1001)),
            format!(r#","achievements":[{}]"#, one(65536, 5)),
            format!(r#","achievements":[{}]"#, (0..6).map(|id| one(id, 1000)).collect::<Vec<_>>().join(",")),
            r#","achievements":[{"id":1,"name":" ","gamerscore":5}]"#.into(),
            r#","achievements":[{"id":1,"name":"A","gamerscore":5,"secert":true}]"#.into(),
            r#","leaderboards":[{"id":"Not A Name","name":"A"}]"#.into(),
            r#","leaderboards":[{"id":"a","name":"A","mode":"best"}]"#.into(),
        ] {
            assert!(title(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_examples_load() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/titles");
        let titles = Titles::load(&folder).unwrap();
        assert!(titles.all().count() >= 1);
    }
}
