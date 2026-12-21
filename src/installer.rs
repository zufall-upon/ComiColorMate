use std::{
    fs::File,
    os::windows::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pack {
    Motion,
    Sana,
    AiLoop,
}

// Older workers report cancellation while their lettering subprocess still uses the GPU.
fn motion_pack_compatible(marker: &str) -> bool {
    let Some(version) = marker.trim().strip_prefix('v') else { return false };
    let mut fields = version.split('.').map(str::parse::<u32>);
    matches!((fields.next(), fields.next(), fields.next(), fields.next()),
        (Some(Ok(major)), Some(Ok(minor)), Some(Ok(patch)), None) if (major, minor, patch) >= (0, 3, 14))
}

impl Pack {
    pub fn label(self) -> &'static str {
        match self {
            Self::Motion => crate::i18n::tr("アニメモデル"),
            Self::Sana => crate::i18n::tr("Sana着色モデル"),
            Self::AiLoop => crate::i18n::tr("AI生成補完パック"),
        }
    }
    pub fn ready(self, data: &Path) -> bool {
        match self {
            Self::Motion => {
                let dir = data.join("qwen-motion");
                std::fs::read_to_string(dir.join("installed-motion.txt"))
                    .is_ok_and(|tag| motion_pack_compatible(&tag))
                    // Only the models: the app runs them itself since v0.4.0.
                    && crate::lite::gpu_installed(data)
            }
            Self::Sana => crate::engine::sana::installed(&data.join("runtime-0.1")),
            // The AniSora pack (install-anisora.ps1 moves it in only once every file checked out).
            Self::AiLoop => data.join(crate::ai_loop::Model::AniSora.directory()).join("manifest.txt").is_file(),
        }
    }
    /// Deletes the downloaded pack. The app must not be using it.
    pub fn remove(self, data: &Path) -> Result<(), String> {
        if self == Self::AiLoop {
            return remove_moved(&data.join("ai-pack-anisora"), data);
        }
        let dir = match self {
            Self::Motion => data.join("qwen-motion"),
            Self::Sana => crate::engine::sana::directory(&data.join("runtime-0.1")),
            Self::AiLoop => data.join("ai-pack-anisora"),
        };
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(|e| crate::i18n::trf("削除できませんでした: {}", &[&e]))?;
        }
        Ok(())
    }
    /// Where the install script writes its progress.
    pub fn progress_file(data: &Path) -> std::path::PathBuf {
        data.join("install-progress.txt")
    }
    pub fn start(self, data: &Path) -> Result<Child, String> {
        let app = data
            .parent()
            .ok_or(crate::i18n::tr("展開先のフォルダーを確認してください"))?;
        let script = app.join("tools").join(match self {
            Self::Motion => "install-motion.ps1",
            Self::Sana => "install-sana.ps1",
            Self::AiLoop => "install-anisora.ps1",
        });
        if !script.is_file() {
            return Err(
                crate::i18n::tr("導入ファイルがありません。ポータブルZIPをフォルダーごと展開してください").into(),
            );
        }
        let ps = Path::new(&std::env::var_os("SystemRoot").ok_or(crate::i18n::tr("Windowsの場所を取得できません"))?)
            .join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let log = File::create(data.join("model-install.log")).map_err(|e| e.to_string())?;
        let err = log.try_clone().map_err(|e| e.to_string())?;
        let mut cmd = Command::new(ps);
        cmd.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(script)
        .arg("-ProgressFile")
        .arg(Self::progress_file(data));
        match self {
            Self::Motion | Self::AiLoop => {
                cmd.arg("-AppDirectory").arg(app);
            }
            Self::Sana => {
                cmd.arg("-Destination")
                    .arg(crate::engine::sana::directory(&data.join("runtime-0.1")));
            }
        }
        cmd.current_dir(app)
            .creation_flags(0x0800_0000)
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(err)
            .spawn()
            .map_err(|e| e.to_string())
    }
}

/// Deletes a pack by moving it aside first: the move fails while the AI tool still
/// has its files open (it stops within about 13 s: the stop file's 10 s, then 3 s
/// to exit), so a pack is never left half deleted; leftovers of the moved copy
/// go on the next delete.
fn remove_moved(dir: &Path, data: &Path) -> Result<(), String> {
    for old in std::fs::read_dir(data).into_iter().flatten().flatten() {
        if old.file_name().to_string_lossy().starts_with("ai-pack-anisora-delete-") {
            let _ = std::fs::remove_dir_all(old.path());
        }
    }
    if !dir.exists() {
        return Ok(());
    }
    let trash = data.join(format!("ai-pack-anisora-delete-{}", std::process::id()));
    let started = std::time::Instant::now();
    loop {
        match std::fs::rename(dir, &trash) {
            Ok(()) => break,
            Err(e) if started.elapsed() > std::time::Duration::from_secs(15) => {
                return Err(crate::i18n::trf("削除できませんでした: {}", &[&e]));
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(300)),
        }
    }
    std::fs::remove_dir_all(&trash).map_err(|e| crate::i18n::trf("削除できませんでした: {}", &[&e]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ai_pack_is_moved_aside_then_deleted() {
        let data = std::env::temp_dir().join(format!("ccm-remove-{}", std::process::id()));
        let pack = data.join("ai-pack-anisora");
        std::fs::create_dir_all(pack.join("sub")).unwrap();
        std::fs::write(pack.join("sub").join("a.bin"), b"x").unwrap();
        std::fs::create_dir_all(data.join("ai-pack-anisora-delete-1")).unwrap();
        Pack::AiLoop.remove(&data).unwrap();
        assert!(!pack.exists());
        assert_eq!(std::fs::read_dir(&data).unwrap().count(), 0);
        Pack::AiLoop.remove(&data).unwrap();
        std::fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn old_motion_workers_cannot_run_with_the_serial_scheduler() {
        for marker in ["", "v0.3.9", "v0.3.13\r\n", "v0.3.bad", "v0.3.14.0"] {
            assert!(!motion_pack_compatible(marker));
        }
        for marker in ["v0.3.14\r\n", "v0.3.15", "v0.4.0"] {
            assert!(motion_pack_compatible(marker));
        }
    }
}
