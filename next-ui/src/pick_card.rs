// LetRecovery © 2026-present LetRecovery Team (Cloud-PE Dev.)。许可证：Apache 2.0 加附加条款，见 LICENSE。
//! 可以勾选的软件卡片：样子和在线下载页的一样，右上角是复选框，点卡片的任何地方都能勾选或取消。
//!
//! 整张卡片是一个控件：用复选框和文字拼的话，只有方框那一小块点得动。
use crate::item_icon::{Face, ItemIcon};
use fluent::app::draw;
use fluent::canvas::Canvas;
use fluent::controls::CheckBox;
use fluent::ext::Control;
use fluent::geom::Rect;
use fluent::prelude::*;
use fluent::ui::{Ctx, Host, Input};
use fluent::vis::V;

/// 与 `Ui::card` 的内边距、间距一致
const PAD: f32 = 16.0;
const GAP: f32 = 12.0;
const ICON: f32 = 40.0;
const CHECK: f32 = 20.0;

/// 卡片上的文字；空的不占地方
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PickText {
    pub name: String,
    /// 版本、大小、日期
    pub meta: String,
    pub description: String,
    /// 本机装着哪一版、安装时会怎样
    pub note: String,
}

pub struct PickCard {
    icon: ItemIcon,
    text: PickText,
    check: CheckBox,
    rect: Rect,
    flipped: bool,
    held: bool,
}

/// 上半部分（图标、名称、次要信息）和整张卡片的高度
struct Heights {
    name: f32,
    top: f32,
    total: f32,
}

impl PickCard {
    fn new() -> PickCard {
        PickCard {
            icon: ItemIcon::new(Face::Glyph('\u{E71D}')),
            text: PickText::default(),
            check: CheckBox::new("", false),
            rect: Rect::default(),
            flipped: false,
            held: false,
        }
    }

    /// 名称那一列的宽度
    fn middle(width: f32) -> f32 {
        (width - PAD * 2.0 - ICON - CHECK - GAP * 2.0).max(1.0)
    }

    fn heights(&self, cx: &Ctx, width: f32) -> Heights {
        let wrapped = |text: &str, room: f32, size: f32, weight: u16| {
            if text.is_empty() {
                0.0
            } else {
                draw::wrapped(None, cx, text, 0.0, 0.0, room, size, weight, 0).1
            }
        };
        let middle = Self::middle(width);
        let name = wrapped(&self.text.name, middle, 14.0, 600);
        let meta = wrapped(&self.text.meta, middle, 12.0, 400);
        let top = (name + if meta > 0.0 { 4.0 + meta } else { 0.0 }).max(ICON);
        let inner = (width - PAD * 2.0).max(1.0);
        let below: f32 = [
            wrapped(&self.text.description, inner, 14.0, 400),
            wrapped(&self.text.note, inner, 12.0, 400),
        ]
        .into_iter()
        .filter(|height| *height > 0.0)
        .map(|height| GAP + height)
        .sum();
        Heights {
            name,
            top,
            total: (PAD * 2.0 + top + below).ceil(),
        }
    }

    fn flip(&mut self) {
        self.check.toggle();
        self.flipped = true;
    }
}

impl Control for PickCard {
    fn measure(&mut self, cx: &Ctx) -> (f32, f32) {
        self.measure_w(cx, 320.0)
    }
    fn measure_w(&mut self, cx: &Ctx, avail: f32) -> (f32, f32) {
        let width = if avail.is_finite() { avail } else { 320.0 };
        (width, self.heights(cx, width).total)
    }
    fn wraps(&self) -> bool {
        true
    }
    fn rect(&self) -> Rect {
        self.rect
    }
    fn set_rect(&mut self, r: Rect) {
        self.rect = r;
    }
    fn paint(&mut self, cv: &mut Canvas, cx: &Ctx) {
        let r = self.rect;
        let (on, over, down) = (
            self.check.checked == Some(true),
            self.check.over,
            self.check.pressed,
        );
        let fill = match (down, over) {
            (true, _) => ("ControlFillColorTertiaryBrush", 0x4DF9_F9F9),
            (_, true) => ("ControlFillColorSecondaryBrush", 0x80F9_F9F9),
            _ => ("CardBackgroundFillColorDefaultBrush", 0xB3FF_FFFF),
        };
        draw::panel(
            cv,
            r,
            4.0,
            draw::col(cx, fill.0, fill.1),
            draw::col(cx, "CardStrokeColorDefaultBrush", 0x0F00_0000),
        );
        if on {
            // 选中的卡片描一圈强调色，和一键分区里选中的分区一样
            draw::ring(cv, draw::snap(r, cx.scale), 4.0, 1.0, draw::accent(cx));
        }
        let heights = self.heights(cx, r.w);
        self.icon
            .set_rect(Rect::new(r.x + PAD, r.y + PAD, ICON, ICON));
        self.icon.paint(cv, cx);
        let primary = draw::col(cx, "TextFillColorPrimaryBrush", 0xE400_0000);
        let secondary = draw::col(cx, "TextFillColorSecondaryBrush", 0x9E00_0000);
        let (x, middle) = (r.x + PAD + ICON + GAP, Self::middle(r.w));
        let y = r.y + PAD;
        draw::wrapped(
            Some(cv),
            cx,
            &self.text.name,
            x,
            y,
            middle,
            14.0,
            600,
            primary,
        );
        if !self.text.meta.is_empty() {
            let y = y + heights.name + 4.0;
            draw::wrapped(
                Some(cv),
                cx,
                &self.text.meta,
                x,
                y,
                middle,
                12.0,
                400,
                secondary,
            );
        }
        self.check.rect = Rect::new(r.right() - PAD - CHECK, r.y + PAD - 6.0, CHECK, 32.0);
        self.check.paint(cv, cx);
        let (left, inner) = (r.x + PAD, (r.w - PAD * 2.0).max(1.0));
        let mut y = y + heights.top;
        if !self.text.description.is_empty() {
            let text = &self.text.description;
            y += GAP;
            let (_, h) = draw::wrapped(Some(cv), cx, text, left, y, inner, 14.0, 400, secondary);
            y += h;
        }
        if !self.text.note.is_empty() {
            // 一行里的卡片一样高，说明贴着底边
            let text = &self.text.note;
            let h = draw::wrapped(None, cx, text, 0.0, 0.0, inner, 12.0, 400, 0).1;
            let y = (r.bottom() - PAD - h).max(y + GAP);
            draw::wrapped(Some(cv), cx, text, left, y, inner, 12.0, 400, secondary);
        }
        if self.check.focused && self.check.kbd {
            fluent::ui::paint_focus(cv, cx, r, [-2.0; 4], [4.0; 4]);
        }
    }
    fn vis(&self, v: &mut V, cx: &Ctx) {
        v.r(self.rect)
            .s(&self.text.name)
            .s(&self.text.meta)
            .s(&self.text.description)
            .s(&self.text.note)
            .b(self.check.checked == Some(true))
            .b(self.check.over)
            .b(self.check.pressed)
            .b(self.check.focused && self.check.kbd)
            .b(self.check.animating(cx.now));
        self.icon.vis(v, cx);
    }
    fn animating(&self, now: f64) -> bool {
        self.check.animating(now)
    }
    fn input(&mut self, e: &Input, _cx: &Ctx, _host: &Host) -> bool {
        match *e {
            Input::Move(x, y) => {
                self.check.over = self.rect.contains(x, y);
                self.check.pressed = self.held && self.check.over;
            }
            Input::Leave => {
                self.check.over = false;
                self.check.pressed = false;
            }
            Input::Down(x, y, _) => {
                self.held = self.rect.contains(x, y);
                self.check.over = self.held;
                self.check.pressed = self.held;
            }
            Input::Up(x, y) => {
                self.check.pressed = false;
                if std::mem::take(&mut self.held) && self.rect.contains(x, y) {
                    self.flip();
                    return true;
                }
            }
            Input::Key {
                vk: 0x0D | 0x20,
                down: true,
                ..
            } => {
                self.flip();
                return true;
            }
            _ => {}
        }
        false
    }
    fn focusable(&self) -> bool {
        true
    }
    fn set_focus(&mut self, focused: bool, kbd: bool, _now: f64) {
        self.check.focused = focused;
        self.check.kbd = kbd;
        if !focused {
            self.held = false;
            self.check.pressed = false;
        }
    }
}

/// 放一张卡片；刚点过时返回 true，勾选状态由调用的一方保存
#[track_caller]
pub fn pick_card(ui: &mut Ui, face: Face, text: &PickText, on: bool) -> bool {
    let mut flipped = false;
    ui.custom(PickCard::new, |card| {
        flipped = std::mem::take(&mut card.flipped);
        // 刚点过的，以用户点的为准；这一次构建以后外面的状态就跟上了
        if !flipped {
            card.check.checked = Some(on);
        }
        card.icon.set(face);
        if card.text != *text {
            card.text = text.clone();
        }
    })
    .fill()
    .align(Align::Stretch);
    flipped
}
