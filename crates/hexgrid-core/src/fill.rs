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
                // Validate in the same longitude interval that h3o uses for
                // dateline splitting. Otherwise valid holes can look exterior.
                let crosses = polygon
                    .exterior()
                    .lines()
                    .any(|l| (l.start.x - l.end.x).abs() > 180.);
                let valid = if crosses {
                    polygon
                        .map_coords(|mut p| {
                            if p.x < 0. {
                                p.x += 360.;
                            }
                            p
                        })
                        .is_valid()
                } else {
                    polygon.is_valid()
                };
                if !valid {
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
                ids.sort_unstable();
                ids.dedup();
            }
            Self::S2 => {
                let (region, mut edges) = Region::new(polygon)?;
                let mut cover = Cover {
                    region,
                    level: level.into(),
                    mode,
                    limit,
                    ids: &mut ids,
                };
                for face in 0..6 {
                    cover.visit(CellID::from_face(face), &mut edges)?;
                }
            }
        }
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
}
impl Region {
    fn new(p: &Polygon) -> Result<(Self, Vec<Edge>)> {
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
        Ok((
            Self {
                normal: n,
                east,
                north,
                plane,
            },
            edges,
        ))
    }
    fn contains(&self, v: Vector) -> bool {
        let d = v.dot(&self.normal);
        d > 0.
            && self
                .plane
                .intersects(&Point::new(v.dot(&self.east) / d, v.dot(&self.north) / d))
    }
}

type Edge = (Vector, Vector);

struct Cover<'a> {
    region: Region,
    level: u64,
    mode: Mode,
    limit: usize,
    ids: &'a mut Vec<u64>,
}

impl Cover<'_> {
    /// Visit in Hilbert order. In-place partitioning lets children reuse a
    /// prefix of their parent's edge set without allocating a list per cell.
    fn visit(&mut self, id: CellID, edges: &mut [Edge]) -> Result<()> {
        let cell = Cell::from(id);
        let normals = [0, 1, 2, 3].map(|k| cell.edge(k).0);
        let mut count = 0;
        for i in 0..edges.len() {
            if touches(&edges[i], &normals) {
                edges.swap(i, count);
                count += 1;
            }
        }
        let depth = self.level - id.level();
        if count == 0 {
            if !self.region.contains(cell.center().0) {
                return Ok(());
            }
            if (1_u64 << (2 * depth)) > (self.limit - self.ids.len()) as u64 {
                return Err("coverage exceeds limit");
            }
            self.ids
                .extend(id.child_iter_at_level(self.level).map(|c| c.0));
        } else if depth > 0 {
            for child in id.children() {
                self.visit(child, &mut edges[..count])?;
            }
        } else if match self.mode {
            Mode::Center => self.region.contains(cell.center().0),
            Mode::Full => false,
            Mode::Overlap => true,
        } {
            if self.ids.len() == self.limit {
                return Err("coverage exceeds limit");
            }
            self.ids.push(id.0);
        }
        Ok(())
    }
}

// Clip the chord against four inward hemispheres. Radial normalization
// preserves all four signs and sweeps precisely the minor arc.
fn touches((a, b): &Edge, normals: &[Vector; 4]) -> bool {
    let (mut lo, mut hi) = (0_f64, 1_f64);
    for n in normals {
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
}
