//! AI prebuild of whole folders (P3, NOTES 2026-12-18): the books in a folder and
//! their screens laid out as NeeView shows them (the first page alone, then pairs
//! right to left; a wide page alone), so the parts made off screen are found by page
//! when the screen comes up.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// How far into subfolders books are looked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    /// The chosen folder only.
    None,
    /// Its subfolders too, one level down.
    One,
    /// Every level.
    All,
}

impl Depth {
    /// 0 this folder, 1 one level, 2 all (the AI window's list).
    pub fn from_index(i: usize) -> Self {
        [Depth::None, Depth::One, Depth::All][i.min(2)]
    }

    pub fn label(self) -> &'static str {
        match self {
            Depth::None => "なし",
            Depth::One => "1階層",
            Depth::All => "すべて",
        }
    }
}

/// A folder of page images, or a zip/cbz; pages in NeeView's page path form.
#[derive(Clone, Debug)]
pub struct Book {
    pub name: String,
    pub pages: Vec<String>,
}

/// One screen: its pages left to right, their sizes as loaded, and whether all of
/// them are color pictures already (an illustration).
#[derive(Clone, Debug)]
pub struct Screen {
    pub pages: Vec<String>,
    pub sizes: Vec<(u32, u32)>,
    /// None until the screen comes up (inspect: decoding every page up front was
    /// too slow for big folders).
    pub color: Option<bool>,
}

pub struct Plan {
    pub name: String,
    pub screens: Vec<Screen>,
}

/// The books under `root` (natural name order). `stop` set: ends early (the
/// AI window's stop while a big folder is still being looked through).
pub fn scan(root: &Path, depth: Depth, stop: &AtomicBool) -> Vec<Book> {
    let mut books = Vec::new();
    let levels = match depth {
        Depth::None => 0,
        Depth::One => 1,
        Depth::All => usize::MAX,
    };
    visit(root, levels, &mut books, stop);
    if stop.load(Ordering::Relaxed) {
        books.clear();
    }
    books
}

fn visit(dir: &Path, levels: usize, books: &mut Vec<Book>, stop: &AtomicBool) {
    if stop.load(Ordering::Relaxed) {
        return;
    }
    let Ok(read) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = read.flatten().map(|e| e.path()).collect();
    entries.sort_by(|a, b| natural(&a.to_string_lossy(), &b.to_string_lossy()));
    let pages: Vec<String> = entries
        .iter()
        .filter(|p| p.is_file() && crate::prefetch::is_page_name(&p.to_string_lossy()))
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    if !pages.is_empty() {
        books.push(Book { name: dir.display().to_string(), pages });
    }
    for p in &entries {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let archive = p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("zip") || e.eq_ignore_ascii_case("cbz"));
        if p.is_file() && archive {
            if let Ok(mut pages) = crate::prefetch::archive_pages(p) {
                pages.sort_by(|a, b| natural(a, b));
                if !pages.is_empty() {
                    books.push(Book { name: p.display().to_string(), pages });
                }
            }
        } else if p.is_dir() && levels > 0 {
            visit(p, levels - 1, books, stop);
        }
    }
}

/// Names compared as people sort them: case aside, digit runs by their value.
pub fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let mut take = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut s = String::new();
                    while let Some(&c) = it.peek().filter(|c| c.is_ascii_digit()) {
                        s.push(c);
                        it.next();
                    }
                    s
                };
                let (m, n) = (take(&mut x), take(&mut y));
                let (mt, nt) = (m.trim_start_matches('0'), n.trim_start_matches('0'));
                let order = mt.len().cmp(&nt.len()).then_with(|| mt.cmp(nt)).then_with(|| m.len().cmp(&n.len()));
                if order != std::cmp::Ordering::Equal {
                    return order;
                }
            }
            (Some(c), Some(d)) => {
                let order = c.to_lowercase().cmp(d.to_lowercase());
                if order != std::cmp::Ordering::Equal {
                    return order;
                }
                x.next();
                y.next();
            }
        }
    }
}

/// The screens of `n` pages in reading order, each left to right: in spreads the
/// first page alone, then pairs; a wide page (or the last odd one) alone.
pub fn screens(n: usize, wide: impl Fn(usize) -> bool, spread: bool, right_to_left: bool) -> Vec<Vec<usize>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        if !spread || i == 0 || wide(i) || i + 1 >= n || wide(i + 1) {
            out.push(vec![i]);
            i += 1;
            continue;
        }
        out.push(if right_to_left { vec![i + 1, i] } else { vec![i, i + 1] });
        i += 2;
    }
    out
}

/// The screen's size inside the reader's view (width, height): pages side by side at
/// the view's height, all smaller when that is wider than the view.
pub fn screen_size(view: (u32, u32), pages: &[(u32, u32)]) -> (u32, u32) {
    let h = f64::from(view.1);
    let total: f64 = pages.iter().map(|&(w, ph)| f64::from(w) * h / f64::from(ph.max(1))).sum();
    let s = if total > f64::from(view.0) { f64::from(view.0) / total } else { 1. };
    ((total * s).round() as u32, (h * s).round() as u32)
}

/// A book's screens from the pages' header sizes (on a thread). GIF pages and pages
/// that do not read are left out.
pub fn plan(book: &Book, spread: bool, right_to_left: bool) -> Plan {
    let mut loader = crate::prefetch::Loader::default();
    let mut pages = Vec::new();
    for p in &book.pages {
        if let Ok(size) = loader.dimensions(p) {
            pages.push((p.clone(), size));
        }
    }
    let order = screens(pages.len(), |i| pages[i].1 .0 > pages[i].1 .1, spread, right_to_left);
    let screens = order
        .into_iter()
        .map(|s| Screen { pages: s.iter().map(|&i| pages[i].0.clone()).collect(), sizes: s.iter().map(|&i| pages[i].1).collect(), color: None })
        .collect();
    Plan { name: book.name.clone(), screens }
}

/// Whether all of a screen's pages are color pictures already (an illustration);
/// pages are decoded (on a thread).
pub fn inspect(pages: &[String]) -> bool {
    let mut loader = crate::prefetch::Loader::default();
    pages.iter().all(|p| loader.load(p).is_ok_and(|f| !crate::prefetch::wants_color(&f)))
}

/// The folder holding the book of a NeeView page path (the folder of its folder,
/// or of its zip): where the prebuild's folder starts when none was chosen yet.
pub fn book_parent(page: &str) -> Option<PathBuf> {
    let book = Path::new(page).ancestors().skip(1).find(|a| a.is_file() || a.is_dir())?;
    book.parent().map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_sort_by_their_numbers() {
        let mut v = vec!["p10.jpg", "P2.jpg", "p1.jpg", "p02b.jpg", "cover.jpg"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(v, vec!["cover.jpg", "p1.jpg", "P2.jpg", "p02b.jpg", "p10.jpg"]);
    }

    #[test]
    fn spreads_start_with_the_cover_alone_and_keep_wide_pages_alone() {
        let wide = |i: usize| i == 4;
        assert_eq!(screens(7, wide, true, true), vec![vec![0], vec![2, 1], vec![3], vec![4], vec![6, 5]]);
        assert_eq!(screens(4, |_| false, true, false), vec![vec![0], vec![1, 2], vec![3]]);
        assert_eq!(screens(3, |_| false, false, true), vec![vec![0], vec![1], vec![2]]);
    }

    #[test]
    fn screens_fit_the_view_height_or_its_width() {
        // NeeView's spread of two 1125x1600 pages in a 2590x1675 view: 2355x1675 (measured).
        assert_eq!(screen_size((2590, 1675), &[(1125, 1600), (1125, 1600)]), (2355, 1675));
        // Too wide for the view: smaller.
        assert_eq!(screen_size((1000, 1000), &[(1000, 500)]), (1000, 500));
    }

    #[test]
    fn books_are_folders_with_pages_and_archives() {
        let root = std::env::temp_dir().join(format!("ccm-batch-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("a").join("deep")).unwrap();
        for (p, name) in [(root.join("a"), "1.jpg"), (root.join("a"), "note.txt"), (root.join("a").join("deep"), "1.png")] {
            std::fs::write(p.join(name), b"x").unwrap();
        }
        let go = AtomicBool::new(false);
        assert_eq!(scan(&root, Depth::None, &go).len(), 0);
        assert_eq!(scan(&root, Depth::One, &go).iter().map(|b| b.pages.len()).collect::<Vec<_>>(), vec![1]);
        assert_eq!(scan(&root, Depth::All, &go).len(), 2);
        // Stopped: nothing (the batch does not start).
        assert!(scan(&root, Depth::All, &AtomicBool::new(true)).is_empty());
        // A page's book folder sits in the folder to start from.
        let page = root.join("a").join("1.jpg");
        assert_eq!(book_parent(&page.to_string_lossy()), Some(root.clone()));
        let _ = std::fs::remove_dir_all(&root);
    }
}