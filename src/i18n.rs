//! The words the app shows: Japanese, English and Simplified Chinese.
//!
//! Every shown text is keyed by its Japanese wording. A key may carry a
//! context, "ctx|text", when one Japanese word has two English meanings.
//! A key "日本語 / English" without its own row shows the side that fits,
//! with the Chinese looked up by its Japanese side. Log lines stay Japanese.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Ja,
    En,
    Zh,
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

/// Setting values for the language, in menu order ("" = follow Windows).
pub const SETTINGS: [&str; 4] = ["", "ja", "en", "zh"];
/// Each language in its own words.
pub const NATIVE: [&str; 3] = ["日本語", "English", "简体中文"];

pub fn lang() -> Lang {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Lang::En,
        2 => Lang::Zh,
        _ => Lang::Ja,
    }
}

pub fn set(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

/// The saved choice ("ja", "en", "zh"), or Windows' display language.
pub fn choose(setting: Option<&str>) -> Lang {
    match setting.unwrap_or("") {
        "ja" => Lang::Ja,
        "en" => Lang::En,
        "zh" => Lang::Zh,
        _ => detect(),
    }
}

#[cfg(windows)]
pub fn detect() -> Lang {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    match unsafe { GetUserDefaultUILanguage() } & 0x3ff {
        0x11 => Lang::Ja,
        0x04 => Lang::Zh,
        _ => Lang::En,
    }
}

#[cfg(not(windows))]
pub fn detect() -> Lang {
    Lang::Ja
}

fn table() -> &'static HashMap<&'static str, (&'static str, &'static str)> {
    static MAP: OnceLock<HashMap<&'static str, (&'static str, &'static str)>> = OnceLock::new();
    MAP.get_or_init(|| TABLE.iter().map(|(ja, en, zh)| (*ja, (*en, *zh))).collect())
}

fn plain(key: &'static str) -> &'static str {
    key.split_once('|').map_or(key, |(_, text)| text)
}

/// `key` in the current language.
pub fn tr(key: &'static str) -> &'static str {
    in_lang(lang(), key)
}

pub fn in_lang(lang: Lang, key: &'static str) -> &'static str {
    if let Some((en, zh)) = table().get(key) {
        return match lang {
            Lang::Ja => plain(key),
            Lang::En => en,
            Lang::Zh => zh,
        };
    }
    if let Some((ja, en)) = key.split_once(" / ") {
        return match lang {
            Lang::Ja => ja,
            Lang::En => en,
            Lang::Zh => table().get(ja).map_or(en, |(_, zh)| zh),
        };
    }
    plain(key)
}

/// A text that is not a literal (a device or Sana option name), looked up
/// the same way, or shown as it is.
pub fn tr_str(key: &str) -> String {
    let t = table();
    if let Some((k, _)) = t.get_key_value(key) {
        return in_lang(lang(), k).to_owned();
    }
    if let Some((ja, en)) = key.split_once(" / ") {
        return match lang() {
            Lang::Ja => ja,
            Lang::En => en,
            Lang::Zh => t.get(ja).map_or(en, |(_, zh)| zh),
        }
        .to_owned();
    }
    key.to_owned()
}

/// `key` with each "{}" replaced by the next argument.
pub fn trf(key: &'static str, args: &[&dyn std::fmt::Display]) -> String {
    let template = tr(key);
    let mut out = String::with_capacity(template.len() + 16);
    let mut args = args.iter();
    let mut rest = template;
    while let Some(at) = rest.find("{}") {
        out.push_str(&rest[..at]);
        if let Some(arg) = args.next() {
            out.push_str(&arg.to_string());
        }
        rest = &rest[at + 2..];
    }
    out.push_str(rest);
    out
}

/// Japanese key, English, Simplified Chinese.
const TABLE: &[(&str, &str, &str)] = &[
    // Updating
    ("更新", "Updates", "更新"),
    ("今の版: v{}", "This version: v{}", "当前版本：v{}"),
    ("今すぐ確かめる", "Check now", "立即检查"),
    ("新しい版を自動で確かめる", "Check for new versions", "自动检查新版本"),
    ("確かめるときGitHubに接続します", "Checking connects to GitHub", "检查时会连接 GitHub"),
    ("この版はスキップ", "Skip this version", "跳过此版本"),
    ("Releasesを開く", "Releases", "发布页面"),
    ("更新する", "Update", "更新"),
    ("再起動して更新", "Restart and update", "重启并更新"),
    ("前の版に戻す（v{}）", "Go back to v{}", "恢复到 v{}"),
    ("NeeViewのスクリプトが古い版です。", "NeeView's script is an old version.", "NeeView 脚本版本过旧。"),
    ("NeeViewに登録し直す", "Register with NeeView again", "重新注册到 NeeView"),
    ("v{} があります（約{}MB）", "v{} is available (about {} MB)", "有新版本 v{}（约 {} MB）"),
    ("v{} の準備ができました。", "v{} is ready to install.", "v{} 已准备就绪。"),
    ("今の版が最新です。", "You have the latest version.", "当前已是最新版本。"),
    ("確かめています…", "Checking…", "正在检查…"),
    ("v{} はお知らせしません。", "v{} will not be announced.", "不再提示 v{}。"),
    ("確認できませんでした。通信を確認してもう一度お試しください。", "Could not check. Check the connection and try again.", "无法检查。请确认网络后重试。"),
    ("ダウンロードできませんでした。もう一度押すと続きから取得します。", "The download failed. Press again to continue it.", "下载失败。再次按下即可继续下载。"),
    ("公開されている版の情報を読み取れませんでした。", "Could not read the release information.", "无法读取版本发布信息。"),
    ("空き容量が足りません（あと約{}MB必要です）。", "Not enough disk space (about {} MB more needed).", "磁盘空间不足（还需约 {} MB）。"),
    ("ダウンロードしたファイルが一致しないので削除しました。もう一度お試しください。", "The download did not match and was deleted. Please try again.", "下载的文件校验不符，已删除。请重试。"),
    ("更新のファイルを展開できませんでした。", "Could not unpack the update.", "无法解压更新文件。"),
    ("別の更新の処理が動いています。少し待ってからお試しください。", "Another update task is running. Try again shortly.", "另一个更新任务正在运行。请稍后再试。"),
    ("更新のファイルを扱えませんでした。（詳しくはログ）", "Could not handle the update files (see the log).", "无法处理更新文件（详见日志）。"),
    ("前の更新を元に戻せませんでした。手で戻してください（ログと説明書を参照）。", "The last update could not be undone. Restore it by hand (see the log and the guide).", "无法撤销上次更新。请手动恢复（参见日志和说明）。"),
    ("前の更新を元に戻せませんでした。ComiColorMate-data\\update の backup-v で始まるフォルダーの中身を、ComiColorMateのフォルダーに上書きしてください。", "The last update could not be undone. Copy the contents of the backup-v folder in ComiColorMate-data\\update over the ComiColorMate folder.", "无法撤销上次更新。请将 ComiColorMate-data\\update 中 backup-v 开头的文件夹里的内容覆盖到 ComiColorMate 文件夹。"),
    ("AIの作り置きが終わるまで、再起動できません。", "Cannot restart until the AI make-ahead ends.", "AI预先生成结束前无法重启。"),
    ("本の書き出しが終わるまで、再起動できません。", "Cannot restart until the book export ends.", "书籍导出结束前无法重启。"),
    ("追加パックの導入が終わるまで、再起動できません。", "Cannot restart until the pack is installed.", "追加包安装完成前无法重启。"),
    ("高速版を作り終えるまで、再起動できません。", "Cannot restart until the fast version is made.", "高速版制作完成前无法重启。"),
    ("ComiColorMate の新しい版 v{} があります。設定の「データ」タブから更新できます。", "ComiColorMate v{} is available. Update from the Data tab in Settings.", "ComiColorMate v{} 已发布。可在设置的“数据”页更新。"),
    ("新しい版 v{}", "New version v{}", "新版本 v{}"),
    ("新しい版 v{} があります…", "New version v{}…", "有新版本 v{}…"),
    // The first start's window
    ("ComiColorMate へようこそ", "Welcome to ComiColorMate", "欢迎使用 ComiColorMate"),
    ("白黒漫画を開いてページを止めると、色がつきます。", "Open a black-and-white manga and rest on a page: it gets its colors.", "打开黑白漫画并停在某一页，就会自动上色。"),
    ("コマの動き", "Panel motion", "分格动画"),
    ("motion|オフ", "Off", "关闭"),
    ("NeeViewを使う人", "If you use NeeView", "使用 NeeView 时"),
    ("先のページの準備や、キーでの操作が使えるようになります。", "Lets it prepare the next pages and take commands from NeeView's keys.", "可提前准备后面的页面，并可用 NeeView 的按键操作。"),
    ("覚えておくと便利なこと", "Good to know", "常用操作"),
    ("着色のオン・オフ：Ctrl + Alt + C", "Color on or off: Ctrl + Alt + C", "开启或关闭上色：Ctrl + Alt + C"),
    ("元の絵と見比べる：Ctrl + Alt + X を押している間", "See the original: hold Ctrl + Alt + X", "查看原图：按住 Ctrl + Alt + X"),
    ("設定：タスクトレイにある ComiColorMate のアイコンを左クリック", "Settings: left-click the ComiColorMate icon in the system tray", "设置：左键单击系统托盘中的 ComiColorMate 图标"),
    ("起動時に設定画面も開く：同じアイコンを右クリックしてオン・オフ", "Open settings at startup: right-click the same icon to turn on or off", "启动时同时打开设置：右键单击同一图标可开启或关闭"),
    ("アイコンが見えないときは、時計の近くの「∧」を押すと出ます。", "If you do not see the icon, press \"∧\" near the clock.", "如果看不到图标，请按时钟旁边的“∧”。"),
    ("color|オフ", "Off", "关闭"),
    ("color|ふつう", "Normal", "普通"),
    ("color|濃いめ", "Strong", "较浓"),
    ("color|いちばん濃い", "Strongest", "最浓"),
    ("終了：同じアイコンを右クリック →「終了」", "Exit: right-click the same icon → Exit", "退出：右键单击同一图标 →“退出”"),
    ("はじめる", "Start", "开始"),
    // Tray
    ("自動着色", "Auto color", "自动上色"),
    ("見比べ（押している間、元の絵）", "Compare (hold to see the original)", "对比（按住时显示原图）"),
    ("アニメーション（軽量）", "Animation (light)", "动画（轻量）"),
    ("アニメーション（高品質）", "Animation (high quality)", "动画（高质量）"),
    ("アニメーション（軽量モデルなし）", "Animation (light models missing)", "动画（缺少轻量模型）"),
    ("アニメーション（使うGPU・CPUでGPUを選択）", "Animation (choose a GPU under GPU / CPU)", "动画（请在“使用的GPU/CPU”中选择GPU）"),
    ("アニメーション（GPUパック未導入）", "Animation (GPU pack not installed)", "动画（未安装GPU包）"),
    ("設定…", "Settings…", "设置…"),
    ("ComiColorMate AI生成補完", "ComiColorMate AI generation", "ComiColorMate AI生成补全"),
    ("AI生成補完", "AI generation", "AI生成补全"),
    ("保存", "Save", "保存"),
    ("AIアニメの重ね具合", "AI overlay", "AI 动画叠加"),
    ("まばたき・口の動き", "Blink & mouth cue", "眨眼与口部动作"),
    ("ファイルを読み込む", "Import file", "导入文件"),
    ("ファイルに書き出す", "Export file", "导出文件"),
    ("このページ", "This page", "当前页"),
    ("この本", "This book", "本书"),
    ("割り当て", "Assign", "应用"),
    ("解除", "Clear", "清除"),
    ("このページ専用の設定: {}\nメニューに合わせるには「解除」を押してください。", "This page only: {}\nPress Clear to follow the menu.", "仅此页的设置：{}\n要与菜单一致，请点击“清除”。"),
    ("メニューの選択を優先中", "Following the menu", "正在按菜单选择"),
    ("ページの設定を適用中", "Using page tuning", "当前使用页面设置"),
    ("本の設定を適用中", "Using book tuning", "当前使用书籍设置"),
    ("割り当てなし", "No assignment", "未应用"),
    ("試しに再生成", "Regenerate preview", "预览重新生成"),
    ("このページに保存", "Save to this page", "保存到此页"),
    ("自由文（上級者向け）", "Custom prompt (advanced)", "自定义提示词（高级）"),
    ("ファイル・自由文…", "Files & custom prompt…", "文件・自定义提示词…"),
    ("AI生成", "AI", "AI生成"),
    ("起動時に設定画面も開く", "Open settings at startup", "启动时同时打开设置"),
    ("導入", "Setup", "安装"),
    ("データ", "Data", "数据"),
    ("詳細設定を表示 ▼", "Show details ▼", "显示详细设置 ▼"),
    ("詳細設定を隠す ▲", "Hide details ▲", "隐藏详细设置 ▲"),
    ("生成", "Generate", "生成"),
    ("作り置き", "Make ahead", "预先生成"),
    ("ComfyUIの作り方…", "ComfyUI settings…", "ComfyUI 生成设置…"),
    ("ComfyUIの作り方", "ComfyUI settings", "ComfyUI 生成设置"),
    ("作り方…", "Settings…", "生成设置…"),
    ("ComfyUIに送る文・使うワークフロー・シードを変えます", "Change the prompt sent to ComfyUI, the workflow and the seed", "更改发送给 ComfyUI 的提示词、使用的工作流和种子"),
    ("ComfyUIの文・ワークフロー・シード…", "ComfyUI: prompt, workflow, seed…", "ComfyUI：提示词、工作流、种子…"),
    ("このPCの自由文: 準備ガイド", "This PC's prompt: setup guide", "本机提示词：安装指南"),
    ("このPCの自由文: 編集", "This PC's prompt: edit", "本机提示词：编辑"),
    ("このPCの自由文: 変換して適用", "This PC's prompt: encode and use", "本机提示词：转换并应用"),
    ("このPCの自由文: 標準に戻す", "This PC's prompt: back to standard", "本机提示词：恢复标准"),
    ("このPCの自由文: 付けて書き出す", "This PC's prompt: export with preset", "本机提示词：随预设导出"),
    ("変えた条件で作った動きは、標準とは別に自動で保存します。標準に戻すと、前に作った動きをまた使います。", "Motion made with your changes is saved automatically, apart from the standard. Go back to the standard and the earlier motion is used again.", "用更改后的条件生成的动画会自动保存，并与标准动画分开。恢复标准后，会继续使用之前生成的动画。"),
    ("ComfyUIに送る文", "Prompt sent to ComfyUI", "发送给 ComfyUI 的提示词"),
    ("顔が写っている所", "Parts that show a face", "有脸的部分"),
    ("顔が写っていない所（手・服など）", "Parts without a face (hands, clothes…)", "没有脸的部分（手、衣服等）"),
    ("いまの絵に送った文", "Sent for this picture", "已为当前图片发送的提示词"),
    ("いまの絵に送った文（直せます。この絵だけに効きます）", "Sent for this picture (you can edit it, for this picture only)", "已为当前图片发送的提示词（可以修改，只对这张图片有效）"),
    ("直した文（この絵だけ。まだこの文の動きではありません）", "Edited prompt (this picture only; the motion is not made with it yet)", "修改后的提示词（仅限这张图片，当前动画尚未使用）"),
    ("この文で作り直す", "Make again with this", "用此提示词重新生成"),
    ("送った文に戻す", "Back to the one sent", "恢复已发送的提示词"),
    ("作り直していません。[1] などの番号は、行の始めに残してください。", "Not made again. Please keep the numbers such as [1] at the start of their lines.", "未重新生成。请保留行首的 [1] 等编号。"),
    ("どの絵にも足す文: 顔あり", "Added for every picture: with a face", "每张图片都附加的提示词：有脸"),
    ("どの絵にも足す文: 顔なし（手・服など）", "Added for every picture: no face (hands…)", "每张图片都附加的提示词：没有脸（手、衣服等）"),
    ("空欄のままで大丈夫です。書くと、どの絵でも自動の文の前に付けて送ります。英語がおすすめです。", "You can leave these empty. What you write is put in front of the automatic prompt of every picture. English works best.", "可以留空。填写的内容会加在每张图片自动提示词的前面，建议使用英文。"),
    ("作っているところです。できあがると、ここに出ます。", "Being made. The prompt appears here when it is done.", "正在生成，完成后会显示在这里。"),
    ("この絵には、まだ送っていません。", "Nothing has been sent for this picture yet.", "尚未为这张图片发送提示词。"),
    ("文を残していなかったころの動きなので、分かりません。作り直すと出ます。", "This motion was made before prompts were kept, so it is not known. Make it again to see it.", "该动画生成时尚未保存提示词，因此无法显示。重新生成后即可查看。"),
    ("（文の記録なし）", "(no prompt kept)", "（没有提示词记录）"),
    ("[演技]", "[Acting]", "[表演]"),
    ("（文は自動で作ります）", "(automatic prompt)", "（自动生成提示词）"),
    ("演技にする", "Act it out", "改为表演"),
    ("標準の文を入れる", "Put in the standard", "填入标准提示词"),
    ("書いたとおりに送ります。英語がおすすめです。空欄なら標準の文を使います。", "Sent exactly as written. English works best. Left empty, the standard prompt is used.", "按原文发送，建议使用英文。留空则使用标准提示词。"),
    ("書いたとおりに送ります。空欄なら、自分のワークフローの中の文を使います。", "Sent exactly as written. Left empty, the text in your own workflow is used.", "按原文发送。留空则使用您自己工作流中的提示词。"),
    ("使うワークフロー", "Workflow", "使用的工作流"),
    ("体と顔・顔のみ", "Body+face, face only", "身体和脸／仅脸部"),
    ("体と顔（高画質）", "Body and face (HQ)", "身体和脸（高画质）"),
    ("標準を書き出す…", "Export standard…", "导出标准…"),
    ("標準に戻す", "Use standard", "恢复标准"),
    ("動きのシード", "Motion seed", "动画种子"),
    ("別の番号にする", "New number", "换一个数字"),
    ("番号を変えると別の動きになります。0は標準です。", "Another number gives another motion. 0 is the standard.", "换个数字会得到不同的动画。0 为标准。"),
    ("適用", "Apply", "应用"),
    ("閉じる", "Close", "关闭"),
    ("変えた文やシードを適用しますか？", "Apply the changed prompt or seed?", "要应用更改后的提示词或种子吗？"),
    ("標準のワークフローを使っています。", "The standard workflow is in use.", "正在使用标准工作流。"),
    ("自分のワークフロー: {}", "Your own workflow: {}", "您自己的工作流：{}"),
    ("「CCM prompt」がないので、アプリの文と、まばたき・口の動きは効きません。", "No “CCM prompt” in it: the prompt and blink/mouth strength have no effect.", "没有“CCM prompt”，应用中的提示词和眨眼与口部动作不起作用。"),
    ("「CCM seed」がないので、シードは効かず、作り直しても同じ動きです。", "No “CCM seed” in it: the seed has no effect; remaking gives the same.", "没有“CCM seed”，种子不起作用，重新生成也是同样的动画。"),
    ("「CCM prompt」と「CCM seed」がないので、アプリの文・まばたき・口の動き・シードは効きません。", "No “CCM prompt” or “CCM seed” in it: prompt, blinks and seed have no effect.", "没有“CCM prompt”和“CCM seed”，应用中的提示词、眨眼与口部动作和种子都不起作用。"),
    ("書き出しました: {}\nComfyUIの画面に落とすと開けます。直したら「エクスポート（API）」で保存して、「選ぶ…」で選んでください。", "Exported: {}\nDrop it onto ComfyUI's page to open it. After editing, save it with “Export (API)” and pick it with “Choose…”.", "已导出：{}\n拖到 ComfyUI 页面即可打开。修改后用“导出（API）”保存，再用“选择…”选取。"),
    ("標準のワークフローに戻しました。", "The standard workflow is used again.", "已恢复标准工作流。"),
    ("変えられませんでした: {}", "Could not change it: {}", "无法更改：{}"),
    ("保存できませんでした。", "Could not save.", "保存失败。"),
    ("適用しました。表示中のページには専用の設定があります。このページの文も変えるには「割り当て」を押してください。", "Applied. The page shown has settings of its own: press “Assign” to change its prompt too.", "已应用。当前页面有专用设置；若也要更改此页的提示词，请按“应用”按钮。"),
    ("適用しました。文をこの作品のプリセットに残すには、「変更を保存」を押してください。", "Applied. To keep the prompt in this book's preset, press “Save changes”.", "已应用。要把提示词保留在本作品的预设中，请按“保存更改”。"),
    ("適用しました。表示中のページから作り直し、できた動きは自動で保存します。", "Applied. This page is made again first, and finished motion is saved automatically.", "已应用。从当前页面开始重新生成，完成的动画会自动保存。"),
    ("適用しました。「ComfyUI・」の項目で次に作る動きから使います。", "Applied. It is used for the next motion made with a “ComfyUI:” choice.", "已应用。以“ComfyUI·”开头的项目下次生成动画时使用。"),
    ("変えた所はありません。", "Nothing was changed.", "没有更改。"),
    ("ファイルを読めません: {}", "Cannot read the file: {}", "无法读取文件：{}"),
    ("使えないファイルです。前のままにしました。\n{}", "This file cannot be used. Nothing was changed.\n{}", "此文件无法使用，设置保持不变。\n{}"),
    ("標準と同じ内容なので、標準のワークフローを使います。", "It is the same as the standard, so the standard workflow is used.", "内容与标准相同，因此使用标准工作流。"),
    ("このワークフローを使います: {}\nComfyUIで直したときは、もう一度選んでください。", "This workflow is in use: {}\nAfter editing it in ComfyUI, choose it again.", "将使用此工作流：{}\n在 ComfyUI 中修改后，请重新选择。"),
    ("ワークフローに、タイトルが「{}」のノードがありません。", "The workflow has no node titled “{}”.", "工作流中没有标题为“{}”的节点。"),
    ("ワークフローの「{}」のノードに、入力「{}」がありません。", "The workflow's node “{}” has no input “{}”.", "工作流的“{}”节点没有输入“{}”。"),
    ("ComfyUIの「エクスポート（API）」で保存したファイルを選んでください。普通に保存したファイルは使えません。", "Choose a file saved with ComfyUI's “Export (API)”. A normally saved one cannot be used.", "请选择用 ComfyUI 的“导出（API）”保存的文件。普通保存的文件无法使用。"),
    ("ワークフローのファイルとして読めません（JSONではありません）。", "Not readable as a workflow file (not JSON).", "无法作为工作流文件读取（不是 JSON）。"),
    ("ComfyUIがワークフローを受け付けませんでした: {}", "ComfyUI did not accept the workflow: {}", "ComfyUI 未接受该工作流：{}"),
    ("ComfyUIで作っている途中にエラーが出ました: {}", "An error occurred while ComfyUI was working: {}", "ComfyUI 生成过程中出错：{}"),
    ("文と、まばたき・口の動きは、このワークフローでは効きません", "This workflow takes no prompt or blink/mouth strength", "此工作流不支持提示词和眨眼与口部动作"),
    ("ComfyUIに自分の文を送ります", "Your own prompt goes to ComfyUI", "向 ComfyUI 发送您的提示词"),
    ("このページに保存中…", "Saving to this page…", "正在保存到此页…"),
    ("このページの設定とアニメを保存しました。", "Saved this page’s settings and animation.", "已保存此页的设置和动画。"),
    ("保存できませんでした。前の保存データはそのままです。", "Could not save. The old saved animation was kept.", "保存失败，已保留原有动画。"),
    ("試しの再生成が完了しました。残すには「このページに保存」。", "Preview ready. Use Save to this page to keep it.", "预览已完成。选择“保存到此页”以保留。"),
    ("再生成は完了しましたが、この結果は保存できません。", "Regenerated, but this result could not be saved.", "重新生成完成，但此结果无法保存。"),
    ("自由文の変換ツールが見つかりません。準備ガイドを参照してください。", "Prompt tool missing. Open the setup guide.", "缺少转换工具。请打开安装指南。"),
    ("自由文の変換に使うPython環境がありません。準備ガイドを参照してください。", "Python environment missing. Open the setup guide.", "缺少 Python 环境。请打开安装指南。"),
    ("Wanのテキストエンコーダーがありません。準備ガイドを参照してください。", "Wan text encoder missing. Open the setup guide.", "缺少 Wan 文本编码器。请打开安装指南。"),
    ("AniSoraの投影ファイルがありません。準備ガイドを参照してください。", "AniSora projection missing. Open the setup guide.", "缺少 AniSora 投影文件。请打开安装指南。"),
    ("セットアップ案内を開けませんでした。", "Could not open the setup guide.", "无法打开安装指南。"),
    ("共有された自由文を編集用に読み込みました。使うには「このPCの自由文: 変換して適用」。", "Shared text loaded for editing. Use “This PC's prompt: encode and use”.", "已载入共享提示词。点击“本机提示词：转换并应用”即可使用。"),
    ("書き出す自由文がありません。「このPCの自由文: 編集」で保存してください。", "No prompt to export. Use “This PC's prompt: edit” and save it first.", "没有可导出的提示词。请先用“本机提示词：编辑”保存。"),
    ("自由文の準備が必要です。調整ガイドを参照してください。", "Set up the optional prompt encoder. See the tuning guide.", "需先配置可选的提示词编码器。详见调整指南。"),
    ("プロンプトをUTF-8で保存してください（空欄不可）。", "Save a non-empty prompt as UTF-8.", "请以 UTF-8 保存非空提示词。"),
    ("変換できませんでした。準備と文章を確認してください。", "Could not encode. Check the setup and prompt.", "转换失败。请检查配置和提示词。"),
    ("プロンプトを開けませんでした。", "Could not open the prompt.", "无法打开提示词。"),
    ("自由文を変換中…", "Encoding prompt…", "正在转换提示词…"),
    ("この画面に使うには再生成または割り当て", "Regenerate or assign to use on this page.", "重新生成或应用到当前页。"),
    ("自由文を使用（まばたき・口の動きの調整は無効）", "Custom prompt (blink & mouth cue off)", "自定义提示词（眨眼与口部调整关闭）"),
    ("標準プロンプトを使用", "Using the default prompt", "正在使用默认提示词"),
    ("設定ファイルを読み込めませんでした。", "Could not read the preset file.", "无法读取预设文件。"),
    ("設定ファイルを書き出せませんでした。", "Could not export the preset file.", "无法导出预设文件。"),
    ("初期値", "Reset", "重置"),
    ("この画面だけ再生成", "Regenerate this screen", "仅重新生成此画面"),
    ("保存データは変更しません", "Saved results stay unchanged", "不更改已保存结果"),
    ("この画面を再生成中です。ページをめくると中止します。", "Regenerating this screen. Turning the page cancels it.", "正在重新生成此画面。翻页将取消。"),
    ("この画面の再生成が完了しました。保存データは変更していません。", "This screen was regenerated. Saved results were not changed.", "此画面重新生成完成。已保存结果未更改。"),
    ("この画面の再生成は一部または全部が完了しませんでした。", "This screen was not fully regenerated.", "此画面未能全部重新生成。"),
    ("Wan 高速生成（17フレーム＋補間）", "Fast Wan generation (17 frames + interpolation)", "Wan 高速生成（17帧加插帧）"),
    ("GPU控えめがオフのため、次の生成は休止なしで動きます。", "Gentle mode is off. The next generation will run without pauses.", "GPU 节制已关闭，下次生成将不加停顿。"),
    ("GPU控えめ（50%）", "Gentle on the GPU (50%)", "GPU节制（50%）"),
    ("読書中も作る", "Also while reading", "阅读时也生成"),
    ("2倍速で再生（アクション向け）", "Play at double speed (for action)", "2倍速播放（适合动作场景）"),
    ("作り置き（フォルダの本を先に作っておく）", "Make ahead (the books in a folder)", "预先生成（文件夹中的书）"),
    ("選ぶ…", "Choose…", "选择…"),
    ("サブフォルダ", "Subfolders", "子文件夹"),
    ("なし", "None", "无"),
    ("1階層", "One level", "一层"),
    ("すべて", "All", "全部"),
    ("並べ方", "Layout", "排列"),
    ("見開き", "Spread", "跨页"),
    ("1ページ", "One page", "单页"),
    ("開始", "Start", "开始"),
    ("一時停止", "Pause", "暂停"),
    ("再開", "Resume", "继续"),
    ("停止", "Stop", "停止"),
    ("作り置きする本のあるフォルダを選んでください", "Choose the folder with the books to make ahead", "请选择要预先生成的书所在的文件夹"),
    ("フォルダの本を探しています…", "Looking for books in the folder…", "正在查找文件夹中的书…"),
    ("「このPC」で作るには、AI生成補完パックが必要です。", "\"This PC\" needs the AI generation pack.", "使用“本机”生成需要 AI 生成补全包。"),
    ("AI生成補完はオフです。上のメニューから選ぶと、表示中のページの動きをAIが作ります。", "AI generation is off. Choose from the menu above and the AI makes the motion of the page on screen.", "AI生成补全已关闭。从上方菜单中选择后，AI会生成当前页面的动作。"),
    ("「選ぶ…」で本のあるフォルダを選んで、「開始」を押してください。", "Choose the folder with your books in \"Choose…\", then press \"Start\".", "请用“选择…”选择书所在的文件夹，然后按“开始”。"),
    ("「開始」を押すと、フォルダの本を1画面ずつ作り置きします。作り置きした画面は、開くとすぐ動きます。", "\"Start\" makes the folder's books ahead, one screen at a time. Screens made ahead move as soon as you open them.", "按“开始”后，会逐屏预先生成文件夹中的书。预先生成的画面打开后立即动起来。"),
    ("GPUでエラーが出たので一時停止しました。PCの様子を確かめてから「再開」を押してください。", "Paused after a GPU error. Check the PC, then press \"Resume\".", "GPU出现错误，已暂停。请确认电脑状态后按“继续”。"),
    ("一時停止中です。「再開」で続きから作ります。", "Paused. \"Resume\" goes on from where it stopped.", "已暂停。按“继续”从中断处继续生成。"),
    ("NeeViewでページを1回表示してください（画面の大きさを覚えます）。", "Show a page in NeeView once (to learn the screen size).", "请在NeeView中显示一次页面（用于记住画面大小）。"),
    ("読書中は待ちます。NeeViewを最小化するか、5分操作しないと作り始めます。読書中も作るときは「読書中も作る」をオンにしてください。", "Waiting while you read. It starts when NeeView is minimized or after 5 minutes without input. Turn on \"Also while reading\" to make them while reading.", "阅读时等待。最小化NeeView或5分钟无操作后开始生成。若要阅读时也生成，请开启“阅读时也生成”。"),
    ("表示中のページのAIが終わるのを待っています。", "Waiting for the AI of the page on screen to finish.", "正在等待显示中页面的AI完成。"),
    ("AIで作っています。作っている間は、表示中のページの動きが止まります。", "Making with the AI. The motion of the page on screen stops meanwhile.", "AI生成中。生成期间显示中页面的动作会停止。"),
    ("ComfyUIで作っています。次の画面も同時に準備して送ります。", "Making in ComfyUI. The next screens are prepared and sent meanwhile.", "正在用ComfyUI生成。同时准备并发送后面的画面。"),
    ("ComfyUIで作っています: {}", "Making in ComfyUI: {}", "正在用ComfyUI生成：{}"),
    ("順番待ち", "in the queue", "排队中"),
    ("準備中", "preparing", "准备中"),
    ("次の画面を準備しています（着色と動きの解析）。", "Preparing the next screen (coloring and motion analysis).", "正在准备下一个画面（上色和动作分析）。"),
    ("本が見つかりませんでした（jpg・png・webp・avifの入ったフォルダか、zip・cbz）。", "No books found (folders with jpg, png, webp or avif, or zip and cbz files).", "未找到书（含jpg、png、webp、avif的文件夹，或zip、cbz）。"),
    ("停止しました（{}画面を作り置き）", "Stopped ({} screens made ahead)", "已停止（已预先生成{}个画面）"),
    ("本 {}/{} ・ 画面 {}/{} ・ 残り約{}分（目安）", "Book {}/{} · screen {}/{} · about {} min left (estimate)", "书 {}/{} · 画面 {}/{} · 约剩{}分钟（估计）"),
    ("本 {}/{} を読み込んでいます", "Reading book {}/{}", "正在读取书 {}/{}"),
    ("完了しました（{}画面を作り置き・{}分）", "Done ({} screens made ahead, {} min)", "已完成（预先生成{}个画面，{}分钟）"),
    ("AI生成補完・作り置き…", "AI generation and make-ahead…", "AI生成补全・预先生成…"),
    ("停止しました。", "Stopped.", "已停止。"),
    ("NeeViewに合わせる", "As NeeView shows", "跟随NeeView"),
    ("まだわかりません（見開きで作ります）", "not known yet (spreads are made)", "尚不清楚（按跨页生成）"),
    ("NeeViewの表示: {}", "NeeView shows: {}", "NeeView的显示：{}"),
    ("AI生成補完のプログラム（ComiColorMate-AiLoop.exe）が見つかりません。", "The AI generation program (ComiColorMate-AiLoop.exe) is missing.", "找不到AI生成补全程序（ComiColorMate-AiLoop.exe）。"),
    ("このPCのGPUは専用VRAMが足りません（「このPC」で作るには12GB以上が必要です）。", "This PC's GPU has too little dedicated VRAM (\"This PC\" needs 12 GB or more).", "此电脑的 GPU 专用显存不足（使用“本机”生成需要 12GB 以上）。"),
    ("VRAM 12GBのGPUでは高速版が必要です。設定の「導入」タブの「高速版にする」を押してください。", "A GPU with 12 GB of VRAM needs the fast version: press \"Make faster\" on the Setup tab in Settings.", "显存 12GB 的 GPU 需要加速版：请在设置的“安装”标签页按“启用加速版”。"),
    ("このPCのGPUは専用VRAMが足りません（Wan 1.3Bには約8GB以上が必要です）。", "Wan 1.3B needs about 8 GB or more of dedicated VRAM on the GPU.", "此电脑的GPU专用显存不足（Wan 1.3B需要约8GB以上）。"),
    ("AI生成補完の設定と、フォルダの本の作り置きを別の小さな画面で開きます", "Opens the AI generation settings and the make-ahead of a folder's books in a small window", "在单独的小窗口中打开AI生成补全设置和文件夹中书的预先生成"),
    ("終了", "Exit", "退出"),
    ("Windowsに合わせる", "Match Windows", "跟随Windows"),
    ("クリック：設定", "Click: settings", "单击：设置"),
    ("ComiColorMate（{} 専用）", "ComiColorMate ({} only)", "ComiColorMate（仅限 {}）"),
    ("キャッシュ削除", "Clear cache", "清除缓存"),
    (
        "「{}」\n\nこの作品で記録した着色・アニメのキャッシュを削除しますか？\n旧版で作品情報がないアニメのキャッシュは「すべて」でのみ削除できます。",
        "“{}”\n\nClear the coloring and animation caches for this title?\nOlder animations without title information can only be cleared with “All”.",
        "“{}”\n\n要删除此作品的上色和动画缓存吗？\n旧版本中没有作品信息的动画缓存只能通过“全部”删除。",
    ),
    (
        "すべての作品の着色・アニメのキャッシュを削除しますか？\n旧版で作品情報がないアニメのキャッシュも削除します。",
        "Clear the coloring and animation caches for all titles?\nOlder animations without title information are cleared too.",
        "要删除所有作品的上色和动画缓存吗？\n也会删除旧版本中没有作品信息的动画缓存。",
    ),
    (
        "原稿、設定、表紙から記憶した配色、モデルは残ります。再表示すると再解析します。",
        "Originals, settings, cover palettes and models are kept. Cleared pages are processed again when shown.",
        "原稿、设置、从封面记住的配色和模型会保留。再次显示时会重新分析。",
    ),
    // Status and notices
    ("待機中（リーダーを前面に）", "Waiting (bring a reader to the front)", "等待中（请将阅读器置于前台）"),
    ("待機中（ページを確認中）", "Waiting (checking the page)", "等待中（正在检查页面）"),
    ("待機中（白紙）", "Waiting (blank page)", "等待中（空白页）"),
    ("待機中（再生中の絵が止まるのを待っています）", "Waiting (until the playing picture is still)", "等待中（等待播放中的画面静止）"),
    ("待機中（動く画像のページなので休んでいます）", "Waiting (this page is an animated picture)", "等待中（此页为动态图片）"),
    ("着色・アニメーションは停止中", "Color and animation are off", "上色和动画已停止"),
    ("一時停止中", "Paused", "已暂停"),
    ("エラー：{}", "Error: {}", "错误：{}"),
    ("画面取り込みエラーのため10秒休止", "Capture error, waiting 10 seconds", "截屏出错，暂停10秒"),
    ("ページ処理中（{}）", "Processing ({})", "正在处理页面（{}）"),
    ("原稿の色を表示中", "Showing the original colors", "正在显示原稿颜色"),
    ("カラー原稿の配色を取り込み中", "Learning colors from a color page", "正在从彩色原稿学习配色"),
    ("原稿の色でアニメーション", "Animating the original page", "以原稿颜色播放动画"),
    ("着色表示中（キャッシュ）", "Colored (cache)", "已上色（缓存）"),
    ("着色表示中（先読み）", "Colored (prefetched)", "已上色（预读）"),
    ("着色表示中（{}・{}秒）", "Colored ({}, {} s)", "已上色（{}・{}秒）"),
    ("アニメーション：{}", "Animation: {}", "动画：{}"),
    ("着色：{}　アニメーション：{}", "Color: {}  Animation: {}", "上色：{}　动画：{}"),
    ("オン", "on", "开"),
    ("オフ", "off", "关"),
    ("オン（軽量）", "on (light)", "开（轻量）"),
    ("オン（高品質）", "on (high quality)", "开（高质量）"),
    ("いま: 着色{}・アニメ{}", "Now: color {}, animation {}", "当前：上色{}・动画{}"),
    ("・この作品は例外あり", " (this title has exceptions)", "・此作品有例外"),
    (
        "NeeViewや対応ブラウザを前面にすると、作品ごとの設定で着色やアニメーションを表示します。",
        "Bring NeeView or a supported browser to the front to color and animate it with each book's settings.",
        "将NeeView或支持的浏览器置于前台，即可按作品设置显示上色和动画。",
    ),
    ("NeeView登録を開けませんでした: {}", "Could not start the NeeView registration: {}", "无法打开NeeView注册：{}"),
    ("削除しました：{}", "Removed: {}", "已删除：{}"),
    ("{}（ComiColorMateを終了してからフォルダーを消してください）", "{} (exit ComiColorMate, then delete the folder)", "{}（请退出ComiColorMate后再删除文件夹）"),
    ("導入完了。アニメは高品質（GPU）に切り替わりました。", "Installed. Animation now uses high quality (GPU).", "安装完成。动画已切换为高质量（GPU）。"),
    (
        "導入完了。設定の「動き」タブで方式を「自動」か「高品質（GPU）」にすると使えます。",
        "Installed. Choose Auto or High quality (GPU) as the method on the Motion tab in Settings.",
        "安装完成。在设置的“动画”页将方式设为“自动”或“高质量（GPU）”即可使用。",
    ),
    ("導入完了。設定の「着色」タブのモデルで選べます。", "Installed. Choose it as the model on the Coloring tab in Settings.", "安装完成。可在设置的“上色”页的模型中选择。"),
    (
        "導入できませんでした。空き容量と通信を確認して再度お試しください。（ComiColorMate-data/model-install.log）",
        "Installation failed. Check free space and the connection, then try again. (ComiColorMate-data/model-install.log)",
        "安装失败。请检查剩余空间和网络后重试。（ComiColorMate-data/model-install.log）",
    ),
    ("取得・展開中：{}。完了するとお知らせします。", "Downloading: {}. You will be notified when it is done.", "正在下载并解压：{}。完成后会通知您。"),
    ("導入（{}）：{}", "Install ({}): {}", "安装（{}）：{}"),
    ("すべての保存データを消しています…", "Clearing all saved data…", "正在删除所有保存数据…"),
    ("この作品の保存データを消しています…", "Clearing this title's saved data…", "正在删除此作品的保存数据…"),
    ("キャッシュを削除中", "Clearing cache", "正在删除缓存"),
    ("処理が中断されました。", "The task was interrupted.", "处理已中断。"),
    ("着色・アニメのキャッシュを削除しました。", "Cache cleared.", "已删除上色和动画缓存。"),
    (
        "削除しました。空き領域は再利用されます。\n容量の回収を完了できませんでした。{}",
        "Cache cleared. The free space will be reused.\nCould not finish reclaiming space. {}",
        "已删除。空闲空间会被重新利用。\n未能完成空间回收。{}",
    ),
    ("キャッシュを削除できませんでした。\n{}", "Could not clear the cache.\n{}", "无法删除缓存。\n{}"),
    ("消しました。", "Cleared.", "已删除。"),
    ("消しました（容量の回収はできませんでした: {}）。", "Cleared (could not reclaim the space: {}).", "已删除（未能回收空间：{}）。"),
    ("消せませんでした: {}", "Could not clear: {}", "无法删除：{}"),
    ("キャッシュ処理中です。", "The cache is busy.", "缓存处理中。"),
    ("{}秒", "{} s", "{}秒"),
    ("ComiColorMate はすでに起動しています。タスクトレイから操作できます。", "ComiColorMate is already running. Use its icon in the system tray.", "ComiColorMate 已在运行。可从系统托盘操作。"),
    ("exeの隣に書き込める場所が必要です。\n{}: {}", "A writable folder next to the exe is required.\n{}: {}", "exe旁边需要可写入的文件夹。\n{}：{}"),
    // Packs and downloads
    ("アニメモデル", "Animation model", "动画模型"),
    ("Sana着色モデル", "Sana coloring model", "Sana上色模型"),
    ("高品質アニメ GPUパック", "High-quality animation GPU pack", "高质量动画GPU包"),
    ("削除できませんでした: {}", "Could not delete: {}", "无法删除：{}"),
    ("展開先のフォルダーを確認してください", "Check the folder the app was unpacked to", "请检查解压目标文件夹"),
    ("導入ファイルがありません。ポータブルZIPをフォルダーごと展開してください", "Installer files are missing. Unpack the whole portable ZIP.", "缺少安装文件。请将便携版ZIP整体解压。"),
    ("Windowsの場所を取得できません", "Cannot find the Windows folder", "无法获取Windows文件夹位置"),
    ("準備中…", "Preparing…", "准备中…"),
    ("取得済みのファイルを確認中…", "Checking downloaded files…", "正在检查已下载的文件…"),
    ("ダウンロード中", "Downloading", "正在下载"),
    ("展開・確認中", "Unpacking and checking", "正在解压并校验"),
    ("・確認中", " · checking", "・校验中"),
    ("仕上げ中…", "Finishing…", "收尾中…"),
    ("・{} MB/s", " · {} MB/s", "・{} MB/s"),
    ("・残り約{}", " · about {} left", "・剩余约{}"),
    ("{}分", "{} min", "{}分钟"),
    ("（{}%）", " ({}%)", "（{}%）"),
    ("{}時間{}分", "{} h {} min", "{}小时{}分钟"),
    // Errors shown on the status line
    ("ウィンドウから空の画像が返りました", "The window returned an empty image", "窗口返回了空图像"),
    ("着色画像と表示範囲のサイズが一致しません", "The colored image does not match the display area", "上色图像与显示区域尺寸不一致"),
    ("対象画面が変わりました", "The target window changed", "目标窗口已变化"),
    ("高品質アニメのGPUパックが見つかりません（設定の「導入」タブで入れてください）", "The high-quality animation GPU pack was not found (install it in Settings → Setup)", "未找到高质量动画GPU包（请在设置→安装中安装）"),
    ("同梱のアニメーションスクリプトがありません: {}", "The bundled animation script is missing: {}", "缺少附带的动画脚本：{}"),
    ("アニメ解析が終了しました。Qwen.log を確認してください", "Animation analysis stopped. See Qwen.log", "动画分析已结束。请查看 Qwen.log"),
    ("アニメ解析の応答がタイムアウトしました", "Animation analysis timed out", "动画分析响应超时"),
    ("アニメ解析の文字応答が不正です: {}", "Invalid text reply from animation analysis: {}", "动画分析的文本响应无效：{}"),
    ("アニメ解析の応答または領域が不正です", "Invalid reply or region from animation analysis", "动画分析的响应或区域无效"),
    ("アニメ解析のシーン応答が不正です", "Invalid scene reply from animation analysis", "动画分析的场景响应无效"),
    ("アニメ解析のページ応答が不正です: {}", "Invalid page reply from animation analysis: {}", "动画分析的页面响应无效：{}"),
    ("アニメ解析の起動応答が不正です", "Invalid startup reply from animation analysis", "动画分析的启动响应无效"),
    ("SQLiteを開けません", "Cannot open SQLite", "无法打开SQLite"),
    ("GPUがリセットされたため、このページの動きの解析を止めました。次のページからGPUで解析し直します", "The GPU was reset, so the motion analysis of this page stopped. The next page is analyzed on the GPU again", "GPU 已被重置，因此停止了本页的动作分析。从下一页起会重新用 GPU 分析"),
    ("動きの保存に失敗しました。再表示時に保存を再試行します：{}", "Could not save the motion. It is retried when the page is shown again: {}", "动画保存失败。再次显示时会重试：{}"),
    ("軽量アニメのモデルがありません。ZIPの motion-lite フォルダーをexeの隣に置いてください: {}", "The light animation models are missing. Put the ZIP's motion-lite folder next to the exe: {}", "缺少轻量动画模型。请将ZIP中的 motion-lite 文件夹放在exe旁边：{}"),
    ("軽量アニメの応答がありません", "No reply from light animation", "轻量动画没有响应"),
    ("同梱リソース {} が見つかりません", "Bundled resource {} not found", "找不到附带资源 {}"),
    ("同梱リソース {} を読み出せません", "Cannot read bundled resource {}", "无法读取附带资源 {}"),
    ("着色モデルが組み込まれていません。ソース版は tools/models.ps1 を実行して再ビルドしてください。", "The coloring model is not built in. For the source version, run tools/models.ps1 and rebuild.", "未内置上色模型。源码版请运行 tools/models.ps1 后重新构建。"),
    ("{} を準備できません: {}", "Cannot prepare {}: {}", "无法准备 {}：{}"),
    ("画面取得スレッドが終了しました", "The capture thread ended", "截屏线程已结束"),
    ("対象ウィンドウはキャプチャを禁止しています", "The target window does not allow capture", "目标窗口禁止截屏"),
    ("画面取得用メモリを確保できません", "Cannot allocate memory for capture", "无法分配截屏内存"),
    ("このウィンドウから画像を取得できません", "Cannot capture this window", "无法从此窗口获取图像"),
    ("対象ウィンドウのキャプチャが許可されていません", "Capture of the target window is not allowed", "不允许截取目标窗口"),
    ("原画のアニメ表示範囲を解除できません", "Cannot release the animation area of the original", "无法解除原稿的动画显示区域"),
    ("配色取り込み枠の形状を設定できません", "Cannot set the shape of the color-learning frame", "无法设置配色学习框的形状"),
    ("配色取り込み枠を解除できません", "Cannot remove the color-learning frame", "无法解除配色学习框"),
    ("アニメーションの表示領域を作成できません", "Cannot create the animation area", "无法创建动画显示区域"),
    ("アニメーションの表示領域を結合できません", "Cannot combine the animation area", "无法合并动画显示区域"),
    ("アニメーションの表示領域を変更できません", "Cannot change the animation area", "无法更改动画显示区域"),
    ("ONNX Runtime を読み込めません: {}", "Cannot load ONNX Runtime: {}", "无法加载 ONNX Runtime：{}"),
    ("ONNX Runtime 1.22 以降が必要です", "ONNX Runtime 1.22 or later is required", "需要 ONNX Runtime 1.22 或更高版本"),
    ("推論セッションが未準備です", "The inference session is not ready", "推理会话尚未就绪"),
    ("表紙参照に未対応のモデルです", "This model does not use a cover reference", "此模型不支持封面参考"),
    ("INT8モデルが無効な色を返しました", "The INT8 model returned invalid colors", "INT8模型返回了无效颜色"),
    ("V6モデルが無効な色を返しました", "The V6 model returned invalid colors", "V6模型返回了无效颜色"),
    ("作品が分からないので、この作品だけの設定は保存できません", "The title is unknown, so settings for this title cannot be saved", "无法识别作品，因此无法保存此作品的设置"),
    // Models and devices
    ("ColorUNet-Manga-61M（FP16・表紙参照）", "ColorUNet-Manga-61M (FP16, cover reference)", "ColorUNet-Manga-61M（FP16・封面参考）"),
    ("Manga Light Colorizer V6（非商用）", "Manga Light Colorizer V6 (non-commercial)", "Manga Light Colorizer V6（非商用）"),
    ("自動（内蔵GPU優先 → CPU）", "Auto (built-in GPU first → CPU)", "自动（优先集成显卡 → CPU）"),
    // Settings window
    ("ComiColorMate の設定", "ComiColorMate settings", "ComiColorMate 设置"),
    ("この作品", "This title", "此作品"),
    ("動き", "Motion", "动画"),
    ("着色", "Coloring", "上色"),
    ("セットアップ", "Setup", "安装"),
    ("保存データ", "Saved data", "保存数据"),
    ("顔のしきい値", "Face threshold", "脸部阈值"),
    ("体に重なる顔", "Face on a body", "与身体重叠的脸"),
    ("体の枠の中にある顔は、この値まで低くても顔とみなす", "A face inside a body box counts as a face down to this value", "身体框内的脸，分数低至此值也算作脸"),
    ("体のしきい値", "Body threshold", "身体阈值"),
    ("頭の範囲（上へ）", "Head area (upward)", "头部范围（向上）"),
    ("自動の基準", "Auto threshold", "自动阈值"),
    ("「自動」で動かす人物の確からしさ。下げるほど多く動く", "How sure a person must be to move in \"Auto\". Lower moves more", "“自动”时让人物动起来所需的置信度。越低动得越多"),
    ("この作品では着色しない", "Don't color this title", "此作品不上色"),
    ("この作品ではアニメしない", "Don't animate this title", "此作品不播放动画"),
    ("AI生成の高速版（試験的）: AI生成補完パックを入れると使えます。", "Faster AI generation (experimental): available once the AI pack is installed.", "AI生成加速版（试验性）：安装AI生成补全包后可用。"),
    ("AI生成の高速版（試験的）: VRAM 16GB以上で速くなり、12GBでは必須です（12GBの実物は未確認）。約3.2GBのファイルを作ります。", "Faster AI generation (experimental): for 16 GB of VRAM or more. Needed with 12 GB (untested on a real card). Makes 3.2 GB of files.", "AI生成加速版（试验性）：显存16GB以上时更快，12GB时必须启用（尚未在真实的12GB显卡上确认）。会生成约3.2GB的文件。"),
    ("AI生成の高速版を作っています… {}%", "Making the faster AI generation… {}%", "正在生成AI加速版… {}%"),
    ("AI生成の高速版を使っています（VRAMが16GB以上か12GBのGPUのとき）。", "Faster AI generation is on (on GPUs with 12 GB of VRAM, or 16 GB or more).", "正在使用AI生成加速版（显存12GB或16GB以上的GPU）。"),
    ("AI生成の高速版を作れませんでした: {}", "Could not make the faster AI generation: {}", "无法生成AI加速版：{}"),
    ("高速版にする", "Make faster", "启用加速版"),
    ("AI生成の高速版のファイル（約3.2GB）を消して、元の処理に戻しますか？", "Delete the faster AI generation files (about 3.2 GB) and go back to the usual path?", "删除AI加速版的文件（约3.2GB），恢复原来的处理吗？"),
    ("AI生成が動いている間は元に戻せません。少し待ってからもう一度押してください。", "It cannot be undone while AI generation runs. Wait a moment and press it again.", "AI生成运行期间无法撤销。请稍等后再按一次。"),
    ("プリセット", "Preset", "预设"),
    ("元に戻す", "Undo", "撤销"),
    ("名前", "Name", "名称"),
    ("新しく保存", "Save as new", "另存为新"),
    ("名前を変更", "Rename", "重命名"),
    ("プリセットを使っている作品", "Titles using a preset", "使用预设的作品"),
    ("選んだ作品を全体の設定に戻す", "Use common settings for it", "所选作品改用通用设置"),
    ("全体の設定（プリセットなし）", "Common settings (no preset)", "通用设置（无预设）"),
    ("動き・AI生成・着色タブの設定が、プリセットのない作品すべてに使われます。", "The Motion, AI and Coloring tabs apply to every title without a preset.", "动画、AI生成、上色页的设置用于所有没有预设的作品。"),
    ("動き・AI生成・着色タブの設定を、このプリセットの作品で使います。", "The Motion, AI and Coloring tabs are used by the titles with this preset.", "动画、AI生成、上色页的设置用于使用此预设的作品。"),
    ("このプリセットの変更は保存されていません。保存せずに切り替えますか？", "This preset's changes are not saved. Switch without saving?", "此预设的更改尚未保存。不保存就切换吗？"),
    ("プリセット「{}」を削除しますか？使っている作品は全体の設定に戻ります。", "Delete the preset \"{}\"? Titles using it go back to the common settings.", "删除预设“{}”吗？使用它的作品将改用通用设置。"),
    ("プリセット{}", "Preset {}", "预设{}"),
    ("「{}」を全体の設定に戻しますか？", "Use the common settings for \"{}\"?", "让“{}”改用通用设置吗？"),
    ("方式", "Method", "方式"),
    ("頻度", "Frequency", "频率"),
    ("大きさ", "Size", "幅度"),
    ("スピード", "Speed", "速度"),
    ("表情", "Expressions", "表情"),
    ("擬音", "Sound effects", "拟声词"),
    ("AIループ（実験的）", "AI loop (experimental)", "AI 循环（实验性）"),
    ("表示中のページの動きパーツをAI（AniSora）が裏で生成して補完します。1パーツに約80秒かかり、できたものは保存されて次からすぐ表示されます。専用VRAMが12GB以上のGPUが必要です。「顔のみ」は顔だけをAIで作り、体はアプリの動きのままにします", "AI (AniSora) generates and fills in the moving parts of the page on screen in the background. A part takes about 80 seconds; finished parts are saved and show at once next time. Needs a GPU with 12 GB or more of dedicated VRAM. \"Faces only\" makes just the faces with the AI and leaves the bodies to the app's motion.", "AI（AniSora）在后台生成并补全当前页面的动作部件。每个部件约需 80 秒，完成后会保存，下次立即显示。需要专用显存 12GB 以上的 GPU。“仅面部”只用 AI 生成面部，身体保持应用自身的动作。"),
    ("下絵ループ（AIなし）", "Draft loop (no AI)", "草图循环（无 AI）"),
    ("下絵ループはすぐに動き、まばたきと口も付きます。AIループは動きがなめらかになりますが、1パーツに十数秒かかります", "The draft loop starts at once, with blinks and mouths. The AI loop moves more smoothly but takes over ten seconds per part.", "草图循环立即开始，带眨眼和嘴部动作。AI 循环动作更流畅，但每个部分需要十几秒。"),
    ("AI生成補完パック", "AI generation pack", "AI生成补全包"),
    ("AI生成補完パック・VRAM12GB要", "AI generation pack, needs 12 GB VRAM", "AI生成补全包，需 12GB 显存"),
    ("AI生成補完 Wan 1.3B・VRAM8GB要", "AI generation Wan 1.3B, needs 8 GB VRAM", "AI生成补全 Wan 1.3B，需 8GB 显存"),
    ("場所を開く", "Open folder", "打开文件夹"),
    ("AI生成補完パック（約11.4 GB）を削除しますか？", "Delete the AI generation pack (about 11.4 GB)?", "要删除AI生成补全包（约 11.4 GB）吗？"),
    ("導入完了。トレイメニューの「AI生成補完・作り置き…」の画面でオンにすると使えます。", "Installed. Turn it on in \"AI generation and make-ahead…\" in the tray menu.", "安装完成。在托盘菜单的“AI生成补全・预先生成…”窗口中开启即可使用。"),
    ("60fps以上（画面に合わせる）", "60 fps or more (follows the screen)", "60 fps 以上（跟随屏幕）"),
    ("オン: 画面の更新に合わせて動かします（60Hzなら60fps、120Hzなら120fps）。GPUで描けないときは最大60fps、大きい表示では約40fpsです。オフ: 約30fpsで動かします（なめらかすぎて気になるとき）", "On: moves with the screen (60 fps at 60 Hz, 120 fps at 120 Hz). When the GPU cannot draw it, 60 fps at most, about 40 fps in a large view. Off: about 30 fps (if that feels too smooth)", "开启：跟随屏幕刷新率（60 Hz 为 60 fps，120 Hz 为 120 fps）。无法用 GPU 绘制时最高 60 fps，大画面约 40 fps。关闭：约 30 fps（觉得太流畅不适时）"),
    ("自動: 確かに人物と分かるコマだけ動かす", "Auto: moves only panels with a clearly detected person", "自动：只让确定有人物的分格动起来"),
    ("ログを開く", "Open log", "打开日志"),
    ("変更を保存", "Save changes", "保存更改"),
    ("変更を取り消す", "Undo changes", "撤销更改"),
    ("プリセットを削除", "Delete preset", "删除预设"),
    ("プリセット（作品ごとに使い分ける設定）", "Preset (settings to choose per title)", "预设（按作品切换的设置）"),
    ("いまの設定に名前を付けて新しいプリセットを作り、この作品で使います", "Makes a new preset of the current settings under this name, and uses it for this title", "用此名称将当前设置建为新预设，并用于此作品"),
    ("変更はまだ保存されていません。「変更を保存」で、このプリセットを使う作品すべてに反映します。", "Not saved yet. \"Save changes\" applies them to every title using this preset.", "更改尚未保存。点“保存更改”后，会用于使用此预设的所有作品。"),
    ("設定の対象: すべての作品（全体の設定）", "Settings for: every title (common settings)", "设置对象：所有作品（通用设置）"),
    ("設定の対象: プリセット「{}」", "Settings for: preset \"{}\"", "设置对象：预设“{}”"),
    ("設定の対象: プリセット「{}」（未保存）", "Settings for: preset \"{}\" (not saved)", "设置对象：预设“{}”（未保存）"),
    ("軽量はCPUだけで動きます。高品質はGPUパックを使い、人物や表情をより細かく見つけます", "Light runs on the CPU alone. High quality uses the GPU pack and finds people and expressions in more detail", "轻量仅用CPU运行。高质量使用GPU包，能更细致地识别人物和表情"),
    ("動きをくり返す間隔。「1回だけ」は各コマがひと通り動いて止まり、「常に」は動き続けます", "How often the motion repeats. \"Once\" moves each panel once and stops; \"Always\" keeps moving", "动作重复的频率。“仅一次”让每个分格动一遍后停止，“始终”则持续动作"),
    ("人物が動く幅", "How far people move", "人物动作的幅度"),
    ("動きの速さ（1.0倍が標準）", "How fast it moves (1.0× is normal)", "动作的速度（1.0倍为标准）"),
    ("いっしょに動かす", "Also move", "同时让其动"),
    ("顔の表情に合わせた動きも足します", "Adds motion that fits the face's expression", "加入与脸部表情相符的动作"),
    ("描き文字の擬音も動かします", "Moves the drawn sound effects too", "让手写拟声词也动起来"),
    ("なめらかさ", "Smoothness", "流畅度"),
    ("特別な動き", "Special motions", "特殊动作"),
    ("頭のスライド", "Head slide", "头部滑动"),
    ("棒に沿う動き", "Along a stick", "沿棒状物的动作"),
    ("腰の揺れ（強め）", "Hip bob (strong)", "腰部摇动（较强）"),
    ("顔とみなす確からしさ。下げるほど多く見つけ、まちがいも増える", "How sure a face must be. Lower finds more, with more mistakes", "判定为脸部所需的置信度。越低找到越多，误判也越多"),
    ("体とみなす確からしさ。下げるほど多く見つけ、まちがいも増える", "How sure a body must be. Lower finds more, with more mistakes", "判定为身体所需的置信度。越低找到越多，误判也越多"),
    ("顔の枠から上へどこまでを頭として動かすか", "How far above the face box still moves as the head", "脸部框上方多大范围作为头部一起动"),
    ("色の付け方を決めるAI。（未導入）を選ぶと「導入」タブへ移ります", "The AI that colors. Choosing one that is not installed opens the Setup tab", "决定上色方式的AI。选择（未安装）的模型会转到“安装”页"),
    ("0%に近いほど白黒のまま、大きいほど濃い色になります", "Lower stays closer to black and white, higher colors more strongly", "越低越接近黑白，越高颜色越浓"),
    ("使うGPU・CPU", "GPU / CPU", "使用的GPU/CPU"),
    ("着色と高品質アニメの計算をどこで行うか。迷ったら「自動」。AI生成は別に専用GPUを使います", "Where coloring and high-quality animation run. \"Auto\" if unsure. AI generation uses the dedicated GPU on its own", "上色和高质量动画在哪里运算。不确定时选“自动”。AI生成另外使用独立显卡"),
    ("NeeViewとつなぐ", "Connect to NeeView", "连接 NeeView"),
    ("NeeViewのスクリプトが古い版で、次の2画面しか先読みできません。もう一度登録してください。", "NeeView has an old version of the script and prepares only two screens ahead. Please register again.", "NeeView 的脚本是旧版本，只能预读后两屏。请重新注册。"),
    ("追加パック（なくても使えます）", "Extra packs (optional)", "附加包（可选）"),
    ("人物や表情をGPUで細かく見つけます", "Finds people and expressions in detail", "用GPU细致识别人物和表情"),
    ("雰囲気や配色を選べる着色モデルです", "A coloring model with a choice of mood and palette", "可选择氛围和配色的上色模型"),
    ("コマの動きをAIの絵で作ります", "Makes the panels' motion with AI pictures", "用AI画面生成分格的动作"),
    ("ディスクの空きが足りません（約3.6GB必要です）", "not enough free disk space (about 3.6 GB needed)", "磁盘空间不足（约需3.6GB）"),
    ("保存した着色と動き", "Saved coloring and motion", "已保存的上色和动作"),
    ("困ったとき", "If something is wrong", "遇到问题时"),
    ("動きの見え方", "How the motion looks", "动作的呈现"),
    ("このページだけ変える", "This page only", "仅更改此页"),
    ("パックを入れる…", "Get the pack…", "安装补全包…"),
    ("「顔のみ」は顔だけをAIで作り、体はアプリの動きのままなので、早くできます。「高画質」は時間がかかりますが、線がくっきりします", "\"Faces only\" is quicker: the AI makes just the faces, and the bodies keep the app's motion. \"High quality\" takes longer, with crisper lines", "“仅脸部”更快：只用AI生成脸部，身体保持应用的动作。“高画质”耗时更长，但线条更清晰"),
    ("GPUを休ませながら作ります。発熱・音・画面の重さは減り、時間は長くなります", "Lets the GPU rest between steps: less heat, noise and screen lag, but slower", "让GPU边休息边生成。发热、噪音和画面卡顿减少，但耗时更长"),
    ("重ね具合を100%、まばたき・口の動きを0%に戻します", "Sets the overlay back to 100% and the blink & mouth cue to 0%", "将叠加恢复为100%，眨眼与口部动作恢复为0%"),
    ("100%でAIの動きだけ、下げるほど元の動きが混ざります。すぐ反映されます", "100% shows only the AI's motion; lower mixes in the usual motion. Takes effect at once", "100%时只显示AI动作，越低混入越多原动作。立即生效"),
    ("上げるほど、まばたきや口の動きを意識して作ります。次に作る動きから効きます", "Higher asks more for blinks and mouth motion. Applies to what is made next", "越高越注重眨眼和口部动作。从下次生成起生效"),
    ("この選択と上の2つの値を、このページ専用の設定にします。ほかのページは変わりません", "Keeps this choice and the two values above for this page only. Other pages stay as they are", "将此选择和上方两个数值设为本页专用。其他页面不变"),
    ("このページ専用の設定をやめます", "Stops using settings of its own for this page", "不再使用此页专用设置"),
    ("いまの設定で、このページの動きを作り直して見せます。何も変えずに押すと、別の動きになります（「CCM seed」のないワークフローを除く）。保存するまで前の結果は残ります", "Makes this page's motion again with the current settings and shows it. Pressed with nothing changed, it gives another motion (not with a workflow without “CCM seed”). The previous result stays until you save.", "用当前设置重新生成此页的动画并显示。不改任何设置再按，会得到不同的动画（没有“CCM seed”的工作流除外）。保存前会保留之前的结果。"),
    ("試した動きを、このページの保存済みの動きと入れ替えます", "Replaces this page's saved motion with the one just tried", "用试生成的动作替换此页已保存的动作"),
    ("オフのときは、NeeViewが最小化されているか、5分操作がないときだけ作ります", "When off, it works only while NeeView is minimized or the PC has been idle for 5 minutes", "关闭时，仅在 NeeView 最小化或5分钟无操作时生成"),
    ("オンです。開いたページの動きをAIが裏で作り、できたら差し替えます。結果は保存され、次からすぐ出ます。", "On. When you open a page, the AI makes its motion in the background and swaps it in. It is saved and shows at once next time.", "已开启。打开页面后，AI会在后台生成动作并替换。完成的动作会保存，下次立即显示。"),
    ("先読みページ数", "Pages to prepare ahead", "预读页数"),
    ("{}ページ", "{} pages", "{} 页"),
    ("NeeViewで次のページの色と動きを、手が空いているときに先に作ります。多いほどGPUを長く使い、メモリも1ページ約7MB使います。", "In NeeView, the colors and motion of the next pages are made ahead while nothing else runs. More pages keep the GPU busy longer and use about 7 MB of memory per page.", "在 NeeView 中，空闲时提前生成后续页面的颜色和动作。页数越多，GPU 占用越久，每页约占 7 MB 内存。"),
    ("保存から表示したか、新しく作ったか（とその理由）が「着色:」「動き:」の行に出ます。", "Lines starting with 着色: (color) and 動き: (motion) say whether a page came from the saved data or was made anew, and why.", "以「着色:」「動き:」开头的行显示页面是从保存数据显示还是重新生成，以及原因。"),
    ("検出の調整（▲が既定）", "Detection tuning (▲ = default)", "检测调整（▲为默认）"),
    ("検出の調整を既定に戻す", "Reset detection tuning", "将检测调整恢复默认"),
    ("モデル", "Model", "模型"),
    ("着色の濃さ", "Color strength", "上色浓度"),
    ("推論デバイス", "Device", "推理设备"),
    ("ブラウザでも着色・アニメーション", "Color and animate in browsers too", "在浏览器中也上色和播放动画"),
    ("直前のウィンドウのアプリを対象にする", "Target the app of the previous window", "以上一个窗口的应用为对象"),
    ("Sana Manga Coloring の設定", "Sana Manga Coloring options", "Sana Manga Coloring 设置"),
    ("NeeView にページ送りとメニューを登録します。", "Registers page turning and a menu in NeeView.", "在NeeView中注册翻页和菜单。"),
    ("NeeViewに登録…", "Register…", "注册…"),
    ("ダウンロードはこの画面を閉じても続きます。", "Downloads continue after this window is closed.", "关闭此窗口后下载仍会继续。"),
    ("表示言語", "Language", "显示语言"),
    ("設定画面の色", "Colors of this window", "设置窗口的颜色"),
    // AI生成補完を作る場所（ComfyUI）
    ("アドレス", "Address", "地址"),
    ("つながるか確かめる", "Test the connection", "测试连接"),
    ("127.0.0.1:8188（このPC）", "127.0.0.1:8188 (this PC)", "127.0.0.1:8188（本机）"),
    ("別のPCを使うときは、192.168.1.20:8188 のように入力します。", "For another PC, type its address, like 192.168.1.20:8188.", "使用另一台电脑时，请像 192.168.1.20:8188 这样输入地址。"),
    ("ComfyUI（別に用意した場合）", "ComfyUI (if you have set it up)", "ComfyUI（如已自行准备）"),
    ("AI生成補完で「ComfyUI」の項目を選ぶと、読むページや作り置きする本の絵を、このアドレスに送って作ります。", "With a \"ComfyUI\" choice in AI generation, pictures of the pages you read and of books made ahead are sent to this address.", "在 AI 生成补全中选择“ComfyUI”的项目时，正在阅读的页面和预先制作的书的图片会发送到此地址。"),
    ("アドレスの形が違います（例: 127.0.0.1:8188）", "Not an address (example: 127.0.0.1:8188)", "地址格式不对（例: 127.0.0.1:8188）"),
    ("つながりました: {}", "Connected: {}", "已连接: {}"),
    ("つながりません: {}", "Cannot connect: {}", "无法连接: {}"),
    ("自動（Windowsに合わせる）", "Auto (like Windows)", "自动（跟随 Windows）"),
    ("ライト", "Light", "浅色"),
    ("ダーク", "Dark", "深色"),
    ("AIで動かす所", "AI moves", "AI 制作范围"),
    ("全部（時間がかかる）", "Everything found (takes longer)", "全部（较慢）"),
    ("大きい4か所だけ（早い）", "Only the 4 largest (faster)", "仅最大的4处（较快）"),
    ("1画面に動く人物や顔がたくさんあるときの決め方です。AIで作らない所は、軽い動きのままです。作り置きと本の書き出しにも使います。中止した書き出しは、これを変えると最初から作り直します", "For screens with many moving people or faces. What the AI does not make keeps the light motion. Make ahead and the book export use this too. A stopped export starts over when this is changed", "用于一个画面中有很多会动的人物或脸时。AI 未制作的部分保持轻量动画。预先生成和导出书籍也使用此设置。更改后，已中止的导出会从头开始"),
    ("この作品の保存データを消す", "Clear this title's saved data", "删除此作品的保存数据"),
    ("すべての保存データを消す", "Clear all saved data", "删除所有保存数据"),
    ("本当にすべて消す", "Yes, clear all", "确定全部删除"),
    ("やめる", "Cancel", "取消"),
    ("着色と動きの結果を消します。設定は残ります。", "Clears coloring and motion results. Settings are kept.", "删除上色和动画结果。设置会保留。"),
    (
        "すべての作品の着色と動きの結果を消します。よければ「本当にすべて消す」を押してください。",
        "This clears the coloring and motion results of every title. Press “Yes, clear all” to continue.",
        "将删除所有作品的上色和动画结果。确认请按“确定全部删除”。",
    ),
    ("{}倍", "{}×", "{}倍"),
    ("作品: {}", "Title: {}", "作品：{}"),
    ("作品: （本を開くとここに表示されます）", "Title: (shown here when a book is open)", "作品：（打开书后显示在这里）"),
    ("高品質（GPU）", "High quality (GPU)", "高质量（GPU）"),
    ("高品質（GPU・未導入）", "High quality (GPU, not installed)", "高质量（GPU・未安装）"),
    ("自動（いまは軽量）", "Auto (now light)", "自动（当前轻量）"),
    ("自動（いまは高品質）", "Auto (now high quality)", "自动（当前高质量）"),
    ("軽量（CPU・同梱）", "Light (CPU, built in)", "轻量（CPU・内置）"),
    ("大きさ {}", "Size {}", "幅度 {}"),
    ("mode|小", "small", "小"),
    ("mode|普", "normal", "中"),
    ("mode|大", "large", "大"),
    ("mode|自動", "Auto", "自动"),
    ("mode|オン", "On", "开"),
    ("mode|オフ", "Off", "关"),
    ("{}（未導入）", "{} (not installed)", "{}（未安装）"),
    ("軽量アニメ（同梱）: 使えます", "Light animation (built in): ready", "轻量动画（内置）：可用"),
    (
        "軽量アニメ（同梱）: モデルが見つかりません。ZIPの motion-lite フォルダーを exe の隣に置いてください。",
        "Light animation (built in): models not found. Put the ZIP's motion-lite folder next to the exe.",
        "轻量动画（内置）：找不到模型。请将ZIP中的 motion-lite 文件夹放在exe旁边。",
    ),
    ("{}（{}）: 導入中…", "{} ({}): installing…", "{}（{}）：安装中…"),
    ("導入中…", "Installing…", "安装中…"),
    ("{}（{}）: 導入済み", "{} ({}): installed", "{}（{}）：已安装"),
    ("削除", "Delete", "删除"),
    ("{}（{}）: 未導入", "{} ({}): not installed", "{}（{}）：未安装"),
    ("ダウンロード", "Download", "下载"),
    ("保存データ: {}", "Saved data: {}", "保存数据：{}"),
    (
        "高品質アニメのGPUパック（約1.12 GB）を削除しますか？\n軽量アニメはそのまま使えます。",
        "Delete the high-quality animation GPU pack (about 1.12 GB)?\nLight animation keeps working.",
        "要删除高质量动画GPU包（约1.12 GB）吗？\n轻量动画仍可使用。",
    ),
    ("Sana着色モデル（約2.7 GB）を削除しますか？", "Delete the Sana coloring model (about 2.7 GB)?", "要删除Sana上色模型（约2.7 GB）吗？"),
    ("1回だけ", "Once", "仅一次"),
    ("freq|控えめ", "Low", "较少"),
    ("freq|ふつう", "Normal", "普通"),
    ("freq|多め", "High", "较多"),
    ("freq|たくさん", "Very high", "很多"),
    ("freq|常に", "Always", "始终"),
    ("size|控えめ", "Small", "小"),
    ("size|ふつう", "Normal", "普通"),
    ("size|大きめ", "Large", "大"),
    // head_slide / shaft_bob / hip_bob_aggressive
    ("頭が手元の物に沿って前後にすべる", "The head slides back and forth along a held object", "头部沿手中的物体前后滑动"),
    ("棒状の物に沿って下半身が動く", "The lower body moves along a stick-like shape", "下半身沿棒状物移动"),
    ("腰が大きめに上下に揺れる", "The hips bob up and down more strongly", "腰部较大幅度地上下摇动"),
    (
        "自動: 確かに人物と分かるコマだけ。オン: いつも。オフ: 使わない。",
        "Auto: only panels with a clearly detected person. On: always. Off: never.",
        "自动：仅限确定有人物的分格。开：始终。关：不使用。",
    ),
    ("動く幅。小=60%、普=100%、大=150%", "How far it moves. Small 60%, normal 100%, large 150%", "动作幅度。小=60%、中=100%、大=150%"),
    // Sana options (the field lists carry "日本語 / English")
    ("雰囲気", "Mood", "氛围"),
    ("おまかせ", "Auto", "自动"),
    ("穏やか", "Calm", "平静"),
    ("緊張", "Tense", "紧张"),
    ("ホラー", "Horror", "恐怖"),
    ("悲しみ", "Sad", "悲伤"),
    ("アクション", "Action", "动作"),
    ("コミカル", "Comical", "滑稽"),
    ("ロマンチック", "Romantic", "浪漫"),
    ("懐かしい", "Nostalgic", "怀旧"),
    ("神秘的", "Mysterious", "神秘"),
    ("明るい", "Bright", "明快"),
    ("物憂い", "Melancholic", "忧郁"),
    ("ドラマチック", "Dramatic", "戏剧性"),
    ("時間帯", "Time of day", "时间段"),
    ("朝", "Morning", "早晨"),
    ("夜明け", "Dawn", "黎明"),
    ("昼", "Day", "白天"),
    ("夕方", "Evening", "傍晚"),
    ("夜", "Night", "夜晚"),
    ("光", "Light", "光线"),
    ("柔らかな光", "Soft light", "柔和的光"),
    ("暖かな金色", "Warm gold", "温暖的金色"),
    ("中立", "Neutral", "中性"),
    ("強いコントラスト", "High contrast", "强对比"),
    ("灰青色", "Gray blue", "灰蓝色"),
    ("金橙色", "Golden orange", "金橙色"),
    ("黄橙色", "Yellow orange", "黄橙色"),
    ("涼しい青", "Cool blue", "清凉的蓝"),
    ("銀色", "Silver", "银色"),
    ("淡く硬い光", "Pale hard light", "淡而硬的光"),
    ("マゼンタとシアン", "Magenta and cyan", "品红与青色"),
    ("彩度", "Saturation", "饱和度"),
    ("控えめ", "Muted", "柔和"),
    ("標準", "Standard", "标准"),
    ("鮮やか", "Vivid", "鲜艳"),
    ("配色", "Palette", "配色"),
    ("青灰とくすんだ赤", "Blue gray and dull red", "蓝灰与暗红"),
    ("琥珀と茶", "Amber and brown", "琥珀与棕"),
    ("パステルピンクと青", "Pastel pink and blue", "粉彩粉与蓝"),
    ("淡いピンクと水色", "Pale pink and light blue", "淡粉与浅蓝"),
    ("深い青緑と橙", "Deep teal and orange", "深青绿与橙"),
    ("緑と土色", "Green and earth", "绿与土色"),
    ("緑と茶", "Green and brown", "绿与棕"),
    ("紫と夜の青", "Purple and night blue", "紫与夜蓝"),
    ("紫と濃紺", "Purple and navy", "紫与藏青"),
    ("明るい原色", "Bright primaries", "明亮的原色"),
    ("鮮やかな赤・青・黄", "Vivid red, blue, yellow", "鲜艳的红・蓝・黄"),
    ("セピアとクリーム", "Sepia and cream", "棕褐与奶油色"),
    ("焦茶とクリーム", "Dark brown and cream", "深棕与奶油色"),
    ("深紅と黒", "Crimson and black", "深红与黑"),
    ("赤と黒", "Red and black", "红与黑"),
    ("春の緑と空色", "Spring green and sky blue", "春绿与天蓝"),
    ("淡い緑と水色", "Pale green and light blue", "淡绿与浅蓝"),
    // GIF
    ("読んでいるページを動画で保存（着色と動きごと）", "Save this page moving (colors and motion)", "将正在阅读的页面保存为动态文件（含上色和动画）"),
    ("MP4に保存", "Save MP4", "保存 MP4"),
    ("6秒のくり返す画像。貼り付けるだけで動きます", "A 6 s looping picture that plays wherever it is pasted", "6 秒循环图片，粘贴后即可播放"),
    ("右で選んだ長さの動画。GIFよりなめらかで色もきれいです（音はありません）", "A video of the length chosen on the right, smoother and truer in color than the GIF (no sound)", "时长为右侧所选的视频，比 GIF 更流畅、色彩更准确（无声音）"),
    ("このWindowsには動画の部品（メディア機能）がありません。", "This Windows has no media features to make a video with.", "此 Windows 缺少制作视频所需的媒体功能。"),
    ("この作品の色の基準", "Colors this book follows", "本作品的配色基准"),
    ("このページの色で読む", "Use this page's colors", "使用本页的配色"),
    ("選んだ色をやめる", "Stop using them", "取消所选配色"),
    ("いま表示しているカラーページの配色に、この作品の着色を寄せます。元からカラーのページで使えます", "Coloring of this book leans toward the color page on screen. Works on pages that were in color from the start", "让本作品的上色接近当前显示的彩色页。仅可用于原本就是彩色的页面"),
    ("選んだページの色で読んでいます。保存済みのページにも使います。", "Following the page you chose, saved pages included.", "正在使用所选页面的配色，已保存的页面也会应用。"),
    ("表紙か最初のカラーページの色で読んでいます。このページに変えられます。", "Following the cover or the first color page. You can switch to this page.", "正在使用封面或第一张彩色页的配色。可以改用本页。"),
    ("カラーページを開くと選べます（ブラウザを除く）。", "Open a color page to choose it (not in a browser).", "打开彩色页即可选择（浏览器除外）。"),
    ("このページは色が少なく、基準にできません。別のカラーページで押してください。", "This page has too little color to follow. Try another color page.", "本页颜色太少，无法作为基准。请换一张彩色页再试。"),
    ("GIFに保存", "Save GIF", "保存 GIF"),
    ("保存先を開く", "Open folder", "打开保存位置"),
    ("読んでいる画面が見つかりません。漫画を手前に表示してから押してください。", "No reading window found. Bring the manga to the front, then press again.", "找不到正在阅读的画面。请把漫画放到前台后再按。"),
    ("録画中… {}/{}秒", "Recording… {}/{} s", "录制中… {}/{} 秒"),
    ("{}を作成中…", "Making the {}…", "正在生成 {}…"),
    ("保存しました: {}", "Saved: {}", "已保存：{}"),
    ("{}を保存できませんでした: {}", "Could not save the {}: {}", "无法保存 {}：{}"),
    ("録画中に絵の変化がありませんでした。動きが見えるページで試してください。", "Nothing moved while recording. Try a page where motion is visible.", "录制期间画面没有变化。请在能看到动画的页面上再试。"),
    ("録画する範囲が小さすぎます。", "The area to record is too small.", "录制范围太小。"),
    ("録画中に表示が変わったため、中断しました。", "Stopped because the view changed while recording.", "录制期间画面发生变化，已中断。"),
    // Colored book export
    ("書き出せるのは zip・cbz・rar・cbr・7z・cb7 と画像フォルダーです。", "Only zip, cbz, rar, cbr, 7z, cb7 and image folders can be exported.", "只能导出 zip、cbz、rar、cbr、7z、cb7 和图片文件夹。"),
    ("この本にはページの画像がありません。", "This book has no page images.", "这本书里没有页面图片。"),
    ("書き出せませんでした: {}", "Could not export: {}", "导出失败：{}"),
    ("完了: {}\n全{}ページ: 着色{}・そのまま{}・失敗{}", "Done: {}\n{} pages: {} colored, {} kept, {} failed", "完成：{}\n共{}页：上色{}、原样{}、失败{}"),
    ("・上限超え{}", ", {} over the size limit", "、超出上限{}"),
    ("中止しました（{}/{}ページ済み）。もう一度「書き出す」を押すと続きから作ります。", "Stopped ({} of {} pages done). Press \"Export\" again to go on from there.", "已中止（完成 {}/{} 页）。再次点击“导出”即可从中断处继续。"),
    ("中止しています…", "Stopping…", "正在中止…"),
    ("書き出し中", "Exporting", "正在导出"),
    ("書き出し中: {}/{}ページ", "Exporting: page {} of {}", "正在导出：{}/{} 页"),
    ("フォルダーを選ぶ…", "Choose folder…", "选择文件夹…"),
    ("画像の入ったフォルダーは1冊として書き出します。本のファイルや画像フォルダーが並んでいるフォルダーを選ぶと、その中の本を順に全部書き出します。もう書き出してある本は飛ばします", "A folder of pictures is exported as one book. For a folder that holds book files or picture folders, all books in it are exported one after another; those already exported are skipped", "图片文件夹作为一本书导出。若选择存放书籍文件或图片文件夹的文件夹，则依次导出其中所有书籍；已导出的会跳过"),
    ("元の本と同じ場所に「名前 (color)」で作ります", "Made beside the original as \"name (color)\"", "在原书旁边生成“名称 (color)”"),
    ("zipとcbzは中身が同じで、名前の終わりだけが違います。同じ名前があるときは番号を付けます", "zip and cbz hold the same and differ only in the name's ending. A number is added if the name is taken", "zip 与 cbz 内容相同，仅扩展名不同。若重名则添加编号"),
    ("保存先", "Save to", "保存到"),
    ("元の隣", "Beside", "原书旁"),
    ("元の本の隣", "Beside the original", "原书旁边"),
    ("選んだフォルダーには、元の本と同じ名前で作ります。アプリを終えると「元の本の隣」に戻ります", "In the folder you choose, the result gets the original's own name. It is back to \"Beside the original\" once the app ends", "在所选文件夹中以原书同名生成。退出应用后恢复为“原书旁边”"),
    ("書き出した本を入れるフォルダーを選んでください", "Choose the folder for the exported books", "请选择存放导出书籍的文件夹"),
    ("{}/{}冊目・", "Book {} of {}. ", "第 {}/{} 本・"),
    ("この本は残り約{}分（目安）", "About {} min left for this book (rough)", "本书约剩 {} 分钟（估计）"),
    ("完了: {}冊を書き出しました", "Done: {} books exported", "完成：已导出 {} 本"),
    ("・もうある{}冊はそのまま", ", {} already there", "、已有 {} 本保持不变"),
    ("・書き出せなかった本{}冊（ログに理由）", ", {} could not be exported (see the log)", "、{} 本无法导出（原因见日志）"),
    ("GPUの専用VRAMの空きが足りず、AIの動きを作れませんでした。VRAMを使うほかのアプリを閉じてから、もう一度お試しください。", "AI motion could not be made: too little dedicated VRAM is free. Close other apps that use VRAM, then try again.", "GPU 专用显存可用空间不足，无法生成 AI 动画。请关闭其他占用显存的应用后重试。"),
    ("このPCのGPUの専用VRAMは約{}GBです。「このPC」でAIの動きを作るには12GB以上が必要なので、入れても使えません。（ComfyUIで作るときは、このパックはいりません。）\n\nそれでもダウンロードしますか？（約11.4 GB）", "This PC's GPU has about {} GB of dedicated VRAM. Making AI motion on \"This PC\" needs 12 GB or more, so the pack would not work here. (With ComfyUI you do not need it.)\n\nDownload it anyway? (about 11.4 GB)", "此电脑 GPU 的专用显存约为 {} GB。在“本机”生成 AI 动画需要 12GB 以上，安装后也无法使用。（使用 ComfyUI 时不需要此包。）\n\n仍要下载吗？（约 11.4 GB）"),
    ("AIの作り置き", "AI make ahead", "AI 预先生成"),
    ("本の書き出し", "Export book", "导出书籍"),
    ("着色して動く本を、新しく作ります。元の本は変えません。", "Makes a new colored, moving book. The original stays as it is.", "生成一本上色且会动的新书，原书保持不变。"),
    ("1. 本を選ぶ", "1. Choose the book", "1. 选择书"),
    ("本のファイルを選ぶ…", "Choose book file…", "选择书籍文件…"),
    ("zip・cbz・rar・cbr・7z・cb7を選べます。rarと7zはWindows 11 23H2以降で読めます", "zip, cbz, rar, cbr, 7z or cb7. rar and 7z need Windows 11 23H2 or later", "可选择 zip、cbz、rar、cbr、7z、cb7。rar 和 7z 需要 Windows 11 23H2 或更高版本"),
    ("2. 仕上がりを選ぶ", "2. Choose how it comes out", "2. 选择效果"),
    ("なし（静止画だけ）", "None (still pictures)", "无（仅静止图片）"),
    ("軽い動き（AIなし・早い）", "Light motion (no AI, fast)", "轻微动画（无 AI，较快）"),
    ("軽い動き: 読書中と同じ動きです。動くページは、くり返し動くWebPになります。このPC・ComfyUI: 読書中に作ったAIの動きを入れ、無いページは新しく作ります。1ページに数分かかることがあります。専用の設定があるページは、そちらを使います", "Light motion: as while reading; moving pages become looping WebP pictures. This PC / ComfyUI: AI motion made while reading goes in, and is made for pages without it, which can take minutes a page. Pages with settings of their own use those", "轻量动作：与阅读时相同，会动的页面成为循环播放的 WebP。本机／ComfyUI：使用阅读时生成的 AI 动作，没有的页面则新生成，每页可能需要数分钟。有专用设置的页面使用其设置"),
    ("解像度はどれも元のページと同じです。高画質と標準の動きは毎秒約30コマ、小さめは約12コマで、いちばん軽くなります", "The resolution is that of the original page in each case. Motion has about 30 frames a second with High and Standard, and about 12 with Smaller files, which gives the lightest book", "分辨率均与原页面相同。“高”和“标准”的动画约为每秒 30 帧，“文件较小”约为 12 帧，最节省空间"),
    ("上限/ページ", "Limit / page", "每页上限"),
    ("保存の形", "Save as", "保存形式"),
    ("1冊にまとめる（zip）", "One book (zip)", "合为一本（zip）"),
    ("1冊にまとめる（cbz）", "One book (cbz)", "合为一本（cbz）"),
    ("ページごとの画像（フォルダー）", "One picture per page (folder)", "每页一张图片（文件夹）"),
    ("キャッシュを利用しない（AIの動きを作り直す）", "Don't use the cache (make AI motion anew)", "不使用缓存（重新生成 AI 动画）"),
    ("普段はオフのままで、保存済みのAIの動きを使って早く作ります。動きが気に入らないときだけオンにすると、別の動きを作って置き換えます。読書中の表示も新しい動きになります", "Normally off: saved AI motion is used, which is faster. Turn it on only when you dislike the motion: other motion is made and replaces it, also for reading", "通常保持关闭，会使用已保存的 AI 动画，速度更快。仅在不满意动画时打开：将生成其他动画并替换，阅读时也会显示新动画"),
    ("3. 書き出す", "3. Export", "3. 导出"),
    ("読書中は待ちます。読書中も作るときは「作り置き」タブの「読書中も作る」をオンにしてください。", "Waiting while you read. To export while reading, turn on \"Also while reading\" on the Make ahead tab.", "阅读时会等待。若要在阅读时导出，请在“预先生成”页打开“阅读时也生成”。"),
    ("WebPに保存", "Save WebP", "保存 WebP"),
    ("6秒のくり返す画像。GIFよりなめらかで色もきれいです", "A 6 s looping picture, smoother and with better color than a GIF", "6 秒循环图片，比 GIF 更流畅，色彩也更好"),
    ("画質", "Quality", "画质"),
    ("高画質", "High", "高"),
    ("小さめ", "Smaller files", "文件较小"),
    ("超えるページは画質を下げます。解像度は下げません。動くページは先にコマ数を減らし、それでも超えるときは静止画にします", "Lowers the quality of a larger page, never its resolution. A moving page gets fewer frames first, and is saved still if it still does not fit", "超出上限的页面降低画质，不降低分辨率。会动的页面先减少帧数，仍超出时保存为静止图片"),
    ("書き出す", "Export", "导出"),
    ("中止", "Stop", "中止"),
    ("書き出す本の画像フォルダーか、本が並んでいるフォルダーを選んでください", "Choose the image folder of the book to export, or a folder that holds books", "请选择要导出的书的图片文件夹，或存放书籍的文件夹"),
    ("一時停止中です。再開すると続きを作ります。", "Paused. The export goes on when you resume.", "已暂停。恢复后继续导出。"),
    ("AIの生成や作り置きが終わるのを待っています。", "Waiting for the AI generation or make-ahead to finish.", "正在等待 AI 生成或预先生成完成。"),
    ("表示中のページの処理を待っています。", "Waiting for the page on screen.", "正在等待当前页面处理完成。"),
    ("着色した本の書き出し…", "Export colored book…", "导出上色书籍…"),
    ("解析に使うGPUが見つかりません。", "The GPU for the analysis was not found.", "找不到用于分析的 GPU。"),
    ("GPUがリセットされたため、書き出しを止めました。もう一度「書き出す」を押すと続きから作ります。", "The GPU was reset, so the export stopped. Press \"Export\" again to go on from there.", "GPU 已重置，导出已停止。再次点击“导出”即可从中断处继续。"),
    ("・動くページ{}", ", {} moving", "、动画页{}"),
    ("・AI入り{}", ", {} with AI", "、含AI {}"),
    ("・AI生成に失敗{}", ", {} with AI parts missing", "、AI生成失败{}"),
    ("・このページのAI {}/{}", " · AI on this page {}/{}", " · 本页AI {}/{}"),
    ("残り約{}分（目安）", "About {} min left (rough)", "大约还需{}分钟（估计）"),
    ("このページのAIは残り約{}分（目安）", "About {} min of AI left on this page (rough)", "本页AI大约还需{}分钟（估计）"),
    ("AI生成が続けて失敗したため、書き出しを止めました。もう一度「書き出す」を押すと続きから作ります。", "AI generation failed several times in a row, so the export stopped. Press Export again to go on.", "AI生成连续失败，已停止导出。再次点击“导出”即可继续。"),
    ("ComfyUIで作れなかったため、書き出しを止めました。もう一度「書き出す」を押すと続きから作ります。", "ComfyUI could not make the parts, so the export stopped. Press Export again to go on.", "ComfyUI 无法制作，已停止导出。再次点击“导出”即可继续。"),
    ("ComfyUIで作れなかったので一時停止しました。ComfyUIの様子を確かめてから「再開」を押してください。", "Paused: ComfyUI could not make the parts. Check ComfyUI, then press Resume.", "ComfyUI 无法制作，已暂停。请检查 ComfyUI 后再点击“继续”。"),
    ("GPUのエラーのため、書き出しを止めました。もう一度「書き出す」を押すと続きから作ります。", "A GPU error stopped the export. Press Export again to go on.", "GPU出错，已停止导出。再次点击“导出”即可继续。"),
    ("・上限で静止画{}", ", {} saved still to fit the limit", "、因上限保存为静止{}"),
    ("・解析できず静止画{}", ", {} saved still without analysis", "、无法分析保存为静止{}"),
    // ComfyUI の高画質モード
    ("このPC・顔のみ", "This PC: faces only", "本机·仅脸部"),
    ("このPC・体と顔", "This PC: body and face", "本机·身体和脸"),
    ("ComfyUI・顔のみ", "ComfyUI: faces only", "ComfyUI·仅脸部"),
    ("ComfyUI・体と顔", "ComfyUI: body and face", "ComfyUI·身体和脸"),
    ("ComfyUI・体と顔（高画質）", "ComfyUI: body and face (high quality)", "ComfyUI·身体和脸（高画质）"),
    ("ComfyUI・AIにおまかせ（大きく動く）", "ComfyUI: left to the AI (large motion)", "ComfyUI·交给AI（大幅动作）"),
    ("上の選択と同じ", "Same as chosen above", "与上方的选择相同"),
    ("このPC: VRAM 12GB以上（12GBは未確認）とAIパックが必要です。\nComfyUI: 別に用意が必要です。絵をそのサーバーに送ります。", "This PC: 12 GB of VRAM (untested at 12 GB) and the AI pack.\nComfyUI: set it up yourself. Pictures are sent to it.", "本机：需要 12GB 以上显存（12GB 未确认）和 AI 生成补全包。\nComfyUI：需自行准备，图片会发送到该服务器。"),
    ("ComfyUIをこのPCのGPUで動かしている", "ComfyUI runs on this PC's GPU", "ComfyUI 运行在本机的 GPU 上"),
    ("オンにすると、AIで作る間は着色と動き解析のモデルをGPUから外します。", "When on, the coloring and motion models leave the GPU while the AI works.", "开启后，AI 生成期间会把上色和动作分析模型移出 GPU。"),
    ("ComfyUIにノード「{}」がありません。docs\\comfyui の手引きを見て追加してください。", "ComfyUI has no node \"{}\". The guide in docs\\comfyui says how to add it.", "ComfyUI 中没有节点“{}”。请参阅 docs\\comfyui 中的说明添加。"),
    ("ComfyUIにモデル「{}」がありません。docs\\comfyui の手引きを見て入れてください。", "ComfyUI has no model \"{}\". The guide in docs\\comfyui says where to put it.", "ComfyUI 中没有模型“{}”。请参阅 docs\\comfyui 中的说明放入。"),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn holes(s: &str) -> usize {
        s.matches("{}").count()
    }

    #[test]
    fn every_row_keeps_its_placeholders() {
        let mut seen = std::collections::HashSet::new();
        for (ja, en, zh) in TABLE {
            assert!(seen.insert(*ja), "duplicate key {ja}");
            assert_eq!(holes(plain(ja)), holes(en), "{ja}");
            assert_eq!(holes(plain(ja)), holes(zh), "{ja}");
        }
    }

    /// Every tr("…") and trf("…") in the sources has its row, or is a
    /// "日本語 / English" pair whose Japanese side has a Chinese row.
    #[test]
    fn every_shown_text_has_its_translations() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut missing = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "rs") || path.ends_with("i18n.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for call in ["tr(\"", "trf(\""] {
                for (at, _) in text.match_indices(call) {
                    // The end of another name, as in push_str("…").
                    if text[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                        continue;
                    }
                    let rest = &text[at + call.len()..];
                    let mut key = String::new();
                    let mut chars = rest.chars();
                    while let Some(c) = chars.next() {
                        match c {
                            '"' => break,
                            '\\' => match chars.next() {
                                Some('n') => key.push('\n'),
                                Some(other) => key.push(other),
                                None => break,
                            },
                            c => key.push(c),
                        }
                    }
                    let found = table().contains_key(key.as_str())
                        || key.split_once(" / ").is_some_and(|(ja, _)| table().contains_key(ja));
                    if !found {
                        missing.push(format!("{}: {key}", path.display()));
                    }
                }
            }
        }
        assert!(missing.is_empty(), "missing translations:\n{}", missing.join("\n"));
    }

    /// The names in lists are not written inside tr("…"): here by hand.
    #[test]
    fn the_ai_choices_have_their_translations() {
        for make in crate::settings::AiMake::ALL {
            let (_, en, zh) = TABLE.iter().find(|(ja, ..)| *ja == make.label()).unwrap();
            // Where and what, in every language.
            assert_eq!(make.comfy(), [make.label(), en, zh].iter().all(|t| t.starts_with("ComfyUI")));
        }
        for text in crate::ai_window::LISTED {
            assert!(table().contains_key(text), "{text}");
        }
    }

    #[test]
    fn picks_by_language_and_fills_placeholders() {
        assert_eq!(in_lang(Lang::En, "オン"), "on");
        assert_eq!(in_lang(Lang::Ja, "freq|控えめ"), "控えめ");
        assert_eq!(in_lang(Lang::Zh, "穏やか / Calm"), "平静");
        assert_eq!(in_lang(Lang::En, "穏やか / Calm"), "Calm");
        assert_eq!(trf("エラー：{}", &[&"x"]), "エラー：x");
    }
}
