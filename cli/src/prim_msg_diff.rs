//! THE OLD-VERSUS-NEW DIFFERENTIAL TEST of `msg`: the catalogue read as a JSON value by
//! hand before, msgh_lib::Catalog (the one parse and render) now — every message of the
//! catalogue and an unknown number, with and without parameters; no divergence expected.
use serde_json::Value;

fn legacy(n: u32, args: &[(&str, &str)]) -> String {
    let cat: Value = serde_yaml::from_str(super::MESSAGES).unwrap_or(Value::Null);
    let m = &cat["messages"][n.to_string()];
    let sev = m["severity"].as_str().unwrap_or("E");
    let mut text = m["text"].as_str().unwrap_or("(no text)").to_string();
    for (k, v) in args {
        text = text.replace(&format!("{{{k}}}"), v);
    }
    format!("HLTH{n:04}{sev} {text}")
}

#[test]
fn msg_is_msgh_catalog_render() {
    let cat: Value = serde_yaml::from_str(super::MESSAGES).unwrap();
    let mut numbers: Vec<u32> = cat["messages"].as_object().unwrap().keys().map(|k| k.parse().unwrap()).collect();
    numbers.extend([0, 9999, 70000]);
    let mut inputs = Vec::new();
    for n in &numbers {
        inputs.push(format!("{n}"));
        inputs.push(format!("{n}+"));
    }
    let args: &[(&str, &str)] = &[("reason", "R"), ("family", "F"), ("name", "N"), ("path", "P"), ("check", "C"), ("command", "X")];
    let run = |l: &str, f: &dyn Fn(u32, &[(&str, &str)]) -> String| {
        let (n, with) = l.strip_suffix('+').map(|n| (n, true)).unwrap_or((l, false));
        f(n.parse().unwrap(), if with { args } else { &[] })
    };
    for l in &inputs {
        assert_eq!(run(l, &legacy), run(l, &super::msg), "message {l}");
    }
}
