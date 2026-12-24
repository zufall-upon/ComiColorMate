//! Small portable cache. Windows provides the SQLite C API in winsqlite3.dll.
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::Path;
use std::io::{Read, Write};
use flate2::{read::ZlibDecoder, write::ZlibEncoder, Compression};
use std::{ptr, slice};

const OK: c_int = 0;
const ROW: c_int = 100;
const DONE: c_int = 101;
const MAX_ITEM: usize = 64 * 1024 * 1024;

#[cfg_attr(windows, link(name = "winsqlite3", kind = "raw-dylib"))]
#[cfg_attr(not(windows), link(name = "sqlite3"))]
extern "C" {
    fn sqlite3_open_v2(
        path: *const c_char,
        db: *mut *mut c_void,
        flags: c_int,
        vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_close(db: *mut c_void) -> c_int;
    fn sqlite3_busy_timeout(db: *mut c_void, ms: c_int) -> c_int;
    fn sqlite3_errmsg(db: *mut c_void) -> *const c_char;
    fn sqlite3_exec(
        db: *mut c_void,
        sql: *const c_char,
        callback: *const c_void,
        context: *mut c_void,
        err: *mut *mut c_char,
    ) -> c_int;
    fn sqlite3_prepare_v2(
        db: *mut c_void,
        sql: *const c_char,
        n: c_int,
        stmt: *mut *mut c_void,
        tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_bind_text(
        stmt: *mut c_void,
        i: c_int,
        value: *const c_char,
        n: c_int,
        destructor: isize,
    ) -> c_int;
    fn sqlite3_bind_blob(
        stmt: *mut c_void,
        i: c_int,
        value: *const c_void,
        n: c_int,
        destructor: isize,
    ) -> c_int;
    fn sqlite3_step(stmt: *mut c_void) -> c_int;
    fn sqlite3_column_blob(stmt: *mut c_void, col: c_int) -> *const c_void;
    fn sqlite3_column_bytes(stmt: *mut c_void, col: c_int) -> c_int;
    fn sqlite3_column_int64(stmt: *mut c_void, col: c_int) -> i64;
    fn sqlite3_finalize(stmt: *mut c_void) -> c_int;
}

pub struct Store(*mut c_void);
struct Statement<'a> {
    db: &'a Store,
    stmt: *mut c_void,
}

impl Drop for Store {
    fn drop(&mut self) {
        unsafe {
            sqlite3_close(self.0);
        }
    }
}
impl Drop for Statement<'_> {
    fn drop(&mut self) {
        unsafe {
            sqlite3_finalize(self.stmt);
        }
    }
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let filename = CString::new(path.to_str().ok_or("DB path is not UTF-8")?)
            .map_err(|e| e.to_string())?;
        let mut raw = ptr::null_mut();
        let code = unsafe { sqlite3_open_v2(filename.as_ptr(), &mut raw, 2 | 4, ptr::null()) };
        if raw.is_null() {
            return Err(format!("Could not open SQLite ({code})"));
        }
        let store = Store(raw);
        store.check(code)?;
        store.check(unsafe { sqlite3_busy_timeout(raw, 1800) })?;
        store.exec("CREATE TABLE IF NOT EXISTS book_references(book TEXT PRIMARY KEY, source TEXT NOT NULL, data BLOB NOT NULL);
            CREATE TABLE IF NOT EXISTS page_cache(book TEXT NOT NULL, page TEXT NOT NULL, variant TEXT NOT NULL, data BLOB NOT NULL, UNIQUE(book,page,variant));
            CREATE TABLE IF NOT EXISTS settings(name TEXT PRIMARY KEY, value BLOB NOT NULL);
            CREATE TABLE IF NOT EXISTS motion_cache(page TEXT NOT NULL, variant TEXT NOT NULL, data BLOB NOT NULL, used INTEGER NOT NULL, UNIQUE(page,variant));
            CREATE TABLE IF NOT EXISTS motion_books(book TEXT NOT NULL, page TEXT NOT NULL, PRIMARY KEY(book,page)) WITHOUT ROWID;
            CREATE INDEX IF NOT EXISTS motion_by_page ON motion_books(page);
            CREATE TABLE IF NOT EXISTS page_signs(page TEXT PRIMARY KEY, book TEXT NOT NULL, sig BLOB NOT NULL);
            CREATE INDEX IF NOT EXISTS page_signs_by_book ON page_signs(book);")?;
        store.upgrade_cache()?;
        store.upgrade_motion()?;
        // "used" follows the JPEG blob in the legacy table. Even MAX(used)
        // can walk the overflow pages of every image on each hit and insert.
        // Cover both the global counter and per-model eviction in usage order.
        store.exec("CREATE INDEX IF NOT EXISTS page_cache_lru ON page_cache(used, variant)")?;
        Ok(store)
    }

    fn scalar(&self, sql: &str) -> Result<i64, String> {
        let stmt = self.stmt(sql, &[])?;
        stmt.step()?;
        Ok(unsafe { sqlite3_column_int64(stmt.stmt, 0) })
    }
    fn upgrade_cache(&self) -> Result<(), String> {
        if self.scalar("PRAGMA user_version")? >= 2 {
            return Ok(());
        }
        self.transaction(|| {
            if self.scalar("PRAGMA user_version")? != 0 { return Ok(()); }
            self.exec("ALTER TABLE page_cache ADD COLUMN used INTEGER NOT NULL DEFAULT 0;
                DELETE FROM page_cache WHERE rowid NOT IN (SELECT rowid FROM page_cache ORDER BY rowid DESC LIMIT 32);
                UPDATE page_cache SET used=rowid;")?;
            let mut ids=Vec::new();
            {
                let s=self.stmt("SELECT rowid FROM page_cache ORDER BY rowid",&[])?;
                while s.step()? { ids.push(unsafe {sqlite3_column_int64(s.stmt,0)}.to_string()); }
            }
            for id in ids {
                let key=self.get("SELECT page FROM page_cache WHERE rowid=?1",&[&id])?.unwrap_or_default();
                let key=String::from_utf8_lossy(&key);
                let data=self.get("SELECT data FROM page_cache WHERE rowid=?1",&[&id])?.unwrap_or_default();
                if let Ok(encoded)=crate::page_cache::encode(&key,&data) {
                    self.insert("UPDATE page_cache SET data=?2 WHERE rowid=?1",&[&id],&encoded)?;
                } else {
                    self.stmt("DELETE FROM page_cache WHERE rowid=?1",&[&id])?.step()?;
                }
            }
            self.exec("PRAGMA user_version=1")
        })?;
        // If interrupted after conversion, the next launch retries only compaction.
        self.exec("VACUUM")?;
        self.transaction(|| {
            if self.scalar("PRAGMA user_version")? == 1 { self.exec("PRAGMA user_version=2")?; }
            Ok(())
        })
    }
    fn check(&self, code: c_int) -> Result<(), String> {
        if code == OK {
            return Ok(());
        }
        let detail = unsafe { CStr::from_ptr(sqlite3_errmsg(self.0)) }.to_string_lossy();
        Err(format!("SQLite {code}: {detail}"))
    }

    fn exec(&self, sql: &str) -> Result<(), String> {
        let query = CString::new(sql).map_err(|e| e.to_string())?;
        self.check(unsafe {
            sqlite3_exec(
                self.0,
                query.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        })
    }

    fn stmt<'a>(&'a self, sql: &str, args: &[&str]) -> Result<Statement<'a>, String> {
        let query = CString::new(sql).map_err(|e| e.to_string())?;
        let mut stmt = ptr::null_mut();
        self.check(unsafe {
            sqlite3_prepare_v2(self.0, query.as_ptr(), -1, &mut stmt, ptr::null_mut())
        })?;
        let result = Statement { db: self, stmt };
        for (i, val) in args.iter().enumerate() {
            let size = c_int::try_from(val.len()).map_err(|_| "SQLite key too large")?;
            self.check(unsafe {
                sqlite3_bind_text(stmt, (i + 1) as c_int, val.as_ptr().cast(), size, -1)
            })?;
        }
        Ok(result)
    }

    fn get(&self, sql: &str, args: &[&str]) -> Result<Option<Vec<u8>>, String> {
        let stmt = self.stmt(sql, args)?;
        if !stmt.step()? {
            return Ok(None);
        }
        let count = unsafe { sqlite3_column_bytes(stmt.stmt, 0) } as usize;
        if count > MAX_ITEM {
            return Err("SQLite value exceeds cache record limit".into());
        }
        if count == 0 {
            return Ok(Some(Vec::new()));
        }
        let data = unsafe { sqlite3_column_blob(stmt.stmt, 0) }.cast::<u8>();
        if data.is_null() {
            return Err("SQLite could not load cache record".into());
        }
        Ok(Some(unsafe { slice::from_raw_parts(data, count) }.to_vec()))
    }

    fn insert(&self, sql: &str, keys: &[&str], data: &[u8]) -> Result<(), String> {
        if data.len() > MAX_ITEM {
            return Err("Cache record exceeds 64 MiB".into());
        }
        let stmt = self.stmt(sql, keys)?;
        self.check(unsafe {
            sqlite3_bind_blob(
                stmt.stmt,
                (keys.len() + 1) as c_int,
                data.as_ptr().cast(),
                data.len() as c_int,
                -1,
            )
        })?;
        stmt.step().map(|_| ())
    }

    fn transaction(&self, update: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        self.exec("BEGIN IMMEDIATE")?;
        let result = update().and_then(|_| self.exec("COMMIT"));
        if result.is_err() {
            let _ = self.exec("ROLLBACK");
        }
        result
    }

    pub fn reference(&self, book: &str) -> Result<Option<Vec<u8>>, String> {
        self.get("SELECT data FROM book_references WHERE book=?1", &[book])
    }
    pub fn setting(&self, name: &str) -> Result<Option<String>, String> {
        self.get("SELECT value FROM settings WHERE name=?1", &[name])?
            .map(String::from_utf8)
            .transpose()
            .map_err(|e| e.to_string())
    }
    pub fn save_setting(&self, name: &str, value: &str) -> Result<(), String> {
        self.insert(
            "INSERT OR REPLACE INTO settings(name,value) VALUES(?1,?2)",
            &[name],
            value.as_bytes(),
        )
    }

    pub fn delete_setting(&self, name: &str) -> Result<(), String> {
        self.stmt("DELETE FROM settings WHERE name=?1", &[name])?.step().map(|_| ())
    }
    /// Setting names starting with `prefix`, sorted.
    pub fn setting_names(&self, prefix: &str) -> Result<Vec<String>, String> {
        let s = self.stmt("SELECT CAST(name AS BLOB) FROM settings WHERE substr(name,1,length(?1))=?1 ORDER BY name", &[prefix])?;
        let mut out = Vec::new();
        while s.step()? {
            let count = unsafe { sqlite3_column_bytes(s.stmt, 0) } as usize;
            let data = unsafe { sqlite3_column_blob(s.stmt, 0) }.cast::<u8>();
            if !data.is_null() {
                out.push(String::from_utf8_lossy(unsafe { slice::from_raw_parts(data, count) }).into_owned());
            }
        }
        Ok(out)
    }

    pub fn reference_key(&self, book: &str) -> Result<Option<String>, String> {
        self.get(
            "SELECT CAST(source AS BLOB) FROM book_references WHERE book=?1",
            &[book],
        )?
        .map(|v| String::from_utf8(v).map_err(|e| e.to_string()))
        .transpose()
    }

    pub fn put_reference(&self, book: &str, source: &str, data: &[u8]) -> Result<(), String> {
        self.transaction(|| {
            if self.reference_key(book)?.as_deref() == Some(source) {
                return Ok(());
            }
            self.insert(
                "INSERT OR REPLACE INTO book_references(book,source,data) VALUES(?1,?2,?3)",
                &[book, source],
                data,
            )?;
            self.stmt(
                "DELETE FROM page_cache WHERE book=?1 AND variant=?2",
                &[book, crate::engine::MODEL_ID],
            )?
            .step()?;
            Ok(())
        })
    }

    pub fn delete_reference(&self, book: &str) -> Result<(), String> {
        self.stmt("DELETE FROM book_references WHERE book=?1", &[book])?.step().map(|_| ())
    }

    /// Motion plans are shared by pixel key across books and devices.
    /// Call after a successful save or hit. A racing eviction must not leave
    /// a permanent reference to a screen with no plan.
    pub fn track_motion(&self, book: &str, page: &str) -> Result<(), String> {
        self.stmt(
            "INSERT OR IGNORE INTO motion_books(book,page)
             SELECT ?1,?2 WHERE EXISTS (SELECT 1 FROM motion_cache WHERE page=?2)",
            &[book, page],
        )?.step()?;
        Ok(())
    }

    /// Remove derived images and motion together. Keep user preferences and
    /// cover palettes in both modes. Only a full clear removes unowned plans.
    pub fn clear_cache(&self, book: Option<&str>) -> Result<(), String> {
        self.transaction(|| {
            if let Some(book) = book {
                // Older releases did not track books for motion. Recover all
                // known owners before deleting any images, including other
                // books with the same screen. pixel_key ends at the sixteenth
                // hex digit after the first dash, before any Sana options.
                self.exec("INSERT OR IGNORE INTO motion_books(book,page)
                    SELECT c.book,m.page FROM page_cache c JOIN motion_cache m
                    ON m.page=substr(c.page,1,instr(c.page,'-')+16)")?;
                self.stmt("DELETE FROM motion_cache WHERE page IN (
                    SELECT b.page FROM motion_books b WHERE b.book=?1 AND NOT EXISTS (
                        SELECT 1 FROM motion_books other
                        WHERE other.page=b.page AND other.book<>?1))", &[book])?.step()?;
                self.stmt("DELETE FROM motion_books WHERE book=?1", &[book])?.step()?;
                self.stmt("DELETE FROM page_cache WHERE book=?1", &[book])?.step()?;
                self.stmt("DELETE FROM page_signs WHERE book=?1", &[book])?.step()?;
            } else {
                self.exec("DELETE FROM page_cache; DELETE FROM motion_books; DELETE FROM motion_cache; DELETE FROM page_signs;")?;
            }
            Ok(())
        })
    }

    /// Run on an idle background worker after a full clear. A failed
    /// compaction does not undo the deletion and SQLite can reuse the space.
    pub fn compact_cache(&self) -> Result<(), String> {
        if self.scalar("PRAGMA freelist_count")? > 0 {
            self.exec("VACUUM")?;
        }
        Ok(())
    }

    pub fn cached(&self, book: &str, page: &str, variant: &str) -> Result<Option<Vec<u8>>, String> {
        let keys = [book, page, variant];
        let mut rowid = self.get(
            "SELECT CAST(rowid AS TEXT) FROM page_cache WHERE book=?1 AND page=?2 AND variant=?3",
            &keys,
        )?;
        if rowid.is_none() {
            // The page key hashes the exact screen pixels, so the same key is
            // the same page even when the reader did not name the book this
            // time (for example a bare "NeeView 42.5" caption).
            rowid = self.get(
                "SELECT CAST(rowid AS TEXT) FROM page_cache WHERE page=?2 AND variant=?3
                AND ?1=?1 ORDER BY used DESC LIMIT 1",
                &keys,
            )?;
        }
        let Some(rowid) = rowid.map(|r| String::from_utf8_lossy(&r).into_owned()) else {
            return Ok(None);
        };
        let result = self
            .get("SELECT data FROM page_cache WHERE rowid=?1", &[&rowid])?
            .and_then(|data| crate::page_cache::decode(page, &data));
        if result.is_some() {
            self.stmt(
                "UPDATE page_cache SET used=(SELECT MAX(used)+1 FROM page_cache) WHERE rowid=?1",
                &[&rowid],
            )?
            .step()?;
        }
        Ok(result)
    }
    pub fn put_cached(
        &self,
        book: &str,
        page: &str,
        variant: &str,
        rgb: &[u8],
    ) -> Result<(), String> {
        let encoded = crate::page_cache::encode(page, rgb)?;
        self.transaction(|| {
            self.insert(
                "INSERT OR REPLACE INTO page_cache(book,page,variant,data,used)
                VALUES(?1,?2,?3,?4,(SELECT COALESCE(MAX(used),0)+1 FROM page_cache))",
                &[book, page, variant],
                &encoded,
            )?;
            let limit = COLOR_PAGES.to_string();
            self.stmt(
                "DELETE FROM page_cache WHERE rowid IN (SELECT rowid FROM page_cache
                WHERE variant=?1 ORDER BY used DESC LIMIT -1 OFFSET ?2)",
                &[variant, &limit],
            )?
            .step()?;
            Ok(())
        })
    }
}

/// Colored screens kept per model, about 1 MB each.
const COLOR_PAGES: usize = 500;

// The budget covers compressed motion records across all works and devices.
const MOTION_BYTES: i64 = 4_000_000_000;
const MAGIC: &[u8; 5] = b"CCMZ\x01";

fn pack_motion(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() > MAX_ITEM {
        return Err("Motion record exceeds 64 MiB".into());
    }
    let mut header = MAGIC.to_vec();
    header.extend_from_slice(&(data.len() as u32).to_le_bytes());
    let mut encoder = ZlibEncoder::new(header, Compression::new(6));
    encoder.write_all(data).map_err(|e| e.to_string())?;
    encoder.finish().map_err(|e| e.to_string())
}

fn unpack_motion(data: &[u8]) -> Option<Vec<u8>> {
    let payload = data.strip_prefix(MAGIC)?;
    let len = u32::from_le_bytes(payload.get(..4)?.try_into().ok()?) as usize;
    if len > MAX_ITEM { return None; }
    let mut raw = Vec::new();
    let decoder = ZlibDecoder::new(&payload[4..]);
    decoder.take(len as u64 + 1).read_to_end(&mut raw).ok()?;
    (raw.len() == len).then_some(raw)
}

impl Store {
    fn upgrade_motion(&self) -> Result<(), String> {
        if self.scalar("PRAGMA user_version")? >= 3 { return Ok(()); }
        self.transaction(|| {
            if self.scalar("PRAGMA user_version")? >= 3 { return Ok(()); }
            self.exec("CREATE INDEX IF NOT EXISTS motion_lru ON motion_cache(used, length(data))")?;
            let mut ids = Vec::new();
            {
                let stmt = self.stmt("SELECT rowid FROM motion_cache", &[])?;
                while stmt.step()? { ids.push(unsafe { sqlite3_column_int64(stmt.stmt, 0) }); }
            }
            for id in ids {
                let key = id.to_string();
                if let Some(raw) = self.get("SELECT data FROM motion_cache WHERE rowid=?1", &[&key])? {
                    self.insert("UPDATE motion_cache SET data=?2 WHERE rowid=?1", &[&key], &pack_motion(&raw)?)?;
                }
            }
            self.trim_motion(MOTION_BYTES)?;
            self.exec("PRAGMA user_version=3")
        })
    }

    fn trim_motion(&self, limit: i64) -> Result<(), String> {
        // The index carries both usage order and lengths, so the budget check
        // doesn't visit the BLOBs. Evict only the oldest prefix that exceeds it.
        let mut excess = self.scalar("SELECT COALESCE(SUM(length(data)),0) FROM motion_cache INDEXED BY motion_lru")? - limit;
        if excess <= 0 { return Ok(()); }
        let mut cutoff = 0;
        {
            let stmt = self.stmt("SELECT used,length(data) FROM motion_cache ORDER BY used", &[])?;
            while excess > 0 && stmt.step()? {
                cutoff = unsafe { sqlite3_column_int64(stmt.stmt, 0) };
                excess -= unsafe { sqlite3_column_int64(stmt.stmt, 1) };
            }
        }
        // Remove ownership only when evicting the last variant of a screen.
        // Do not use a delete trigger: replacing one plan must keep its owners.
        let cutoff = cutoff.to_string();
        self.stmt("DELETE FROM motion_books
            WHERE page IN (SELECT page FROM motion_cache WHERE used<=?1)
              AND NOT EXISTS (SELECT 1 FROM motion_cache m
                              WHERE m.page=motion_books.page AND m.used>?1)", &[&cutoff])?.step()?;
        self.stmt("DELETE FROM motion_cache WHERE used<=?1", &[&cutoff])?.step()?;
        Ok(())
    }

    pub fn touch_motion(&self, page: &str, variant: &str) -> Result<bool, String> {
        self.stmt("UPDATE motion_cache SET used=(SELECT MAX(used)+1 FROM motion_cache)
                   WHERE page=?1 AND variant=?2", &[page, variant])?.step()?;
        Ok(self.scalar("SELECT changes()")? > 0)
    }

    pub fn motion(&self, page: &str, variant: &str) -> Result<Option<Vec<u8>>, String> {
        let found = self.peek_motion(page, variant)?;
        if found.is_some() { self.touch_motion(page, variant)?; }
        Ok(found)
    }

    /// Compatibility checks must not promote a superseded plan in the LRU.
    pub fn peek_motion(&self, page: &str, variant: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(self.get("SELECT data FROM motion_cache WHERE page=?1 AND variant=?2", &[page, variant])?
            .and_then(|data| unpack_motion(&data)))
    }

    /// The records of pages cut from the screen ("pagecut-height-files") whose files are
    /// one of `files`, the last used first. None given: those of any page.
    pub fn cut_motions(&self, files: &[String], variant: &str) -> Result<Vec<String>, String> {
        let any = ["*".to_owned()];
        let mut found: Vec<(i64, String)> = Vec::new();
        for end in if files.is_empty() { &any[..] } else { files } {
            let rows = self.texts("SELECT CAST(used || ' ' || page AS BLOB) FROM motion_cache WHERE page>='pagecut-' AND page<'pagecut.' AND page GLOB 'pagecut-*-' || ?1 AND variant GLOB ?2 ORDER BY +used DESC LIMIT 8", &[end, variant])?;
            found.extend(rows.iter().filter_map(|row| {
                let row = String::from_utf8_lossy(row);
                let (used, page) = row.split_once(' ')?;
                Some((used.parse().ok()?, page.to_owned()))
            }));
        }
        found.sort_by(|a, b| b.0.cmp(&a.0));
        Ok(found.into_iter().map(|f| f.1).collect())
    }

    pub fn put_motion(&self, page: &str, variant: &str, data: &[u8]) -> Result<(), String> {
        let packed = pack_motion(data)?;
        self.transaction(|| {
            self.insert(
                "INSERT OR REPLACE INTO motion_cache(page,variant,data,used)
                VALUES(?1,?2,?3,(SELECT COALESCE(MAX(used),0)+1 FROM motion_cache))",
                &[page, variant], &packed,
            )?;
            self.trim_motion(MOTION_BYTES)
        })
    }
}

/// Signatures kept for near matches; about 3 KB each.
const SIGNS: usize = 30_000;

impl Store {
    fn texts(&self, sql: &str, args: &[&str]) -> Result<Vec<Vec<u8>>, String> {
        let s = self.stmt(sql, args)?;
        let mut out = Vec::new();
        while s.step()? {
            let count = unsafe { sqlite3_column_bytes(s.stmt, 0) } as usize;
            let data = unsafe { sqlite3_column_blob(s.stmt, 0) }.cast::<u8>();
            out.push(if data.is_null() || count == 0 {
                Vec::new()
            } else {
                unsafe { slice::from_raw_parts(data, count) }.to_vec()
            });
        }
        Ok(out)
    }
    /// Remembers what a saved screen looked like, so a capture that differs
    /// only by a few resampled pixels can still find it.
    pub fn put_sign(&self, book: &str, page: &str, sig: &[u8]) -> Result<(), String> {
        if sig.is_empty() {
            return Ok(());
        }
        self.insert("INSERT OR REPLACE INTO page_signs(page,book,sig) VALUES(?1,?2,?3)", &[page, book], sig)?;
        let limit = SIGNS.to_string();
        self.stmt("DELETE FROM page_signs WHERE rowid IN (SELECT rowid FROM page_signs
            ORDER BY rowid DESC LIMIT -1 OFFSET ?1)", &[&limit])?.step()?;
        Ok(())
    }
    /// Saved screens of the same book and size as `page` ("WxH-hash"), other than `page`.
    pub fn similar_pages(&self, book: &str, page: &str) -> Result<Vec<(String, Vec<u8>)>, String> {
        let size = match page.split_once('-') {
            Some((size, _)) => format!("{size}-"),
            None => return Ok(Vec::new()),
        };
        let pages = self.texts("SELECT CAST(page AS BLOB) FROM page_signs WHERE book=?1
            AND substr(page,1,length(?2))=?2 AND page<>?3 ORDER BY rowid DESC", &[book, &size, page])?;
        let mut out = Vec::new();
        for name in pages {
            let name = String::from_utf8_lossy(&name).into_owned();
            if let Some(sig) = self.get("SELECT sig FROM page_signs WHERE page=?1", &[&name])? {
                out.push((name, sig));
            }
        }
        Ok(out)
    }
    /// Models with a saved coloring of this screen, for the log.
    pub fn cached_variants(&self, book: &str, page: &str) -> Result<Vec<String>, String> {
        Ok(self.texts("SELECT DISTINCT CAST(variant AS BLOB) FROM page_cache WHERE page=?2 AND ?1=?1", &[book, page])?
            .into_iter().map(|v| String::from_utf8_lossy(&v).into_owned()).collect())
    }
    pub fn cached_count(&self, book: &str, variant: &str) -> Result<i64, String> {
        let s = self.stmt("SELECT COUNT(*) FROM page_cache WHERE book=?1 AND variant=?2", &[book, variant])?;
        s.step()?;
        Ok(unsafe { sqlite3_column_int64(s.stmt, 0) })
    }
    /// Motion settings with a saved reading of this screen, for the log.
    pub fn motion_variants(&self, page: &str) -> Result<Vec<String>, String> {
        Ok(self.texts("SELECT CAST(variant AS BLOB) FROM motion_cache WHERE page=?1", &[page])?
            .into_iter().map(|v| String::from_utf8_lossy(&v).into_owned()).collect())
    }
}

impl Statement<'_> {
    fn step(&self) -> Result<bool, String> {
        match unsafe { sqlite3_step(self.stmt) } {
            ROW => Ok(true),
            DONE => Ok(false),
            code => {
                self.db.check(code)?;
                unreachable!()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clear_book_removes_its_variants_and_preserves_shared_and_legacy_plans() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let rgb = [72; 16 * 16 * 3];
        let book = "web:Title_10%";
        let other = "web:Title_10% extra";
        let legacy = "16x16-1234567890abcdef";
        let shared = "16x16-ffffffffffffffff";
        store.put_cached(book, &format!("{legacy}-0-0-0-3-0"), "sana", &rgb).unwrap();
        store.put_cached(book, shared, "color", &rgb).unwrap();
        store.put_cached(other, shared, "color", &rgb).unwrap();
        for page in [legacy, shared, "unknown", "motion-only", "shared-motion"] {
            store.put_motion(page, "current", b"plan").unwrap();
        }
        store.track_motion(book, "motion-only").unwrap();
        store.put_motion("motion-only", "older", b"legacy").unwrap();
        store.track_motion(book, "shared-motion").unwrap();
        store.track_motion(other, "shared-motion").unwrap();
        store.clear_cache(Some(book)).unwrap();
        assert_eq!(store.scalar("SELECT COUNT(*) FROM page_cache").unwrap(), 1);
        assert!(store.cached(other, shared, "color").unwrap().is_some());
        assert_eq!(store.scalar("SELECT COUNT(*) FROM motion_cache").unwrap(), 3);
        for page in [shared, "shared-motion", "unknown"] {
            assert!(store.motion(page, "current").unwrap().is_some());
        }
        store.clear_cache(Some(other)).unwrap();
        assert_eq!(store.scalar("SELECT COUNT(*) FROM motion_cache").unwrap(), 1);
        assert!(store.motion("unknown", "current").unwrap().is_some());
        assert_eq!(store.scalar("SELECT COUNT(*) FROM motion_books").unwrap(), 0);
    }

    #[test]
    fn track_motion_survives_replacement_until_the_last_variant_is_evicted() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        store.track_motion("book", "missing").unwrap();
        store.put_motion("p", "a", b"plan").unwrap();
        store.track_motion("book", "p").unwrap();
        store.track_motion("book", "p").unwrap();
        store.put_motion("p", "a", b"plan").unwrap();
        store.put_motion("p", "b", b"plan").unwrap();
        let size = store.scalar("SELECT length(data) FROM motion_cache LIMIT 1").unwrap();
        store.trim_motion(size).unwrap();
        assert_eq!(store.scalar("SELECT COUNT(*) FROM motion_books").unwrap(), 1);
        store.trim_motion(0).unwrap();
        assert_eq!(store.scalar("SELECT COUNT(*) FROM motion_books").unwrap(), 0);
    }

    #[test]
    fn clear_all_preserves_settings_and_cover_references() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        store.save_setting("reading-modes/default", "01").unwrap();
        store.save_setting("reading-modes/book", "11").unwrap();
        store.put_reference("book", "cover", b"palette").unwrap();
        store.put_cached("book", "16x16-a", "color", &[91; 16 * 16 * 3]).unwrap();
        store.put_motion("16x16-b", "motion", b"plan").unwrap();
        store.track_motion("book", "16x16-b").unwrap();
        store.put_motion("unknown", "older", b"plan").unwrap();
        store.clear_cache(None).unwrap();
        store.compact_cache().unwrap();
        assert_eq!(store.scalar("SELECT COUNT(*) FROM page_cache").unwrap(), 0);
        assert_eq!(store.scalar("SELECT COUNT(*) FROM motion_cache").unwrap(), 0);
        assert_eq!(store.scalar("SELECT COUNT(*) FROM motion_books").unwrap(), 0);
        assert_eq!(store.setting("reading-modes/default").unwrap().as_deref(), Some("01"));
        assert_eq!(store.setting("reading-modes/book").unwrap().as_deref(), Some("11"));
        assert_eq!(store.reference("book").unwrap().unwrap(), b"palette");
        assert_eq!(store.reference_key("book").unwrap().as_deref(), Some("cover"));
    }

    #[test]
    fn clear_cache_rolls_back_both_tables_on_failure() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let key = "16x16-a";
        store.put_cached("book", key, "color", &[91; 16 * 16 * 3]).unwrap();
        store.put_motion(key, "motion", b"plan").unwrap();
        store.track_motion("book", key).unwrap();
        store.exec("CREATE TEMP TRIGGER reject_clear BEFORE DELETE ON motion_books
                    BEGIN SELECT RAISE(ABORT,'test failure'); END;").unwrap();
        for scope in [Some("book"), None] {
            assert!(store.clear_cache(scope).is_err());
            assert!(store.cached("book", key, "color").unwrap().is_some());
            assert_eq!(store.motion(key, "motion").unwrap().unwrap(), b"plan");
            assert_eq!(store.scalar("SELECT COUNT(*) FROM motion_books").unwrap(), 1);
        }
    }

    #[test]
    fn existing_cache_gets_usage_index_without_reencoding() {
        let path = std::env::temp_dir().join(format!("ccm-lru-{}.sqlite3", std::process::id()));
        let page = "16x16-cache";
        let before = {
            let store = Store::open(&path).unwrap();
            store.exec("DROP INDEX page_cache_lru").unwrap();
            store.put_cached("book", page, "model", &[91; 16 * 16 * 3]).unwrap();
            store.get("SELECT data FROM page_cache WHERE page=?1", &[page]).unwrap().unwrap()
        };
        {
            let store = Store::open(&path).unwrap();
            let last = store.scalar("SELECT MAX(used) FROM page_cache INDEXED BY page_cache_lru").unwrap();
            assert!(store.cached("book", page, "model").unwrap().is_some());
            assert_eq!(store.scalar("SELECT MAX(used) FROM page_cache").unwrap(), last + 1);
            assert_eq!(store.get("SELECT data FROM page_cache WHERE page=?1", &[page]).unwrap(), Some(before));
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn motion_cache_migrates_and_evicts_by_compressed_bytes() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let scene = "F 0 NONE\\n".repeat(1000);
        store.insert("INSERT INTO motion_cache VALUES('legacy','v',?1,0)", &[], scene.as_bytes()).unwrap();
        store.exec("PRAGMA user_version=2").unwrap();
        store.upgrade_motion().unwrap();
        store.upgrade_motion().unwrap();
        let size = store.scalar("SELECT length(data) FROM motion_cache").unwrap();
        assert!(size < scene.len() as i64 / 4);
        for n in 0..70 {
            store.put_motion(&n.to_string(), "v", scene.as_bytes()).unwrap();
        }
        assert_eq!(store.scalar("SELECT COUNT(*) FROM motion_cache").unwrap(), 71);
        assert_eq!(store.motion("legacy","v").unwrap().as_deref(), Some(scene.as_bytes()));
        store.trim_motion(2 * size).unwrap();
        assert!(store.motion("68","v").unwrap().is_none());
        assert!(store.motion("69","v").unwrap().is_some());
        assert!(store.motion("legacy","v").unwrap().is_some());
    }
    #[test]
    fn retains_recent_screens_for_each_model() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let rgb = vec![100; 16 * 16 * 3];
        for variant in ["first", "second"] {
            for n in 0..COLOR_PAGES {
                store
                    .put_cached("volume", &format!("16x16-{n}"), variant, &rgb)
                    .unwrap();
            }
        }
        assert!(store
            .cached("volume", "16x16-0", "first")
            .unwrap()
            .is_some());
        store
            .put_cached("volume", &format!("16x16-{COLOR_PAGES}"), "first", &rgb)
            .unwrap();
        assert_eq!(
            store.scalar("SELECT COUNT(*) FROM page_cache").unwrap(),
            2 * COLOR_PAGES as i64
        );
        assert!(store
            .cached("volume", "16x16-0", "first")
            .unwrap()
            .is_some());
        assert!(store
            .cached("volume", "16x16-1", "first")
            .unwrap()
            .is_none());
        assert!(store
            .cached("volume", "16x16-1", "second")
            .unwrap()
            .is_some());
    }

    #[test]
    fn a_screen_is_found_again_when_the_book_name_is_unknown() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let rgb = vec![90; 16 * 16 * 3];
        store.put_cached("title:Book.zip", "16x16-a", "m", &rgb).unwrap();
        assert!(store.cached("session:1:2:3:NeeView 42.5", "16x16-a", "m").unwrap().is_some());
        assert!(store.cached("session:1:2:3:NeeView 42.5", "16x16-b", "m").unwrap().is_none());
        assert!(store.cached("title:Book.zip", "16x16-a", "other").unwrap().is_none());
    }
}
