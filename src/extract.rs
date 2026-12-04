use crate::models::Selector;
use anyhow::{anyhow, Result};
use scraper::{ElementRef, Html, Selector as CssSelector};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExtractSpec {
    pub selectors: Vec<Selector>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
}

struct Compiled<'a> {
    selector: &'a Selector,
    css: CssSelector,
}

fn parse_css(css: &str) -> Result<CssSelector> {
    CssSelector::parse(css).map_err(|e| anyhow!("invalid selector '{}': {:?}", css, e))
}

fn element_value(el: ElementRef, attribute: Option<&str>) -> String {
    match attribute {
        Some(attr) => el.value().attr(attr).unwrap_or("").trim().to_string(),
        None => el
            .text()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn collect(root: ElementRef, compiled: &Compiled) -> Vec<Value> {
    root.select(&compiled.css)
        .map(|el| element_value(el, compiled.selector.attribute.as_deref()))
        .filter(|s| !s.is_empty())
        .map(Value::String)
        .collect()
}

fn collapse(values: Vec<Value>) -> Value {
    if values.len() == 1 {
        values.into_iter().next().unwrap_or(Value::Null)
    } else {
        Value::Array(values)
    }
}

pub fn extract(html: &str, spec: &ExtractSpec) -> Result<Value> {
    let document = Html::parse_document(html);
    let compiled = spec
        .selectors
        .iter()
        .map(|selector| {
            Ok(Compiled {
                selector,
                css: parse_css(&selector.css)?,
            })
        })
        .collect::<Result<Vec<_>>>()?;

    let root = document.root_element();

    match &spec.item {
        Some(item_css) => {
            let item_selector = parse_css(item_css)?;
            let items = root
                .select(&item_selector)
                .map(|item| {
                    let mut record = Map::new();
                    for c in &compiled {
                        let value = collect(item, c).into_iter().next().unwrap_or(Value::Null);
                        record.insert(c.selector.field.clone(), value);
                    }
                    Value::Object(record)
                })
                .collect();
            Ok(Value::Array(items))
        }
        None => {
            let mut result = Map::new();
            for c in &compiled {
                result.insert(c.selector.field.clone(), collapse(collect(root, c)));
            }
            Ok(Value::Object(result))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PAGE: &str = r#"
        <html><body>
          <h1> Store </h1>
          <div class="product"><a class="name" href="/a">Alpha</a><span class="price">10</span></div>
          <div class="product"><a class="name" href="/b">Beta</a><span class="price">20</span></div>
          <div class="product"><a class="name" href="/c">Gamma</a></div>
        </body></html>
    "#;

    fn sel(field: &str, css: &str, attribute: Option<&str>) -> Selector {
        Selector {
            field: field.into(),
            css: css.into(),
            attribute: attribute.map(Into::into),
        }
    }

    #[test]
    fn single_match_is_scalar_and_multiple_is_array() {
        let spec = ExtractSpec {
            selectors: vec![sel("title", "h1", None), sel("names", ".name", None)],
            item: None,
        };
        let out = extract(PAGE, &spec).unwrap();
        assert_eq!(
            out,
            json!({"title": "Store", "names": ["Alpha", "Beta", "Gamma"]})
        );
    }

    #[test]
    fn reads_attributes() {
        let spec = ExtractSpec {
            selectors: vec![sel("links", ".name", Some("href"))],
            item: None,
        };
        let out = extract(PAGE, &spec).unwrap();
        assert_eq!(out, json!({"links": ["/a", "/b", "/c"]}));
    }

    #[test]
    fn item_mode_builds_one_record_per_container() {
        let spec = ExtractSpec {
            selectors: vec![sel("name", ".name", None), sel("price", ".price", None)],
            item: Some(".product".into()),
        };
        let out = extract(PAGE, &spec).unwrap();
        assert_eq!(
            out,
            json!([
                {"name": "Alpha", "price": "10"},
                {"name": "Beta", "price": "20"},
                {"name": "Gamma", "price": null}
            ])
        );
    }

    #[test]
    fn invalid_selector_is_an_error() {
        let spec = ExtractSpec {
            selectors: vec![sel("x", "div[", None)],
            item: None,
        };
        assert!(extract(PAGE, &spec).is_err());
    }
}
