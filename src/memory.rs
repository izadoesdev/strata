//! Answers that take a while to find out, for when someone asks again.
use crate::{saved, text::unix_now};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{collections::HashMap, fs, path::PathBuf, sync::Mutex};

/// Anything can change without a trace, so nothing is believed for longer than this.
const WEEK: u64 = 7 * 86_400;
/// More than anyone has repositories.
const ROOM: usize = 5000;
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Default)]
pub struct Memory {
    file: Option<PathBuf>,
    answers: Mutex<HashMap<String, Answer>>,
}

/// Another version may answer differently.
#[derive(Default, Serialize, Deserialize)]
struct Saved {
    version: String,
    answers: HashMap<String, Answer>,
}

#[derive(Serialize, Deserialize)]
struct Answer {
    time: u64,
    is: Value,
    #[serde(skip)]
    new: bool,
}

fn file(name: &str) -> Option<PathBuf> {
    let folder = saved::folder()?;
    Some(folder.join(name).with_extension("json"))
}

impl Memory {
    pub fn open(name: &str) -> Self {
        let file = file(name);
        let data = file.as_ref().and_then(|file| fs::read(file).ok());
        let saved = data.and_then(|data| serde_json::from_slice::<Saved>(&data).ok());
        let saved = saved.filter(|saved| saved.version == VERSION);
        let mut answers = saved.unwrap_or_default().answers;
        let oldest = unix_now().saturating_sub(WEEK);
        answers.retain(|_, answer| answer.time > oldest);
        Self {
            file,
            answers: Mutex::new(answers),
        }
    }

    /// As if nothing was ever asked under this name.
    pub fn forget(name: &str) {
        if let Some(file) = file(name) {
            fs::remove_file(file).ok();
        }
    }

    /// What was found out about this before, or what `find` finds out now. The question has to
    /// include everything that the answer depends on.
    pub fn ask<T: Serialize + DeserializeOwned>(
        &self,
        question: String,
        find: impl FnOnce() -> Option<T>,
    ) -> Option<T> {
        let known = {
            let answers = self.answers.lock().unwrap();
            answers.get(&question).map(|answer| answer.is.clone())
        };
        if let Some(known) = known.and_then(|known| serde_json::from_value(known).ok()) {
            return Some(known);
        }
        let found = find()?;
        if let Ok(is) = serde_json::to_value(&found) {
            let time = unix_now();
            let mut answers = self.answers.lock().unwrap();
            let new = Answer {
                time,
                is,
                new: true,
            };
            answers.insert(question, new);
        }
        Some(found)
    }
}

/// Saves what is new.
impl Drop for Memory {
    fn drop(&mut self) {
        let (Some(file), Ok(answers)) = (&self.file, self.answers.get_mut()) else {
            return;
        };
        if !answers.values().any(|answer| answer.new) {
            return;
        }
        if answers.len() > ROOM {
            let mut times: Vec<_> = answers.values().map(|answer| answer.time).collect();
            times.sort_unstable();
            let oldest = times[times.len() - ROOM];
            answers.retain(|_, answer| answer.time > oldest);
        }
        let saved = Saved {
            version: VERSION.into(),
            answers: std::mem::take(answers),
        };
        if let Ok(data) = serde_json::to_vec(&saved) {
            saved::replace(file, &data).ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_only_once_until_something_changes() {
        let ask = |question: &str, answer: u32| {
            let memory = Memory::open("test-memory");
            memory.ask(question.into(), || Some(answer)).unwrap()
        };
        assert_eq!(ask("changed today", 1), 1);
        assert_eq!(ask("changed today", 2), 1);
        assert_eq!(ask("changed again", 2), 2);
        // An answer can be of another kind than what someone asks for now.
        let memory = Memory::open("test-memory");
        let text = memory.ask("changed today".into(), || Some("text".to_owned()));
        assert_eq!(text.as_deref(), Some("text"));
        // Not knowing isn't an answer.
        assert_eq!(memory.ask::<u32>("new".into(), || None), None);
        assert_eq!(memory.ask("new".into(), || Some(3)), Some(3));
        drop(memory);
        // What another version found out doesn't count.
        let file = file("test-memory").unwrap();
        let saved = fs::read_to_string(&file).unwrap();
        fs::write(&file, saved.replace(VERSION, "0.0.1")).unwrap();
        assert_eq!(ask("changed again", 4), 4);
        Memory::forget("test-memory");
        assert_eq!(ask("changed again", 5), 5);
    }
}
