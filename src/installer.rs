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
            Self::AiLoop => crate::i18n::tr("AIループパック"),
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
            // install-ai-loop.ps1 writes the release tag once every file checked out.
            Self::AiLoop => std::fs::read_to_string(data.join("ai-pack").join("installed-ai-loop.txt"))
                .is_ok_and(|tag| !tag.trim().is_empty()),
        }
    }
    /// Deletes the downloaded pack. The app must not be using it.
    pub fn remove(self, data: &Path) -> Result<(), String> {
        let dir = match self {
            Self::Motion => data.join("qwen-motion"),
            Self::Sana => crate::engine::sana::directory(&data.join("runtime-0.1")),
            Self::AiLoop => data.join("ai-pack"),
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
            Self::AiLoop => "install-ai-loop.ps1",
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

#[cfg(test)]
mod tests {
    use super::*;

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
