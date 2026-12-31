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
#[inline]
fn project(a: &[f64], b: &[f64], out: &mut [u64], index: impl Fn(f64, f64) -> u64) -> bool {
    let mut invalid = false;
    for ((&x, &y), slot) in a.iter().zip(b).zip(out) {
        if x.abs() <= 90. && y.abs() <= 180. {
            *slot = index(x, y);
        } else {
            invalid = true;
        }
    }
    invalid
}

impl Grid {
    pub fn check(self, level: u8) -> Result<()> {
        match self {
            Self::H3 => resolution(level).map(drop),
            Self::S2 if level > 30 => Err("S2 level must be 0..30"),
            _ => Ok(()),
        }
    }
    /// Use up to ten workers on large Arrow columns.
    pub fn index(self, level: u8, lat: &Float64Array, lon: &Float64Array) -> Result<UInt64Array> {
        let workers = if lat.len() < 32768 {
            1
        } else {
            std::thread::available_parallelism()
                .map_or(1, usize::from)
                .min(10)
        };
        self.index_with_threads(level, lat, lon, workers)
    }

    /// Order-preserving SoA indexing. Limit parallelism when the caller already
    /// distributes batches across a query engine's worker pool.
    pub fn index_with_threads(
        self,
        level: u8,
        lat: &Float64Array,
        lon: &Float64Array,
        workers: usize,
    ) -> Result<UInt64Array> {
        self.check(level)?;
        if lat.len() != lon.len() {
            return Err("coordinate length mismatch");
        }
        if !(1..=256).contains(&workers) {
            return Err("workers must be in 1..=256");
        }
        let mut values = vec![0; lat.len()];
        let workers = workers.min((lat.len() / 8192).max(1));
        let nullable = lat.null_count() != 0 || lon.null_count() != 0;
        let run = |offset: usize, out: &mut [u64]| {
            let a = &lat.values()[offset..offset + out.len()];
            let b = &lon.values()[offset..offset + out.len()];
            match self {
                Self::S2 => projection::block(level, a, b, out),
                Self::H3 => {
                    let r = resolution(level).unwrap();
                    project(a, b, out, |x, y| {
                        LatLng::new(x, y).unwrap().to_cell(r).into()
                    })
                }
            }
        };
        let invalid = if workers == 1 {
            run(0, &mut values)
        } else {
            // Each worker takes another contiguous block as soon as it finishes.
            // The lock only hands out disjoint mutable slices, never guards math.
            const BLOCK: usize = 1024;
            let blocks = std::sync::Mutex::new(values.chunks_mut(BLOCK).enumerate());
            let worker = || {
                let mut bad = false;
                loop {
                    let next = blocks.lock().unwrap().next();
                    let Some((i, chunk)) = next else { break };
                    bad |= run(i * BLOCK, chunk);
                }
                bad
            };
            std::thread::scope(|scope| {
                let tasks: Vec<_> = (1..workers).map(|_| scope.spawn(worker)).collect();
                let mut bad = worker();
                for task in tasks {
                    bad |= task.join().unwrap();
                }
                bad
            })
        };
        // Zero is reserved in both grids. Never interpret payloads under
        // Arrow nulls as valid cells, even for sliced validity buffers.
        let nulls = (invalid || nullable).then(|| {
            values
                .iter()
                .enumerate()
                .map(|(i, &id)| id != 0 && lat.is_valid(i) && lon.is_valid(i))
                .collect()
        });
        Ok(UInt64Array::new(values.into(), nulls))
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
        let mut seen = HashSet::new();
        let mut queue = Vec::new();
        let mut disk = Vec::new();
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
                        left = left
                            .checked_sub(usize::try_from(c.children_count(r)).map_err(|_| over)?)
                            .ok_or(over)?;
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
                        disk.clear();
                        for v in c.grid_disk_fast(k) {
                            if let Some(v) = v {
                                disk.push(v);
                            } else {
                                // A pentagon invalidates the entire fast traversal.
                                disk.clear();
                                disk.extend(c.grid_disk_safe(k));
                                break;
                            }
                        }
                        left -= disk.len();
                        for &v in &disk {
                            out.values().append_value(u64::from(v))
                        }
                    }
                    (Self::S2, Expansion::Disk(k)) => {
                        let c = s2id(id)?;
                        seen.clear();
                        queue.clear();
                        seen.insert(c);
                        queue.push(c);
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
                        for &v in &queue {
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
                if cells
                    .first()
                    .is_some_and(|first| cells.iter().any(|c| c.resolution() != first.resolution()))
                {
                    cells = compact_mixed(cells)?;
                } else {
                    CellIndex::compact(&mut cells).map_err(|_| "H3 compaction failed")?;
                }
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
            *count = count.checked_add(1).ok_or("count overflow")?;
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

/// Merge complete sibling sets from the leaves up, then remove descendants
/// covered by explicit ancestors. H3's own compact handles pentagon arity.
fn compact_mixed(cells: Vec<CellIndex>) -> Result<Vec<CellIndex>> {
    let mut levels: [Vec<CellIndex>; 16] = Default::default();
    for c in cells {
        levels[usize::from(c.resolution())].push(c);
    }
    let mut kept = HashSet::new();
    for depth in (0..16).rev() {
        let mut batch = std::mem::take(&mut levels[depth]);
        batch.sort_unstable();
        batch.dedup();
        CellIndex::compact(&mut batch).map_err(|_| "H3 compaction failed")?;
        for c in batch {
            let r = usize::from(c.resolution());
            if r < depth {
                levels[r].push(c);
            } else {
                kept.insert(c);
            }
        }
    }
    Ok(kept
        .iter()
        .copied()
        .filter(|c| {
            !Resolution::range(Resolution::Zero, c.resolution())
                .take_while(|&r| r != c.resolution())
                .any(|r| kept.contains(&c.parent(r).unwrap()))
        })
        .collect())
}
