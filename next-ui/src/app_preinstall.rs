// LetRecovery © 2026-present LetRecovery Team (Cloud-PE Dev.)。许可证：Apache 2.0 加附加条款，见 LICENSE。
//! 预装软件：勾选装好系统、首次登录后自动安装的软件，一个都不默认勾选。
//!
//! - [`tip`]：系统安装页最上面的提示，问要不要把本机已经装着的软件一并装上；
//! - [`page`]：单独的一页，和在线下载的“软件”一样是卡片，右上角是复选框。从系统安装页的提示、高级选项的
//!   “无人值守”都能进来，返回时回到原来的地方。
use super::*;
use crate::controls_ext::choices;
use crate::pick_card::{pick_card, PickText};
use downloads::CARD;

/// 从哪里进来的
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum From {
    #[default]
    Install,
    Advanced,
}

#[derive(Default)]
pub(super) struct PreinstallState {
    /// 这一页开着，以及从哪里进来的
    open: Option<From>,
    filter: String,
    group: usize,
    /// 系统安装页的提示已经关掉
    tip_closed: bool,
}

impl PreinstallState {
    pub(super) fn open(&mut self, from: From) {
        *self = PreinstallState {
            open: Some(from),
            tip_closed: self.tip_closed,
            ..PreinstallState::default()
        };
    }

    pub(super) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub(super) fn close(&mut self) {
        self.open = None;
    }
}

/// 本机装着、能自动装、新系统又不自带的
fn suggested(s: &S, all: &[PreinstallChoice]) -> Vec<ItemRef> {
    all.iter()
        .filter(|choice| !choice.built_in && s.downloads.present(choice.item).is_some())
        .map(|choice| choice.item)
        .collect()
}

/// 系统安装页最上面的提示。应答文件是自己选的、没有开无人值守时，不能预装软件，也就不提
pub(super) fn tip(ui: &mut Ui, s: &mut S, unattended: bool) {
    downloads::poll_present(ui, s);
    if s.preinstall.tip_closed || !unattended || s.be.custom_unattend().is_some() {
        return;
    }
    let all = s.be.preinstall();
    let chosen = all.iter().filter(|choice| choice.on).count();
    let here = suggested(s, &all);
    let (text, action, severity) = if chosen > 0 {
        (
            t!("已勾选 {} 款软件，将在新系统首次登录后自动安装。", chosen),
            t!("查看"),
            Severity::Success,
        )
    } else if here.is_empty() {
        return;
    } else {
        (
            t!(
                "此电脑上有 {} 款软件可以自动重装，要在新系统中一并安装吗？",
                here.len()
            ),
            t!("一并安装"),
            Severity::Info,
        )
    };
    let bar = ui.infobar("", &text, severity).action(&action);
    let (act, close) = (bar.action_clicked(), bar.clicked());
    if close {
        s.preinstall.tip_closed = true;
        ui.rebuild();
    } else if act && chosen > 0 {
        s.preinstall.open(From::Install);
        ui.rebuild();
    } else if act {
        s.be.set_preinstall(&here, true);
        ui.rebuild();
    }
}

pub(super) fn page(ui: &mut Ui, s: &mut S) {
    let from = s.preinstall.open.unwrap_or_default();
    let mut crumbs = vec![t!("系统安装")];
    if from == From::Advanced {
        crumbs.push(t!("高级选项"));
    }
    crumbs.push(t!("预装软件"));
    let crumb = ui.page_breadcrumb(&crumbs);
    if ui.page_back(true) || crumb.is_some() {
        s.preinstall.close();
        // 直接点最前面的“系统安装”：高级选项也一起收起
        if crumb == Some(0) && from == From::Advanced {
            install::leave(s);
        }
        ui.rebuild();
        return;
    }
    let Some(cat) = downloads::loaded(ui, s) else {
        return;
    };
    downloads::poll_present(ui, s);
    let all = s.be.preinstall();
    let here = suggested(s, &all);
    summary(ui, s, &all, &here);
    let filter = s.preinstall.filter.trim().to_lowercase();
    let items: Vec<ItemRef> = if filter.is_empty() {
        group(ui, s, &cat, &all, &here)
    } else {
        // 搜索时不分类
        all.iter()
            .map(|choice| choice.item)
            .filter(|item| {
                downloads::row_of(&cat, *item)
                    .is_some_and(|row| downloads::matches_filter(row, &filter))
            })
            .collect()
    };
    if items.is_empty() {
        empty_state(
            ui,
            '\u{E721}',
            &t!("未找到结果"),
            &t!("请更换关键词后重试。"),
        );
        return;
    }
    let mut flip = None;
    ui.tiles(CARD, 3, |ui| {
        for item in items {
            let Some(row) = downloads::row_of(&cat, item) else {
                continue;
            };
            let on = all.iter().any(|choice| choice.item == item && choice.on);
            let face = downloads::face_of(ui, s, &cat, item, row);
            let text = PickText {
                name: row.name.clone(),
                meta: downloads::meta_line(&[&row.detail, &row.size, &row.date]),
                description: downloads::short(&row.description, 60),
                note: note(s, item, row),
            };
            ui.keyed(item, |ui| {
                if pick_card(ui, face, &text, on) {
                    flip = Some((item, !on));
                }
            });
        }
    });
    if let Some((item, on)) = flip {
        s.be.set_preinstall(&[item], on);
        ui.rebuild();
    }
}

/// 停在上面不动的一栏：选了几款，和搜索框
fn summary(ui: &mut Ui, s: &mut S, all: &[PreinstallChoice], here: &[ItemRef]) {
    let chosen: Vec<ItemRef> = all
        .iter()
        .filter(|choice| choice.on)
        .map(|choice| choice.item)
        .collect();
    let missing: Vec<ItemRef> = here
        .iter()
        .copied()
        .filter(|item| !chosen.contains(item))
        .collect();
    let (mut add, mut clear) = (false, false);
    ui.pinned(|ui| {
        ui.grid(&[Col::Star(1.0), Col::Auto], |ui| {
            if chosen.is_empty() {
                ui.hint(&t!("勾选的软件会在新系统首次登录后自动安装。"));
            } else {
                ui.text(&t!(
                    "已勾选 {} 款软件，将在新系统首次登录后自动安装。",
                    chosen.len()
                ));
            }
            ui.row(|ui| {
                if !missing.is_empty() {
                    add = ui.button(&t!("勾选本机已装的")).clicked();
                }
                if !chosen.is_empty() {
                    clear = ui.button(&t!("全部取消")).clicked();
                }
            });
        });
        ui.input(&mut s.preinstall.filter)
            .placeholder(&t!("搜索软件"))
            .fill();
    });
    if add {
        s.be.set_preinstall(&missing, true);
        ui.rebuild();
    }
    if clear {
        s.be.set_preinstall(&chosen, false);
        ui.rebuild();
    }
}

/// 分类按钮，返回选中的那一类里的软件。本机已装的单独放在最前面；选了几款写在分类后面
fn group(
    ui: &mut Ui,
    s: &mut S,
    cat: &Catalogue,
    all: &[PreinstallChoice],
    here: &[ItemRef],
) -> Vec<ItemRef> {
    let on = |item: &ItemRef| all.iter().any(|choice| choice.item == *item && choice.on);
    let mut groups: Vec<(String, Vec<ItemRef>)> = Vec::new();
    if !here.is_empty() {
        groups.push((t!("本机已装"), here.to_vec()));
    }
    for (at, category) in cat.software.iter().enumerate() {
        let items: Vec<ItemRef> = all
            .iter()
            .map(|choice| choice.item)
            .filter(|item| matches!(item, ItemRef::Software { group, .. } if *group == at))
            .collect();
        if !items.is_empty() {
            groups.push((category.name.clone(), items));
        }
    }
    let names: Vec<String> = groups
        .iter()
        .map(
            |(name, items)| match items.iter().filter(|item| on(item)).count() {
                0 => name.clone(),
                count => format!("{name} ({count})"),
            },
        )
        .collect();
    s.preinstall.group = s.preinstall.group.min(groups.len().saturating_sub(1));
    if names.len() > 1 && choices(ui, &mut s.preinstall.group, &names) {
        ui.rebuild();
    }
    groups
        .into_iter()
        .nth(s.preinstall.group)
        .map(|(_, items)| items)
        .unwrap_or_default()
}

/// 本机装着哪一版；不支持静默安装的，说清楚到时候会弹出窗口
fn note(s: &S, item: ItemRef, row: &CatalogueRow) -> String {
    let here = s
        .downloads
        .present(item)
        .map(|here| match here.app.version.as_str() {
            "" => t!("本机已安装"),
            version => t!("本机已安装 {}", version),
        });
    let attended = row.attended.then(|| t!("安装时会弹出它的窗口，并自动完成"));
    [here, attended]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n")
}
