//! Chats and settings, kept as plain JSON files in the app's data folder.

use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Who {
    User,
    Claude,
    Gpt,
    /// A note from the app itself, such as "keep going".
    Room,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Msg {
    pub id: u64,
    pub who: Who,
    pub text: String,
    pub at: u64,
    /// The user stopped this reply before it was finished.
    #[serde(default)]
    pub stopped: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Chat {
    pub id: String,
    pub title: String,
    pub msgs: Vec<Msg>,
}

#[derive(Clone, Serialize)]
pub struct ChatInfo {
    pub id: String,
    pub title: String,
    pub at: u64,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub name: String,
    /// "ar" or "en"; empty until the window says what Windows itself uses.
    pub lang: String,
    /// Empty means "whatever the tool picks by default".
    pub claude_model: String,
    pub gpt_model: String,
    pub effort: String,
    /// How many times each AI speaks after one message from the user.
    pub rounds: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            name: std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or("Me".into()),
            lang: String::new(),
            claude_model: String::new(),
            gpt_model: String::new(),
            effort: "low".into(),
            rounds: 1,
        }
    }
}

impl Settings {
    /// The window sends these, so keep them inside what the tools accept.
    pub fn tidy(mut self) -> Self {
        let ok = |s: &str| s.len() < 80 && s.chars().all(|c| c.is_ascii_alphanumeric() || "-._".contains(c));
        self.name = self.name.replace(['[', ']', '\n', '\r', '"'], "").trim().chars().take(40).collect();
        if self.name.is_empty() {
            self.name = Settings::default().name;
        }
        if !ok(&self.claude_model) || self.claude_model.starts_with('-') {
            self.claude_model.clear();
        }
        if !ok(&self.gpt_model) {
            self.gpt_model.clear();
        }
        if !["", "ar", "en"].contains(&self.lang.as_str()) {
            self.lang.clear();
        }
        if !["low", "medium", "high"].contains(&self.effort.as_str()) {
            self.effort = "low".into();
        }
        self.rounds = self.rounds.clamp(1, 5);
        self
    }
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

impl Chat {
    pub fn new() -> Self {
        Self { id: now().to_string(), ..Default::default() }
    }
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn open(dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(dir.join("chats"));
        Self { dir }
    }

    fn chat_file(&self, id: &str) -> Option<PathBuf> {
        // Ids are timestamps; anything else could point outside the folder.
        (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
            .then(|| self.dir.join("chats").join(format!("{id}.json")))
    }

    /// Written to a side file first, so a crash never leaves half a chat.
    fn write(path: &Path, value: &impl Serialize) -> Result<(), String> {
        let tmp = path.with_extension("tmp");
        let data = serde_json::to_vec(value).map_err(|e| e.to_string())?;
        fs::write(&tmp, data).and_then(|_| fs::rename(&tmp, path)).map_err(|e| e.to_string())
    }

    pub fn settings(&self) -> Settings {
        fs::read(self.dir.join("settings.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Settings>(&b).ok())
            .unwrap_or_default()
            .tidy()
    }

    pub fn save_settings(&self, s: &Settings) -> Result<(), String> {
        Self::write(&self.dir.join("settings.json"), s)
    }

    pub fn save(&self, chat: &Chat) -> Result<(), String> {
        match self.chat_file(&chat.id) {
            Some(p) => Self::write(&p, chat),
            None => Err("bad chat id".into()),
        }
    }

    pub fn load(&self, id: &str) -> Option<Chat> {
        serde_json::from_slice(&fs::read(self.chat_file(id)?).ok()?).ok()
    }

    pub fn delete(&self, id: &str) {
        if let Some(p) = self.chat_file(id) {
            let _ = fs::remove_file(p);
        }
    }

    /// Newest activity first.
    pub fn list(&self) -> Vec<ChatInfo> {
        let mut out: Vec<ChatInfo> = fs::read_dir(self.dir.join("chats"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| serde_json::from_slice::<Chat>(&fs::read(e.path()).ok()?).ok())
            .map(|c| ChatInfo { at: c.msgs.last().map_or(0, |m| m.at), id: c.id, title: c.title })
            .collect();
        out.sort_by_key(|c| std::cmp::Reverse(c.at));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_ids_cannot_escape_the_folder() {
        let s = Store { dir: "x".into() };
        assert!(s.chat_file("1798375693").is_some());
        for bad in ["", "..", "../settings", "1/2", "c:1"] {
            assert!(s.chat_file(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn settings_are_kept_in_range() {
        let s = Settings {
            name: "[Sam]\n".into(),
            lang: "xx".into(),
            claude_model: "--tools".into(),
            gpt_model: "gpt 6; rm".into(),
            effort: "ultra".into(),
            rounds: 99,
        }
        .tidy();
        assert_eq!(s.name, "Sam");
        assert_eq!((s.lang.as_str(), s.claude_model.as_str(), s.gpt_model.as_str()), ("", "", ""));
        assert_eq!((s.effort.as_str(), s.rounds), ("low", 5));
    }
}
