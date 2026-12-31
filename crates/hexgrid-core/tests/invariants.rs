use arrow_array::{Array, Float64Array, UInt64Array};
use hexgrid_core::{Expansion, Grid, Mode, Rollup, parse_polygon};
use s2::cellid::CellID;

#[test]
fn limits_and_invalid_input() {
    for (grid, max) in [(Grid::S2, 30), (Grid::H3, 15)] {
        let coords = Float64Array::from(vec![0.]);
        assert!(grid.index(max + 1, &coords, &coords).is_err());
        assert!(
            grid.index(max, &coords, &Float64Array::from(Vec::<f64>::new()))
                .is_err()
        );
        let roots = grid.index(0, &coords, &coords).unwrap();
        assert!(grid.expand(&roots, Expansion::Children(max), 1000).is_err());
        assert!(grid.parents(&roots, 1).is_err());
        assert!(grid.parent(0, 0).is_err());
        assert!(grid.parent(1 << 63, 0).is_err());
        assert!(grid.parent(u64::MAX, 0).is_err());
        let one = grid.expand(&roots, Expansion::Disk(0), 1).unwrap();
        assert_eq!(one.value(0).len(), 1);
        assert_eq!(
            grid.compact(&UInt64Array::from(Vec::<u64>::new()))
                .unwrap()
                .len(),
            0
        );
    }
}

#[test]
fn s2_faces_and_levels() {
    for f in 0..6 {
        let root = CellID::from_face(f);
        let ids = UInt64Array::from(vec![root.0]);
        let all = Grid::S2.expand(&ids, Expansion::Disk(2), 6).unwrap();
        assert_eq!(all.value(0).len(), 6);
        let child = root.children()[0];
        let input = UInt64Array::from(vec![child.0, root.0, child.0]);
        assert_eq!(Grid::S2.compact(&input).unwrap(), ids);
    }
}

#[test]
fn dateline_crossing() {
    let poly = parse_polygon("POLYGON ((179 -1,-179 -1,-179 1,179 1,179 -1))").unwrap();
    for (grid, level) in [(Grid::S2, 9), (Grid::H3, 5)] {
        let cover = grid.fill(level, &poly, Mode::Full, 100000).unwrap();
        let lat = Float64Array::from(vec![0., 0.]);
        let lon = Float64Array::from(vec![180., 0.]);
        let ids = grid.index(level, &lat, &lon).unwrap();
        assert!(cover.values().contains(&ids.value(0)));
        assert!(!cover.values().contains(&ids.value(1)));
    }
}

#[test]
fn compensated_sum_across_batches() {
    let root = CellID::from_face(0).0;
    let mut agg = Rollup::new(Grid::S2, 0).unwrap();
    for weight in [1e16, 1., -1e16] {
        agg.update(
            &UInt64Array::from(vec![root]),
            Some(&Float64Array::from(vec![weight])),
        )
        .unwrap();
    }
    let (keys, n, s) = agg.finish().unwrap();
    assert_eq!((keys.value(0), n.value(0), s.value(0)), (root, 3, 1.));
}
