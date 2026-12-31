use super::*;
use arrow_array::StringArray;
use wkt::TryFromWkt;

pub fn parse_polygon(wkt: &str) -> Result<Polygon> {
    Polygon::try_from_wkt_str(wkt).map_err(|_| "expected a WKT POLYGON")
}
use geo::{Coord, CoordsIter, Intersects, MapCoords, Point, Validation};
use h3o::geom::{ContainmentMode, TilerBuilder};
use s2::{cell::Cell, latlng::LatLng as LL, point::Point as Sphere, r3::vector::Vector};

#[derive(Clone, Copy)]
pub enum Mode {
    Center,
    Full,
    Overlap,
}

impl Grid {
    pub fn fill_column(
        self,
        level: u8,
        polygons: &StringArray,
        mode: Mode,
        limit: usize,
    ) -> Result<LargeListArray> {
        self.check(level)?;
        let mut out = LargeListBuilder::new(UInt64Builder::new());
        let mut left = limit;
        for row in polygons {
            if let Some(wkt) = row {
                let cells = self.fill(level, &parse_polygon(wkt)?, mode, left)?;
                out.values().append_slice(cells.values());
                left -= cells.len();
            }
            out.append(row.is_some());
        }
        Ok(out.finish())
    }

    /// Exterior and interior rings use (longitude, latitude) degrees.
    pub fn fill(
        self,
        level: u8,
        polygon: &Polygon,
        mode: Mode,
        limit: usize,
    ) -> Result<UInt64Array> {
        self.check(level)?;
        if polygon.exterior().0.len() < 4
            || polygon
                .coords_iter()
                .any(|p| !(p.x.abs() <= 180. && p.y.abs() <= 90.))
        {
            return Err("invalid polygon coordinates");
        }
        let mut ids = Vec::new();
        match self {
            Self::H3 => {
                if !polygon.is_valid() {
                    return Err("invalid polygon topology");
                }
                let mut tiler = TilerBuilder::new(resolution(level)?)
                    .containment_mode(match mode {
                        Mode::Center => ContainmentMode::ContainsCentroid,
                        Mode::Full => ContainmentMode::ContainsBoundary,
                        Mode::Overlap => ContainmentMode::Covers,
                    })
                    .build();
                tiler
                    .add(polygon.clone())
                    .map_err(|_| "invalid H3 polygon")?;
                if tiler.coverage_size_hint() > limit {
                    return Err("H3 coverage estimate exceeds limit");
                }
                for c in tiler.into_coverage() {
                    if ids.len() == limit {
                        return Err("coverage exceeds limit");
                    }
                    ids.push(u64::from(c))
                }
            }
            Self::S2 => {
                let region = Region::new(polygon)?;
                let mut pending: Vec<_> = (0..6).map(CellID::from_face).collect();
                while let Some(id) = pending.pop() {
                    let cell = Cell::from(id);
                    let inside = region.contains(cell.center().0);
                    let touched = region.touches(&cell);
                    if !inside && !touched {
                        continue;
                    }
                    if id.level() < level.into() {
                        if touched {
                            pending.extend(id.children());
                        } else {
                            // No ring meets this interior cell, so every descendant qualifies.
                            let depth = u64::from(level) - id.level();
                            if (1_u64 << (2 * depth)) > (limit - ids.len()) as u64 {
                                return Err("coverage exceeds limit");
                            }
                            ids.extend(id.child_iter_at_level(level.into()).map(|c| c.0));
                        }
                        continue;
                    }
                    if match mode {
                        Mode::Center => inside,
                        Mode::Full => inside && !touched,
                        Mode::Overlap => true,
                    } {
                        if ids.len() == limit {
                            return Err("coverage exceeds limit");
                        }
                        ids.push(id.0)
                    }
                }
            }
        }
        ids.sort_unstable();
        ids.dedup();
        Ok(ids.into())
    }
}

fn unit(p: Coord) -> Vector {
    Sphere::from(LL::from_degrees(p.y, p.x)).0
}
struct Region {
    normal: Vector,
    east: Vector,
    north: Vector,
    plane: Polygon,
    edges: Vec<(Vector, Vector)>,
}
impl Region {
    fn new(p: &Polygon) -> Result<Self> {
        let ring = &p.exterior().0;
        let mut n = unit(ring[0]);
        for &v in &ring[1..ring.len() - 1] {
            n = n + unit(v)
        }
        let n = n.normalize();
        let east = n.ortho();
        let north = n.cross(&east);
        if p.coords_iter().any(|v| unit(v).dot(&n) <= 1e-12) {
            return Err("S2 polygon must fit the vertex-mean hemisphere");
        }
        // Gnomonic projection maps minor great-circle arcs to straight segments.
        let plane = p.map_coords(|v| {
            let u = unit(v);
            let d = u.dot(&n);
            Coord {
                x: u.dot(&east) / d,
                y: u.dot(&north) / d,
            }
        });
        if !plane.is_valid() {
            return Err("invalid projected topology");
        }
        let edges = std::iter::once(p.exterior())
            .chain(p.interiors())
            .flat_map(|r| r.lines().map(|l| (unit(l.start), unit(l.end))))
            .collect();
        Ok(Self {
            normal: n,
            east,
            north,
            plane,
            edges,
        })
    }
    fn contains(&self, v: Vector) -> bool {
        let d = v.dot(&self.normal);
        d > 0.
            && self
                .plane
                .intersects(&Point::new(v.dot(&self.east) / d, v.dot(&self.north) / d))
    }
    fn touches(&self, cell: &Cell) -> bool {
        // Clip each chord against four inward hemispheres. Radial normalization
        // preserves all four signs and sweeps precisely the minor arc.
        let normals = [0, 1, 2, 3].map(|k| cell.edge(k).0);
        self.edges.iter().any(|(a, b)| {
            let (mut lo, mut hi) = (0_f64, 1_f64);
            for n in &normals {
                let x = n.dot(a) + 8. * f64::EPSILON;
                let y = n.dot(b) + 8. * f64::EPSILON;
                if x < 0. && y < 0. {
                    return false;
                }
                if x < 0. {
                    lo = lo.max(x / (x - y))
                } else if y < 0. {
                    hi = hi.min(x / (x - y))
                }
                if lo > hi {
                    return false;
                }
            }
            true
        })
    }
}
