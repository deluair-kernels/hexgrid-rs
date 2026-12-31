use arrow_array::{Array, Float64Array};
use hexgrid_core::Grid;
use std::{env, fs, hint::black_box, io::Write, time::Instant};

fn main() {
    let args: Vec<_> = env::args().collect();
    let grid = match args[1].as_str() {
        "h3" => Grid::H3,
        "s2" => Grid::S2,
        _ => panic!("grid"),
    };
    let level = args[2].parse().unwrap();
    let bytes = fs::read(&args[3]).unwrap();
    let values: Vec<_> = bytes
        .as_chunks::<8>()
        .0
        .iter()
        .map(|x| f64::from_ne_bytes(*x))
        .collect();
    let (lat, lon) = values.split_at(values.len() / 2);
    let lat = Float64Array::from(lat.to_vec());
    let lon = Float64Array::from(lon.to_vec());
    let workers = args[5].parse().unwrap();
    let mut last = None;
    for i in 0..10 {
        let t = Instant::now();
        let out = black_box(
            grid.index_with_threads(level, black_box(&lat), black_box(&lon), workers)
                .unwrap(),
        );
        let ns = t.elapsed().as_nanos();
        assert_eq!(out.nulls().map_or(0, |b| b.null_count()), 0);
        if i > 0 {
            assert_eq!(last.as_ref(), Some(&out));
            println!("{ns}")
        }
        last = Some(out);
    }
    fs::File::create(&args[4])
        .unwrap()
        .write_all(last.unwrap().values().inner().as_slice())
        .unwrap();
}
