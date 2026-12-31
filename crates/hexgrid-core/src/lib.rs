//! Arrow kernels. Grid IDs are unsigned 64-bit integers throughout.
mod fill;
mod projection;
use arrow_array::{
    Array, Float64Array, LargeListArray, UInt64Array,
    builder::{LargeListBuilder, UInt64Builder},
};
pub use fill::{Mode, parse_polygon};
pub use geo::Polygon;
use h3o::{CellIndex, LatLng, Resolution};
use s2::{cellid::CellID, cellunion::CellUnion};
use std::collections::{HashMap, HashSet};

pub type Result<T> = std::result::Result<T, &'static str>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grid {
    H3,
    S2,
}

fn h3(x: u64) -> Result<CellIndex> {
    CellIndex::try_from(x).map_err(|_| "invalid H3 cell")
}
fn s2id(x: u64) -> Result<CellID> {
    if x != 1 << 63 && CellID(x).is_valid() {
        Ok(CellID(x))
    } else {
        Err("invalid S2 cell")
    }
}
fn resolution(level: u8) -> Result<Resolution> {
    Resolution::try_from(level).map_err(|_| "H3 resolution must be 0..15")
}
impl Grid {
    pub fn check(self, level: u8) -> Result<()> {
        match self {
            Self::H3 => resolution(level).map(drop),
            Self::S2 if level > 30 => Err("S2 level must be 0..30"),
            _ => Ok(()),
        }
    }
    /// Invalid coordinates and null inputs become null cells.
    pub fn index(self, level: u8, lat: &Float64Array, lon: &Float64Array) -> Result<UInt64Array> {
        self.check(level)?;
        if lat.len() != lon.len() {
            return Err("coordinate length mismatch");
        }
        if lat.null_count() == 0 && lon.null_count() == 0 {
            let pairs = lat.values().iter().zip(lon.values().iter());
            if pairs
                .clone()
                .all(|(&a, &b)| a.abs() <= 90. && b.abs() <= 180.)
            {
                let values: Vec<u64> = match self {
                    Self::S2 => pairs
                        .map(|(&a, &b)| projection::index(a, b, level))
                        .collect(),
                    Self::H3 => {
                        let res = resolution(level)?;
                        pairs
                            .map(|(&a, &b)| LatLng::new(a, b).unwrap().to_cell(res).into())
                            .collect()
                    }
                };
                return Ok(values.into());
            }
        }
        let mut out = UInt64Builder::with_capacity(lat.len());
        let res = resolution(level).ok();
        for i in 0..lat.len() {
            let (a, b) = (lat.value(i), lon.value(i));
            if !(a.abs() <= 90. && b.abs() <= 180.) || lat.is_null(i) || lon.is_null(i) {
                out.append_null();
                continue;
            }
            out.append_value(match self {
                Self::H3 => LatLng::new(a, b).unwrap().to_cell(res.unwrap()).into(),
                Self::S2 => projection::index(a, b, level),
            });
        }
        Ok(out.finish())
    }
    pub fn parent(self, id: u64, level: u8) -> Result<u64> {
        self.check(level)?;
        match self {
            Self::H3 => h3(id)?
                .parent(resolution(level)?)
                .map(u64::from)
                .ok_or("parent finer than input"),
            Self::S2 => {
                let c = s2id(id)?;
                if c.level() < level.into() {
                    return Err("parent finer than input");
                }
                Ok(c.parent(level.into()).0)
            }
        }
    }
    pub fn parents(self, ids: &UInt64Array, level: u8) -> Result<UInt64Array> {
        self.check(level)?;
        let mut out = UInt64Builder::with_capacity(ids.len());
        for x in ids {
            out.append_option(x.map(|v| self.parent(v, level)).transpose()?);
        }
        Ok(out.finish())
    }
    /// A null row produces a null list. Limit applies to the entire batch.
    pub fn expand(self, ids: &UInt64Array, op: Expansion, limit: usize) -> Result<LargeListArray> {
        let mut out = LargeListBuilder::new(UInt64Builder::new());
        let mut left = limit;
        let over = "expansion exceeds limit";
        if let Expansion::Children(l) = op {
            self.check(l)?
        }
        for x in ids {
            if let Some(id) = x {
                match (self, op) {
                    (Self::H3, Expansion::Children(l)) => {
                        let c = h3(id)?;
                        let r = resolution(l)?;
                        if c.resolution() > r {
                            return Err("child coarser than input");
                        }
                        left = left.checked_sub(c.children_count(r) as usize).ok_or(over)?;
                        for v in c.children(r) {
                            out.values().append_value(u64::from(v))
                        }
                    }
                    (Self::S2, Expansion::Children(l)) => {
                        let c = s2id(id)?;
                        let d = u64::from(l)
                            .checked_sub(c.level())
                            .ok_or("child coarser than input")?;
                        left = left
                            .checked_sub(1usize.checked_shl((2 * d) as u32).ok_or(over)?)
                            .ok_or(over)?;
                        for v in c.child_iter_at_level(l.into()) {
                            out.values().append_value(v.0)
                        }
                    }
                    (Self::H3, Expansion::Disk(k)) => {
                        let c = h3(id)?;
                        if h3o::max_grid_disk_size(k) > left as u64 {
                            return Err(over);
                        }
                        let disk: Vec<_> = c.grid_disk(k);
                        left -= disk.len();
                        for v in disk {
                            out.values().append_value(u64::from(v))
                        }
                    }
                    (Self::S2, Expansion::Disk(k)) => {
                        let c = s2id(id)?;
                        let mut seen = HashSet::from([c]);
                        let mut queue = vec![c];
                        let mut start = 0;
                        for _ in 0..k {
                            let end = queue.len();
                            if start == end {
                                break;
                            }
                            for i in start..end {
                                for n in queue[i].edge_neighbors() {
                                    if seen.insert(n) {
                                        queue.push(n);
                                        if queue.len() > left {
                                            return Err(over);
                                        }
                                    }
                                }
                            }
                            start = end;
                        }
                        left = left.checked_sub(queue.len()).ok_or(over)?;
                        for v in queue {
                            out.values().append_value(v.0)
                        }
                    }
                }
            }
            out.append(x.is_some())
        }
        Ok(out.finish())
    }
    pub fn compact(self, ids: &UInt64Array) -> Result<UInt64Array> {
        let mut vals: Vec<u64> = match self {
            Self::H3 => {
                let mut cells = ids.iter().flatten().map(h3).collect::<Result<Vec<_>>>()?;
                cells.sort_unstable();
                cells.dedup();
                CellIndex::compact(&mut cells).map_err(|_| "H3 compaction needs one resolution")?;
                cells.into_iter().map(u64::from).collect()
            }
            Self::S2 => {
                let mut u = CellUnion(ids.iter().flatten().map(s2id).collect::<Result<_>>()?);
                u.normalize();
                u.0.into_iter().map(|v| v.0).collect()
            }
        };
        vals.sort_unstable();
        Ok(vals.into())
    }
}
#[derive(Clone, Copy)]
pub enum Expansion {
    Disk(u32),
    Children(u8),
}

/// Streaming aggregation. Discard the accumulator after an error.
pub struct Rollup {
    grid: Grid,
    level: u8,
    groups: HashMap<u64, (u64, f64, f64)>,
}
impl Rollup {
    pub fn new(grid: Grid, level: u8) -> Result<Self> {
        grid.check(level)?;
        Ok(Self {
            grid,
            level,
            groups: HashMap::new(),
        })
    }
    pub fn update(&mut self, ids: &UInt64Array, weights: Option<&Float64Array>) -> Result<()> {
        if weights.is_some_and(|a| a.len() != ids.len()) {
            return Err("weight length mismatch");
        }
        for (i, id) in ids.iter().enumerate() {
            let Some(id) = id else { continue };
            let x = match weights {
                Some(a) if a.is_null(i) => continue,
                Some(a) => a.value(i),
                None => 1.,
            };
            let (count, sum, correction) = self
                .groups
                .entry(self.grid.parent(id, self.level)?)
                .or_default();
            *count += 1;
            let t = *sum + x;
            if !t.is_finite() {
                return Err("non-finite weight or sum");
            }
            *correction += if sum.abs() >= x.abs() {
                (*sum - t) + x
            } else {
                (x - t) + *sum
            };
            *sum = t;
        }
        Ok(())
    }
    pub fn finish(self) -> Result<(UInt64Array, UInt64Array, Float64Array)> {
        let mut rows: Vec<_> = self.groups.into_iter().collect();
        rows.sort_unstable_by_key(|v| v.0);
        let mut ids = Vec::with_capacity(rows.len());
        let mut counts = Vec::with_capacity(rows.len());
        let mut sums = Vec::with_capacity(rows.len());
        for (id, (count, sum, c)) in rows {
            if !(sum + c).is_finite() {
                return Err("sum overflow");
            }
            ids.push(id);
            counts.push(count);
            sums.push(sum + c)
        }
        Ok((ids.into(), counts.into(), sums.into()))
    }
}
