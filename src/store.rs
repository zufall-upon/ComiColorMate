//! Small portable cache. Windows provides the SQLite C API in winsqlite3.dll.
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::Path;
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
            CREATE TABLE IF NOT EXISTS motion_cache(page TEXT NOT NULL, variant TEXT NOT NULL, data BLOB NOT NULL, used INTEGER NOT NULL, UNIQUE(page,variant));")?;
        store.upgrade_cache()?;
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
        self.exec("VACUUM; PRAGMA user_version=2")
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

    pub fn cached(&self, book: &str, page: &str, variant: &str) -> Result<Option<Vec<u8>>, String> {
        let keys = [book, page, variant];
        let result = self
            .get(
                "SELECT data FROM page_cache WHERE book=?1 AND page=?2 AND variant=?3",
                &keys,
            )?
            .and_then(|data| crate::page_cache::decode(page, &data));
        if result.is_some() {
            self.stmt(
                "UPDATE page_cache SET used=(SELECT MAX(used)+1 FROM page_cache)
                WHERE book=?1 AND page=?2 AND variant=?3",
                &keys,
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
            self.stmt(
                "DELETE FROM page_cache WHERE rowid IN (SELECT rowid FROM page_cache
                WHERE variant=?1 ORDER BY used DESC LIMIT -1 OFFSET 32)",
                &[variant],
            )?
            .step()?;
            Ok(())
        })
    }
}

/// Finished panel scenes per screen, a few hundred KB each.
const MOTION_PAGES: usize = 64;

impl Store {
    pub fn motion(&self, page: &str, variant: &str) -> Result<Option<Vec<u8>>, String> {
        let keys = [page, variant];
        let found = self.get("SELECT data FROM motion_cache WHERE page=?1 AND variant=?2", &keys)?;
        if found.is_some() {
            self.stmt(
                "UPDATE motion_cache SET used=(SELECT MAX(used)+1 FROM motion_cache) WHERE page=?1 AND variant=?2",
                &keys,
            )?
            .step()?;
        }
        Ok(found)
    }
    pub fn put_motion(&self, page: &str, variant: &str, data: &[u8]) -> Result<(), String> {
        self.transaction(|| {
            self.insert(
                "INSERT OR REPLACE INTO motion_cache(page,variant,data,used)
                VALUES(?1,?2,?3,(SELECT COALESCE(MAX(used),0)+1 FROM motion_cache))",
                &[page, variant],
                data,
            )?;
            let limit = MOTION_PAGES.to_string();
            self.stmt(
                "DELETE FROM motion_cache WHERE rowid IN (SELECT rowid FROM motion_cache
                ORDER BY used DESC LIMIT -1 OFFSET ?1)",
                &[&limit],
            )?
            .step()?;
            Ok(())
        })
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
    fn motion_cache_keeps_recent_pages() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        for n in 0..MOTION_PAGES + 3 {
            store.put_motion(&format!("p{n}"), "v", b"scene").unwrap();
        }
        assert_eq!(store.scalar("SELECT COUNT(*) FROM motion_cache").unwrap(), MOTION_PAGES as i64);
        assert!(store.motion("p0", "v").unwrap().is_none());
        assert_eq!(store.motion(&format!("p{}", MOTION_PAGES + 2), "v").unwrap().as_deref(), Some(&b"scene"[..]));
        assert!(store.motion(&format!("p{}", MOTION_PAGES + 2), "other").unwrap().is_none());
    }
    #[test]
    fn retains_32_recent_screens_for_each_model() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let rgb = vec![100; 16 * 16 * 3];
        for variant in ["first", "second"] {
            for n in 0..32 {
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
            .put_cached("volume", "16x16-32", "first", &rgb)
            .unwrap();
        assert_eq!(store.scalar("SELECT COUNT(*) FROM page_cache").unwrap(), 64);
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
}
