//! The one-line editor at the bottom of the chat pane: cursor movement,
//! history, and `Tab` completion of slash-commands and agent names.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Result of feeding a key to the editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// The key was consumed by the editor.
    Nothing,
    /// Enter: submit `text` as a prompt (follow-up if the agent is busy).
    Submit { text: String, steer: bool },
    /// The user asked for completion; `word` is the token before the cursor.
    /// The user asked for completion; `text` is everything before the cursor.
    Complete { text: String },
    /// A key the editor does not use (navigation, Esc, …).
    Pass(KeyEvent),
}

#[derive(Debug, Default)]
pub struct Editor {
    pub buf: String,
    /// Byte offset of the cursor within `buf`.
    pub cursor: usize,
    history: Vec<String>,
    history_pos: Option<usize>,
    draft: String,
}

impl Editor {
    pub fn history_len(&self) -> usize {
        self.history.len()
    }

    pub fn text(&self) -> &str {
        &self.buf
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn clear(&mut self) {
        self.buf.clear();
        self.cursor = 0;
        self.history_pos = None;
    }

    pub fn set(&mut self, text: &str) {
        self.buf = text.to_string();
        self.cursor = self.buf.len();
        self.history_pos = None;
    }

    /// Remember a submitted line.
    pub fn push_history(&mut self, line: String) {
        if self.history.last().is_some_and(|l| l == &line) {
            return;
        }
        self.history.push(line);
        self.history_pos = None;
    }

    /// Apply a completion: replace the word before the cursor with `replacement`.
    pub fn complete(&mut self, replacement: &str) {
        let start = self.word_start();
        self.buf.replace_range(start..self.cursor, replacement);
        self.cursor = start + replacement.len();
    }

    /// The token before the cursor (for completion), or None if the cursor is
    /// not at the end of a word.
    pub fn word_before_cursor(&self) -> Option<&str> {
        if self.cursor != self.buf.len() {
            return None;
        }
        let s = &self.buf[self.word_start()..self.cursor];
        if s.is_empty() { None } else { Some(s) }
    }

    fn word_start(&self) -> usize {
        self.buf[..self.cursor]
            .rfind(|c: char| c.is_whitespace())
            .map(|i| i + 1)
            .unwrap_or(0)
    }

    pub fn handle(&mut self, key: KeyEvent) -> Action {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            // Ctrl+Left/Right move by word; everything else with Ctrl passes through.
            match key.code {
                KeyCode::Left => {
                    self.cursor = self.word_start();
                    return Action::Nothing;
                }
                KeyCode::Right => {
                    while self.cursor < self.buf.len()
                        && !self.buf[self.cursor..].starts_with(char::is_whitespace)
                    {
                        self.cursor += self.buf[self.cursor..]
                            .chars()
                            .next()
                            .map(char::len_utf8)
                            .unwrap_or(1);
                    }
                    return Action::Nothing;
                }
                _ => return Action::Pass(key),
            }
        }
        if key.modifiers.contains(KeyModifiers::ALT) {
            return match key.code {
                KeyCode::Enter => Action::Submit {
                    text: self.buf.clone(),
                    steer: true,
                },
                _ => Action::Pass(key),
            };
        }
        match key.code {
            KeyCode::Char(c) => {
                self.insert(c);
                Action::Nothing
            }
            KeyCode::Enter => Action::Submit {
                text: self.buf.clone(),
                steer: false,
            },
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    let prev = self.buf[..self.cursor]
                        .chars()
                        .next_back()
                        .map(char::len_utf8)
                        .unwrap_or(1);
                    self.buf.replace_range(self.cursor - prev..self.cursor, "");
                    self.cursor -= prev;
                }
                Action::Nothing
            }
            KeyCode::Delete => {
                if self.cursor < self.buf.len() {
                    let n = self.buf[self.cursor..]
                        .chars()
                        .next()
                        .map(char::len_utf8)
                        .unwrap_or(1);
                    self.buf.replace_range(self.cursor..self.cursor + n, "");
                }
                Action::Nothing
            }
            KeyCode::Left => {
                if self.cursor > 0 {
                    let prev = self.buf[..self.cursor]
                        .chars()
                        .next_back()
                        .map(char::len_utf8)
                        .unwrap_or(1);
                    self.cursor -= prev;
                }
                Action::Nothing
            }
            KeyCode::Right => {
                if self.cursor < self.buf.len() {
                    let n = self.buf[self.cursor..]
                        .chars()
                        .next()
                        .map(char::len_utf8)
                        .unwrap_or(1);
                    self.cursor += n;
                }
                Action::Nothing
            }
            KeyCode::Home => {
                self.cursor = 0;
                Action::Nothing
            }
            KeyCode::End => {
                self.cursor = self.buf.len();
                Action::Nothing
            }
            // Tab completes while typing a command; otherwise it passes
            // through (the app uses it to jump to the next unread agent).
            KeyCode::Tab if self.buf.starts_with('/') => Action::Complete {
                text: self.buf[..self.cursor].to_string(),
            },
            // ↑/↓ walk history only once the buffer has content or history
            // exists for this agent; otherwise they switch agents (Pass).
            KeyCode::Up => {
                if self.history.is_empty() {
                    return Action::Pass(key);
                }
                self.history_move(-1);
                Action::Nothing
            }
            KeyCode::Down => {
                if self.history.is_empty() {
                    return Action::Pass(key);
                }
                self.history_move(1);
                Action::Nothing
            }
            _ => Action::Pass(key),
        }
    }

    fn insert(&mut self, c: char) {
        self.history_pos = None;
        self.buf.insert(self.cursor, c);
        self.cursor += c.len_utf8();
    }

    fn history_move(&mut self, dir: i32) {
        let len = self.history.len();
        let pos = match self.history_pos {
            None => {
                self.draft = self.buf.clone();
                if dir < 0 { len - 1 } else { return }
            }
            Some(p) => {
                let n = p as i32 + dir;
                if n < 0 {
                    return;
                }
                if n as usize >= len {
                    self.history_pos = None;
                    let d = self.draft.clone();
                    self.set(&d);
                    return;
                }
                n as usize
            }
        };
        self.set(&self.history[pos].clone());
        self.history_pos = Some(pos);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    #[test]
    fn typing_and_editing() {
        let mut e = Editor::default();
        for c in "hello".chars() {
            assert_eq!(e.handle(ch(c)), Action::Nothing);
        }
        assert_eq!(
            e.handle(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE)),
            Action::Nothing
        );
        e.handle(ch('X'));
        assert_eq!(e.text(), "hellXo");
        e.handle(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
        e.handle(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        assert_eq!(e.text(), "hellX");
    }

    #[test]
    fn submit_enter_vs_steer() {
        let mut e = Editor::default();
        e.set("do it");
        assert_eq!(
            e.handle(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Action::Submit {
                text: "do it".into(),
                steer: false
            }
        );
        assert_eq!(
            e.handle(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT)),
            Action::Submit {
                text: "do it".into(),
                steer: true
            }
        );
    }

    #[test]
    fn completion_replaces_word() {
        let mut e = Editor::default();
        e.set("/to rev");
        assert_eq!(
            e.handle(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)),
            Action::Complete {
                text: "/to rev".into()
            }
        );
        e.complete("reviewer");
        assert_eq!(e.text(), "/to reviewer");
    }

    #[test]
    fn arrows_pass_through_without_history() {
        let mut e = Editor::default();
        assert!(matches!(
            e.handle(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE)),
            Action::Pass(_)
        ));
        e.push_history("a".into());
        e.push_history("b".into());
        e.handle(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(e.text(), "b");
        e.handle(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(e.text(), "a");
        e.handle(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        e.handle(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(e.text(), "");
    }
}
