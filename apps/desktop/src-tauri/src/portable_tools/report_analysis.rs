use std::collections::BTreeMap;

use anyhow::{bail, ensure, Context, Result};
use quick_xml::{events::Event, Reader};
use serde_json::{json, Value};

#[derive(Default)]
struct Summary {
    metrics: BTreeMap<&'static str, Value>,
    observations: usize,
}

impl Summary {
    fn pair(&mut self, key: &str, value: &str) {
        self.observations += 1;
        let key = key.trim().to_ascii_lowercase().replace([' ', '-'], "_");
        let (name, min, max) = match key.as_str() {
            "temperature" | "temperature_c" | "cpu_temperature_c" | "gpu_temperature_c" => {
                ("temperature_c", -50., 180.)
            }
            "cpu_load" | "cpu_load_pct" | "usage_pct" => ("cpu_load_pct", 0., 100.),
            "memory_load_pct" => ("memory_load_pct", 0., 100.),
            "memory_total_mib" | "memory_mb" => ("memory_total_mib", 1., 100_000_000.),
            "free_disk_mib" | "free_space_mib" => ("free_space_mib", 0., 100_000_000_000.),
            "power_on_hours" => ("power_on_hours", 0., 2_000_000.),
            "cores" | "number_of_cores" => ("cores", 1., 4096.),
            "threads" | "number_of_threads" => ("threads", 1., 4096.),
            "error_count" | "media_errors" => ("error_count", 0., 4_294_967_295.),
            "latency_ms" | "mean_latency_ms" => ("latency_ms", 0., 100_000.),
            "throughput_mib_per_second" => ("throughput_mib_per_second", 0., 10_000_000.),
            "smart_passed" => {
                if let Ok(value) = value.trim().parse::<bool>() {
                    self.metrics.insert("smart_passed", json!(value));
                }
                return;
            }
            _ => return,
        };
        let number = value
            .trim()
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_end_matches(['%', 'C', '°']);
        if let Ok(value) = number.parse::<f64>() {
            if (min..=max).contains(&value) {
                self.metrics.insert(name, json!(value));
            }
        }
    }

    fn text(&mut self, text: &str) {
        for line in text.lines().take(4000) {
            let line = line.trim_matches([' ', '|', '│']);
            if let Some((key, value)) = line.split_once([':', '=', '\t', '|', '│']) {
                self.pair(key, value);
            }
        }
    }

    fn json(&mut self, value: &Value, depth: usize) {
        if depth > 16 || self.observations >= 4000 {
            return;
        }
        match value {
            Value::Object(object) => {
                for (key, value) in object.iter().take(256) {
                    if self.observations >= 4000 {
                        break;
                    }
                    match value {
                        Value::String(value) => self.pair(key, value),
                        Value::Number(_) | Value::Bool(_) => self.pair(key, &value.to_string()),
                        _ => self.json(value, depth + 1),
                    }
                }
            }
            Value::Array(values) => {
                for value in values.iter().take(256) {
                    self.json(value, depth + 1);
                }
            }
            _ => {}
        }
    }

    fn xml(&mut self, text: &str) -> Result<()> {
        let mut input = Reader::from_str(text);
        input.config_mut().trim_text(true);
        let mut tags = Vec::new();
        let mut root = false;
        for _ in 0..8000 {
            match input.read_event()? {
                Event::Start(node) => {
                    ensure!(
                        tags.len() < 32 && (!tags.is_empty() || !root),
                        "Invalid XML structure"
                    );
                    tags.push(String::from_utf8_lossy(node.local_name().as_ref()).into_owned());
                    root = true;
                }
                Event::Empty(_) if tags.is_empty() => {
                    ensure!(!root, "Multiple XML roots");
                    root = true;
                }
                Event::End(_) => {
                    tags.pop().context("Unmatched XML end tag")?;
                }
                Event::Text(content) if !tags.is_empty() => {
                    self.pair(tags.last().unwrap(), &content.decode()?);
                }
                Event::DocType(_) => bail!("XML DTDs are not accepted"),
                Event::Eof => {
                    ensure!(root && tags.is_empty(), "Incomplete XML");
                    return Ok(());
                }
                _ => {}
            }
        }
        bail!("XML report has too many events")
    }

    fn csv(&mut self, text: &str) -> Result<()> {
        let rows = csv_rows(text)?;
        let Some(headers) = rows.first() else {
            return Ok(());
        };
        if headers.len() == 2
            && matches!(
                headers[0].trim().to_ascii_lowercase().as_str(),
                "metric" | "key" | "name"
            )
            && headers[1].trim().eq_ignore_ascii_case("value")
        {
            for row in rows.iter().skip(1).filter(|row| row.len() == 2) {
                self.pair(&row[0], &row[1]);
            }
        } else {
            for row in rows.iter().skip(1).filter(|row| row.len() == headers.len()) {
                for (header, value) in headers.iter().zip(row) {
                    self.pair(header, value);
                }
            }
        }
        Ok(())
    }
}

fn csv_rows(text: &str) -> Result<Vec<Vec<String>>> {
    let separator = if text
        .lines()
        .next()
        .is_some_and(|line| !line.contains(',') && line.contains(';'))
    {
        ';'
    } else {
        ','
    };
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut after_quote = false;
    let mut characters = text.chars().peekable();
    while let Some(c) = characters.next() {
        if quoted {
            if c != '"' {
                field.push(c);
            } else if characters.next_if_eq(&'"').is_some() {
                field.push('"');
            } else {
                quoted = false;
                after_quote = true;
            }
        } else if c == separator || c == '\n' || c == '\r' {
            row.push(std::mem::take(&mut field));
            ensure!(row.len() <= 128, "Too many CSV fields");
            after_quote = false;
            if c != separator {
                if c == '\r' {
                    characters.next_if_eq(&'\n');
                }
                rows.push(std::mem::take(&mut row));
                if rows.len() == 256 {
                    return Ok(rows);
                }
            }
        } else if c == '"' && field.is_empty() && !after_quote {
            quoted = true;
        } else {
            ensure!(!after_quote && c != '"', "Invalid CSV quoting");
            field.push(c);
        }
    }
    ensure!(!quoted, "Unterminated CSV field");
    if !row.is_empty() || !field.is_empty() || after_quote {
        row.push(field);
        ensure!(row.len() <= 128, "Too many CSV fields");
        rows.push(row);
    }
    Ok(rows)
}

fn decode(bytes: &[u8]) -> Result<String> {
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        let le = bytes[0] == 0xff;
        ensure!(bytes.len() % 2 == 0, "Invalid UTF-16 report");
        return Ok(String::from_utf16(
            &bytes[2..]
                .chunks_exact(2)
                .map(|pair| {
                    if le {
                        u16::from_le_bytes([pair[0], pair[1]])
                    } else {
                        u16::from_be_bytes([pair[0], pair[1]])
                    }
                })
                .collect::<Vec<_>>(),
        )?);
    }
    Ok(String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).into_owned())
}

pub(super) fn analyze(format: &str, bytes: &[u8]) -> Result<Value> {
    ensure!(bytes.len() <= 256 * 1024, "Report exceeds analysis budget");
    let text = decode(bytes)?;
    let mut result = Summary::default();
    match format.to_ascii_lowercase().as_str() {
        "json" => result.json(&serde_json::from_str(&text)?, 0),
        "xml" => result.xml(&text)?,
        "csv" => result.csv(&text)?,
        "html" | "htm" => result.text(&html2text::from_read(text.as_bytes(), 160)),
        "txt" => result.text(&text),
        _ => bail!("Unsupported report format"),
    }
    Ok(json!({"observations":result.observations,"metrics":result.metrics}))
}

pub(super) fn detect(bytes: &[u8]) -> &'static str {
    let start = bytes
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(bytes)
        .trim_ascii_start();
    if start.starts_with(b"{") || start.starts_with(b"[") {
        "json"
    } else if start.starts_with(b"<") {
        if start
            .get(..5)
            .is_some_and(|head| head.eq_ignore_ascii_case(b"<html"))
            || start
                .get(..14)
                .is_some_and(|head| head.eq_ignore_ascii_case(b"<!doctype html"))
        {
            "html"
        } else {
            "xml"
        }
    } else if start
        .split(|byte| *byte == b'\n')
        .next()
        .is_some_and(|first| {
            !first.contains(&b':')
                && !first.contains(&b'=')
                && (first.contains(&b',') || first.contains(&b';'))
        })
    {
        "csv"
    } else {
        "txt"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn supported_formats_yield_typed_data_without_exporting_text() {
        for (format, value) in [
            ("txt", "temperature: 43\npassword: PRIVATE"),
            ("csv", "metric,value\r\n\"temperature\",\"43\"\r\npassword,PRIVATE"),
            ("json", r#"{"nested":{"temperature":43,"password":"PRIVATE"}}"#),
            ("xml", "<system><temperature>43</temperature><password>PRIVATE</password></system>"),
            ("html", "<html><p>temperature: 43</p><script>PRIVATE</script><p>password: PRIVATE</p></html>"),
        ] {
            let result = analyze(format, value.as_bytes()).unwrap();
            assert_eq!(result["metrics"]["temperature_c"], json!(43.0), "{format}");
            assert!(!result.to_string().contains("PRIVATE"), "{format}");
        }
        assert!(analyze("xml", b"<!DOCTYPE x SYSTEM 'file:///secret'><x/>").is_err());
        assert!(analyze("csv", b"temperature,\"43").is_err());
        assert_eq!(
            analyze("txt", b"serial: 12345678").unwrap()["metrics"],
            json!({})
        );
    }
}
