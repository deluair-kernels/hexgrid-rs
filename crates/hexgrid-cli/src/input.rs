//! Convert flat text records into the same Arrow batches as the Parquet reader.
use super::*;
use arrow_array::builder::{Float64Builder, StringBuilder, UInt64Builder};
use csv::StringRecord;
use flate2::read::MultiGzDecoder;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read};

const BATCH: usize = 65536;
type Batches = Box<dyn Iterator<Item = Result<RecordBatch>>>;
type Rows = Box<dyn Iterator<Item = Result<StringRecord>>>;

pub fn open(path: &str) -> Result<(Arc<Schema>, Batches)> {
    let file = File::open(path)?;
    let stem = path.strip_suffix(".gz").unwrap_or(path);
    if stem == path
        && !matches!(
            path.rsplit('.').next(),
            Some("csv" | "json" | "jsonl" | "ndjson")
        )
    {
        let builder = ParquetRecordBatchReaderBuilder::try_new(file)?;
        let schema = builder.schema().clone();
        let batches = builder.with_batch_size(BATCH).build()?.map(|r| Ok(r?));
        return Ok((schema, Box::new(batches)));
    }
    let stream: Box<dyn Read> = if stem != path {
        Box::new(MultiGzDecoder::new(file))
    } else {
        Box::new(file)
    };
    let (names, mut rows): (StringRecord, Rows) = match stem.rsplit('.').next() {
        Some("csv") => {
            let mut csv = csv::Reader::from_reader(stream);
            (
                csv.headers()?.clone(),
                Box::new(csv.into_records().map(|r| Ok(r?))),
            )
        }
        Some("json" | "jsonl" | "ndjson") => json_rows(stream)?,
        _ => return Err("unsupported gzip input".into()),
    };
    let fields: Vec<_> = names
        .iter()
        .map(|name| {
            Field::new(
                name,
                match name {
                    "lat" | "lon" | "weight" => D::Float64,
                    "cell" => D::UInt64,
                    _ => D::Utf8,
                },
                true,
            )
        })
        .collect();
    let schema = Arc::new(Schema::new(fields));
    let batch_schema = schema.clone();
    let batches = std::iter::from_fn(move || {
        let first = rows.next()?;
        let chunk = std::iter::once(first).chain(rows.by_ref().take(BATCH - 1));
        Some(batch(batch_schema.clone(), chunk))
    });
    Ok((schema, Box::new(batches)))
}

fn json_rows(stream: Box<dyn Read>) -> Result<(StringRecord, Rows)> {
    let mut input = BufReader::new(stream);
    while input
        .fill_buf()?
        .first()
        .is_some_and(u8::is_ascii_whitespace)
    {
        input.consume(1);
    }
    let mut values: Box<dyn Iterator<Item = serde_json::Result<Value>>> =
        if input.fill_buf()?.first() == Some(&b'[') {
            Box::new(
                serde_json::from_reader::<_, Vec<Value>>(input)?
                    .into_iter()
                    .map(Ok),
            )
        } else {
            Box::new(serde_json::Deserializer::from_reader(input).into_iter())
        };
    let first = values.next().ok_or("empty JSON input")??;
    let names = StringRecord::from_iter(first.as_object().ok_or("expected JSON object")?.keys());
    let keys = names.clone();
    let rows = std::iter::once(Ok(first)).chain(values).map(move |v| {
        let v = v?;
        let map = v.as_object().ok_or("expected JSON object")?;
        let mut row = StringRecord::new();
        let mut found = 0;
        for key in &keys {
            let val = map.get(key);
            found += usize::from(val.is_some());
            match val {
                None | Some(Value::Null) => row.push_field(""),
                Some(Value::String(s)) => row.push_field(s),
                Some(Value::Array(_) | Value::Object(_)) => return Err("expected flat JSON".into()),
                Some(other) => row.push_field(&other.to_string()),
            }
        }
        if found != map.len() {
            return Err("JSON field absent from first object".into());
        }
        Ok(row)
    });
    Ok((names, Box::new(rows)))
}

enum Column {
    Number(Float64Builder),
    Id(UInt64Builder),
    Text(StringBuilder),
}

fn batch(
    schema: Arc<Schema>,
    rows: impl Iterator<Item = Result<StringRecord>>,
) -> Result<RecordBatch> {
    let mut cols: Vec<_> = schema
        .fields
        .iter()
        .map(|f| match f.data_type() {
            D::Float64 => Column::Number(Float64Builder::with_capacity(BATCH)),
            D::UInt64 => Column::Id(UInt64Builder::with_capacity(BATCH)),
            _ => Column::Text(StringBuilder::new()),
        })
        .collect();
    for row in rows {
        let row = row?;
        for (col, raw) in cols.iter_mut().zip(&row) {
            let s = raw.trim();
            let missing = s.is_empty()
                || ["na", "n/a", "nan", "null"]
                    .iter()
                    .any(|x| s.eq_ignore_ascii_case(x));
            match col {
                Column::Number(b) if missing => b.append_null(),
                Column::Number(b) => b.append_value(s.parse()?),
                Column::Id(b) if missing => b.append_null(),
                Column::Id(b) => b.append_value(s.parse()?),
                Column::Text(b) => b.append_option((!raw.is_empty()).then_some(raw)),
            }
        }
    }
    let arrays = cols
        .into_iter()
        .map(|c| -> ArrayRef {
            match c {
                Column::Number(mut b) => Arc::new(b.finish()),
                Column::Id(mut b) => Arc::new(b.finish()),
                Column::Text(mut b) => Arc::new(b.finish()),
            }
        })
        .collect();
    Ok(RecordBatch::try_new(schema, arrays)?)
}
