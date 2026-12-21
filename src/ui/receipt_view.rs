//! Receipt row inside the message context menu.

use super::{
    Hotline,
    native_menu::Item,
    widgets::{avatar, ic, icon},
};
use crate::theme;
use crate::theme::px;
use gpui::{AnyElement, Context, FontWeight, SharedString, div, prelude::*};

impl Hotline {
    fn receipt_paths(&self, photos: &[i32]) -> Vec<String> {
        photos.iter().filter_map(|id| self.store.file_path_if_ready(*id).map(|path| path.to_string())).collect()
    }

    pub(super) fn receipt_item(&self, id: i64) -> Option<Item> {
        let summary = self.receipt_summary(id)?;
        let stack = self.receipt_paths(&summary.photos);
        let rows = summary.lines.into_iter().map(|line| {
            let mut row = Item::new("receipt", line.name, if line.photo.is_some() { "" } else { line.symbol }).subtitle(line.detail);
            if let Some(photo) = line.photo.and_then(|file| self.store.file_path_if_ready(file)) {
                row = row.photo(photo.to_string());
            } else if let Some(emoji) = line.emoji {
                row = row.emoji(emoji);
            }
            row
        }).collect::<Vec<_>>();
        let mut rows = rows;
        if summary.more {
            rows.push(Item::new("receipt-more", "More reactions", "ellipsis.circle"));
        }
        let mut item = Item::new("", summary.title, summary.symbol).submenu(rows);
        if !stack.is_empty() {
            item = item.stack(stack);
        }
        Some(item)
    }

    pub(super) fn receipt_disclosure(&self, id: i64, cx: &mut Context<Self>) -> Option<AnyElement> {
        let summary = self.receipt_summary(id)?;
        let open = self.receipts.detail && self.receipts.id == id;
        let paths = summary.photos.clone();
        let mut row = div()
            .id("receipt-menu")
            .h(px(34.))
            .px(px(10.))
            .gap(px(8.))
            .rounded(px(theme::RADIUS_MENU_ITEM))
            .flex()
            .items_center()
            .cursor_pointer()
            .hover(|s| s.bg(theme::hexa(0xffffff, 0.08)))
            .active(|s| s.bg(theme::hexa(0xffffff, 0.13)))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.receipts.id == id {
                    this.receipts.detail = !this.receipts.detail;
                    cx.notify();
                }
            }));
        let mark = summary.lines.iter().find_map(|line| line.emoji.clone());
        if paths.is_empty() {
            row = match mark {
                Some(emoji) => row.child(div().w(px(16.)).child(emoji)),
                None => row.child(icon(if summary.symbol == "checkmark.circle" { ic::CHECKS } else { ic::CHECK }, 16., theme::TEXT_DIM)),
            };
        } else {
            let width = 16. + (paths.len().min(3).saturating_sub(1) as f32) * 10.;
            row = row.child(div().w(px(width)).h(px(16.)).relative().children(paths.iter().take(3).enumerate().map(|(index, file)| {
                avatar(&self.store, Some(*file), 0, "", 16.).absolute().left(px(index as f32 * 10.))
            })));
        }
        row = row.child(div().flex_1().truncate().child(summary.title.clone())).child(icon(
            if open { ic::CHEVRON_DOWN } else { ic::CHEVRON_RIGHT },
            12.,
            theme::TEXT_DIM,
        ));
        let mut block = div().flex().flex_col().child(row);
        if open {
            block = block.children(summary.lines.iter().map(|line| {
                let (photo, _) = match line.photo {
                    Some(_) => (line.photo, 0),
                    None => (None, 0),
                };
                div()
                    .px(px(10.))
                    .py(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(avatar(&self.store, photo, 0, &line.name, 22.))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(div().truncate().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(line.name.clone()))
                            .when(!line.detail.is_empty(), |col| {
                                col.child(div().truncate().text_size(px(11.)).text_color(theme::TEXT_DIM).child(line.detail.clone()))
                            }),
                    )
                    .children(line.emoji.as_ref().map(|emoji| div().text_size(px(14.)).child(SharedString::from(emoji.clone()))))
            }));
            if summary.more {
                block = block.child(
                    div()
                        .id("receipt-more")
                        .px(px(10.))
                        .h(px(28.))
                        .flex()
                        .items_center()
                        .text_size(px(12.))
                        .text_color(theme::LINK)
                        .cursor_pointer()
                        .child("More reactions")
                        .on_click(cx.listener(|this, _, _, cx| this.load_more_receipts(cx))),
                );
            }
        }
        Some(block.into_any_element())
    }
}
