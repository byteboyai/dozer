// Decode the Accessibility.getFullAXTree result from a probe report.
//
// Usage: decode_ax_tree <report.jsonl>
use std::io::BufRead;

fn main() {
    let path = std::env::args().nth(1).expect("report.jsonl path");
    let file = std::fs::File::open(&path).expect("open report");
    for line in std::io::BufReader::new(file).lines() {
        let Ok(line) = line else { continue };
        let Ok(row) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if row.get("event").and_then(|value| value.as_str()) != Some("devtools_result") {
            continue;
        }
        let Some(data) = row.get("data") else {
            continue;
        };
        if data.get("method").and_then(|value| value.as_str())
            != Some("Accessibility.getFullAXTree")
        {
            continue;
        }
        let Some(body) = data.get("body").and_then(|value| value.as_str()) else {
            continue;
        };
        let nodes =
            dozer_browser_use::ax::decode_ax_tree(body, dozer_browser_use::ax::MAX_AX_NODES)
                .expect("decode AX tree");
        let named: Vec<_> = nodes
            .iter()
            .filter(|node| !node.name.is_empty())
            .take(40)
            .map(|node| {
                serde_json::json!({
                    "role": node.role,
                    "name": node.name,
                    "ignored": node.ignored,
                    "disabled": node.disabled,
                    "focused": node.focused,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::json!({ "nodes": nodes.len(), "named": named })
        );
        return;
    }
    eprintln!("no Accessibility.getFullAXTree result with a retained body");
    std::process::exit(1);
}
