use std::fs;
use std::io::{self, Write as IoWrite};
use std::path::Path;
use std::sync::LazyLock;

use i18n_convert::convert::check_conversion;
use i18n_convert::detect::{detect_best, detect_format};
use i18n_convert::formats::FormatRegistry;
use i18n_convert::ir::{FormatId, I18nResource, Placeholder, WarningSeverity};
use regex::Regex;
use thiserror::Error;

use crate::cli::{Cli, StrategyConfig};
use crate::strategies::{self, StrategyPipeline};

#[derive(Error, Debug)]
pub enum PseudoError {
    #[error("Ambiguous format for {path}: multiple candidates with equal confidence: {candidates}. Use -f to specify.")]
    AmbiguousFormat { path: String, candidates: String },

    #[error("No format detected for {path}. Use -f to specify.")]
    NoFormat { path: String },

    #[error("Unknown format: {0}")]
    UnknownFormat(String),

    #[error("Parse error: {0}")]
    Parse(String),

    #[error("Write error: {0}")]
    Write(String),

    #[error("IO error: {0}")]
    Io(#[from] io::Error),

    #[error("Invalid arguments: {0}")]
    InvalidArgs(String),
}

/// Main entry point: process all files according to CLI args.
pub fn run(cli: &Cli) -> Result<(), PseudoError> {
    let config = StrategyConfig::from_cli(cli);
    let pipeline = strategies::build_pipeline(&config);
    let registry = FormatRegistry::new();

    // Validate multi-file requires -o or --in-place
    if cli.files.len() > 1 && cli.output.is_none() && !cli.in_place {
        return Err(PseudoError::InvalidArgs(
            "Multiple files require -o <directory> or --in-place".to_string(),
        ));
    }

    // Validate expansion ratio if provided
    if let Some(ratio) = config.expansion {
        if !(1.0..=3.0).contains(&ratio) {
            return Err(PseudoError::InvalidArgs(format!(
                "Expansion ratio must be between 1.0 and 3.0, got {ratio}"
            )));
        }
    }

    for file_path in &cli.files {
        process_file(file_path, cli, &pipeline, &registry)?;
    }

    Ok(())
}

/// Process a single file: detect format, parse, transform, write.
fn process_file(
    file_path: &str,
    cli: &Cli,
    pipeline: &StrategyPipeline,
    registry: &FormatRegistry,
) -> Result<(), PseudoError> {
    let path = Path::new(file_path);
    let content = fs::read(path)?;

    // Determine format
    let format_id = if let Some(ref fmt) = cli.format {
        // User-specified format: verify it exists
        if registry.get(fmt).is_none() {
            return Err(PseudoError::UnknownFormat(fmt.clone()));
        }
        fmt.clone()
    } else {
        // Auto-detect
        resolve_format(registry, path, &content)?
    };

    let entry = registry
        .get(&format_id)
        .ok_or_else(|| PseudoError::UnknownFormat(format_id.clone()))?;

    // Parse
    let mut resource = entry
        .parser
        .parse(&content)
        .map_err(|e| PseudoError::Parse(e.to_string()))?;

    // What the format reads but does not write, such as the other languages of
    // a table
    for warning in check_conversion(&resource, entry.writer.as_ref()) {
        if cli.in_place && warning.severity == WarningSeverity::Error {
            return Err(PseudoError::Write(format!(
                "{file_path} is left as it is: {}",
                warning.message
            )));
        }
        eprintln!("Warning: {file_path}: {}", warning.message);
    }

    // Transform entries
    transform_resource(&mut resource, pipeline);

    // Write
    let output_bytes = entry
        .writer
        .write(&resource)
        .map_err(|e| PseudoError::Write(e.to_string()))?;

    // Output
    write_output(file_path, &output_bytes, cli)?;

    Ok(())
}

/// Resolve format from auto-detection, erroring on ambiguity.
fn resolve_format(
    registry: &FormatRegistry,
    path: &Path,
    content: &[u8],
) -> Result<String, PseudoError> {
    let results = detect_format(registry, path, content);

    if results.is_empty() {
        return Err(PseudoError::NoFormat {
            path: path.display().to_string(),
        });
    }

    // Check for ambiguity: multiple candidates with the same top confidence
    let top_confidence = results[0].1;
    let top_candidates: Vec<&str> = results
        .iter()
        .filter(|(_, c)| *c == top_confidence)
        .map(|(id, _)| *id)
        .collect();

    if top_candidates.len() > 1 {
        return Err(PseudoError::AmbiguousFormat {
            path: path.display().to_string(),
            candidates: top_candidates.join(", "),
        });
    }

    // Use detect_best for the single best match
    detect_best(registry, path, content)
        .map(|s| s.to_string())
        .ok_or_else(|| PseudoError::NoFormat {
            path: path.display().to_string(),
        })
}

/// Write output to the appropriate destination.
fn write_output(file_path: &str, output: &[u8], cli: &Cli) -> Result<(), PseudoError> {
    if cli.in_place {
        // In-place: create backup (unless --no-backup), then overwrite
        if !cli.no_backup {
            let backup_path = format!("{file_path}.bak");
            fs::copy(file_path, &backup_path)?;
        }
        fs::write(file_path, output)?;
    } else if let Some(ref output_dir) = cli.output {
        // Write to output directory
        let out_path = Path::new(output_dir);
        fs::create_dir_all(out_path)?;
        let filename = Path::new(file_path).file_name().ok_or_else(|| {
            PseudoError::InvalidArgs(format!("Cannot extract filename from {file_path}"))
        })?;
        let dest = out_path.join(filename);
        fs::write(dest, output)?;
    } else {
        // Single file to stdout
        io::stdout().write_all(output)?;
    }

    Ok(())
}

/// Transform all entries in a resource using the strategy pipeline.
pub fn transform_resource(resource: &mut I18nResource, pipeline: &StrategyPipeline) {
    let is_markdown = resource.metadata.source_format == FormatId::Markdown;
    for entry in resource.entries.values_mut() {
        if entry.translatable == Some(false) {
            continue;
        }
        // A `.pot` or an XLIFF file from Angular has no translations yet.
        if entry.value.is_empty() {
            entry.fill_from_source();
        }
        let placeholders = std::mem::take(&mut entry.placeholders);
        entry.change_texts(|text| match is_markdown {
            true => transform_markdown(text, pipeline),
            false => transform_text(text, &placeholders, pipeline),
        });
        for variant in entry
            .device_variants
            .iter_mut()
            .flat_map(|v| v.values_mut())
        {
            for text in variant.texts_mut() {
                *text = transform_text(text, &placeholders, pipeline);
            }
        }
        entry.placeholders = placeholders;
    }
}

/// Transform a single text, but not its placeholders, tags and ICU syntax. Each
/// of them is one private-use character while the strategies run, so that none
/// can insert something in the middle.
pub fn transform_text(
    text: &str,
    placeholders: &[Placeholder],
    pipeline: &StrategyPipeline,
) -> String {
    let known = placeholders.iter().map(|p| p.original_syntax.as_str());
    let known: Vec<&str> = known.filter(|syntax| !syntax.is_empty()).collect();
    transform_all_but(text, &known, pipeline)
}

fn transform_all_but(text: &str, known: &[&str], pipeline: &StrategyPipeline) -> String {
    let mut protected = Protected::default();
    let working = protected.take_out(text, known);
    protected.put_back(&pipeline.apply(&working))
}

/// What makes a line of Markdown a heading, an item, a task or a quote
static MARK_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:(?:#{1,6}|[-*+](?:\s+\[[ xX]\])?|\d+[.)]|>)(?:\s+|$))*")
        .expect("valid regex")
});

/// Code, the targets of links and addresses in a line of Markdown
static CODE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"`[^`]+`|\]\([^()\s]*(?:\s+"[^"]*")?\)|https?://[^\s<>)]*[^\s<>).,;:!?]"#)
        .expect("valid regex")
});

/// Transform a section of a document line by line, so that a heading is still one.
/// Blocks of code stay as they are.
fn transform_markdown(section: &str, pipeline: &StrategyPipeline) -> String {
    // The mark that the block of code around a line ends with
    let mut fence: Option<(char, usize)> = None;
    let mut lines = Vec::new();
    for line in section.split('\n') {
        let text = line.trim();
        let mark = text.chars().next().filter(|c| ['`', '~'].contains(c));
        let length = mark.map_or(0, |mark| text.chars().take_while(|c| *c == mark).count());
        let is_code = fence.is_some() || length > 2;
        match (fence, mark) {
            (None, Some(mark)) if length > 2 => fence = Some((mark, length)),
            (Some((open, count)), Some(mark)) if mark == open && length == text.len() => {
                fence = fence.filter(|_| length < count);
            }
            _ => {}
        }
        // `[name]: address` is what a link refers to.
        let is_target = text.starts_with('[') && text.contains("]: ");
        lines.push(match is_code || is_target {
            true => line.to_string(),
            false => transform_line(line, pipeline),
        });
    }
    lines.join("\n")
}

fn transform_line(line: &str, pipeline: &StrategyPipeline) -> String {
    let transform = |text: &str| {
        let inner = text.trim();
        if !inner.contains(char::is_alphabetic) {
            return text.to_string();
        }
        let code: Vec<&str> = CODE_RE
            .find_iter(inner)
            .map(|found| found.as_str())
            .collect();
        text.replacen(inner, &transform_all_but(inner, &code, pipeline), 1)
    };
    let mark = MARK_RE.find(line).map_or(0, |mark| mark.end());
    let (mark, text) = line.split_at(mark);
    let is_table = text.starts_with('|');
    let cells = text.split('|').map(transform);
    match is_table {
        true => mark.to_string() + &cells.collect::<Vec<_>>().join("|"),
        false => mark.to_string() + &transform(text),
    }
}

/// The parts of a text that have to stay as they are
#[derive(Default)]
struct Protected(Vec<String>);

/// The first of the characters that stand for a protected part, in a range that
/// neither icon fonts nor the tags of `I18nEntry::change_texts` use.
const FIRST_PROTECTED: u32 = 0x10_A000;

/// `{count, plural,` and its kin, whose messages are texts
static ICU_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\{\s*[\w.]+\s*,\s*(?:plural|select|selectordinal)\s*,").expect("valid regex")
});

static PLACEHOLDER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"</?[a-zA-Z][^<>]*>",                                     // HTML tags
        r"|&(?:[a-zA-Z]+|#\d+|#x[0-9a-fA-F]+);",                   // HTML entities
        r"|\{\{[^{}]*\}\}",                                        // {{name}}
        r"|\{\s*[\w.]+\s*,\s*(?:plural|select|selectordinal)\s*,", // ICU, see above
        r"|[$%#]?\{[^{}]*\}", // {name}, {0:N2}, ${name}, %{name}
        r"|\[\[[^\[\]]+\]\]", // [[name]]
        r"|\$t\([^()]*\)|@(?:\.\w+)?:(?:\([^()]*\)|[\w.]+)", // links to other texts
        r"|%\([^()]+\)[a-zA-Z]", // %(name)s
        r"|%(?:\d+\$)?#@\w+@|%arg\b", // %#@files@
        r"|%[a-zA-Z_][a-zA-Z0-9_.-]*%", // %name%
        r"|%(?:\d+\$)?[-+0#']*\d*(?:\.(?:\d+|\*))?(?:hh?|ll?|[qLztj])?[@a-zA-KM-Z]", // %1$lld
        r"|%L?\d+",           // %1, %L2 in Qt
        r"|:[a-zA-Z_]\w*",    // :name
    ))
    .expect("valid regex")
});

impl Protected {
    fn add(&mut self, part: &str) -> char {
        let index = u32::try_from(self.0.len()).expect("fewer parts than characters");
        self.0.push(part.to_string());
        char::from_u32(FIRST_PROTECTED + index).expect("fewer parts than private characters")
    }

    /// Replace what is no text. `known` are placeholders the file format marks.
    fn take_out(&mut self, text: &str, known: &[&str]) -> String {
        let mut out = String::with_capacity(text.len());
        let mut end = 0;
        while end < text.len() {
            let marked = known
                .iter()
                .filter_map(|syntax| Some((text[end..].find(syntax)? + end, syntax.len())))
                .min();
            let found = PLACEHOLDER_RE.find_at(text, end);
            let found = found.map(|m| (m.start(), m.len()));
            let Some((start, length)) = marked.into_iter().chain(found).min_by_key(|f| f.0) else {
                break;
            };
            out.push_str(&text[end..start]);
            end = start + length;
            let close = matching_brace(text, start).filter(|_| ICU_RE.is_match(&text[start..]));
            let Some(close) = close else {
                out.push(self.add(&text[start..end]));
                continue;
            };
            // The messages of an ICU argument are texts, all around them is not.
            let mut syntax = start;
            while let Some(open) = text[end..close].find('{').map(|i| end + i) {
                let Some(message_end) = matching_brace(text, open) else {
                    break;
                };
                out.push(self.add(&text[syntax..=open]));
                out.push_str(&self.take_out(&text[open + 1..message_end], known));
                syntax = message_end;
                end = message_end + 1;
            }
            out.push(self.add(&text[syntax..=close]));
            end = close + 1;
        }
        out.push_str(&text[end..]);
        out
    }

    fn put_back(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for character in text.chars() {
            let index = (character as u32).checked_sub(FIRST_PROTECTED);
            match index.and_then(|index| self.0.get(index as usize)) {
                Some(part) => out.push_str(part),
                None => out.push(character),
            }
        }
        out
    }
}

/// The `}` that closes the `{` at this position
fn matching_brace(text: &str, open: usize) -> Option<usize> {
    let mut depth = 0;
    for (i, byte) in text.bytes().enumerate().skip(open) {
        match byte {
            b'{' => depth += 1,
            b'}' if depth == 1 => return Some(i),
            b'}' => depth -= 1,
            _ if depth == 0 => return None,
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::StrategyConfig;
    use crate::strategies;
    use i18n_convert::ir::{EntryValue, I18nEntry};

    fn default_pipeline() -> StrategyPipeline {
        let config = StrategyConfig {
            accents: true,
            cjk: false,
            special_chars: false,
            expansion: None,
            brackets: true,
            rtl: false,
            unicode_stress: false,
        };
        strategies::build_pipeline(&config)
    }

    #[test]
    fn test_transform_text_empty() {
        let pipeline = default_pipeline();
        let result = transform_text("", &[], &pipeline);
        assert_eq!(result, "");
    }

    #[test]
    fn test_transform_text_preserves_placeholders() {
        let pipeline = default_pipeline();
        let placeholders = vec![Placeholder {
            name: "name".to_string(),
            original_syntax: "{name}".to_string(),
            placeholder_type: None,
            position: None,
            example: None,
            description: None,
            format: None,
            optional_parameters: None,
        }];
        let result = transform_text("Hello {name}!", &placeholders, &pipeline);
        assert!(
            result.contains("{name}"),
            "Placeholder should be preserved, got: {result}"
        );
    }

    #[test]
    fn test_transform_text_preserves_html() {
        let pipeline = default_pipeline();
        let result = transform_text("Click <b>here</b> now", &[], &pipeline);
        assert!(
            result.contains("<b>") && result.contains("</b>"),
            "HTML tags should be preserved, got: {result}"
        );
    }

    #[test]
    fn test_translatable_false_skipped() {
        let pipeline = default_pipeline();
        let mut resource = I18nResource {
            metadata: i18n_convert::ir::ResourceMetadata::default(),
            entries: indexmap::IndexMap::new(),
        };
        resource.entries.insert(
            "key1".to_string(),
            I18nEntry {
                key: "key1".to_string(),
                value: EntryValue::Simple("Do not touch".to_string()),
                translatable: Some(false),
                ..I18nEntry::default()
            },
        );
        resource.entries.insert(
            "key2".to_string(),
            I18nEntry {
                key: "key2".to_string(),
                value: EntryValue::Simple("Hello".to_string()),
                translatable: None,
                ..I18nEntry::default()
            },
        );

        transform_resource(&mut resource, &pipeline);

        assert_eq!(
            resource.entries["key1"].value,
            EntryValue::Simple("Do not touch".to_string()),
            "translatable=false entry should be unchanged"
        );
        // key2 should be transformed
        if let EntryValue::Simple(ref val) = resource.entries["key2"].value {
            assert_ne!(
                val, "Hello",
                "translatable=None entry should be transformed"
            );
        }
    }
}
