mod input;
use arrow_array::{ArrayRef, Float64Array, RecordBatch, UInt64Array};
use arrow_schema::{DataType as D, Field, Schema};
use hexgrid_core::{Expansion, Grid, Mode, Rollup, parse_polygon};
use parquet::arrow::{ArrowWriter, arrow_reader::ParquetRecordBatchReaderBuilder};
use std::{env, fs::File, sync::Arc};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const LIMIT: usize = 10_000_000;
const USAGE: &str = "hexgrid h3|s2 index|parent|children|disk|rollup LEVEL_OR_K INPUT OUT.parquet
hexgrid h3|s2 compact INPUT OUT.parquet
hexgrid h3|s2 fill LEVEL center|full|overlap WKT_POLYGON OUT.parquet
hexgrid h3|s2 fill-column LEVEL center|full|overlap INPUT OUT.parquet
INPUT accepts Parquet, CSV, JSON or JSONL (optional gzip for text)";

fn column<'a, T: 'static>(b: &'a RecordBatch, name: &str) -> Result<&'a T> {
    b.column_by_name(name)
        .and_then(|x| x.as_any().downcast_ref())
        .ok_or_else(|| format!("missing or mistyped {name}").into())
}
fn main() -> Result<()> {
    let a: Vec<_> = env::args().skip(1).collect();
    if a == ["--help"] {
        println!("{USAGE}");
        return Ok(());
    }
    let [g, op, args @ ..] = a.as_slice() else {
        return Err(USAGE.into());
    };
    let grid = match g.as_str() {
        "h3" => Grid::H3,
        "s2" => Grid::S2,
        _ => return Err(USAGE.into()),
    };
    let op = op.as_str();
    let expected = match op {
        "compact" => 2,
        "fill" | "fill-column" => 4,
        "index" | "parent" | "children" | "disk" | "rollup" => 3,
        _ => return Err(USAGE.into()),
    };
    if args.len() != expected {
        return Err(USAGE.into());
    }
    let output = args.last().unwrap();
    let level = if matches!(op, "compact" | "disk") {
        0
    } else {
        args[0].parse()?
    };
    grid.check(level)?;
    let k = if op == "disk" { args[0].parse()? } else { 0 };
    let mut fields = vec![Field::new("cell", D::UInt64, true)];
    let mut reader = None;
    let mut weights = false;
    let mut cells = Vec::new();
    let mode = if matches!(op, "fill" | "fill-column") {
        match args[1].as_str() {
            "center" => Mode::Center,
            "full" => Mode::Full,
            "overlap" => Mode::Overlap,
            _ => return Err(USAGE.into()),
        }
    } else {
        Mode::Center
    };
    if op == "fill" {
        cells = grid
            .fill(level, &parse_polygon(&args[2])?, mode, LIMIT)?
            .values()
            .to_vec();
    } else {
        let (input, batches) = input::open(&args[expected - 2])?;
        let mut names = std::collections::HashSet::new();
        if input
            .fields
            .iter()
            .any(|f| f.name().is_empty() || !names.insert(f.name()))
        {
            return Err("empty or duplicate field name".into());
        }
        let require = |name: &str, d: D| -> Result<()> {
            if input.field_with_name(name)?.data_type() != &d {
                return Err(format!("expected {name} {d}").into());
            }
            Ok(())
        };
        if op == "index" {
            require("lat", D::Float64)?;
            require("lon", D::Float64)?;
            if input.fields.iter().any(|f| f.name() == "cell") {
                return Err("cell already exists".into());
            }
            fields = input
                .fields
                .iter()
                .map(|f| f.as_ref().clone())
                .chain(fields)
                .collect();
        } else if op == "fill-column" {
            require("polygon", D::Utf8)?
        } else {
            require("cell", D::UInt64)?
        }
        if op == "rollup" {
            weights = input.fields.iter().any(|f| f.name() == "weight");
            if weights {
                require("weight", D::Float64)?
            }
            fields.extend([
                Field::new("count", D::UInt64, false),
                Field::new("sum", D::Float64, false),
            ]);
        }
        if matches!(op, "children" | "disk" | "fill-column") {
            fields = vec![Field::new(
                "cells",
                D::LargeList(Arc::new(Field::new("item", D::UInt64, true))),
                true,
            )];
        }
        reader = Some(batches);
    }
    let schema = Arc::new(Schema::new(fields));
    let file = File::create_new(output)?;
    let run = || -> Result<()> {
        let mut writer = ArrowWriter::try_new(file, schema.clone(), None)?;
        let mut write = |cols: Vec<ArrayRef>| -> Result<()> {
            writer.write(&RecordBatch::try_new(schema.clone(), cols)?)?;
            Ok(())
        };
        let mut agg = Rollup::new(grid, level)?;
        for batch in reader.into_iter().flatten() {
            let b = batch?;
            if op == "index" {
                let mut cols = b.columns().to_vec();
                cols.push(Arc::new(grid.index(
                    level,
                    column(&b, "lat")?,
                    column(&b, "lon")?,
                )?));
                write(cols)?;
                continue;
            }
            if op == "fill-column" {
                write(vec![Arc::new(grid.fill_column(
                    level,
                    column(&b, "polygon")?,
                    mode,
                    LIMIT,
                )?)])?;
                continue;
            }
            let ids = column::<UInt64Array>(&b, "cell")?;
            match op {
                "parent" => write(vec![Arc::new(grid.parents(ids, level)?)])?,
                "children" | "disk" => write(vec![Arc::new(grid.expand(
                    ids,
                    if op == "disk" {
                        Expansion::Disk(k)
                    } else {
                        Expansion::Children(level)
                    },
                    LIMIT,
                )?)])?,
                "compact" => cells.extend(ids.iter().flatten()),
                "rollup" => agg.update(
                    ids,
                    if weights {
                        Some(column::<Float64Array>(&b, "weight")?)
                    } else {
                        None
                    },
                )?,
                _ => unreachable!(),
            }
        }
        match op {
            "rollup" => {
                let (id, n, s) = agg.finish()?;
                write(vec![Arc::new(id), Arc::new(n), Arc::new(s)])?
            }
            "fill" | "compact" => {
                let ids = UInt64Array::from(cells);
                write(vec![Arc::new(if op == "compact" {
                    grid.compact(&ids)?
                } else {
                    ids
                })])?
            }
            _ => (),
        }
        writer.close()?;
        Ok(())
    };
    let result = run();
    if result.is_err() {
        std::fs::remove_file(output)?
    }
    result
}
