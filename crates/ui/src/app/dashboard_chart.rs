use csvx_service::{DashboardChartKind, DashboardPoint, DashboardSeriesData, DashboardWidget};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::chart::{BarChart, PieChart};
use gpui_kit::component::plot::scale::{Scale, ScalePoint};
use gpui_kit::component::plot::shape::{BarAlignment, Line};
use gpui_kit::component::plot::tooltip::{CrossLine, Dot, Tooltip};
use gpui_kit::component::plot::{
    AxisLabelSide, AxisText, Curve, Grid, Plot, PlotAxis, PlotElement, TooltipState,
};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::*;
use gpui_kit::*;
use rust_i18n::t;

fn format_value(value: f64) -> String {
    if value.abs() >= 1e9 || (value != 0. && value.abs() < 0.01) {
        format!("{value:.2e}")
    } else if value.fract() == 0. {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
    }
}

fn category_name(label: &str) -> SharedString {
    if label.is_empty() {
        t!("table.empty_text").to_string().into()
    } else {
        label.to_owned().into()
    }
}

pub(super) fn render_chart(
    id: String,
    widget: &DashboardWidget,
    points: &[DashboardPoint],
    series: Option<&DashboardSeriesData>,
    chart_width: f32,
    cx: &App,
) -> AnyElement {
    let colors = [
        cx.theme().chart_1,
        cx.theme().chart_2,
        cx.theme().chart_3,
        cx.theme().chart_4,
        cx.theme().chart_5,
    ];
    let title = widget.title.clone();
    let no_data = |cx: &App| {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(t!("dashboards.no_data").to_string())
            .into_any_element()
    };
    match widget.chart.kind {
        DashboardChartKind::Line | DashboardChartKind::StackedPercent => {
            let Some(data) = series.filter(|data| !data.points.is_empty()) else {
                return no_data(cx);
            };
            let stacked = widget.chart.kind == DashboardChartKind::StackedPercent;
            let mut colors = colors;
            if stacked {
                colors.swap(0, 2);
                colors.swap(1, 2);
            }
            let legend = legend(
                data.series
                    .iter()
                    .zip(colors)
                    .map(|(name, color)| (name.clone().into(), color)),
            );
            div()
                .size_full()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().flex_1().min_h_0().child(SeriesChart {
                    id: id.into(),
                    title: title.into(),
                    data: data.clone(),
                    colors,
                    stacked,
                }))
                .child(legend)
                .into_any_element()
        }
        DashboardChartKind::Pie => {
            let max = points.iter().map(|point| point.value).fold(0., f64::max);
            if max <= 0. {
                return no_data(cx);
            }
            let slices = points
                .iter()
                .filter(|point| point.value > 0.)
                .enumerate()
                .map(|(i, point)| {
                    let color = if i < colors.len() {
                        colors[i]
                    } else {
                        let mut color = colors[0];
                        color.h = (color.h + 0.618_034 * i as f32).fract();
                        color
                    };
                    (point.clone(), color)
                })
                .collect::<Vec<_>>();
            let legend = legend(
                slices
                    .iter()
                    .map(|(point, color)| (category_name(&point.label), *color)),
            );
            let pie = PieChart::new(slices)
                .id(id.clone())
                .accessibility_label(title)
                .value(move |(point, _)| (point.value / max) as f32)
                .color(|(_, color)| *color)
                .tooltip_name(|(point, _)| category_name(&point.full))
                .tooltip_value(|(point, _), _, share| {
                    format!("{} ({share:.1}%)", format_value(point.value)).into()
                });
            div()
                .size_full()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .w_full()
                                .aspect_square()
                                .max_h_full()
                                .min_h_0()
                                .child(pie),
                        ),
                )
                .child(
                    div()
                        .max_h(px(54.))
                        .overflow_y_scrollbar()
                        .id(format!("{id}-legend"))
                        .child(legend),
                )
                .into_any_element()
        }
        kind => {
            if points.is_empty() {
                return no_data(cx);
            }
            let horizontal = kind == DashboardChartKind::HorizontalBar;
            let alignment = if horizontal {
                BarAlignment::Left
            } else {
                BarAlignment::Bottom
            };
            let chart = BarChart::new(points.to_vec())
                .id(id.clone())
                .alignment(alignment)
                .band(|point| category_name(&point.label))
                .value(|point| point.value)
                .value_axis(true)
                .when(!horizontal, |chart| {
                    chart.tick_margin(vertical_tick_margin(points, chart_width))
                })
                .tooltip_title(|point| category_name(&point.full))
                .tooltip_value(|_, value| format_value(value).into())
                .accessibility_label(title);
            if horizontal && points.len() > 12 {
                div()
                    .size_full()
                    .overflow_y_scrollbar()
                    .id(format!("{id}-scroll"))
                    .child(
                        div()
                            .w_full()
                            .h(px(23. * points.len() as f32 + 28.))
                            .child(chart),
                    )
                    .into_any_element()
            } else {
                div().size_full().child(chart).into_any_element()
            }
        }
    }
}

/// Skips band labels when their text would overlap at the current chart width.
fn vertical_tick_margin(points: &[DashboardPoint], chart_width: f32) -> usize {
    let count = points.len();
    if count <= 1 {
        return 1;
    }
    let max_chars = points
        .iter()
        .map(|point| category_name(&point.label).chars().count())
        .max()
        .unwrap_or(1)
        .max(1);
    let label_width = max_chars as f32 * 7.0;
    let min_spacing = label_width + 16.0;
    let band_width = (chart_width / count as f32).max(1.0);
    ((min_spacing / band_width).ceil() as usize).clamp(1, count)
}

fn legend(entries: impl IntoIterator<Item = (SharedString, Hsla)>) -> Div {
    div()
        .flex()
        .flex_wrap()
        .gap_x_3()
        .gap_y_1()
        .children(entries.into_iter().map(|(label, color)| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .max_w_full()
                .min_w_0()
                .text_xs()
                .child(div().size(px(8.)).flex_shrink_0().rounded_full().bg(color))
                .child(div().truncate().child(label))
        }))
}

struct SeriesChart {
    id: ElementId,
    title: SharedString,
    data: DashboardSeriesData,
    colors: [Hsla; 5],
    stacked: bool,
}

struct SeriesScales {
    x: ScalePoint<usize>,
    bottom: f32,
    bar_width: f32,
    max_abs: f64,
    min: f64,
    max: f64,
}

impl SeriesScales {
    fn y(&self, value: f64) -> f32 {
        let fraction = (value / self.max_abs - self.min) / (self.max - self.min);
        self.bottom - fraction as f32 * (self.bottom - 8.)
    }
}

impl SeriesChart {
    fn scales(&self, bounds: Bounds<Pixels>) -> Option<SeriesScales> {
        let width = bounds.size.width.as_f32();
        let bottom = bounds.size.height.as_f32() - 24.;
        if width < 100. || bottom < 24. {
            return None;
        }
        let count = self.data.points.len();
        if self.stacked {
            let slot = (width - 72.) / count.max(1) as f32;
            return Some(SeriesScales {
                x: ScalePoint::new(0..count, [58. + slot / 2., width - 14. - slot / 2.]),
                bottom,
                bar_width: (0.72 * slot).min(60.),
                max_abs: 100.,
                min: 0.,
                max: 1.,
            });
        }
        let (min, max) = self
            .data
            .points
            .iter()
            .flat_map(|point| point.values.iter().flatten())
            .fold((0., 0.), |(min, max): (f64, f64), &value| {
                (min.min(value), max.max(value))
            });
        let max_abs = min.abs().max(max.abs());
        let (max_abs, min, max) = if max_abs > 0. {
            (max_abs, min / max_abs, max / max_abs)
        } else {
            (1., 0., 1.)
        };
        Some(SeriesScales {
            x: ScalePoint::new(0..count, [64., width - 25.]),
            bottom,
            bar_width: 0.,
            max_abs,
            min,
            max,
        })
    }

    fn paint_stack(&self, scale: &SeriesScales, bounds: Bounds<Pixels>, window: &mut Window) {
        for (index, item) in self.data.points.iter().enumerate() {
            let Some(x) = scale.x.tick_at(index) else {
                continue;
            };
            let mut sum = 0.;
            for (share, color) in percent_shares(&item.values).into_iter().zip(self.colors) {
                let Some(share) = share.filter(|&value| value > 0.) else {
                    continue;
                };
                let bottom = scale.y(sum);
                sum = (sum + share).min(100.);
                let top = scale.y(sum);
                let origin = bounds.origin + point(px(x - scale.bar_width / 2.), px(top));
                window.paint_quad(fill(
                    Bounds::new(origin, size(px(scale.bar_width), px(bottom - top))),
                    color,
                ));
            }
        }
    }
}

/// Divide by the largest segment before summing so finite input cannot overflow the total.
fn percent_shares(values: &[Option<f64>]) -> Vec<Option<f64>> {
    let max = values.iter().flatten().copied().fold(0., f64::max);
    if max == 0. {
        return vec![None; values.len()];
    }
    let total: f64 = values.iter().flatten().map(|value| value / max).sum();
    values
        .iter()
        .map(|value| value.map(|value| value / max / total * 100.))
        .collect()
}

impl IntoElement for SeriesChart {
    type Element = PlotElement<Self>;

    fn into_element(self) -> Self::Element {
        PlotElement::new(self)
    }
}

impl Plot for SeriesChart {
    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn accessibility_label(&self) -> Option<SharedString> {
        Some(self.title.clone())
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let Some(scale) = self.scales(bounds) else {
            return;
        };
        let theme = cx.theme();
        let ticks = (0..=4)
            .map(|index| {
                (scale.min + (scale.max - scale.min) * f64::from(index) / 4.)
                    .clamp(scale.min, scale.max)
                    * scale.max_abs
            })
            .collect::<Vec<_>>();
        let grid = Bounds::new(
            bounds.origin + point(px(58.), px(0.)),
            size(bounds.size.width - px(58.), px(scale.bottom)),
        );
        Grid::new()
            .y(ticks.iter().map(|&value| px(scale.y(value))))
            .stroke(theme.chart_grid)
            .paint(&grid, window);
        let count = self.data.points.len();
        let steps = ((bounds.size.width.as_f32() - 64.) / 70.).floor().max(1.) as usize;
        let stride = count.saturating_sub(1).div_ceil(steps).max(1);
        let x_labels = self
            .data
            .points
            .iter()
            .enumerate()
            .step_by(stride)
            .filter_map(|(index, point)| {
                let label = category_name(&point.label);
                let label = if label.chars().count() > 9 {
                    format!("{}…", label.chars().take(8).collect::<String>()).into()
                } else {
                    label
                };
                Some(
                    AxisText::new(label, px(scale.x.tick_at(index)?), theme.muted_foreground)
                        .align(TextAlign::Center),
                )
            });
        PlotAxis::new()
            .x(px(scale.bottom))
            .y(px(58.))
            .y_label_side(AxisLabelSide::Start)
            .x_label(x_labels)
            .y_label(ticks.into_iter().map(|value| {
                AxisText::new(
                    if self.stacked {
                        format!("{value:.0}%")
                    } else {
                        format_value(value)
                    },
                    px(scale.y(value)),
                    theme.muted_foreground,
                )
                .align(TextAlign::Right)
            }))
            .stroke(theme.border)
            .paint(&bounds, window, cx);
        if self.stacked {
            self.paint_stack(&scale, bounds, window);
            return;
        }
        for (index, &color) in self.colors.iter().take(self.data.series.len()).enumerate() {
            let samples = self
                .data
                .points
                .iter()
                .enumerate()
                .map(|(i, point)| {
                    Some((
                        scale.x.tick_at(i)?,
                        scale.y(point.values.get(index).copied().flatten()?),
                    ))
                })
                .collect::<Vec<_>>();
            for segment in samples
                .split(Option::is_none)
                .filter(|segment| !segment.is_empty())
            {
                let mut line = Line::new()
                    .data(segment.iter().flatten().copied())
                    .x(|&(x, _)| Some(x))
                    .y(|&(_, y)| Some(y))
                    .stroke(color)
                    .curve(Curve::Linear)
                    .stroke_width(px(2.));
                if segment.len() == 1 {
                    line = line.dot().dot_fill(color);
                }
                line.paint(&bounds, window);
            }
        }
    }

    fn tooltip_state(
        &self,
        position: Point<Pixels>,
        bounds: Bounds<Pixels>,
        _: &App,
    ) -> Option<TooltipState> {
        let scale = self.scales(bounds)?;
        if position.y.as_f32() > scale.bottom || position.x < px(58.) {
            return None;
        }
        let index = scale.x.nearest_index(position.x.as_f32());
        let x = px(scale.x.tick_at(index)?);
        if self.stacked {
            return Some(TooltipState::new(index, point(x, position.y), Vec::new()));
        }
        // Keep one dot slot per series so hover interpolation preserves the color mapping.
        let dots = self
            .data
            .points
            .get(index)?
            .values
            .iter()
            .map(|value| point(x, value.map_or(px(-10.), |value| px(scale.y(value)))))
            .collect();
        Some(TooltipState::new(index, point(x, position.y), dots))
    }

    fn tooltip(
        &self,
        state: &TooltipState,
        cursor: Point<Pixels>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let data = self.data.points.get(state.index)?;
        let scale = self.scales(bounds)?;
        let mut tooltip = Tooltip::new(cursor, bounds.size)
            .title(category_name(&data.full))
            .cross_line(CrossLine::new(state.cross_line).height(scale.bottom));
        let mut dots = Vec::new();
        let shares = if self.stacked {
            percent_shares(&data.values)
        } else {
            Vec::new()
        };
        for (index, (name, color)) in self.data.series.iter().zip(self.colors).enumerate() {
            let value = data.values.get(index).copied().flatten();
            if let Some(dot) = state.dots.get(index).filter(|_| value.is_some()) {
                dots.push(
                    Dot::new(*dot)
                        .size(px(7.))
                        .stroke(cx.theme().background)
                        .fill(color),
                );
            }
            let text = match (value, shares.get(index).copied().flatten()) {
                (Some(value), Some(share)) => format!("{} ({share:.1}%)", format_value(value)),
                (Some(value), None) => format_value(value),
                (None, _) => "—".to_owned(),
            };
            tooltip = tooltip.row(color, name.clone(), text);
        }
        Some(tooltip.dots(dots).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::{percent_shares, vertical_tick_margin};
    use csvx_service::DashboardPoint;

    #[test]
    fn stacked_shares_use_the_whole_column_and_keep_missing_values() {
        assert_eq!(
            percent_shares(&[Some(2.), Some(6.), None, Some(0.)]),
            [Some(25.), Some(75.), None, Some(0.)]
        );
        assert_eq!(percent_shares(&[Some(0.), None]), [None, None]);
        assert_eq!(
            percent_shares(&[Some(f64::MAX), Some(f64::MAX)]),
            [Some(50.), Some(50.)]
        );
    }

    fn point(label: &str) -> DashboardPoint {
        DashboardPoint {
            label: label.into(),
            full: label.into(),
            value: 1.,
        }
    }

    #[test]
    fn vertical_labels_skip_enough_bands_to_avoid_overlap() {
        let long = vec![point("abcdefghijklmnopqrstuvwx"); 100];
        let margin = vertical_tick_margin(&long, 480.0);
        assert!(margin > 1);
        let spacing = margin as f32 * (480.0 / long.len() as f32);
        assert!(
            spacing >= 24.0 * 7.0 + 16.0,
            "labels keep their full width between ticks"
        );

        let short = vec![point("Mon"); 100];
        assert!(vertical_tick_margin(&short, 480.0) < margin);

        let wide = vertical_tick_margin(&long, 960.0);
        assert!(wide < margin, "a wider card shows more labels");
        assert_eq!(vertical_tick_margin(&long[..1], 480.0), 1);
    }
}
