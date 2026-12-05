use std::{
    fs::File,
    os::windows::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pack {
    Motion,
    Sana,
}

impl Pack {
    pub fn label(self) -> &'static str {
        match self {
            Self::Motion => "アニメモデル",
            Self::Sana => "Sana着色モデル",
        }
    }
    pub fn ready(self, data: &Path) -> bool {
        match self {
            Self::Motion => {
                let dir = data.join("qwen-motion");
                [
                    "runtime/python.exe",
                    "worker.py",
                    "rtdetr/model-dml.onnx",
                    "animeseg/isnetis.onnx",
                    "koharu-layout/koharu-layout-highres-dml.onnx",
                    "koharu-layout/koharu-layout-highres-mask-head.onnx",
                    "ground/model.onnx",
                    "qwen/onnx/decoder_model_merged_q4.onnx_data",
                    "qwen/onnx/vision_encoder_q4_dml.onnx",
                ]
                .iter()
                .all(|file| dir.join(file).is_file())
            }
            Self::Sana => crate::engine::sana::installed(&data.join("runtime-0.1")),
        }
    }
    pub fn start(self, data: &Path) -> Result<Child, String> {
        let app = data
            .parent()
            .ok_or("展開先のフォルダーを確認してください")?;
        let script = app.join("tools").join(match self {
            Self::Motion => "install-motion.ps1",
            Self::Sana => "install-sana.ps1",
        });
        if !script.is_file() {
            return Err(
                "導入ファイルがありません。ポータブルZIPをフォルダーごと展開してください".into(),
            );
        }
        let ps = Path::new(&std::env::var_os("SystemRoot").ok_or("Windowsの場所を取得できません")?)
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
        .arg(script);
        match self {
            Self::Motion => {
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
