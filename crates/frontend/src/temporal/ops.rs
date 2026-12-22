use std::num::NonZeroU64;

use sqlws_ir::{CalendarUnit, TimeMap, TimeOp, TimeStep, Timestamp};

use super::rules::ZoneRules;
use super::steps::Step;
use super::units::Grid;

const CALENDAR_UNITS: [CalendarUnit; 6] = [
    CalendarUnit::Month,
    CalendarUnit::Quarter,
    CalendarUnit::Year,
    CalendarUnit::Decade,
    CalendarUnit::Century,
    CalendarUnit::Millennium,
];

/// The operations that compute `steps`, or `None` when a step follows the clock of a time zone
/// that still changes it every year.
pub(crate) fn time_ops(steps: &[Step]) -> Option<Vec<TimeOp>> {
    let ops: Option<Vec<_>> = steps.iter().map(Step::ops).collect();
    ops.map(|ops| ops.concat())
}

/// The operations that move an instant to a clock that agrees with the one of `zone` on every
/// unit that divides `stride` microseconds, or on every unit without a `stride`. `None` as for
/// [`time_ops`].
pub(crate) fn clock_ops(zone: &ZoneRules, stride: Option<i64>) -> Option<Vec<TimeOp>> {
    let shift = |offset: i64| stride.map_or(offset, |stride| offset.rem_euclid(stride));
    zone.map_instants(|offset| Some(TimeStep::AddMicros(shift(offset)))).map(unless_identity)
}

impl Step {
    /// An operation checks the range of its own result, so that step needs none.
    fn ops(&self) -> Option<Vec<TimeOp>> {
        let map = match self {
            Self::Midnight => return Some(vec![TimeOp::ToTimestamp]),
            Self::Day => return Some(vec![TimeOp::ToDate]),
            Self::CheckRange => return Some(Vec::new()),
            Self::LocalToInstant(zone) => {
                zone.map_local_times(|offset| Some(TimeStep::AddMicros(-offset)))?
            }
            Self::InstantToLocal(zone) => {
                zone.map_instants(|offset| Some(TimeStep::AddMicros(offset)))?
            }
            Self::AddMonths(months) => TimeStep::AddMonths(*months).into(),
            Self::AddMicros(micros) => TimeStep::AddMicros(*micros).into(),
            Self::Floor(grid) => grid.floor_step()?.into(),
            Self::FloorInZone { stride, zone } => zone.map_instants(|offset| {
                let origin = -offset.rem_euclid(*stride);
                Grid::Micros { stride: *stride, origin }.floor_step()
            })?,
        };
        Some(unless_identity(map))
    }
}

impl Grid {
    fn floor_step(self) -> Option<TimeStep> {
        match self {
            Self::Micros { stride, origin } => Some(TimeStep::Bin {
                stride: NonZeroU64::new(u64::try_from(stride).ok()?)?,
                origin: Timestamp::from_micros(origin)?,
            }),
            Self::Months { stride, .. } => {
                let mut units = CALENDAR_UNITS.into_iter();
                units.find(|unit| i64::from(unit.months()) == stride).map(TimeStep::Trunc)
            }
        }
    }
}

fn unless_identity(map: TimeMap) -> Vec<TimeOp> {
    let is_identity = map.later.is_empty()
        && match map.first {
            TimeStep::AddMicros(micros) => micros == 0,
            TimeStep::Bin { stride, .. } => stride == NonZeroU64::MIN,
            TimeStep::AddMonths(_) | TimeStep::Trunc(_) => false,
        };
    if is_identity { Vec::new() } else { vec![TimeOp::Map(map)] }
}
