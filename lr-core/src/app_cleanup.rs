// LetRecovery © 2026-present LetRecovery Team (Cloud-PE Dev.)。许可证：Apache 2.0 加附加条款，见 LICENSE。
//! “移除不常用的预装应用”的收尾，在 DISM 移除（`offline_appx`）之后、新系统第一次启动之前做：
//!
//! - **清掉预配清单。** Windows 按 `AppxAllUserStore\Applications` 给每个新用户装应用。PE 里的 DISM 可能没有应用组件，
//!   或者版本比新系统旧，那样一个都移除不了；这里直接改离线注册表，不靠它。
//! - **不让它们回来。** 关掉小组件和“推荐的应用”，删掉系统更新里排着队要装的 Outlook、开发人员主页。
//! - **别留下弹窗。** 没有 Game Bar 时，玩游戏、按手柄会弹“获取打开此 ms-gamingoverlay 链接的应用”。
//! - **“入门”和“Windows 备份”。** Windows 11 里它们不是单独的应用，写在系统组件 `Client.CBS` 的清单里，组件本身管着
//!   输入法和截图，不能删。在清单里把它们标成不显示在“开始”菜单，要在建账户之前改才有用。
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::offline_appx::CuratedAppxIdentity;
use crate::registry::OfflineRegistry as Registry;

const APP_STORE: &str = r"Microsoft\Windows\CurrentVersion\Appx\AppxAllUserStore";
const CLIENT_CBS: &str = "MicrosoftWindows.Client.CBS";
const CLIENT_CBS_FAMILY: &str = "MicrosoftWindows.Client.CBS_cw5n1h2txyewy";
/// 清单里的标识：入门、Windows 备份
const HIDDEN_ENTRIES: [&str; 2] = ["WebExperienceHost", "WindowsBackup"];

/// 做了什么；没做成的写在 `warnings` 里，不影响安装
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppCleanup {
    /// 从预配清单里去掉的包
    pub retired: Vec<String>,
    /// 在“开始”菜单里隐藏了“入门”“Windows 备份”的清单
    pub hidden: Vec<PathBuf>,
    pub warnings: Vec<String>,
}

impl AppCleanup {
    /// 写进日志
    pub fn log(&self) {
        log::info!(
            "[APPS] 从预配清单里去掉 {} 个: {}",
            self.retired.len(),
            self.retired.join(", ")
        );
        for manifest in &self.hidden {
            log::info!("[APPS] 已隐藏“入门”“Windows 备份”: {}", manifest.display());
        }
        for warning in &self.warnings {
            log::warn!("[APPS] 没有做成，安装继续: {warning}");
        }
    }
}

fn root_of(target: &str) -> Result<PathBuf> {
    let drive = target.trim().trim_end_matches(['\\', '/']);
    if drive.len() != 2 || !drive.as_bytes()[0].is_ascii_alphabetic() || !drive.ends_with(':') {
        bail!("target partition must be a drive letter, got {target:?}");
    }
    Ok(PathBuf::from(format!("{drive}\\")))
}

/// 只清预配清单，不改别的设置（移除“Windows 安全中心”界面时用）。返回去掉的包
pub fn retire_offline(target: &str, apps: &[CuratedAppxIdentity]) -> Result<Vec<String>> {
    let software = root_of(target)?.join(r"Windows\System32\config\SOFTWARE");
    let hive = Hive::load("lr-apps", &software)?;
    retire(&hive.path(), apps)
}

/// `target` 是目标系统的盘符。调用时它的注册表文件不能已经加载着
pub fn finish(target: &str, apps: &[CuratedAppxIdentity]) -> Result<AppCleanup> {
    let root = root_of(target)?;
    let mut done = AppCleanup::default();
    let software = root.join(r"Windows\System32\config\SOFTWARE");
    match Hive::load("lr-apps", &software) {
        Ok(hive) => {
            let base = hive.path();
            match retire(&base, apps) {
                Ok(retired) => done.retired = retired,
                Err(error) => done.warnings.push(format!("provisioning: {error:#}")),
            }
            if let Err(error) = keep_away(&base) {
                done.warnings.push(format!("machine settings: {error:#}"));
            }
        }
        Err(error) => done.warnings.push(format!("SOFTWARE: {error:#}")),
    }
    let user = root.join(r"Users\Default\NTUSER.DAT");
    match Hive::load("lr-apps-user", &user) {
        Ok(hive) => {
            if let Err(error) = quiet_new_users(&hive.path()) {
                done.warnings.push(format!("default user: {error:#}"));
            }
        }
        Err(error) => done.warnings.push(format!("default user: {error:#}")),
    }
    for manifest in client_manifests(&root) {
        match hide_in(&manifest) {
            Ok(true) => done.hidden.push(manifest),
            Ok(false) => {}
            Err(error) => done
                .warnings
                .push(format!("{}: {error:#}", manifest.display())),
        }
    }
    Ok(done)
}

/// 加载着的离线注册表，用完卸下
struct Hive(&'static str);

impl Hive {
    fn load(name: &'static str, file: &Path) -> Result<Hive> {
        let file = file.to_str().context("hive path is not Unicode")?;
        Registry::load_hive(name, file)?;
        Ok(Hive(name))
    }

    fn path(&self) -> String {
        format!(r"HKLM\{}", self.0)
    }
}

impl Drop for Hive {
    fn drop(&mut self) {
        if let Err(error) = Registry::unload_hive(self.0) {
            log::error!("[APPS] 卸载离线注册表 {} 失败: {error:#}", self.0);
        }
    }
}

/// `full`（`名称_版本_架构_资源_发布者`）是不是这个应用的
fn belongs(full: &str, app: &CuratedAppxIdentity) -> bool {
    let publisher = app
        .package_family_name
        .rsplit('_')
        .next()
        .unwrap_or_default();
    let mut parts = full.split('_');
    parts
        .next()
        .is_some_and(|name| name.eq_ignore_ascii_case(app.package_name))
        && parts.count() == 4
        && full
            .rsplit('_')
            .next()
            .is_some_and(|last| last.eq_ignore_ascii_case(publisher))
}

/// 从预配清单里去掉这些应用，并标成“已取消预配”，系统升级时也不会再加回来
fn retire(base: &str, apps: &[CuratedAppxIdentity]) -> Result<Vec<String>> {
    let store = format!(r"{base}\{APP_STORE}");
    let mut retired = Vec::new();
    for branch in ["Applications", "InboxApplications"] {
        let key = format!(r"{store}\{branch}");
        if !Registry::key_exists(&key)? {
            continue;
        }
        for full in Registry::enumerate_subkeys(&key)? {
            if apps.iter().any(|app| belongs(&full, app))
                && Registry::delete_key_verified(&format!(r"{key}\{full}"))?
            {
                retired.push(full);
            }
        }
    }
    for app in apps {
        Registry::create_key(&format!(
            r"{store}\Deprovisioned\{}",
            app.package_family_name
        ))?;
    }
    Ok(retired)
}

fn keep_away(base: &str) -> Result<()> {
    let policies = format!(r"{base}\Policies\Microsoft");
    for (key, name, value) in [
        // 小组件：Windows 11、Windows 10
        ("Dsh", "AllowNewsAndInterests", 0),
        (r"Windows\Windows Feeds", "EnableFeeds", 0),
        // “推荐的应用”，会自己下载纸牌一类
        (r"Windows\CloudContent", "DisableWindowsConsumerFeatures", 1),
        (r"Windows\GameDVR", "AllowGameDVR", 0),
    ] {
        Registry::set_dword(&format!(r"{policies}\{key}"), name, value)?;
    }
    // 系统第一次联网更新时要装的
    for queue in ["UScheduler_Oobe", "UScheduler"] {
        for item in ["OutlookUpdate", "DevHomeUpdate"] {
            Registry::delete_key_verified(&format!(
                r"{base}\Microsoft\WindowsUpdate\Orchestrator\{queue}\{item}"
            ))?;
        }
    }
    // 游戏和手柄会打开这几种链接。指到一个什么都不做的系统程序，就不会弹窗问用什么打开
    for scheme in ["ms-gamebar", "ms-gamebarservices", "ms-gamingoverlay"] {
        let key = format!(r"{base}\Classes\{scheme}");
        Registry::set_string(&key, "", &format!("URL:{scheme}"))?;
        Registry::set_string(&key, "URL Protocol", "")?;
        Registry::set_string(&key, "NoOpenWith", "")?;
        Registry::set_expand_string(
            &format!(r"{key}\shell\open\command"),
            "",
            r#""%SystemRoot%\System32\systray.exe""#,
        )?;
    }
    Ok(())
}

fn quiet_new_users(base: &str) -> Result<()> {
    let delivery =
        format!(r"{base}\Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager");
    for name in [
        "SilentInstalledAppsEnabled",
        "PreInstalledAppsEnabled",
        "OemPreInstalledAppsEnabled",
    ] {
        Registry::set_dword(&delivery, name, 0)?;
    }
    Registry::set_dword(
        &format!(r"{base}\Software\Microsoft\Windows\CurrentVersion\GameDVR"),
        "AppCaptureEnabled",
        0,
    )?;
    Registry::set_dword(
        &format!(r"{base}\System\GameConfigStore"),
        "GameDVR_Enabled",
        0,
    )
}

/// `Client.CBS` 的清单：程序文件夹里的一份，和应用库里登记的一份
fn client_manifests(root: &Path) -> Vec<PathBuf> {
    let installed = root
        .join(r"Windows\SystemApps")
        .join(CLIENT_CBS_FAMILY)
        .join("appxmanifest.xml");
    let mut found: Vec<PathBuf> = installed
        .is_file()
        .then_some(installed)
        .into_iter()
        .collect();
    let repository = root.join(r"ProgramData\Microsoft\Windows\AppRepository");
    if let Ok(entries) = std::fs::read_dir(repository) {
        found.extend(entries.flatten().map(|entry| entry.path()).filter(|path| {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            name.starts_with(&format!("{CLIENT_CBS}_"))
                && name.to_ascii_lowercase().ends_with(".xml")
        }));
    }
    found
}

/// 改一份清单；不用改时返回 false
fn hide_in(path: &Path) -> Result<bool> {
    let before = std::fs::read(path).context("read the manifest")?;
    let (mark, body) = match before.strip_prefix(b"\xEF\xBB\xBF") {
        Some(rest) => (&before[..3], rest),
        None => (&before[..0], before.as_slice()),
    };
    let text = std::str::from_utf8(body).context("the manifest is not UTF-8")?;
    let Some(text) = hide_entries(text, &HIDDEN_ENTRIES)? else {
        return Ok(false);
    };
    let after = [mark, text.as_bytes()].concat();
    replace(path, &before, &after)?;
    if std::fs::read(path).ok().as_deref() != Some(after.as_slice()) {
        bail!("the manifest did not keep the change");
    }
    Ok(true)
}

/// 给这几个应用的 `VisualElements` 写上 `AppListEntry="none"`，其余一个字都不动。没有要改的返回 None
fn hide_entries(text: &str, ids: &[&str]) -> Result<Option<String>> {
    let document = roxmltree::Document::parse(text).context("parse the manifest")?;
    let mut tags: Vec<usize> = document
        .descendants()
        .filter(|node| {
            node.tag_name().name() == "Application"
                && node.attribute("Id").is_some_and(|id| ids.contains(&id))
        })
        .flat_map(|application| application.children())
        .filter(|node| {
            node.tag_name().name() == "VisualElements"
                && node.attribute("AppListEntry") != Some("none")
        })
        .map(|node| node.range().start)
        .collect();
    if tags.is_empty() {
        return Ok(None);
    }
    tags.sort_unstable();
    let mut changed = text.to_owned();
    // 从后往前改，前面的位置才不会变
    for start in tags.into_iter().rev() {
        let tag = &changed[start..];
        let end = start + tag_end(tag).context("unfinished start tag")?;
        if let Some(range) = attribute_value(&changed[start..end], "AppListEntry") {
            changed.replace_range(start + range.start..start + range.end, "none");
        } else {
            let name = tag
                .find(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')
                .context("unnamed start tag")?;
            changed.insert_str(start + name, r#" AppListEntry="none""#);
        }
    }
    let check = roxmltree::Document::parse(&changed).context("the edited manifest is broken")?;
    let same = check.descendants().count() == document.descendants().count();
    if !same {
        bail!("the edited manifest has a different structure");
    }
    Ok(Some(changed))
}

/// 开始标签的 `>` 在哪里，引号里的不算
fn tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    tag.char_indices().find_map(|(at, c)| {
        match quote {
            Some(open) if c == open => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '>' => return Some(at),
            None => {}
        }
        None
    })
}

/// 开始标签里一个属性的值在哪里（不含引号）
fn attribute_value(tag: &str, name: &str) -> Option<std::ops::Range<usize>> {
    let mut from = 0;
    while let Some(found) = tag[from..].find(name) {
        let at = from + found;
        from = at + name.len();
        if !tag[..at].ends_with(|c: char| c.is_ascii_whitespace()) {
            continue;
        }
        let rest = tag[from..].trim_start().strip_prefix('=')?.trim_start();
        let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let start = tag.len() - rest.len() + 1;
        return tag[start..].find(quote).map(|length| start..start + length);
    }
    None
}

/// 换掉一个系统拥有的文件。它和组件存储里的那份可能是硬链接：删掉这个名称再新建，组件存储里的不动。
/// 新建不了就把原来的写回去
#[cfg(windows)]
fn replace(path: &Path, before: &[u8], after: &[u8]) -> Result<()> {
    use std::io::Write as _;
    use std::os::windows::fs::OpenOptionsExt as _;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

    use crate::defender_removal::{
        enable_file_removal_privileges, remove_owned_path_with_file_hard_links as remove,
    };
    let create = |path: &Path, bytes: &[u8]| -> Result<()> {
        // 有“还原文件”特权时，这个标志让系统不看文件夹的访问权限；新文件的权限从文件夹继承
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    };
    enable_file_removal_privileges()?;
    // 先试试这个文件夹里写不写得进去，写不进去就不动原来的
    let trial = path.with_extension("lrnew");
    let _ = remove(&trial);
    create(&trial, after).context("the folder is not writable")?;
    remove(&trial).context("remove the trial file")?;
    remove(path).context("remove the old manifest")?;
    if let Err(error) = create(path, after) {
        let _ = remove(path);
        create(path, before).context("restore the old manifest")?;
        return Err(error.context("write the new manifest"));
    }
    Ok(())
}

#[cfg(not(windows))]
fn replace(path: &Path, _before: &[u8], after: &[u8]) -> Result<()> {
    std::fs::write(path, after).map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::offline_appx::CURATED_PREINSTALLED_APPX;

    const MANIFEST: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10" xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10">
  <Applications>
    <Application Id="InputApp" Executable="a.exe"><uap:VisualElements DisplayName="x" AppListEntry="none" /></Application>
    <Application Id="WebExperienceHost" StartPage="a > b">
      <uap:VisualElements DisplayName="ms-resource:AppListName > x" Square150x150Logo="a.png">
        <uap:DefaultTile Wide310x150Logo="b.png" />
      </uap:VisualElements>
      <Extensions><uap:Extension Category="windows.protocol" /></Extensions>
    </Application>
    <Application Id="WindowsBackup"><uap:VisualElements AppListEntry = 'default' DisplayName="y"/></Application>
    <Application Id="ScreenClipping"><uap:VisualElements DisplayName="z"/></Application>
  </Applications>
</Package>"#;

    /// 只动“入门”和“Windows 备份”，截图、输入法那些一个字都不变
    #[test]
    fn only_the_two_entries_are_hidden() {
        let changed = hide_entries(MANIFEST, &HIDDEN_ENTRIES).unwrap().unwrap();
        let expected = MANIFEST
            .replace(
                r#"<uap:VisualElements DisplayName="ms-resource"#,
                r#"<uap:VisualElements AppListEntry="none" DisplayName="ms-resource"#,
            )
            .replace("AppListEntry = 'default'", "AppListEntry = 'none'");
        assert_eq!(changed, expected);
        assert_eq!(hide_entries(&changed, &HIDDEN_ENTRIES).unwrap(), None);
        assert_eq!(hide_entries("<Package/>", &HIDDEN_ENTRIES).unwrap(), None);
        assert!(hide_entries("<Package>", &HIDDEN_ENTRIES).is_err());
    }

    #[test]
    fn package_names_match_whole_parts_only() {
        let news = CURATED_PREINSTALLED_APPX
            .iter()
            .find(|app| app.id == "news")
            .unwrap();
        for full in [
            "Microsoft.BingNews_4.55.62231.0_x64__8wekyb3d8bbwe",
            "Microsoft.BingNews_2024.1.2.0_neutral_~_8wekyb3d8bbwe",
            "microsoft.bingnews_4.55.62231.0_neutral_split.scale-100_8wekyb3d8bbwe",
        ] {
            assert!(belongs(full, news), "{full}");
        }
        for full in [
            "Microsoft.BingNewsExtra_1.0.0.0_x64__8wekyb3d8bbwe",
            "Microsoft.BingNews_1.0.0.0_x64__cw5n1h2txyewy",
            "Microsoft.BingNews",
            "Microsoft.BingNews_8wekyb3d8bbwe",
        ] {
            assert!(!belongs(full, news), "{full}");
        }
    }

    /// 在一个临时的注册表分支上真的做一遍
    #[test]
    #[cfg(windows)]
    #[ignore = "writes a temporary branch under HKCU; run explicitly on a test host"]
    fn provisioning_records_go_and_others_stay() {
        let base = format!(r"HKCU\Software\LetRecovery-Test-{}", std::process::id());
        let apps = format!(r"{base}\{APP_STORE}\Applications");
        let gone = [
            "Microsoft.OutlookForWindows_1.2026.1.0_x64__8wekyb3d8bbwe",
            "Microsoft.XboxGamingOverlay_2.0.0.0_neutral_~_8wekyb3d8bbwe",
            "MicrosoftWindows.Client.WebExperience_526.1.0.0_neutral_~_cw5n1h2txyewy",
            "Microsoft.GetHelp_10.0.0.0_neutral_~_8wekyb3d8bbwe",
        ];
        let stay = [
            "Microsoft.WindowsStore_22.0.0.0_neutral_~_8wekyb3d8bbwe",
            "Microsoft.XboxIdentityProvider_12.0.0.0_neutral_~_8wekyb3d8bbwe",
            "Microsoft.WindowsCalculator_11.0.0.0_neutral_~_8wekyb3d8bbwe",
        ];
        for name in gone.iter().chain(&stay) {
            Registry::set_string(&format!(r"{apps}\{name}"), "Path", "x").unwrap();
        }
        let queue = format!(r"{base}\Microsoft\WindowsUpdate\Orchestrator\UScheduler_Oobe");
        Registry::create_key(&format!(r"{queue}\OutlookUpdate")).unwrap();
        Registry::create_key(&format!(r"{queue}\Other")).unwrap();
        let mut retired = retire(&base, CURATED_PREINSTALLED_APPX).unwrap();
        keep_away(&base).unwrap();
        quiet_new_users(&base).unwrap();
        retired.sort();
        let mut expected = gone.map(str::to_owned).to_vec();
        expected.sort();
        assert_eq!(retired, expected);
        let mut left = Registry::enumerate_subkeys(&apps).unwrap();
        left.sort();
        let mut kept = stay.map(str::to_owned).to_vec();
        kept.sort();
        assert_eq!(left, kept);
        let marked =
            format!(r"{base}\{APP_STORE}\Deprovisioned\Microsoft.OutlookForWindows_8wekyb3d8bbwe");
        assert!(Registry::key_exists(&marked).unwrap());
        assert_eq!(Registry::enumerate_subkeys(&queue).unwrap(), ["Other"]);
        assert_eq!(
            Registry::query_dword(
                &format!(r"{base}\Policies\Microsoft\Dsh"),
                "AllowNewsAndInterests"
            )
            .unwrap(),
            0
        );
        let command = format!(r"{base}\Classes\ms-gamingoverlay\shell\open\command");
        assert!(Registry::key_exists(&command).unwrap());
        Registry::delete_key_verified(&base).unwrap();
    }

    /// 清单文件换掉以后，和它硬链接的那一份不变
    #[test]
    #[cfg(windows)]
    #[ignore = "replaces a temporary file with elevated privileges; run explicitly on a test host"]
    fn the_component_store_copy_is_not_touched() {
        let folder = std::env::temp_dir().join(format!("lr-manifest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let (live, store) = (folder.join("appxmanifest.xml"), folder.join("store.xml"));
        let before = [b"\xEF\xBB\xBF", MANIFEST.as_bytes()].concat();
        std::fs::write(&live, &before).unwrap();
        std::fs::hard_link(&live, &store).unwrap();
        match hide_in(&live) {
            Ok(changed) => {
                assert!(changed && !hide_in(&live).unwrap());
                let after = std::fs::read(&live).unwrap();
                assert!(after.starts_with(b"\xEF\xBB\xBF") && after != before);
                assert_eq!(std::fs::read(&store).unwrap(), before);
            }
            // 没有管理员权限的环境里做不了，但原来的必须还在
            Err(error) => {
                eprintln!("not elevated: {error:#}");
                assert_eq!(std::fs::read(&live).unwrap(), before);
            }
        }
        std::fs::remove_dir_all(folder).unwrap();
    }
}
