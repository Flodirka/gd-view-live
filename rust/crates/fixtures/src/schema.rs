//! Contract schema validation (T146 acceptance).
//!
//! Every `*.schema.json` under `contract/schema/` is compiled as JSON Schema
//! draft 2020-12 (the `$schema` keyword inside each file selects the dialect)
//! and every entry of its root `examples` keyword is validated against it.

use serde_json::Value;
use std::path::Path;

pub struct SchemaReport {
    pub schemas: usize,
    pub examples: usize,
    pub errors: Vec<String>,
}

/// Compile and check every schema file in `schema_dir`.
pub fn validate_schemas(schema_dir: &Path) -> Result<SchemaReport, String> {
    let mut report = SchemaReport {
        schemas: 0,
        examples: 0,
        errors: Vec::new(),
    };
    let entries =
        std::fs::read_dir(schema_dir).map_err(|e| format!("read {}: {e}", schema_dir.display()))?;
    let mut files: Vec<_> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.extension().map(|ext| ext == "json").unwrap_or(false))
        .collect();
    files.sort();
    let mut schemas = Vec::new();
    for path in files {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let schema: Value =
            serde_json::from_str(&text).map_err(|e| format!("parse {name}: {e}"))?;
        let dialect = schema
            .get("$schema")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !dialect.contains("2020-12") {
            report
                .errors
                .push(format!("{name}: $schema is not draft 2020-12 ({dialect})"));
            continue;
        }
        schemas.push((name, schema));
    }
    let mut options = jsonschema::options();
    for (name, schema) in &schemas {
        if let Some(id) = schema["$id"].as_str() {
            let resource = jsonschema::Resource::from_contents(schema.clone())
                .map_err(|error| format!("register {name}: {error}"))?;
            options = options.with_resource(id, resource);
        }
    }
    for (name, schema) in schemas {
        let compiled = match options.build(&schema) {
            Ok(compiled) => compiled,
            Err(e) => {
                report.errors.push(format!("{name}: compile failed: {e}"));
                continue;
            }
        };
        report.schemas += 1;
        if let Some(Value::Array(examples)) = schema.get("examples") {
            for (index, example) in examples.iter().enumerate() {
                report.examples += 1;
                let mut details = Vec::new();
                for error in compiled.iter_errors(example) {
                    details.push(format!("{}: {}", error.instance_path, error));
                }
                if !details.is_empty() {
                    report.errors.push(format!(
                        "{name} example[{index}]: {} error(s): {}",
                        details.len(),
                        details.join("; ")
                    ));
                }
            }
        }
    }
    Ok(report)
}
