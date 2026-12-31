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

#[test]
fn parallel_validity_and_sliced_columns() {
    let mut input = vec![Some(43.12); 35001];
    for i in [1, 1024, 16385, 35000] {
        input[i] = None;
    }
    input[2] = Some(f64::NAN);
    input[1025] = Some(91.);
    let a = Float64Array::from(input).slice(1, 35000);
    let b = Float64Array::from(vec![Some(-71.4); 35000]);
    for grid in [Grid::H3, Grid::S2] {
        let serial = grid.index_with_threads(9, &a, &b, 1).unwrap();
        assert_eq!(serial.null_count(), 6);
        assert_eq!(serial, grid.index_with_threads(9, &a, &b, 4).unwrap());
        assert!(grid.index_with_threads(9, &a, &b, 0).is_err());
    }
}

#[test]
fn mixed_depth_compaction_with_pentagons() {
    use h3o::Resolution;
    for root in Resolution::Zero.pentagons() {
        let mut children = root.children(Resolution::One).collect::<Vec<_>>();
        let expand = children.pop().unwrap();
        let mut ids: Vec<u64> = children.iter().copied().map(u64::from).collect();
        ids.extend(expand.children(Resolution::Two).map(u64::from));
        ids.push(ids[0]);
        ids.push(
            children[0]
                .children(Resolution::Three)
                .next()
                .unwrap()
                .into(),
        );
        assert_eq!(
            Grid::H3.compact(&ids.into()).unwrap().values().as_ref(),
            &[u64::from(root)]
        );
    }
}

#[test]
fn dateline_hole_and_bad_topology() {
    let area=parse_polygon("POLYGON ((179 -2,-179 -2,-179 2,179 2,179 -2),(179.6 -1,-179.6 -1,-179.6 1,179.6 1,179.6 -1))").unwrap();
    let bow = parse_polygon("POLYGON ((0 0,1 1,0 1,1 0,0 0))").unwrap();
    for (grid, level) in [(Grid::H3, 5), (Grid::S2, 10)] {
        assert!(grid.fill(level, &bow, Mode::Center, 10000).is_err());
        let cells = grid.fill(level, &area, Mode::Center, 100000).unwrap();
        assert!(cells.values().windows(2).all(|p| p[0] < p[1]));
        let points = grid
            .index(
                level,
                &vec![0., 0., 0.].into(),
                &vec![179.9, 179.3, -179.3].into(),
            )
            .unwrap();
        for i in 0..3 {
            assert_eq!(cells.values().contains(&points.value(i)), i != 0);
        }
    }
}

#[test]
fn polar_cap_and_limits() {
    let cap = parse_polygon("POLYGON ((-135 89,-45 89,45 89,135 89,-135 89))").unwrap();
    let grid = Grid::S2;
    let pole = grid.index(10, &vec![90.].into(), &vec![0.].into()).unwrap();
    let full = grid.fill(10, &cap, Mode::Full, 10000).unwrap();
    assert!(full.values().contains(&pole.value(0)));
    assert!(grid.fill(10, &cap, Mode::Full, full.len() - 1).is_err());
    assert_eq!(full, grid.fill(10, &cap, Mode::Full, full.len()).unwrap());
}

#[test]
fn reject_overflow_and_misaligned_weights() {
    let ids = UInt64Array::from(vec![CellID::from_face(2).0; 2]);
    for weights in [vec![1.], vec![1., f64::INFINITY], vec![f64::MAX; 2]] {
        assert!(
            Rollup::new(Grid::S2, 0)
                .unwrap()
                .update(&ids, Some(&weights.into()))
                .is_err()
        );
    }
}
