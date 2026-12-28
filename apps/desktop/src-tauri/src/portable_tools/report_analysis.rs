use std::{collections::BTreeMap, fmt};

use anyhow::{bail, ensure, Context, Result};
use chrono::{DateTime, Utc};
use quick_xml::{events::Event, Reader};
use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{json, Value};

const PAIR_LIMIT: usize = 4000;

#[derive(Clone, Default)]
struct Location {
    device: Option<usize>,
    timestamp: Option<DateTime<Utc>>,
    line: Option<usize>,
}

#[derive(Default)]
pub(super) struct Evidence {
    values: Vec<Value>,
    devices: BTreeMap<String, usize>,
    custom_metrics: BTreeMap<String, usize>,
    pairs: usize,
    limited: bool,
}

fn normalize(key: &str) -> String {
    key.trim().to_ascii_lowercase().replace([' ', '-'], "_")
}

fn device_key(key: &str) -> bool {
    matches!(key, "device" | "device_id" | "disk" | "disk_id" | "sensor")
}

fn private_key(key: &str) -> bool {
    key.split(|c: char| !c.is_ascii_alphanumeric()).any(|part| {
        matches!(
            part,
            "password"
                | "credential"
                | "credentials"
                | "secret"
                | "token"
                | "key"
                | "serial"
                | "email"
                | "user"
                | "username"
                | "account"
                | "path"
                | "authorization"
                | "cookie"
                | "document"
                | "photo"
        )
    })
}

fn alias(values: &mut BTreeMap<String, usize>, key: &str) -> usize {
    let next = values.len() + 1;
    *values.entry(key.to_owned()).or_insert(next)
}

fn unit(value: &str) -> Option<&'static str> {
    match value.trim().to_ascii_lowercase().as_str() {
        "°c" | "℃" => Some("°C"),
        "%" => Some("%"),
        "mib" => Some("MiB"),
        "gib" => Some("GiB"),
        "ms" => Some("ms"),
        "mib/s" => Some("MiB/s"),
        "v" => Some("V"),
        "w" => Some("W"),
        "mhz" => Some("MHz"),
        "ghz" => Some("GHz"),
        "rpm" => Some("rpm"),
        "h" => Some("h"),
        _ => None,
    }
}

fn measurement(value: &str) -> Option<(f64, Option<&'static str>)> {
    let value = value.trim();
    if let Ok(number) = value.parse::<f64>() {
        return number.is_finite().then_some((number, None));
    }
    let split = value.find(|c: char| !matches!(c, '0'..='9' | '.' | '+' | '-' | 'e' | 'E'))?;
    let number: f64 = value[..split].parse().ok()?;
    Some((number, Some(unit(&value[split..])?))).filter(|_| number.is_finite())
}

impl Evidence {
    fn context(&mut self, location: &mut Location, key: &str, value: &str) -> bool {
        if device_key(key) {
            location.device =
                (!value.trim().is_empty()).then(|| alias(&mut self.devices, value.trim()));
        } else if matches!(key, "timestamp" | "time_utc") {
            location.timestamp = DateTime::parse_from_rfc3339(value.trim())
                .ok()
                .map(|date| date.with_timezone(&Utc));
        } else {
            return false;
        }
        true
    }

    fn pair(&mut self, key: &str, value: &str, location: &Location) {
        if self.pairs >= PAIR_LIMIT {
            self.limited = true;
            return;
        }
        self.pairs += 1;
        let key = normalize(key);
        if private_key(&key) || device_key(&key) || matches!(key.as_str(), "timestamp" | "time_utc")
        {
            return;
        }
        let (name, value, unit, anomaly) = if key == "smart_passed" {
            let Ok(value) = value.trim().parse::<bool>() else {
                return;
            };
            (
                "smart_passed".to_owned(),
                json!(value),
                None,
                (!value).then_some("smart_failed"),
            )
        } else {
            let Some((number, explicit_unit)) = measurement(value) else {
                return;
            };
            let known = match key.as_str() {
                "temperature" | "temperature_c" | "cpu_temperature_c" | "gpu_temperature_c" => {
                    Some(("temperature_c", Some("°C"), -50., 180.))
                }
                "cpu_load" | "cpu_load_pct" | "usage_pct" => {
                    Some(("cpu_load_pct", Some("%"), 0., 100.))
                }
                "memory_load_pct" => Some(("memory_load_pct", Some("%"), 0., 100.)),
                "memory_total_mib" | "memory_mb" => {
                    Some(("memory_total_mib", Some("MiB"), 1., 100_000_000.))
                }
                "free_disk_mib" | "free_space_mib" => {
                    Some(("free_space_mib", Some("MiB"), 0., 100_000_000_000.))
                }
                "power_on_hours" => Some(("power_on_hours", Some("h"), 0., 2_000_000.)),
                "cores" | "number_of_cores" => Some(("cores", None, 1., 4096.)),
                "threads" | "number_of_threads" => Some(("threads", None, 1., 4096.)),
                "error_count" | "media_errors" => Some(("error_count", None, 0., 4_294_967_295.)),
                "nvme_critical_warning" => Some(("nvme_critical_warning", None, 0., 255.)),
                "latency_ms" | "mean_latency_ms" => Some(("latency_ms", Some("ms"), 0., 100_000.)),
                "throughput_mib_per_second" => {
                    Some(("throughput_mib_per_second", Some("MiB/s"), 0., 10_000_000.))
                }
                _ => None,
            };
            if let Some((name, expected_unit, min, max)) = known {
                if explicit_unit.is_some() && explicit_unit != expected_unit {
                    return;
                }
                let anomaly = if !(min..=max).contains(&number) {
                    Some("outside_parser_range")
                } else if name == "error_count" && number > 0. {
                    Some("nonzero_error_count")
                } else if name == "nvme_critical_warning" && number > 0. {
                    Some("nvme_warning")
                } else {
                    None
                };
                let value = (min..=max).contains(&number).then_some(number);
                (name.to_owned(), json!(value), expected_unit, anomaly)
            } else {
                // Arbitrary strings and untyped numbers stay in the local original.
                let Some(unit) = explicit_unit else { return };
                if number.abs() > 1_000_000_000_000. {
                    return;
                }
                let id = alias(&mut self.custom_metrics, &key);
                (format!("custom_{id}"), json!(number), Some(unit), None)
            }
        };
        let mut item = json!({"metric":name,"value":value,"field":self.pairs});
        if let Some(unit) = unit {
            item["unit"] = json!(unit);
        }
        if let Some(line) = location.line {
            item["line"] = json!(line);
        }
        if let Some(device) = location.device {
            item["device"] = json!(device);
        }
        if let Some(time) = location.timestamp {
            item["timestamp"] = json!(time);
        }
        if let Some(anomaly) = anomaly {
            item["anomaly"] = json!(anomaly);
        }
        self.values.push(item);
    }

    pub(super) fn page(&self, metric: Option<&str>, offset: usize, limit: usize) -> Value {
        let matches = |value: &&Value| metric.is_none_or(|name| value["metric"] == name);
        let total = self.values.iter().filter(matches).count();
        let data = self
            .values
            .iter()
            .filter(matches)
            .skip(offset)
            .take(limit)
            .collect::<Vec<_>>();
        json!({"evidence":data,"matches":total,"limited":self.limited,
            "next_offset":(total > offset.saturating_add(limit)).then(|| offset + limit)})
    }

    fn text(&mut self, text: &str) {
        let mut location = Location::default();
        for (index, line) in text.lines().enumerate() {
            if index == PAIR_LIMIT {
                self.limited = true;
                break;
            }
            location.line = Some(index + 1);
            let line = line.trim_matches([' ', '|', '│']);
            if let Some(section) = line
                .strip_prefix('[')
                .and_then(|line| line.strip_suffix(']'))
            {
                location = Location::default();
                self.context(&mut location, "device", section);
            } else if let Some((key, value)) = line.split_once([':', '=', '\t', '|', '│']) {
                if !self.context(&mut location, &normalize(key), value) {
                    self.pair(key, value, &location);
                }
            }
        }
    }

    fn json(&mut self, node: &Raw, parent: &str, location: &Location, depth: usize) {
        if depth > 16 || self.pairs >= PAIR_LIMIT {
            self.limited = true;
            return;
        }
        match node {
            Raw::Object(object) => {
                let mut location = location.clone();
                for (key, node) in object {
                    if let Raw::Scalar(value) = node {
                        self.context(&mut location, &normalize(key), value);
                    }
                }
                for (key, node) in object {
                    if self.pairs >= PAIR_LIMIT {
                        self.limited = true;
                        break;
                    }
                    match node {
                        Raw::Scalar(value) => {
                            let name = match (parent, key.as_str()) {
                                ("smart_status", "passed") => "smart_passed",
                                ("temperature", "current") => "temperature_c",
                                ("power_on_time", "hours") => "power_on_hours",
                                ("nvme_smart_health_information_log", "critical_warning") => {
                                    "nvme_critical_warning"
                                }
                                _ => key,
                            };
                            self.pair(name, value, &location);
                        }
                        _ if !private_key(&normalize(key)) => {
                            self.json(node, key, &location, depth + 1)
                        }
                        _ => {}
                    }
                }
            }
            Raw::Array(values) => {
                for value in values {
                    if self.pairs >= PAIR_LIMIT {
                        self.limited = true;
                        break;
                    }
                    self.json(value, parent, location, depth + 1);
                }
            }
            Raw::Scalar(_) => {}
        }
    }

    fn xml(&mut self, text: &str) -> Result<()> {
        let mut input = Reader::from_str(text);
        input.config_mut().trim_text(true);
        let mut tags: Vec<(String, Location, bool)> = Vec::new();
        let mut root = false;
        for _ in 0..8000 {
            match input.read_event()? {
                Event::Start(node) => {
                    ensure!(
                        tags.len() < 32 && (!tags.is_empty() || !root),
                        "Invalid XML structure"
                    );
                    let name = String::from_utf8_lossy(node.local_name().as_ref()).into_owned();
                    let mut location = tags
                        .last()
                        .map_or_else(Location::default, |tag| tag.1.clone());
                    let private =
                        private_key(&normalize(&name)) || tags.last().is_some_and(|tag| tag.2);
                    for attribute in node.attributes() {
                        let attribute = attribute?;
                        let key = normalize(&String::from_utf8_lossy(
                            attribute.key.local_name().as_ref(),
                        ));
                        let key = if key == "id" && device_key(&normalize(&name)) {
                            "device"
                        } else {
                            &key
                        };
                        if device_key(key) || matches!(key, "timestamp" | "time_utc") {
                            self.context(&mut location, key, &attribute.unescape_value()?);
                        }
                    }
                    tags.push((name, location, private));
                    root = true;
                }
                Event::Empty(_) if tags.is_empty() => {
                    ensure!(!root, "Multiple XML roots");
                    root = true;
                }
                Event::End(_) => {
                    tags.pop().context("Unmatched XML end tag")?;
                }
                Event::Text(content) => {
                    if let Some((tag, location, false)) = tags.last() {
                        self.pair(tag, &content.decode()?, location);
                    }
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
        self.limited |= rows.len() == 256;
        let Some(headers) = rows.first() else {
            return Ok(());
        };
        let column = |names: &[&str]| {
            headers
                .iter()
                .position(|key| names.contains(&normalize(key).as_str()))
        };
        let two_columns = column(&["metric", "key", "name"]).zip(column(&["value"]));
        for (index, row) in rows
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(_, row)| row.len() == headers.len())
        {
            let mut location = Location {
                line: Some(index + 1),
                ..Location::default()
            };
            for (key, value) in headers.iter().zip(row) {
                self.context(&mut location, &normalize(key), value);
            }
            if let Some((name, value)) = two_columns {
                let measurement = column(&["unit"])
                    .filter(|&unit| !row[unit].trim().is_empty())
                    .map_or_else(
                        || row[value].clone(),
                        |unit| format!("{} {}", row[value], row[unit]),
                    );
                self.pair(&row[name], &measurement, &location);
            } else {
                for (key, value) in headers.iter().zip(row) {
                    self.pair(key, value, &location);
                }
            }
        }
        Ok(())
    }
}

// JSON objects can repeat keys. Preserve their input order and every sample.
enum Raw {
    Object(Vec<(String, Raw)>),
    Array(Vec<Raw>),
    Scalar(String),
}

impl<'de> Deserialize<'de> for Raw {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Ordered;
        impl<'de> Visitor<'de> for Ordered {
            type Value = Raw;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON value")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Raw, M::Error> {
                let mut values = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    values.push(entry);
                }
                Ok(Raw::Object(values))
            }
            fn visit_seq<S: SeqAccess<'de>>(self, mut items: S) -> Result<Raw, S::Error> {
                let mut values = Vec::new();
                while let Some(value) = items.next_element()? {
                    values.push(value);
                }
                Ok(Raw::Array(values))
            }
            fn visit_str<E>(self, value: &str) -> Result<Raw, E> {
                Ok(Raw::Scalar(value.to_owned()))
            }
            fn visit_bool<E>(self, value: bool) -> Result<Raw, E> {
                Ok(Raw::Scalar(value.to_string()))
            }
            fn visit_i64<E>(self, value: i64) -> Result<Raw, E> {
                Ok(Raw::Scalar(value.to_string()))
            }
            fn visit_u64<E>(self, value: u64) -> Result<Raw, E> {
                Ok(Raw::Scalar(value.to_string()))
            }
            fn visit_f64<E>(self, value: f64) -> Result<Raw, E> {
                Ok(Raw::Scalar(value.to_string()))
            }
            fn visit_unit<E>(self) -> Result<Raw, E> {
                Ok(Raw::Scalar(String::new()))
            }
        }
        input.deserialize_any(Ordered)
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

pub(super) fn analyze(format: &str, bytes: &[u8]) -> Result<Evidence> {
    ensure!(bytes.len() <= 256 * 1024, "Report exceeds analysis budget");
    let text = decode(bytes)?;
    let mut result = Evidence::default();
    match format {
        "json" => result.json(&serde_json::from_str(&text)?, "", &Location::default(), 0),
        "xml" => result.xml(&text)?,
        "csv" => result.csv(&text)?,
        "html" | "htm" => result.text(&html2text::from_read(text.as_bytes(), 160)),
        "txt" => result.text(&text),
        _ => bail!("Unsupported report format"),
    }
    Ok(result)
}

pub(super) fn detect(bytes: &[u8]) -> &'static str {
    let decoded = if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        decode(bytes).ok()
    } else {
        None
    };
    let bytes = decoded.as_deref().map_or(bytes, str::as_bytes);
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
            ("txt", "temperature: 43\npassword: 987 V\nPRIVATE: abc"),
            ("csv", "metric,value\r\n\"temperature\",\"43\"\r\npassword,PRIVATE"),
            ("json", r#"{"nested":{"temperature":43,"password":{"temperature":987},"email":"PRIVATE"}}"#),
            ("xml", "<system><temperature>43</temperature><password><temperature>987</temperature></password></system>"),
            ("html", "<html><p>temperature: 43</p><script>PRIVATE</script><p>password: PRIVATE</p></html>"),
        ] {
            let result = analyze(format, value.as_bytes()).unwrap().page(None, 0, 4);
            assert_eq!(result["matches"], 1, "{format}: {result}");
            assert_eq!(result["evidence"][0]["value"], json!(43.0), "{format}");
            assert!(!result.to_string().contains("PRIVATE"), "{format}");
        }
        assert!(analyze("xml", b"<!DOCTYPE x SYSTEM 'file:///secret'><x/>").is_err());
        assert!(analyze("csv", b"temperature,\"43").is_err());
        assert_eq!(
            analyze(
                "txt",
                b"serial: 12345678\naccount_id: 1234 V\nunknown_id: 87654"
            )
            .unwrap()
            .page(None, 0, 4)["matches"],
            0
        );
    }

    #[test]
    fn evidence_keeps_duplicate_keys_devices_timestamps_and_source_order() {
        let evidence = analyze("json", br#"[
            {"device":"PRIVATE_A","timestamp":"2026-01-01T10:00:00+02:00","temperature":40,"temperature":41},
            {"device":"PRIVATE_B","temperature":57,"new_measurement":"12.5 V","smart_passed":false}
        ]"#).unwrap();
        let first = evidence.page(Some("temperature_c"), 0, 2);
        let next = evidence.page(Some("temperature_c"), 2, 2);
        assert_eq!(first["next_offset"], 2);
        assert_eq!(first["evidence"][0]["value"], 40.);
        assert_eq!(first["evidence"][1]["value"], 41.);
        assert_eq!(first["evidence"][0]["field"], 3);
        assert_eq!(first["evidence"][1]["field"], 4);
        assert_eq!(first["evidence"][1]["device"], 1);
        assert_eq!(first["evidence"][0]["timestamp"], "2026-01-01T08:00:00Z");
        assert_eq!(next["evidence"][0]["device"], 2);
        assert_eq!(next["evidence"][0]["value"], 57.);
        assert_eq!(next["next_offset"], Value::Null);
        let custom = evidence.page(Some("custom_1"), 0, 1);
        assert_eq!(custom["evidence"][0]["value"], 12.5);
        assert_eq!(custom["evidence"][0]["unit"], "V");
        assert!(!custom.to_string().contains("new_measurement"));
        assert!(!evidence.page(None, 0, 12).to_string().contains("PRIVATE"));
        assert_eq!(
            evidence.page(Some("smart_passed"), 0, 1)["evidence"][0]["anomaly"],
            "smart_failed"
        );
    }

    #[test]
    fn smartctl_stdout_retains_health_measurements_without_drive_identifiers() {
        let page = analyze(
            "json",
            br#"{
            "smart_status":{"passed":false}, "serial_number":"PRIVATE_SERIAL",
            "temperature":{"current":44}, "power_on_time":{"hours":101},
            "nvme_smart_health_information_log":{"critical_warning":4,"media_errors":9}
        }"#,
        )
        .unwrap()
        .page(None, 0, 12);
        assert_eq!(page["matches"], 5);
        assert_eq!(page["evidence"][0]["anomaly"], "smart_failed");
        assert_eq!(page["evidence"][1]["value"], 44.);
        assert_eq!(page["evidence"][2]["value"], 101.);
        assert_eq!(page["evidence"][3]["anomaly"], "nvme_warning");
        assert!(!page.to_string().contains("PRIVATE_SERIAL"));
    }

    #[test]
    fn xml_devices_and_utf16_streams_keep_context() {
        let xml = r#"<devices><disk id="host-serial-A"><temperature>41</temperature></disk>
            <disk id="host-serial-B" timestamp="2026-01-02T00:00:00Z"><temperature>42</temperature></disk></devices>"#;
        let mut bytes = vec![0xff, 0xfe];
        bytes.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(detect(&bytes), "xml");
        let page = analyze("xml", &bytes).unwrap().page(None, 0, 4);
        assert_eq!(page["evidence"][0]["device"], 1);
        assert_eq!(page["evidence"][1]["device"], 2);
        assert_eq!(page["evidence"][1]["timestamp"], "2026-01-02T00:00:00Z");
        assert!(!page.to_string().contains("host-serial"));
    }

    #[test]
    fn csv_preserves_samples_context_and_reports_truncation() {
        let mut csv = "metric,value,unit,device,timestamp\n".to_owned();
        for n in 0..260 {
            csv.push_str(&format!(
                "temperature,{n},°C,drive-{},2026-01-01T00:00:00Z\n",
                n % 2
            ));
        }
        let evidence = analyze("csv", csv.as_bytes()).unwrap();
        let first = evidence.page(None, 0, 2);
        assert_eq!(first["matches"], 255);
        assert_eq!(first["limited"], true);
        assert_eq!(first["evidence"][0]["line"], 2);
        assert_eq!(first["evidence"][1]["line"], 3);
        assert_eq!(first["evidence"][0]["device"], 1);
        assert_eq!(first["evidence"][1]["device"], 2);
        assert_eq!(
            evidence.page(None, 200, 1)["evidence"][0]["anomaly"],
            "outside_parser_range"
        );
    }
}
