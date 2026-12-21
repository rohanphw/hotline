//! Compact month grid. `on_change` moves the visible month. `on_select` gets
//! inclusive local Unix seconds for one civil day (TDLib int32 dates).

use std::rc::Rc;

use gpui::{AnyElement, Context, FontWeight, SharedString, div, prelude::*};

use super::widgets::tab_button;
use super::Hotline;
use crate::theme::{self, px};
use crate::util;

const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September",
    "October", "November", "December",
];
const WEEKDAYS: [&str; 7] = ["S", "M", "T", "W", "T", "F", "S"];

/// Month being shown. `id` keeps element ids distinct when two calendars are mounted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Calendar {
    pub(super) id: SharedString,
    pub(super) year: i32,
    /// 1 = January … 12 = December.
    pub(super) month: u8,
    /// Selected day in `month`, painted by the parent after `on_select`.
    pub(super) selected: Option<u8>,
}

impl Default for Calendar {
    fn default() -> Self {
        let (year, month, _) = today();
        Self { id: "calendar".into(), year, month, selected: None }
    }
}

impl Calendar {
    /// Month or year step that is still not after the current local month.
    /// `selected` is cleared; the parent owns which day the filter uses.
    pub(super) fn jump(&self, months: i32) -> Option<Self> {
        let (today_year, today_month, _) = today();
        let (year, month) = stepped_month(self.year, self.month, months, today_year, today_month)?;
        Some(Self { id: self.id.clone(), year, month, selected: None })
    }

    pub(super) fn render(
        &self,
        on_change: impl Fn(&mut Hotline, Calendar, &mut Context<Hotline>) + 'static,
        on_select: impl Fn(&mut Hotline, i32, i32, &mut Context<Hotline>) + 'static,
        cx: &mut Context<Hotline>,
    ) -> AnyElement {
        let on_change = Rc::new(on_change);
        let on_select = Rc::new(on_select);
        let (today_year, today_month, today_day) = today();
        let year = self.year;
        let month = self.month.clamp(1, 12);
        let days = days_in_month(year, month);
        let lead = if days == 0 { 0 } else { weekday(year, month, 1) };
        let title = month_title(year, month);

        let header = div().flex().items_center().gap_0().child(self.step(on_change.clone(), -12, "«", cx)).child(
            self.step(on_change.clone(), -1, "‹", cx),
        ).child(
            div()
                .flex_1()
                .min_w_0()
                .h(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        ).child(self.step(on_change.clone(), 1, "›", cx))
        .child(self.step(on_change, 12, "»", cx));

        let labels = div().flex().children(WEEKDAYS.iter().map(|label| {
            div()
                .w(px(30.))
                .h(px(16.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.))
                .text_color(theme::TEXT_FAINT)
                .child(SharedString::from(*label))
        }));

        let mut rows = Vec::with_capacity(6);
        for row in 0..6 {
            let mut cells = Vec::with_capacity(7);
            for col in 0..7 {
                let day_index = row * 7 + col - i32::from(lead) + 1;
                if day_index < 1 || day_index > i32::from(days) {
                    cells.push(div().size(px(30.)).into_any_element());
                    continue;
                }
                let day = day_index as u8;
                let future = is_after_day(year, month, day, today_year, today_month, today_day);
                cells.push(day_cell(
                    SharedString::from(format!("{}-{year}-{month}-{day}", self.id)),
                    day,
                    self.selected == Some(day),
                    year == today_year && month == today_month && day == today_day,
                    if future { None } else { day_bounds(year, month, day) },
                    on_select.clone(),
                    cx,
                ));
            }
            rows.push(div().flex().children(cells));
        }

        div().w(px(210.)).flex().flex_col().child(header).child(labels).children(rows).into_any_element()
    }

    fn step(
        &self,
        on_change: Rc<dyn Fn(&mut Hotline, Calendar, &mut Context<Hotline>)>,
        months: i32,
        label: &'static str,
        cx: &mut Context<Hotline>,
    ) -> AnyElement {
        let id = SharedString::from(format!("{}-step-{months}", self.id));
        let Some(next) = self.jump(months) else {
            return div()
                .size(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(14.))
                .text_color(theme::TEXT_FAINT)
                .opacity(0.35)
                .child(label)
                .into_any_element();
        };
        div()
            .id(id)
            .map(tab_button)
            .size(px(22.))
            .flex_none()
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_size(px(14.))
            .text_color(theme::TEXT_DIM)
            .hover(|s| s.bg(theme::hexa(0xffffff, 0.07)).text_color(theme::TEXT))
            .active(|s| s.bg(theme::hexa(0xffffff, 0.12)))
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| on_change(this, next.clone(), cx)))
            .into_any_element()
    }
}

fn day_cell(
    id: SharedString,
    day: u8,
    selected: bool,
    today: bool,
    range: Option<(i32, i32)>,
    on_select: Rc<dyn Fn(&mut Hotline, i32, i32, &mut Context<Hotline>)>,
    cx: &mut Context<Hotline>,
) -> AnyElement {
    let label = SharedString::from(day.to_string());
    let mut cell = div()
        .id(id)
        .size(px(30.))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.))
        .child(
            div()
                .size(px(26.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .when(selected, |s| s.bg(theme::ACCENT).text_color(gpui::white()).font_weight(FontWeight::SEMIBOLD))
                .when(!selected && today, |s| s.text_color(theme::ACCENT).font_weight(FontWeight::SEMIBOLD))
                .when(!selected && !today && range.is_some(), |s| s.text_color(theme::TEXT))
                .when(range.is_none(), |s| s.text_color(theme::TEXT_FAINT))
                .child(label),
        );
    if let Some((start, end)) = range {
        cell = cell.cursor_pointer().rounded_full().hover(|s| s.bg(theme::hexa(0xffffff, 0.07))).on_click(
            cx.listener(move |this, _, _, cx| on_select(this, start, end, cx)),
        );
    }
    cell.into_any_element()
}

fn month_title(year: i32, month: u8) -> SharedString {
    match MONTHS.get(month.wrapping_sub(1) as usize) {
        Some(name) => SharedString::from(format!("{name} {year}")),
        None => SharedString::from(format!("{year}")),
    }
}

fn today() -> (i32, u8, u8) {
    let t = util::local(util::now());
    (t.year, t.month as u8, t.day as u8)
}

/// Inclusive local Unix seconds for one civil day, or `None` when the day is
/// not real or either bound does not fit TDLib's int32 date.
pub(super) fn day_bounds(year: i32, month: u8, day: u8) -> Option<(i32, i32)> {
    if days_in_month(year, month) < day || day == 0 {
        return None;
    }
    let start = local_midnight(year, month, day)?;
    let (ny, nm, nd) = next_date(year, month, day)?;
    let end = local_midnight(ny, nm, nd)? - 1;
    if end < start {
        return None;
    }
    Some((i32::try_from(start).ok()?, i32::try_from(end).ok()?))
}

fn local_midnight(year: i32, month: u8, day: u8) -> Option<i64> {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = year - 1900;
    tm.tm_mon = i32::from(month) - 1;
    tm.tm_mday = i32::from(day);
    tm.tm_isdst = -1;
    let stamp = unsafe { libc::mktime(&mut tm) };
    let same = tm.tm_year == year - 1900
        && tm.tm_mon == i32::from(month) - 1
        && tm.tm_mday == i32::from(day)
        && tm.tm_hour == 0
        && tm.tm_min == 0
        && tm.tm_sec == 0;
    if !same {
        return None;
    }
    Some(stamp as i64)
}

fn next_date(year: i32, month: u8, day: u8) -> Option<(i32, u8, u8)> {
    let days = days_in_month(year, month);
    if day < days {
        return Some((year, month, day + 1));
    }
    if day != days {
        return None;
    }
    if month == 12 {
        year.checked_add(1).map(|year| (year, 1, 1))
    } else {
        Some((year, month + 1, 1))
    }
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn is_leap(year: i32) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// Sunday = 0, matching `libc` `tm_wday` and the column headers.
fn weekday(year: i32, month: u8, day: u8) -> u8 {
    let offsets = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = if month < 3 { year - 1 } else { year };
    let index = (month as usize).saturating_sub(1);
    let value = y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + offsets[index] + i32::from(day);
    value.rem_euclid(7) as u8
}

fn stepped_month(year: i32, month: u8, delta: i32, today_year: i32, today_month: u8) -> Option<(i32, u8)> {
    if !(1..=12).contains(&month) || !(1..=12).contains(&today_month) {
        return None;
    }
    let index = i64::from(year) * 12 + i64::from(month) - 1 + i64::from(delta);
    let today_index = i64::from(today_year) * 12 + i64::from(today_month) - 1;
    if index > today_index {
        return None;
    }
    let year = index.div_euclid(12);
    let month = (index.rem_euclid(12) + 1) as u8;
    if !(1..=9999).contains(&year) {
        return None;
    }
    Some((year as i32, month))
}

fn is_after_day(year: i32, month: u8, day: u8, ty: i32, tm: u8, td: u8) -> bool {
    (year, u32::from(month), u32::from(day)) > (ty, u32::from(tm), u32::from(td))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leap_days_and_month_lengths() {
        assert!(is_leap(2024));
        assert!(is_leap(2000));
        assert!(!is_leap(2023));
        assert!(!is_leap(1900));
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2023, 2), 28);
        assert_eq!(days_in_month(1900, 2), 28);
        assert_eq!(days_in_month(2000, 2), 29);
        let leap: u32 = (1..=12).map(|month| u32::from(days_in_month(2024, month))).sum();
        let common: u32 = (1..=12).map(|month| u32::from(days_in_month(2023, month))).sum();
        assert_eq!(leap, 366);
        assert_eq!(common, 365);
        assert!(day_bounds(2023, 2, 29).is_none());
        assert!(day_bounds(1900, 2, 29).is_none());
        assert!(day_bounds(2024, 2, 30).is_none());
    }

    #[test]
    fn month_and_year_jumps_stop_at_the_current_month() {
        assert_eq!(stepped_month(2026, 1, -1, 2026, 12), Some((2025, 12)));
        assert_eq!(stepped_month(2026, 12, 1, 2027, 1), Some((2027, 1)));
        assert_eq!(stepped_month(2025, 12, 12, 2026, 12), Some((2026, 12)));
        assert_eq!(stepped_month(2025, 6, 12, 2026, 12), Some((2026, 6)));
        assert_eq!(stepped_month(2026, 12, 1, 2026, 12), None);
        assert_eq!(stepped_month(2025, 12, 13, 2026, 12), None);
        assert_eq!(stepped_month(1, 1, -1, 2026, 12), None);
        assert_eq!(weekday(1970, 1, 1), 4);
        assert_eq!(weekday(2026, 12, 1), 2);
        assert_eq!(weekday(2026, 12, 21), 1);
    }

    #[test]
    fn future_days_and_inclusive_local_bounds() {
        assert!(is_after_day(2026, 12, 22, 2026, 12, 21));
        assert!(!is_after_day(2026, 12, 21, 2026, 12, 21));
        assert!(is_after_day(2027, 1, 1, 2026, 12, 21));
        assert!(!is_after_day(2025, 12, 31, 2026, 12, 21));

        let (start, end) = day_bounds(2024, 2, 29).unwrap();
        let opened = util::local(i64::from(start));
        let next = util::local(i64::from(end) + 1);
        assert_eq!((opened.year, opened.month, opened.day, opened.hour, opened.minute), (2024, 2, 29, 0, 0));
        assert_eq!((next.year, next.month, next.day, next.hour, next.minute), (2024, 3, 1, 0, 0));
        let (_, year_end) = day_bounds(2025, 12, 31).unwrap();
        let new_year = util::local(i64::from(year_end) + 1);
        assert_eq!((new_year.year, new_year.month, new_year.day), (2026, 1, 1));
        assert!(day_bounds(1800, 1, 1).is_none());
    }

    #[test]
    fn dst_days_stay_inside_the_civil_date() {
        assert_local_day(2026, 3, 8, 3, 9);
        assert_local_day(2026, 11, 1, 11, 2);
        if std::env::var("TZ").ok().as_deref() == Some("America/Los_Angeles") {
            assert_eq!(span(2026, 3, 8), 23 * 3600);
            assert_eq!(span(2026, 11, 1), 25 * 3600);
        }
    }

    fn assert_local_day(year: i32, month: u8, day: u8, next_month: u8, next_day: u8) {
        let (start, end) = day_bounds(year, month, day).unwrap();
        let opened = util::local(i64::from(start));
        let closed = util::local(i64::from(end));
        let next = util::local(i64::from(end) + 1);
        assert_eq!((opened.year, opened.month, opened.day, opened.hour, opened.minute), (year, u32::from(month), u32::from(day), 0, 0));
        assert_eq!((closed.year, closed.month, closed.day), (year, u32::from(month), u32::from(day)));
        assert_eq!((next.year, next.month, next.day, next.hour, next.minute), (year, u32::from(next_month), u32::from(next_day), 0, 0));
    }

    fn span(year: i32, month: u8, day: u8) -> i64 {
        let (start, end) = day_bounds(year, month, day).unwrap();
        i64::from(end) - i64::from(start) + 1
    }
}
