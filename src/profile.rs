use crate::{browser::ReaderKind, scene, store::Store};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Modes {
    pub color: bool,
    pub motion: bool,
}

impl Modes {
    fn encoded(self) -> &'static str {
        match (self.color, self.motion) {
            (false, false) => "00",
            (false, true) => "01",
            (true, false) => "10",
            (true, true) => "11",
        }
    }
    fn decode(value: &str) -> Option<Self> {
        match value.as_bytes() {
            [color @ (b'0' | b'1'), motion @ (b'0' | b'1')] => Some(Self {
                color: *color == b'1',
                motion: *motion == b'1',
            }),
            _ => None,
        }
    }
}

const DEFAULT_KEY: &str = "reading-modes/default";

pub struct Profiles {
    defaults: Modes,
    title: Option<(ReaderKind, String)>,
    key: Option<String>,
}

impl Profiles {
    pub fn new(defaults: Modes) -> Self {
        Self {
            defaults,
            title: None,
            key: None,
        }
    }

    pub fn load_defaults(db: &Store) -> Result<Modes, String> {
        if let Some(value) = db.setting(DEFAULT_KEY)?.as_deref().and_then(Modes::decode) {
            return Ok(value);
        }
        Ok(Modes {
            color: db.setting("color_enabled")?.as_deref() != Some("0"),
            motion: db.setting("qwen_motion_enabled")?.as_deref() == Some("1"),
        })
    }

    pub fn select(
        &mut self,
        db: &Store,
        kind: ReaderKind,
        title: &str,
    ) -> Result<Option<Modes>, String> {
        if self
            .title
            .as_ref()
            .is_some_and(|(k, t)| *k == kind && t == title)
        {
            return Ok(None);
        }
        let key = profile_key(kind, title);
        if key.is_none() && self.title.as_ref().is_some_and(|(k, _)| *k == kind) {
            // The caption does not name the book (e.g. a bare "NeeView 42.5"):
            // keep what the reader is using rather than reverting to defaults.
            self.title = Some((kind, title.to_owned()));
            return Ok(None);
        }
        let changed = self.title.is_none() || key != self.key;
        let selected = if changed {
            let value = match &key {
                Some(key) => db.setting(key)?,
                None => None,
            };
            Some(
                value
                    .as_deref()
                    .and_then(Modes::decode)
                    .unwrap_or(self.defaults),
            )
        } else {
            None
        };
        self.key = key;
        self.title = Some((kind, title.to_owned()));
        Ok(selected)
    }

    pub fn save(&mut self, db: &Store, modes: Modes) -> Result<(), String> {
        db.save_setting(self.key.as_deref().unwrap_or(DEFAULT_KEY), modes.encoded())?;
        if self.key.is_none() {
            self.defaults = modes;
        }
        Ok(())
    }
}

fn page_counter(text: &str) -> bool {
    let s: String = text
        .trim()
        .chars()
        .map(|c| match c {
            '０'..='９' => char::from(b'0' + (c as u32 - '０' as u32) as u8),
            '／' => '/',
            _ => c.to_ascii_lowercase(),
        })
        .collect();
    let digits = |s: &str| !s.trim().is_empty() && s.trim().bytes().all(|b| b.is_ascii_digit());
    let numbered = |s: &str| {
        digits(s)
            || ["/", " of "].iter().any(|sep| {
                s.split_once(sep)
                    .is_some_and(|(a, b)| digits(a) && digits(b))
            })
    };
    let s = s.trim();
    s.split_once('/')
        .is_some_and(|(a, b)| digits(a) && digits(b))
        || ["page ", "p.", "p "]
            .iter()
            .any(|prefix| s.strip_prefix(prefix).is_some_and(numbered))
        || ["ページ目", "ページ", "頁"].iter().any(|end| {
            s.strip_suffix(end)
                .is_some_and(|n| numbered(n.strip_prefix('第').unwrap_or(n)))
        })
}

fn reader_title_component(text: &str) -> String {
    let mut part = String::new();
    let mut chars = text.char_indices().peekable();
    while let Some((offset, ch)) = chars.next() {
        let close = match ch {
            '(' => ')',
            '（' => '）',
            '[' => ']',
            '【' => '】',
            _ => {
                part.push(ch);
                continue;
            }
        };
        let start = offset + ch.len_utf8();
        if let Some(end) = text[start..].find(close) {
            if page_counter(&text[start..start + end]) {
                while chars.next_if(|(i, _)| *i <= start + end).is_some() {}
                continue;
            }
        }
        part.push(ch);
    }
    let part = part.trim();
    if page_counter(part) {
        return String::new();
    }
    // A reader may append a counter without a separator, e.g. "Book Page 2 of 8".
    for (i, _) in part.match_indices(' ') {
        if page_counter(&part[i + 1..]) {
            return part[..i].trim().to_owned();
        }
    }
    part.to_owned()
}

/// "NeeView" or "NeeView 42.5": the caption names the program, not a book.
fn is_reader_name(part: &str) -> bool {
    let Some(rest) = part.get(..7).filter(|p| p.eq_ignore_ascii_case("NeeView")).map(|_| &part[7..]) else {
        return false;
    };
    rest.trim().chars().all(|c| c.is_ascii_digit() || c == '.')
}

fn profile_key(kind: ReaderKind, title: &str) -> Option<String> {
    let family = if kind == ReaderKind::NeeView {
        "book"
    } else if kind.is_browser() {
        "web"
    } else {
        "window"
    };
    if kind == ReaderKind::NeeView {
        if let Some(book) = scene::book_from_window_title(title) {
            return Some(format!("reading-modes/{family}/{book}"));
        }
    }
    let text = title
        .replace(" — ", " - ")
        .replace(" – ", " - ")
        .replace(" | ", " - ")
        .replace('｜', " - ");
    let parts: Vec<_> = text
        .split(" - ")
        .map(reader_title_component)
        .filter(|part| {
            !part.is_empty()
                && !(kind.is_browser()
                    && matches!(
                        part.as_str(),
                        "Mozilla Firefox" | "Firefox" | "Google Chrome" | "Microsoft Edge"
                    ))
                && !(kind == ReaderKind::NeeView && is_reader_name(part))
        })
        .collect();
    (!parts.is_empty()).then(|| format!("reading-modes/{family}/{}", parts.join(" - ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn page_numbers_change_without_merging_episodes_or_volumes() {
        let key = |name| profile_key(ReaderKind::Firefox, name);
        assert_eq!(
            key("花屋 第2話（２／３０） - ヤンマガ — Mozilla Firefox"),
            key("花屋 第2話 - Page 3 of 30 - ヤンマガ - Google Chrome")
        );
        assert_eq!(key("花屋 [1 / 10]"), key("花屋 5ページ目"));
        assert_ne!(key("花屋 第2話"), key("花屋 第3話"));
        assert_ne!(key("花屋 2026"), key("花屋 2025"));
        assert_eq!(
            profile_key(ReaderKind::NeeView, "花屋.zip (4 / 172) - 004.jpg"),
            profile_key(ReaderKind::NeeView, "花屋.zip (5 / 172) - 005.jpg")
        );
    }

    #[test]
    fn an_unnamed_reader_window_keeps_the_current_modes() {
        assert_eq!(profile_key(ReaderKind::NeeView, "NeeView 42.5"), None);
        assert_eq!(profile_key(ReaderKind::NeeView, "NeeView"), None);
        assert!(profile_key(ReaderKind::NeeView, "NeeViewer Club").is_some());
        let db = Store::open(Path::new(":memory:")).unwrap();
        let defaults = Modes { color: true, motion: true };
        let only_motion = Modes { color: false, motion: true };
        let mut profiles = Profiles::new(defaults);
        assert_eq!(profiles.select(&db, ReaderKind::NeeView, "花屋.zip (1 / 9)").unwrap(), Some(defaults));
        profiles.save(&db, only_motion).unwrap();
        assert_eq!(profiles.select(&db, ReaderKind::NeeView, "NeeView 42.5").unwrap(), None);
        assert_eq!(profiles.select(&db, ReaderKind::NeeView, "花屋.zip (2 / 9)").unwrap(), None);
    }

    #[test]
    fn scoped_modes_survive_reopen_and_leave_new_titles_at_the_old_defaults() {
        let db = Store::open(Path::new(":memory:")).unwrap();
        db.save_setting("qwen_motion_enabled", "1").unwrap();
        let default = Profiles::load_defaults(&db).unwrap();
        let only_motion = Modes {
            color: false,
            motion: true,
        };
        let silent = Modes {
            color: false,
            motion: false,
        };
        let mut profiles = Profiles::new(default);
        assert_eq!(
            profiles
                .select(&db, ReaderKind::Firefox, "A (1/5)")
                .unwrap(),
            Some(default)
        );
        profiles.save(&db, only_motion).unwrap();
        assert_eq!(
            profiles
                .select(&db, ReaderKind::Firefox, "A (3/5)")
                .unwrap(),
            None
        );
        assert_eq!(
            profiles.select(&db, ReaderKind::Firefox, "B").unwrap(),
            Some(default)
        );
        profiles.save(&db, silent).unwrap();
        let mut restart = Profiles::new(Profiles::load_defaults(&db).unwrap());
        assert_eq!(
            restart.select(&db, ReaderKind::Firefox, "B").unwrap(),
            Some(silent)
        );
        assert_eq!(
            restart.select(&db, ReaderKind::Firefox, "A (4/5)").unwrap(),
            Some(only_motion)
        );
        assert_eq!(
            restart.select(&db, ReaderKind::Firefox, "C").unwrap(),
            Some(default)
        );
    }
}
