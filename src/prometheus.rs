//! Parser for the Prometheus text exposition format (the subset servers expose at `/metrics`).

use std::collections::BTreeMap;

/// Bounds on target-controlled exposition input so a hostile `/metrics` cannot exhaust memory.
const MAX_SAMPLES: usize = 250_000;
const MAX_LINE_BYTES: usize = 16 * 1024;
const MAX_LABELS: usize = 64;
const MAX_LABEL_KEY_CHARS: usize = 64;
const MAX_LABEL_VALUE_CHARS: usize = 256;
/// Maximum distinct label groups retained for any one metric family.
pub(crate) const MAX_GROUP_ENTRIES: usize = 64;

/// One sample line: a metric name, zero or more labels, and a numeric value.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Sample {
    pub(crate) name: String,
    pub(crate) labels: Vec<(String, String)>,
    pub(crate) value: f64,
}

impl Sample {
    /// Looks up a label value by key.
    pub(crate) fn label(&self, key: &str) -> Option<&str> {
        self.labels
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// Parses every valid sample line, silently skipping comments, blanks, and malformed lines.
pub(crate) fn parse(input: &str) -> Vec<Sample> {
    input
        .lines()
        .filter(|line| line.len() <= MAX_LINE_BYTES)
        .filter_map(parse_line)
        .take(MAX_SAMPLES)
        .collect()
}

fn truncate_chars(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        value.to_string()
    } else {
        value.chars().take(max).collect()
    }
}

fn parse_line(line: &str) -> Option<Sample> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }

    let (name, labels, rest) = match line.find('{') {
        Some(open) => {
            let name = line[..open].trim();
            if name.is_empty() {
                return None;
            }
            let (labels, rest) = parse_labels(&line[open + 1..])?;
            (name, labels, rest.trim_start())
        }
        None => {
            let (name, rest) = line.split_once(char::is_whitespace)?;
            (name, Vec::new(), rest.trim_start())
        }
    };

    let value_token = rest.split_whitespace().next()?;
    let value: f64 = value_token.parse().ok()?;
    Some(Sample {
        name: name.to_string(),
        labels,
        value,
    })
}

/// Parses `key="value", ... }` and returns the labels plus the remainder after the brace.
fn parse_labels(input: &str) -> Option<(Vec<(String, String)>, &str)> {
    let mut chars = input.char_indices().peekable();
    let mut labels = Vec::new();

    loop {
        while let Some(&(_, c)) = chars.peek() {
            if c.is_whitespace() || c == ',' {
                chars.next();
            } else {
                break;
            }
        }

        let &(start, c) = chars.peek()?;
        if c == '}' {
            return Some((labels, &input[start + c.len_utf8()..]));
        }

        let mut key = String::new();
        loop {
            let (_, ch) = chars.next()?;
            match ch {
                '=' => break,
                c if c.is_whitespace() => {}
                other => key.push(other),
            }
        }

        if labels.len() >= MAX_LABELS {
            return None;
        }
        match chars.next() {
            Some((_, '"')) => {}
            _ => return None,
        }
        let mut value = String::new();
        let mut closed = false;
        while let Some((_, ch)) = chars.next() {
            match ch {
                '\\' => match chars.next() {
                    Some((_, 'n')) => value.push('\n'),
                    Some((_, other)) => value.push(other),
                    None => return None,
                },
                '"' => {
                    closed = true;
                    break;
                }
                other => value.push(other),
            }
        }
        if !closed {
            return None;
        }
        labels.push((
            truncate_chars(&key, MAX_LABEL_KEY_CHARS),
            truncate_chars(&value, MAX_LABEL_VALUE_CHARS),
        ));
    }
}

/// Sums all series of `name`. Returns `None` when the metric is absent.
pub(crate) fn sum(samples: &[Sample], name: &str) -> Option<f64> {
    let mut total = 0.0;
    let mut seen = false;
    for sample in samples.iter().filter(|s| s.name == name) {
        total += sample.value;
        seen = true;
    }
    seen.then_some(total)
}

/// Sums the series of `name` grouped by the value of one label.
pub(crate) fn sums_by_label(samples: &[Sample], name: &str, label: &str) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    for sample in samples.iter().filter(|s| s.name == name) {
        if let Some(key) = sample.label(label)
            && (out.len() < MAX_GROUP_ENTRIES || out.contains_key(key))
        {
            *out.entry(key.to_string()).or_insert(0.0) += sample.value;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_and_labelled_samples() {
        let text = "\
# HELP vllm:num_requests_running Number of requests running.
# TYPE vllm:num_requests_running gauge
vllm:num_requests_running{engine=\"0\",model_name=\"example-model\"} 2.0
vllm:num_requests_waiting{engine=\"0\",model_name=\"example-model\"} 0.0 1700000000000
python_info{implementation=\"CPython\",version=\"3.12.3\"} 1.0
vllm:num_requests_running{engine=\"0\"} 3.0 # {trace_id=\"abc\"} 0.5
";
        let samples = parse(text);
        assert_eq!(samples.len(), 4);
        assert_eq!(samples[0].name, "vllm:num_requests_running");
        assert_eq!(samples[0].label("model_name"), Some("example-model"));
        assert_eq!(samples[0].value, 2.0);
        assert_eq!(samples[1].value, 0.0);
        assert_eq!(samples[2].label("version"), Some("3.12.3"));
        // Exemplar payloads after `#` are ignored; timestamps after the value are already skipped.
        assert_eq!(samples[3].name, "vllm:num_requests_running");
        assert_eq!(samples[3].value, 3.0);
    }

    #[test]
    fn handles_escapes_infinity_and_malformed_lines() {
        let text = "\
weird{a=\"say \\\"hi\\\"\",b=\"line\\nbreak\"} 1.5
bucket{le=\"+Inf\"} 4.0
not_a_number 12x
{broken} 1
empty_after_brace{} 3
missing_value
";
        let samples = parse(text);
        assert_eq!(samples.len(), 3);
        assert_eq!(samples[0].label("a"), Some("say \"hi\""));
        assert_eq!(samples[0].label("b"), Some("line\nbreak"));
        assert_eq!(samples[1].value, 4.0);
        assert_eq!(samples[1].label("le"), Some("+Inf"));
        assert_eq!(samples[2].name, "empty_after_brace");
    }

    #[test]
    fn caps_long_label_values_and_group_cardinality() {
        let long = "x".repeat(MAX_LABEL_VALUE_CHARS + 50);
        let line = format!("m{{reason=\"{long}\"}} 1\n");
        let samples = parse(&line);
        assert_eq!(
            samples[0].label("reason").unwrap().chars().count(),
            MAX_LABEL_VALUE_CHARS
        );

        let mut text = String::new();
        for index in 0..(MAX_GROUP_ENTRIES + 20) {
            text.push_str(&format!("m{{reason=\"r{index}\"}} 1\n"));
        }
        let samples = parse(&text);
        assert_eq!(samples.len(), MAX_GROUP_ENTRIES + 20);
        let grouped = sums_by_label(&samples, "m", "reason");
        assert_eq!(grouped.len(), MAX_GROUP_ENTRIES);
    }

    #[test]
    fn sums_metric_families() {
        let text = "\
a{reason=\"stop\"} 10
a{reason=\"length\"} 2
a{reason=\"stop\"} 5
b 7
";
        let samples = parse(text);
        assert_eq!(sum(&samples, "a"), Some(17.0));
        assert_eq!(sum(&samples, "missing"), None);
        let by_reason = sums_by_label(&samples, "a", "reason");
        assert_eq!(by_reason.get("stop"), Some(&15.0));
        assert_eq!(by_reason.get("length"), Some(&2.0));
    }
}
