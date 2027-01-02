//! Строка поиска: ввод текста и то, что предлагаем в ответ.

use crate::calc;

const MAX: usize = 300;

#[derive(Clone, PartialEq, Debug)]
pub enum Act {
    Copy(String),
    Open(String),
    Search(String),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Item {
    pub title: String,
    pub hint: &'static str,
    pub act: Act,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Key {
    Left,
    Right,
    Home,
    End,
    Backspace,
    BackspaceWord,
    Delete,
    SelectAll,
    Up,
    Down,
}

#[derive(Default)]
pub struct Search {
    text: Vec<char>,
    caret: usize,
    /// Выделено всё: следующий ввод заменит текст.
    pub all: bool,
    pub items: Vec<Item>,
    pub selected: usize,
}

impl Search {
    pub fn text(&self) -> String {
        self.text.iter().collect()
    }

    pub fn before_caret(&self) -> String {
        self.text[..self.caret].iter().collect()
    }

    pub fn insert(&mut self, s: &str) {
        if self.all {
            self.text.clear();
            self.caret = 0;
        }
        for c in s.chars().map(|c| if c.is_whitespace() { ' ' } else { c }).filter(|c| !c.is_control()) {
            if self.text.len() == MAX {
                break;
            }
            self.text.insert(self.caret, c);
            self.caret += 1;
        }
        self.changed();
    }

    pub fn key(&mut self, key: Key) {
        let all = std::mem::take(&mut self.all);
        match key {
            Key::SelectAll => return self.all = !self.text.is_empty(),
            Key::Up => return self.step(self.items.len().saturating_sub(1)),
            Key::Down => return self.step(1),
            Key::Left => return self.caret = if all { 0 } else { self.caret.saturating_sub(1) },
            Key::Right => return self.caret = if all { self.text.len() } else { (self.caret + 1).min(self.text.len()) },
            Key::Home => return self.caret = 0,
            Key::End => return self.caret = self.text.len(),
            Key::Backspace | Key::BackspaceWord | Key::Delete if all => {
                self.text.clear();
                self.caret = 0;
            }
            Key::Backspace if self.caret > 0 => {
                self.caret -= 1;
                self.text.remove(self.caret);
            }
            Key::BackspaceWord => {
                let end = self.caret;
                while self.caret > 0 && self.text[self.caret - 1] == ' ' {
                    self.caret -= 1;
                }
                while self.caret > 0 && self.text[self.caret - 1] != ' ' {
                    self.caret -= 1;
                }
                self.text.drain(self.caret..end);
            }
            Key::Delete if self.caret < self.text.len() => {
                self.text.remove(self.caret);
            }
            _ => return,
        }
        self.changed();
    }

    fn step(&mut self, by: usize) {
        if !self.items.is_empty() {
            self.selected = (self.selected + by) % self.items.len();
        }
    }

    fn changed(&mut self) {
        self.all = false;
        self.selected = 0;
        self.items.clear();
        let text = self.text();
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        if let Some(v) = calc::eval(text) {
            self.items.push(Item { title: calc::pretty(v), hint: "Скопировать", act: Act::Copy(calc::format(v)) });
        }
        if let Some(url) = url(text) {
            self.items.push(Item { title: text.into(), hint: "Открыть сайт", act: Act::Open(url) });
        }
        self.items.push(Item { title: text.into(), hint: "Найти в браузере", act: Act::Search(text.into()) });
    }

    pub fn chosen(&self) -> Option<Act> {
        self.items.get(self.selected).map(|i| i.act.clone())
    }
}

/// Адрес сайта. Наружу выходят только http и https.
fn url(s: &str) -> Option<String> {
    if s.contains(char::is_whitespace) || s.contains(['"', '\\', '<', '>']) {
        return None;
    }
    let lower = s.to_lowercase();
    if let Some(rest) = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://")) {
        return (!rest.is_empty()).then(|| s.into());
    }
    let host = lower.split(['/', '?', '#']).next()?;
    let name = host.split(':').next()?;
    if name == "localhost" {
        return Some(format!("http://{s}"));
    }
    let parts: Vec<&str> = name.split('.').collect();
    let tld = parts.last()?;
    let valid = parts.len() > 1
        && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_alphanumeric() || c == '-'))
        && tld.chars().count() >= 2
        && tld.chars().all(char::is_alphabetic);
    valid.then(|| format!("https://{s}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn acts(s: &str) -> Vec<Act> {
        let mut x = Search::default();
        x.insert(s);
        x.items.into_iter().map(|i| i.act).collect()
    }

    #[test]
    fn suggests() {
        let search = |s: &str| Act::Search(s.into());
        assert_eq!(acts(" погода в москве "), [search("погода в москве")]);
        assert_eq!(acts("2+2"), [Act::Copy("4".into()), search("2+2")]);
        assert_eq!(acts("github.com/x"), [Act::Open("https://github.com/x".into()), search("github.com/x")]);
        assert_eq!(acts("localhost:3000")[0], Act::Open("http://localhost:3000".into()));
        for s in ["file:///c:/x", "javascript:alert(1)", "ms-settings:about", "a.1", "..", "привет."] {
            assert_eq!(acts(s), [search(s)]);
        }
        assert!(acts("  ").is_empty());
    }

    #[test]
    fn edits() {
        let mut s = Search::default();
        s.insert("раз два");
        s.key(Key::BackspaceWord);
        assert_eq!(s.text(), "раз ");
        s.key(Key::Home);
        s.insert("x\ny");
        assert_eq!((s.text().as_str(), s.before_caret().as_str()), ("x yраз ", "x y"));
        s.key(Key::Delete);
        s.key(Key::Backspace);
        assert_eq!(s.text(), "x аз ");
        s.key(Key::SelectAll);
        s.insert("1+1");
        assert_eq!(s.text(), "1+1");
        s.key(Key::Up);
        assert_eq!(s.selected, 1);
        s.key(Key::Down);
        assert_eq!(s.chosen(), Some(Act::Copy("2".into())));
        s.key(Key::SelectAll);
        s.key(Key::Backspace);
        assert!(s.text().is_empty() && s.items.is_empty());
        s.insert(&"я".repeat(1000));
        assert_eq!(s.text().chars().count(), MAX);
    }
}
