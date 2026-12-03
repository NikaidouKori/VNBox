//! 游玩统计模态框的可视化板块：顶部双指标、全年热力图、严格对齐的双栏排行。

use chrono::{Datelike as _, NaiveDate};
use gpui::{Context, Div, FontWeight, Hsla, div, prelude::*, px};

use super::StatsModal;
use super::format::{format_kpi_playtime, format_short_hours, weekday_short_zh};
use crate::state::library::status_label;
use crate::ui::theme::Palette;
use crate::utils::format_playtime;
use vnbox_core::services::stats::{DeveloperRankItem, GameRankItem, HeatmapDay, StatsOverview};

/// 下方双栏（常玩制作社团 / 时长排行）统一的固定行高，确保左右两栏每行像素级对齐。
const RANK_ROW_HEIGHT: f32 = 58.;

/// 顶部双列核心指标（游玩时长 | 已通关作品），中间以细竖线分隔。
pub(super) fn render_kpi_strip(overview: &StatsOverview, p: &Palette) -> Div {
    let (play_val, play_unit) = format_kpi_playtime(overview.total_play_seconds);

    div()
        .flex()
        .items_stretch()
        .py_6()
        .child(
            kpi_column(p.apple_blue, "游玩时长", play_val, play_unit, p)
                .flex_1()
                .min_w_0()
                .pr_8(),
        )
        .child(div().w(px(1.)).my_1().bg(p.settings_divider))
        .child(
            kpi_column(
                p.success,
                "已通关作品",
                overview.finished_games.to_string(),
                "部",
                p,
            )
            .flex_1()
            .min_w_0()
            .pl_8(),
        )
}

fn kpi_column(
    dot_color: Hsla,
    label: &'static str,
    value: String,
    unit: &'static str,
    p: &Palette,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .child(div().size(px(6.)).rounded_full().bg(dot_color))
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(p.ink_secondary)
                        .child(label),
                ),
        )
        .child(
            div()
                .flex()
                .items_end()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(32.))
                        .line_height(px(32.))
                        .font_weight(FontWeight::BOLD)
                        .letter_spacing(-0.03)
                        .text_color(p.ink)
                        .child(value),
                )
                .child(
                    div()
                        .pb(px(3.))
                        .text_size(px(13.))
                        .line_height(px(14.))
                        .text_color(p.ink_secondary)
                        .child(unit),
                ),
        )
}

/// 全年游玩热力图（52 周 × 7 天，1月~12月，点击任意日期可查看当日详情）。
pub(super) fn render_heatmap_section(
    overview: &StatsOverview,
    selected_day: Option<NaiveDate>,
    p: &Palette,
    cx: &Context<StatsModal>,
) -> Div {
    let selected_info = selected_day.and_then(|d| overview.find_day(d));
    let header_right = match selected_info {
        Some(day) => format_day_detail(day),
        None => format!(
            "活跃 {} 天 · 最长连续 {} 天",
            overview.active_days_in_window, overview.longest_streak_days
        ),
    };

    let cell_size = 11.5;
    let cell_gap = 3.0;
    let month_row_h = 18.0;

    // 左侧星期列（一 / 三 / 五 / 日）
    let weekday_col = div()
        .flex()
        .flex_shrink_0()
        .flex_col()
        .gap(px(cell_gap))
        .pt(px(month_row_h + cell_gap))
        .pr(px(4.))
        .children(["一", "", "三", "", "五", "", "日"].into_iter().map(|lbl| {
            div()
                .h(px(cell_size))
                .flex()
                .items_center()
                .justify_end()
                .text_size(px(10.5))
                .text_color(p.ink_tertiary)
                .child(lbl)
        }));

    // 52 列周网格：月份标签绝对定位在每列顶部，避免文字宽度撑开格子间距
    let weeks_row = div()
        .flex()
        .flex_1()
        .justify_between()
        .gap(px(cell_gap))
        .children(overview.heatmap.iter().enumerate().map(|(w_ix, week)| {
            div()
                .flex()
                .flex_col()
                .gap(px(cell_gap))
                .child(
                    div()
                        .relative()
                        .h(px(month_row_h))
                        .w(px(cell_size))
                        .children(week.month_label.map(|m| format!("{m}月")).map(|label| {
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .whitespace_nowrap()
                                .text_size(px(11.))
                                .text_color(p.ink_tertiary)
                                .child(label)
                        })),
                )
                .children(week.days.iter().enumerate().map(|(d_ix, day)| {
                    let date = day.date;
                    let is_selected = selected_day == Some(date) && !day.is_future;
                    let bg = heatmap_cell_color(day.level, day.is_future, p);
                    let border_col = if is_selected {
                        p.ink
                    } else {
                        gpui::transparent_black()
                    };
                    let hover_border = p.apple_blue;
                    div()
                        .id(("stats-heat-cell", w_ix * 7 + d_ix))
                        .size(px(cell_size))
                        .rounded(px(3.))
                        .bg(bg)
                        .border_1()
                        .border_color(border_col)
                        .when(!day.is_future, |el| {
                            el.cursor_pointer()
                                .hover(move |s| s.border_color(hover_border))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_selected_day(date, cx);
                                }))
                        })
                }))
        }));

    let footer_left = selected_info
        .filter(|d| !d.games.is_empty())
        .map(|d| format!("当日游玩：{}", d.games.join("、")));

    let legend = div()
        .flex()
        .items_center()
        .justify_between()
        .pt(px(6.))
        .child(
            div()
                .text_size(px(11.5))
                .text_color(p.ink_tertiary)
                .children(footer_left),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(p.ink_tertiary)
                        .mr(px(2.))
                        .child("少"),
                )
                .children((0u8..=4).map(|lv| {
                    div()
                        .size(px(10.5))
                        .rounded(px(3.))
                        .bg(heatmap_cell_color(lv, false, p))
                }))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(p.ink_tertiary)
                        .ml(px(2.))
                        .child("多"),
                ),
        );

    div()
        .py_6()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.ink)
                        .child("游玩热力图"),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.5))
                        .text_color(p.apple_blue)
                        .child(header_right),
                ),
        )
        .child(
            div()
                .flex()
                .items_start()
                .gap(px(6.))
                .child(weekday_col)
                .child(weeks_row),
        )
        .child(legend)
}

fn heatmap_cell_color(level: u8, is_future: bool, p: &Palette) -> Hsla {
    if is_future {
        return p.recessed.opacity(0.35);
    }
    match level {
        0 => p.recessed,
        1 => p.apple_blue.opacity(if p.dark { 0.28 } else { 0.22 }),
        2 => p.apple_blue.opacity(if p.dark { 0.50 } else { 0.44 }),
        3 => p.apple_blue.opacity(if p.dark { 0.75 } else { 0.70 }),
        _ => p.apple_blue,
    }
}

fn format_day_detail(day: &HeatmapDay) -> String {
    let date_str = format!(
        "{}/{:02}/{:02} {}",
        day.date.year(),
        day.date.month(),
        day.date.day(),
        weekday_short_zh(day.date.weekday())
    );
    if day.seconds <= 0 {
        format!("{date_str} · 未游玩")
    } else if day.session_count > 0 {
        format!(
            "{date_str} · {}（{} 次）",
            format_playtime(day.seconds),
            day.session_count
        )
    } else {
        format!("{date_str} · {}", format_playtime(day.seconds))
    }
}

/// 下方双栏排行：左栏「常玩制作社团」 | 右栏「时长排行」，两栏标题与每一行严格对齐。
pub(super) fn render_rankings_section(
    overview: &StatsOverview,
    p: &Palette,
    cx: &Context<StatsModal>,
) -> Div {
    let left_col = render_developer_column(&overview.developer_ranking, p);
    let right_col = render_game_column(&overview.game_ranking, p, cx);

    div()
        .pt_6()
        .pb_2()
        .flex()
        .items_stretch()
        .child(left_col.flex_1().min_w_0().pr_8())
        .child(div().w(px(1.)).bg(p.settings_divider))
        .child(right_col.flex_1().min_w_0().pl_8())
}

fn column_title(text: &'static str, p: &Palette) -> Div {
    div()
        .h(px(28.))
        .mb_2()
        .flex()
        .items_center()
        .text_size(px(15.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.ink)
        .child(text)
}

fn empty_hint(text: &'static str, p: &Palette) -> Div {
    div()
        .h(px(RANK_ROW_HEIGHT))
        .flex()
        .items_center()
        .text_size(px(13.))
        .text_color(p.ink_tertiary)
        .child(text)
}

fn render_developer_column(items: &[DeveloperRankItem], p: &Palette) -> Div {
    let len = items.len();
    let list = if items.is_empty() {
        empty_hint("暂无会社时长记录", p).into_any_element()
    } else {
        div()
            .flex()
            .flex_col()
            .children(items.iter().enumerate().map(|(ix, item)| {
                let is_last = ix + 1 == len;
                rank_row_content(
                    item.developer.clone(),
                    format!("{}部", item.game_count),
                    format_short_hours(item.play_seconds),
                    !is_last,
                    p,
                )
            }))
            .into_any_element()
    };

    div()
        .flex()
        .flex_col()
        .child(column_title("常玩会社", p))
        .child(list)
}

fn render_game_column(items: &[GameRankItem], p: &Palette, cx: &Context<StatsModal>) -> Div {
    let len = items.len();
    let hover_bg = p.recessed;
    let list = if items.is_empty() {
        empty_hint("暂无游戏时长记录", p).into_any_element()
    } else {
        div()
            .flex()
            .flex_col()
            .children(items.iter().enumerate().map(|(ix, item)| {
                let is_last = ix + 1 == len;
                let game_id = item.id.clone();
                let subtitle = item
                    .developer
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| status_label(item.status).to_string());

                rank_row_content(
                    item.title.clone(),
                    subtitle,
                    format_short_hours(item.play_seconds),
                    !is_last,
                    p,
                )
                .id(("stats-game-rank", ix))
                .mx(px(-8.))
                .px(px(8.))
                .rounded(px(10.))
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_game(game_id.clone(), cx);
                }))
            }))
            .into_any_element()
    };

    div()
        .flex()
        .flex_col()
        .child(column_title("时长排行", p))
        .child(list)
}

/// 统一的排行行布局（固定高度 `RANK_ROW_HEIGHT`，保证左右两栏文字与底部分隔线像素级对齐）。
fn rank_row_content(
    title: String,
    subtitle: String,
    value: String,
    with_divider: bool,
    p: &Palette,
) -> Div {
    div()
        .h(px(RANK_ROW_HEIGHT))
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .when(with_divider, |el| {
            el.border_b_1().border_color(p.settings_divider)
        })
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .flex_col()
                .justify_center()
                .gap(px(3.))
                .child(
                    div()
                        .truncate()
                        .text_size(px(14.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.ink)
                        .child(title),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(p.ink_tertiary)
                        .child(subtitle),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.ink)
                .child(value),
        )
}
