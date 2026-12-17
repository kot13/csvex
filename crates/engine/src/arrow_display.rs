use arrow::array::{
    Array, Date32Array, TimestampMicrosecondArray, TimestampMillisecondArray,
    TimestampNanosecondArray, TimestampSecondArray,
};
use arrow::datatypes::{DataType, TimeUnit};
use arrow::util::display::{ArrayFormatter, FormatOptions};

/// Formats one Arrow cell without letting a single bad value fail the query.
///
/// `array_value_to_string` writes formatting errors into the returned string,
/// which then cannot be appended to a native temporal column. Using the
/// fallible formatter keeps those values out of the snapshot; an unformattable
/// cell becomes SQL NULL. Temporal infinities are formatted as DuckDB literals
/// so they remain valid values in their original temporal column.
pub(super) fn cell_to_string(array: &dyn Array, row: usize) -> Option<String> {
    if matches!(array.data_type(), DataType::Null) || array.is_null(row) {
        return None;
    }
    let options = FormatOptions::new().with_display_error(false);
    let result = ArrayFormatter::try_new(array, &options)
        .and_then(|formatter| formatter.value(row).try_to_string());
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            if let Some(infinity) = temporal_infinity(array, row) {
                return Some(infinity.to_string());
            }
            tracing::warn!(
                "could not format Arrow cell of type {}: {error}",
                array.data_type()
            );
            None
        }
    }
}

fn temporal_infinity(array: &dyn Array, row: usize) -> Option<&'static str> {
    match array.data_type() {
        DataType::Timestamp(TimeUnit::Second, _) => infinity(
            array
                .as_any()
                .downcast_ref::<TimestampSecondArray>()?
                .value(row),
        ),
        DataType::Timestamp(TimeUnit::Millisecond, _) => infinity(
            array
                .as_any()
                .downcast_ref::<TimestampMillisecondArray>()?
                .value(row),
        ),
        DataType::Timestamp(TimeUnit::Microsecond, _) => infinity(
            array
                .as_any()
                .downcast_ref::<TimestampMicrosecondArray>()?
                .value(row),
        ),
        DataType::Timestamp(TimeUnit::Nanosecond, _) => infinity(
            array
                .as_any()
                .downcast_ref::<TimestampNanosecondArray>()?
                .value(row),
        ),
        DataType::Date32 => {
            let value = array.as_any().downcast_ref::<Date32Array>()?.value(row);
            match value {
                i32::MAX => Some("infinity"),
                i32::MIN => Some("-infinity"),
                _ => None,
            }
        }
        _ => None,
    }
}

fn infinity(value: i64) -> Option<&'static str> {
    match value {
        i64::MAX => Some("infinity"),
        i64::MIN => Some("-infinity"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use arrow::array::TimestampMicrosecondArray;

    use super::*;

    const SPRING_BEFORE: i64 = 1_711_845_000_000_000;
    const SPRING_AFTER: i64 = 1_711_848_600_000_000;
    const FALL_BEFORE: i64 = 1_729_989_000_000_000;
    const FALL_AFTER: i64 = 1_729_992_600_000_000;

    fn formatted(timezone: Option<&str>, values: &[i64]) -> Vec<String> {
        let mut array = TimestampMicrosecondArray::from(values.to_vec());
        if let Some(timezone) = timezone {
            array = array.with_timezone(timezone);
        }
        (0..values.len())
            .map(|row| cell_to_string(&array, row).expect("format timestamp"))
            .collect()
    }

    #[test]
    fn formats_named_iana_timezones_across_dst_transitions() {
        let transitions = [SPRING_BEFORE, SPRING_AFTER, FALL_BEFORE, FALL_AFTER];
        assert_eq!(
            formatted(Some("UTC"), &transitions),
            [
                "2024-03-31T00:30:00Z",
                "2024-03-31T01:30:00Z",
                "2024-10-27T00:30:00Z",
                "2024-10-27T01:30:00Z",
            ]
        );
        assert_eq!(
            formatted(Some("Europe/Moscow"), &transitions),
            [
                "2024-03-31T03:30:00+03:00",
                "2024-03-31T04:30:00+03:00",
                "2024-10-27T03:30:00+03:00",
                "2024-10-27T04:30:00+03:00",
            ]
        );
        assert_eq!(
            formatted(Some("Europe/Berlin"), &transitions),
            [
                "2024-03-31T01:30:00+01:00",
                "2024-03-31T03:30:00+02:00",
                "2024-10-27T02:30:00+02:00",
                "2024-10-27T02:30:00+01:00",
            ]
        );
    }

    #[test]
    fn formats_fixed_utc_offsets_without_changing_them_for_dst() {
        let transitions = [SPRING_BEFORE, SPRING_AFTER, FALL_BEFORE, FALL_AFTER];
        assert_eq!(
            formatted(Some("+05:30"), &transitions),
            [
                "2024-03-31T06:00:00+05:30",
                "2024-03-31T07:00:00+05:30",
                "2024-10-27T06:00:00+05:30",
                "2024-10-27T07:00:00+05:30",
            ]
        );
        assert_eq!(
            formatted(Some("-08:00"), &transitions),
            [
                "2024-03-30T16:30:00-08:00",
                "2024-03-30T17:30:00-08:00",
                "2024-10-26T16:30:00-08:00",
                "2024-10-26T17:30:00-08:00",
            ]
        );
    }

    #[test]
    fn formatting_errors_become_null_but_infinities_stay_temporal() {
        let invalid = TimestampMicrosecondArray::from(vec![0]).with_timezone("Not/AZone");
        assert_eq!(cell_to_string(&invalid, 0), None);

        let timestamps =
            TimestampMicrosecondArray::from(vec![i64::MAX, i64::MIN, 0]).with_timezone("UTC");
        assert_eq!(
            (0..3)
                .map(|row| cell_to_string(&timestamps, row))
                .collect::<Vec<_>>(),
            [
                Some("infinity".to_string()),
                Some("-infinity".to_string()),
                Some("1970-01-01T00:00:00Z".to_string()),
            ]
        );

        let dates = Date32Array::from(vec![Some(i32::MAX), Some(i32::MIN), None, Some(0)]);
        assert_eq!(
            (0..4)
                .map(|row| cell_to_string(&dates, row))
                .collect::<Vec<_>>(),
            [
                Some("infinity".to_string()),
                Some("-infinity".to_string()),
                None,
                Some("1970-01-01".to_string()),
            ]
        );
    }
}
