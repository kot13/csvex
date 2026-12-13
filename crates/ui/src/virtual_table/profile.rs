//! Dataset details backed by `SUMMARIZE` and per-column detail queries.

use csvx_service::{ColumnDetail, ColumnProfile, DatasetProfile, ServiceError};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use rust_i18n::t;

use super::VirtualTable;

#[derive(Default)]
pub(super) struct ProfileState {
    pub loading: bool,
    pub error: Option<String>,
    pub profile: Option<DatasetProfile>,
    pub selected: Option<String>,
    pub detail_loading: bool,
    pub detail: Option<ColumnDetail>,
    pub detail_error: Option<String>,
}

impl VirtualTable {
    pub(super) fn load_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile.loading {
            return;
        }
        let service = self.service.clone();
        let table = self.table_name.clone();
        self.profile.loading = true;
        self.profile.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = service.profile_dataset(&table).await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.profile.loading = false;
                match result {
                    Ok(profile) => {
                        this.profile.profile = Some(profile);
                        this.profile.detail = None;
                        this.profile.selected = None;
                        this.profile.detail_error = None;
                    }
                    Err(ServiceError::Engine(csvx_engine::EngineError::Cancelled)) => {}
                    Err(error) => this.profile.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn select_profile_column(
        &mut self,
        column: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.profile.selected = Some(column.clone());
        self.profile.detail = None;
        self.profile.detail_error = None;
        self.profile.detail_loading = true;
        let service = self.service.clone();
        let table = self.table_name.clone();
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = service.profile_column(&table, &column).await;
            let _ = this.update_in(cx, |this, _, cx| {
                if this.profile.selected.as_deref() != Some(column.as_str()) {
                    return;
                }
                this.profile.detail_loading = false;
                match result {
                    Ok(detail) => this.profile.detail = Some(detail),
                    Err(ServiceError::Engine(csvx_engine::EngineError::Cancelled)) => {}
                    Err(error) => this.profile.detail_error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_profile(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let border = theme.border;
        let muted = theme.muted_foreground;
        let danger = theme.danger;
        let primary = theme.primary;
        let profile = self.profile.profile.as_ref();
        let narrow = window.viewport_size().width < px(680.);
        let (rows, sums, filtered) = {
            let shared = self.shared.lock().expect("grid state");
            let filtered = !shared.query.filters.is_empty() || !shared.query.search.is_empty();
            (shared.total_rows, shared.stats.sums.clone(), filtered)
        };

        let header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t!("profile.scope").to_string()),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child(t!("table.row_count", count = format_number(rows)).to_string()),
            )
            .when_some(profile, |this, profile| {
                this.child(
                    div().text_sm().text_color(muted).child(
                        t!(
                            "table.columns_count",
                            count = format_number(profile.columns.len() as u64)
                        )
                        .to_string(),
                    ),
                )
            })
            .child(div().flex_1())
            .when(self.profile.loading, |this| {
                let service = self.service.clone();
                this.child(
                    Button::new("profile-cancel")
                        .small()
                        .outline()
                        .label(t!("app.cancel").to_string())
                        .on_click(move |_, _, _| service.engine().cancel()),
                )
            })
            .child(
                Button::new("profile-refresh")
                    .small()
                    .ghost()
                    .icon(IconName::RefreshCw)
                    .accessibility_label(t!("profile.refresh").to_string())
                    .tooltip(t!("profile.refresh").to_string())
                    .disabled(self.profile.loading)
                    .on_click(cx.listener(|this, _, window, cx| this.load_profile(window, cx))),
            );

        let mut panel = div()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .gap_3()
            .px_4()
            .py_3()
            .child(header);

        let totals = sums
            .into_iter()
            .filter_map(|sum| {
                Some(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .text_sm()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(muted)
                                .child(format!("Σ {}", sum.column)),
                        )
                        .child(div().child(sum.value?)),
                )
            })
            .collect::<Vec<_>>();
        if !totals.is_empty() {
            let label = if filtered {
                t!("profile.filtered_totals")
            } else {
                t!("profile.totals")
            };
            panel = panel.child(
                div()
                    .id("details-totals")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .h_auto()
                    .max_h(px(144.))
                    .pb_2()
                    .border_b_1()
                    .border_color(border)
                    .overflow_y_scrollbar()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(label.to_string()),
                    )
                    .child(div().flex().flex_wrap().gap_3().children(totals)),
            );
        }
        if let Some(error) = &self.profile.error {
            panel = panel.child(div().text_xs().text_color(danger).child(error.clone()));
        }
        if self.profile.loading {
            return panel.child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(muted)
                    .child(t!("profile.loading").to_string()),
            );
        }
        let Some(profile) = profile else {
            return panel;
        };

        let mut columns = div()
            .id("profile-columns")
            .flex_shrink_0()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_1()
            .pr_2()
            .when(narrow, |this| {
                this.w_full().h_auto().max_h(px(180.)).border_b_1()
            })
            .when(!narrow, |this| this.w(px(275.)).border_r_1())
            .overflow_y_scrollbar()
            .border_color(border);
        for (index, column) in profile.columns.iter().enumerate() {
            let selected = self.profile.selected.as_deref() == Some(column.name.as_str());
            let name = column.name.clone();
            let missing = t!(
                "profile.missing_percentage",
                percent = format_percentage(column.null_percentage)
            )
            .to_string();
            let schema = format!(
                "{} · {}",
                column.duck_type,
                t!(
                    "profile.unique_short",
                    count = option_number(column.approx_unique)
                )
            );
            columns = columns.child(
                Button::new(("profile-column", index))
                    .ghost()
                    .selected(selected)
                    .accessibility_label(format!("{name}, {schema}, {missing}"))
                    .h_auto()
                    .w_full()
                    .justify_start()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_profile_column(name.clone(), window, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .w_full()
                            .py_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .child(column.name.clone()),
                                    )
                                    .child(div().text_xs().text_color(muted).child(missing)),
                            )
                            .child(div().text_xs().text_color(muted).truncate().child(schema)),
                    ),
            );
        }

        panel.child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .gap_3()
                .when(narrow, |this| this.flex_col())
                .child(columns)
                .child(
                    div()
                        .id("profile-column-detail")
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .pr_3()
                        .overflow_y_scrollbar()
                        .child(self.render_profile_detail(profile, primary, muted, border, danger)),
                ),
        )
    }

    fn render_profile_detail(
        &self,
        profile: &DatasetProfile,
        primary: Hsla,
        muted: Hsla,
        border: Hsla,
        danger: Hsla,
    ) -> AnyElement {
        let Some(column) = profile
            .columns
            .iter()
            .find(|column| self.profile.selected.as_deref() == Some(column.name.as_str()))
        else {
            return div()
                .text_sm()
                .text_color(muted)
                .child(t!("profile.select_column").to_string())
                .into_any_element();
        };
        if self.profile.detail_loading {
            return div()
                .text_sm()
                .text_color(muted)
                .child(t!("profile.loading_column").to_string())
                .into_any_element();
        }
        let mut content = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(column.name.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(column.duck_type.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_3()
                    .children(profile_stats(column, muted)),
            );
        if let Some(error) = &self.profile.detail_error {
            content = content.child(div().text_xs().text_color(danger).child(error.clone()));
        }
        let Some(detail) = &self.profile.detail else {
            return content.into_any_element();
        };
        content = content.child(
            div().text_xs().text_color(muted).child(
                t!(
                    "profile.exact_counts",
                    rows = format_number(detail.rows),
                    nulls = format_number(detail.nulls),
                )
                .to_string(),
            ),
        );
        if !detail.top_values.is_empty() {
            let max = detail
                .top_values
                .iter()
                .map(|value| value.count)
                .max()
                .unwrap_or(1)
                .max(1);
            content = content.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(muted)
                            .child(t!("profile.top_values").to_string()),
                    )
                    .children(detail.top_values.iter().map(|value| {
                        let label = match value.value.as_deref() {
                            Some("") => t!("table.empty_text").to_string(),
                            Some(text) => text.to_string(),
                            None => "NULL".to_string(),
                        };
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .text_xs()
                                    .child(div().flex_1().min_w_0().truncate().child(label))
                                    .child(
                                        div().text_color(muted).child(format_number(value.count)),
                                    ),
                            )
                            .child(
                                div().h(px(4.)).w_full().rounded_full().bg(border).child(
                                    div()
                                        .h_full()
                                        .rounded_full()
                                        .bg(primary)
                                        .w(relative(value.count as f32 / max as f32)),
                                ),
                            )
                    })),
            );
        }
        if csvx_engine::sql::numeric_type(&column.duck_type) {
            content = content.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(muted)
                            .child(t!("profile.histogram").to_string()),
                    )
                    .when(detail.histogram.is_empty(), |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child(t!("profile.no_histogram").to_string()),
                        )
                    })
                    .children(detail.histogram.iter().map(|bin| {
                        let max = detail
                            .histogram
                            .iter()
                            .map(|bin| bin.count)
                            .max()
                            .unwrap_or(1)
                            .max(1);
                        let label = if bin.lower == bin.upper {
                            format_compact(bin.lower)
                        } else {
                            format!(
                                "{} – {}",
                                format_compact(bin.lower),
                                format_compact(bin.upper)
                            )
                        };
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .child(
                                div()
                                    .w(px(110.))
                                    .flex_shrink_0()
                                    .text_color(muted)
                                    .truncate()
                                    .child(label),
                            )
                            .child(
                                div().h(px(6.)).flex_1().rounded_full().bg(border).child(
                                    div()
                                        .h_full()
                                        .rounded_full()
                                        .bg(primary)
                                        .w(relative(bin.count as f32 / max as f32)),
                                ),
                            )
                            .child(
                                div()
                                    .w(px(52.))
                                    .text_right()
                                    .child(format_number(bin.count)),
                            )
                    })),
            );
            if let Some(error) = &detail.histogram_error {
                content = content.child(div().text_xs().text_color(danger).child(error.clone()));
            }
        }
        content.into_any_element()
    }
}

fn profile_stats(column: &ColumnProfile, muted: Hsla) -> Vec<Div> {
    let mut stats = Vec::new();
    stats.push(stat_row(
        "profile.distinct",
        option_number(column.approx_unique),
        muted,
    ));
    for (label, value) in [
        ("profile.min", column.min.clone()),
        ("profile.max", column.max.clone()),
        ("profile.avg", column.avg.clone()),
        ("profile.std", column.std.clone()),
    ] {
        if let Some(value) = value {
            stats.push(stat_row(label, value, muted));
        }
    }
    let quartiles = [column.q25.clone(), column.q50.clone(), column.q75.clone()];
    if quartiles.iter().any(Option::is_some) {
        stats.push(stat_row(
            "profile.quartiles",
            quartiles
                .into_iter()
                .map(|value| value.unwrap_or_else(|| "…".into()))
                .collect::<Vec<_>>()
                .join(" · "),
            muted,
        ));
    }
    stats
}

fn stat_row(label: &'static str, value: String, muted: Hsla) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .min_w(px(96.))
        .max_w(px(220.))
        .child(
            div()
                .text_xs()
                .text_color(muted)
                .child(t!(label).to_string()),
        )
        .child(div().text_sm().truncate().child(value))
}

fn option_number(value: Option<u64>) -> String {
    value.map_or_else(|| "—".to_string(), format_number)
}

fn format_percentage(value: f64) -> String {
    if value == 0.0 {
        "0".to_string()
    } else if value < 1.0 {
        format!("{value:.2}")
    } else {
        format!("{value:.1}")
    }
}

fn format_compact(value: f64) -> String {
    if value.abs() >= 1e6 || (value != 0.0 && value.abs() < 0.01) {
        format!("{value:.2e}")
    } else if value.fract() == 0.0 && value.abs() < 1e12 {
        format!("{}", value as i64)
    } else {
        let text = format!("{value:.3}");
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn format_number(value: u64) -> String {
    let text = value.to_string();
    let mut out = String::new();
    for (index, ch) in text.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

#[cfg(test)]
mod tests {
    use super::{format_compact, format_percentage, option_number};

    #[test]
    fn percentages_read_naturally() {
        assert_eq!(format_percentage(0.0), "0");
        assert_eq!(format_percentage(0.25), "0.25");
        assert_eq!(format_percentage(33.333), "33.3");
    }

    #[test]
    fn compact_numbers_trim_trailing_zeros() {
        assert_eq!(format_compact(10.0), "10");
        assert_eq!(format_compact(1.5), "1.5");
        assert_eq!(format_compact(0.0001), "1.00e-4");
        assert_eq!(format_compact(2_500_000.0), "2.50e6");
    }

    #[test]
    fn empty_options_render_a_dash() {
        assert_eq!(option_number(None), "—");
        assert_eq!(option_number(Some(1234)), "1 234");
    }
}
