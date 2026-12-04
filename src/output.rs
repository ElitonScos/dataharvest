use anyhow::Result;
use serde_json::{Map, Value};
use std::io::Write;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Format {
    Json,
    Ndjson,
    Csv,
}

pub type Row = Map<String, Value>;

pub fn rows(url: &str, data: &Value) -> Vec<Row> {
    let with_url = |value: &Value| {
        let mut row = Row::new();
        row.insert("url".into(), Value::String(url.into()));
        match value {
            Value::Object(fields) => {
                for (key, value) in fields {
                    row.insert(key.clone(), value.clone());
                }
            }
            other => {
                row.insert("value".into(), other.clone());
            }
        }
        row
    };
    match data {
        Value::Array(items) => items.iter().map(with_url).collect(),
        other => vec![with_url(other)],
    }
}

pub fn is_empty(data: &Value) -> bool {
    match data {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(items) => items.iter().all(is_empty),
        Value::Object(fields) => fields.values().all(is_empty),
        _ => false,
    }
}

fn cell(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(items) => items.iter().map(cell).collect::<Vec<_>>().join("; "),
        other => other.to_string(),
    }
}

pub fn write_csv<W: Write>(rows: &[Row], writer: W) -> Result<()> {
    let mut columns: Vec<String> = Vec::new();
    for row in rows {
        for key in row.keys() {
            if !columns.contains(key) {
                columns.push(key.clone());
            }
        }
    }
    let mut csv = csv::Writer::from_writer(writer);
    csv.write_record(&columns)?;
    for row in rows {
        csv.write_record(
            columns
                .iter()
                .map(|column| row.get(column).map(cell).unwrap_or_default()),
        )?;
    }
    csv.flush()?;
    Ok(())
}

pub fn write_ndjson<W: Write>(rows: &[Row], mut writer: W) -> Result<()> {
    for row in rows {
        serde_json::to_writer(&mut writer, row)?;
        writer.write_all(b"\n")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn item_arrays_become_one_row_each() {
        let data = json!([{"name": "A", "tags": ["x", "y"]}, {"name": "B", "price": 3}]);
        let rows = rows("https://s.test/", &data);
        let mut out = Vec::new();
        write_csv(&rows, &mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "url,name,tags,price\nhttps://s.test/,A,x; y,\nhttps://s.test/,B,,3\n"
        );
    }

    #[test]
    fn page_object_is_a_single_row() {
        let rows = rows("u", &json!({"title": "T"}));
        let mut out = Vec::new();
        write_ndjson(&rows, &mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "{\"url\":\"u\",\"title\":\"T\"}\n"
        );
    }

    #[test]
    fn detects_empty_extractions() {
        assert!(is_empty(&json!({"a": [], "b": null})));
        assert!(is_empty(&json!([])));
        assert!(!is_empty(&json!({"a": "x"})));
    }
}
