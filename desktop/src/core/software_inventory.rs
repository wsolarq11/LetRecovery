// LetRecovery © 2026-present LetRecovery Team (Cloud-PE Dev.)。许可证：Apache 2.0 加附加条款，见 LICENSE。
//! 重装前这台电脑上装了哪些软件，列成清单放到新系统的桌面：勾选了预装的会自动装回来，其余的提醒用户自己装。
use lr_core::software_install::SelectedSoftwarePackage;

use crate::download::config::SoftwareCategory;

/// 名称里带这些的不是用户自己装的软件：运行库、更新、驱动、系统组件
const SKIPPED: [&str; 14] = [
    "redistributable",
    "runtime",
    "update for",
    "security update",
    "hotfix",
    "language pack",
    "语言包",
    "运行库",
    "驱动",
    "driver",
    "chipset",
    "microsoft edge",
    "webview2",
    "letrecovery",
];

/// 新系统自带的目录软件：本机装着也不用提醒用户装回来，清单里也不列
pub fn comes_with_windows(id: &str) -> bool {
    ["microsoft-edge", "microsoft-onedrive"]
        .iter()
        .any(|name| id.to_ascii_lowercase().starts_with(name))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inventory {
    /// 目录里有、可以自动装回来的
    pub packages: Vec<SelectedSoftwarePackage>,
    /// 目录里没有的，按名称排序
    pub others: Vec<String>,
}

/// 读本机的软件；目录还没有加载时返回给用户看的说明
pub fn read(categories: &[SoftwareCategory]) -> Result<Inventory, String> {
    if categories.iter().all(|category| category.items.is_empty()) {
        return Err(crate::tr!("软件目录尚未加载，请连接网络后重试。"));
    }
    let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_owned());
    let names = super::native_software_detection::detect_installed_display_names(&drive).map_err(
        |error| {
            log::warn!("[SOFTWARE] 读取已安装的软件失败: {error:#}");
            crate::tr!("无法读取此电脑已安装的软件。")
        },
    )?;
    Ok(classify(categories, &names))
}

fn classify(categories: &[SoftwareCategory], names: &[String]) -> Inventory {
    use super::native_software_detection::{default_packages_for_installed_names, Aliases};
    let packages =
        default_packages_for_installed_names(categories, names).unwrap_or_else(|error| {
            log::warn!("[SOFTWARE] 目录里的软件不能自动安装: {error:#}");
            Vec::new()
        });
    // 会自动装回来的，不用再提醒
    let covered: Vec<Aliases> = categories
        .iter()
        .flat_map(|category| category.items.iter())
        .filter(|software| packages.iter().any(|package| package.id == software.id))
        .map(Aliases::of)
        .collect();
    let mut others: Vec<String> = names
        .iter()
        .map(|name| name.trim().to_owned())
        .filter(|name| {
            let lower = name.to_lowercase();
            !name.is_empty()
                && !SKIPPED.iter().any(|word| lower.contains(word))
                && !covered.iter().any(|aliases| aliases.fit(name, ""))
        })
        .collect();
    others.sort_by_key(|name| name.to_lowercase());
    others.dedup();
    Inventory { packages, others }
}

impl Inventory {
    /// 放到新桌面上的清单；`selected` 是勾选了预装、会自动装回来的
    pub fn list(&self, selected: &[SelectedSoftwarePackage]) -> String {
        let automatic = |package: &&SelectedSoftwarePackage| {
            selected.iter().any(|known| known.id == package.id)
        };
        let mut manual: Vec<&str> = self
            .packages
            .iter()
            .filter(|package| !automatic(package) && !comes_with_windows(&package.id))
            .map(|package| package.name.as_str())
            .chain(self.others.iter().map(String::as_str))
            .collect();
        manual.sort_by_key(|name| name.to_lowercase());
        let mut text = crate::tr!(
            "重装前已安装的软件（{}）",
            crate::utils::local_time::now().format("%Y-%m-%d")
        );
        let mut group = |title: String, names: &mut dyn Iterator<Item = &str>| {
            let names: Vec<&str> = names.collect();
            if !names.is_empty() {
                text.push_str(&format!("\n\n{title}\n  {}", names.join("\n  ")));
            }
        };
        group(
            crate::tr!("将自动重新安装："),
            &mut self
                .packages
                .iter()
                .filter(automatic)
                .map(|package| package.name.as_str()),
        );
        group(crate::tr!("需要手动重新安装："), &mut manual.into_iter());
        text.push('\n');
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn components_are_left_out_of_the_list() {
        let names = [
            "Contoso Editor",
            "Microsoft Visual C++ 2022 Redistributable (x64)",
            "NVIDIA Graphics Driver 560.1",
            "contoso editor",
            "Another App",
        ]
        .map(str::to_owned);
        let found = classify(&[], &names);
        assert!(found.packages.is_empty());
        assert_eq!(found.others.len(), 3, "{:?}", found.others);
        assert_eq!(found.others[0], "Another App");
        let list = found.list(&[]);
        assert!(list.contains("Contoso Editor") && !list.contains("Redistributable"));
        // 一个都没有时只有标题
        assert_eq!(Inventory::default().list(&[]).lines().count(), 1);
    }

    /// 勾选了预装的写在“自动”里，没勾的要自己装；Edge 这类自带的哪边都不列
    #[test]
    fn the_list_follows_the_selection() {
        let package = |id: &str, name: &str| SelectedSoftwarePackage {
            id: id.into(),
            name: name.into(),
            download_url: String::new(),
            filename: String::new(),
            silent_command: String::new(),
            requires_admin: false,
            auto_install: None,
            sha256: None,
        };
        let found = Inventory {
            packages: vec![
                package("7zip-x64", "7-Zip"),
                package("obs-studio-x64", "OBS Studio"),
                package("microsoft-edge-enterprise-x64", "Microsoft Edge"),
            ],
            others: vec!["Contoso Editor".into()],
        };
        let list = found.list(&found.packages[..1]);
        let at = |name: &str| list.find(name).unwrap_or_else(|| panic!("{name}: {list}"));
        let manual = at(&crate::tr!("需要手动重新安装："));
        assert!(at("7-Zip") < manual, "{list}");
        assert!(
            manual < at("Contoso Editor") && manual < at("OBS Studio"),
            "{list}"
        );
        assert!(!list.contains("Edge"), "{list}");
    }

    #[test]
    fn an_empty_catalogue_is_explained() {
        assert!(read(&[]).is_err());
    }
}
